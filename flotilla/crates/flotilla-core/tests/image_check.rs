//! `flotilla image check --project X --ref <branch>` (ADR 0062 B3) through
//! its seams: the store is in-memory, the branch's layer directory comes from
//! a stand-in for the VCS read, and the builds it demands are executed by the
//! engine's image build launcher and controller at a builder over the
//! build-service stand-in.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{atomic::Ordering, Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_admission::repository_inspection::RepositoryInspector;
use flotilla_charter::charter_store::{LayerDirectorySnapshot, PROJECT_IMAGE_LAYER_PATH, PROJECT_IMAGE_MANAGER};
use flotilla_core::in_process::check_image;
use flotilla_core::in_process::ImageCheckReads;
use flotilla_core::in_process::ImageCheckSources;
use flotilla_core::repository_inspection::GitRepositoryInspector;
use flotilla_discovery_testkit::test_vcs_resolver;
use flotilla_protocol::image_check::{ImageBuildReportPhase, ImageCheckAgentSource, ImageCheckReport, ImageCheckRequest, ImageProbeReport};
use flotilla_protocol::{EnvironmentId, HostSummary, NodeId, NodeInfo, SystemInfo};
use flotilla_provider_runtime::{ChannelLabel, CommandRunner, ProcessCommandRunner};
use flotilla_provisioning::engine::image_build_actuator::build_log_name;
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    image_build_records::ImageBuildRecords, parse_layer_directory, resolve_image, CharterSource, Host, HostSpec, HostStatus,
    ImageBuildCapacity, ImageBuildFailureClass, ImageLayer, ImageLayerSource, ImageLayerSpec, ImageLayerTier, ImageProbeOutcome,
    ImageRequest, ImageSelection, InputMeta, Project, ProjectRepositoryRole, ProjectRepositorySpec, ProjectSpec, Repository,
    RepositorySpec, RepositoryStatus, MANAGED_BY_LABEL,
};

use flotilla_provisioning_testkit::{
    image_build::{builder, Behaviour, BuildService, Builder, Materials, HOST, NS},
    EngineReads,
};

const PROJECT: &str = "app";
const REPO: &str = "https://github.com/example/app";

/// Stands in for fetching a branch and reading `.flotilla/image/` through the
/// VCS seam: one directory per branch (absent when unmapped), recording what
/// was read.
#[derive(Default)]
struct Branches {
    layers: Mutex<BTreeMap<String, BTreeMap<String, Vec<u8>>>>,
    reads: Mutex<Vec<CharterSource>>,
}

#[async_trait]
impl ImageCheckSources for Branches {
    async fn layer_snapshot(&self, source: &CharterSource) -> Result<Option<LayerDirectorySnapshot>, String> {
        self.reads.lock().expect("reads").push(source.clone());
        let CharterSource::Repository { branch, .. } = source else { panic!("the primary repository is a repository source") };
        Ok(self
            .layers
            .lock()
            .expect("layers")
            .get(branch.as_str())
            .cloned()
            .map(|files| LayerDirectorySnapshot { revision: format!("{branch}-head"), files }))
    }

    async fn default_harness_adapters(&self, _: &str, project_ref: &str, _: &ProjectSpec) -> Result<BTreeSet<String>, String> {
        assert_eq!(project_ref, PROJECT);
        Ok(BTreeSet::from(["codex".to_string()]))
    }
}

fn shared(name: &str, tier: ImageLayerTier, provides: &[&str]) -> ImageLayerSpec {
    ImageLayerSpec::builder()
        .name(name.into())
        .version("1.0".into())
        .tier(tier)
        // Installation layers: the shipped stdlib is always in the catalogue (#3824 layer 2a), and
        // an installation layer of a stdlib name takes its place.
        .source(ImageLayerSource::Installation)
        .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "1".repeat(64))))
        .fragment("FROM ${BASE}\nRUN true\n".into())
        .probe(format!("probe {name}"))
        .provides(provides.iter().map(|provide| provide.to_string()).collect())
        .build()
}

fn project_layer_files(version: &str, fragment: &str) -> BTreeMap<String, Vec<u8>> {
    BTreeMap::from([
        (
            "layer.yaml".to_string(),
            format!("name: app-native\nversion: {version}\ntier: project\nprovides: [project:app]\nrequires: [toolchain:rust]\nprobe: app --version\n")
                .into_bytes(),
        ),
        ("Dockerfile.fragment".to_string(), format!("FROM ${{BASE}}\n{fragment}\n").into_bytes()),
    ])
}

async fn apply_layer(resources: &ResourceReads, layer: &ImageLayerSpec, labels: BTreeMap<String, String>) {
    resources
        .keyed::<ImageLayer>()
        .apply(
            NS,
            flotilla_store::kind_ports::ApplyMeta::of(&InputMeta::builder().name(layer.resource_name()).labels(labels).build()),
            layer.clone(),
        )
        .await
        .expect("layer");
}

/// The builder host as admission reads it: amd64, building locally.
async fn host(resources: &ResourceReads, architecture: &str, capacity: Option<ImageBuildCapacity>) {
    let hosts = resources.listed::<Host>();
    let obj = hosts
        .create(NS, &InputMeta::builder().name(HOST.into()).build(), HostSpec { image_build_capacity: capacity, ..Default::default() })
        .await
        .expect("host");
    let status = HostStatus::builder()
        .capabilities(Default::default())
        .ready(true)
        .description(
            HostSummary::builder()
                .environment_id(EnvironmentId::new(HOST))
                .node(NodeInfo::new(NodeId::new(HOST), HOST.to_string()))
                .system(SystemInfo { arch: Some(architecture.into()), ..Default::default() })
                .build(),
        )
        .build();
    hosts.set_status(NS, HOST, &obj.metadata.resource_version, &status).await.expect("host status");
}

/// A project whose primary repository's default branch carries layer 1.0
/// (already synced), selecting `rust` over a stdlib catalogue with one
/// harness, on a single amd64 host that builds locally. Its builder is idle
/// until a test runs it.
async fn fixture() -> (EngineReads, Arc<Branches>, Builder) {
    // The builder's own engine: its Host is written at its home.
    let resources = EngineReads::open_in(HOST, NS);
    host(&resources, "x86_64", builder(1)).await;
    let repository = RepositorySpec::remote(REPO).expect("repository");
    let created = resources
        .keyed::<Repository>()
        .create(NS, &InputMeta::builder().name(repository.key().0.clone()).build(), repository.clone())
        .await
        .expect("repository");
    resources
        .keyed::<Repository>()
        .set_status(
            NS,
            &created.metadata.name,
            &created.metadata.resource_version,
            &RepositoryStatus { default_branch: Some("main".into()), ..Default::default() },
        )
        .await
        .expect("default branch");
    let mut project = ProjectSpec::builder().display_name("App".into()).build();
    project.repositories =
        vec![ProjectRepositorySpec::builder().repo(repository.key()).roles([ProjectRepositoryRole::Code].into()).build()];
    project.image = Some(ImageSelection { base: None, layers: vec!["rust".into()] });
    let meta = InputMeta::builder()
        .name(PROJECT.into())
        .annotations(BTreeMap::from([
            (flotilla_resources::definition_provenance::BOOTSTRAP_REPOSITORY_ANNOTATION.to_string(), repository.key().to_string()),
            // The engine reads a declaration-backed Project's origin whole: the commit it was declared at.
            (flotilla_resources::definition_provenance::BOOTSTRAP_COMMIT_ANNOTATION.to_string(), "declared".to_string()),
        ]))
        .build();
    resources.keyed::<Project>().create(NS, &meta, project).await.expect("project");

    for layer in [
        shared("base-ubuntu-24.04", ImageLayerTier::Base, &[]),
        shared("rust", ImageLayerTier::Shared, &["toolchain:rust"]),
        shared("harness-codex", ImageLayerTier::AgentRuntime, &["harness:codex"]),
        shared("crew-utilities", ImageLayerTier::AgentRuntime, &["crew:utilities"]),
    ] {
        apply_layer(&resources, &layer, BTreeMap::new()).await;
    }
    let main = project_layer_files("1.0", "RUN app-install");
    let synced = parse_layer_directory(&main, ImageLayerSource::Project, Some(PROJECT)).expect("main layer");
    // The project's layer as its image sync wrote it: managed for the project, from the commit it read.
    resources
        .keyed::<ImageLayer>()
        .apply(
            NS,
            flotilla_store::kind_ports::ApplyMeta::of(
                &InputMeta::builder()
                    .name(synced.resource_name())
                    .labels(BTreeMap::from([(MANAGED_BY_LABEL.to_string(), PROJECT_IMAGE_MANAGER.to_string())]))
                    .annotations(BTreeMap::from([
                        (flotilla_resources::definition_provenance::MATERIALIZED_PROJECT_ANNOTATION.to_string(), PROJECT.to_string()),
                        (flotilla_resources::definition_provenance::SOURCE_COMMIT_ANNOTATION.to_string(), "synced".to_string()),
                    ]))
                    .build(),
            ),
            synced.clone(),
        )
        .await
        .expect("project layer");
    let branches = Arc::new(Branches::default());
    branches.layers.lock().expect("layers").insert("main".into(), main);
    let builder = Builder::idle("amd64", builder(1), BuildService::new(Behaviour::Succeed), Arc::new(Materials::default()));
    (resources, branches, builder)
}

fn request(git_ref: &str) -> ImageCheckRequest {
    ImageCheckRequest::builder().project(PROJECT.into()).git_ref(git_ref.into()).build()
}

async fn check(resources: &ResourceReads, branches: &Branches, builder: &Builder, request: &ImageCheckRequest) -> ImageCheckReport {
    check_image(&ImageCheckReads::of(resources), NS, HOST, branches, request, builder.reads.clone(), &Default::default())
        .await
        .expect("check")
}

/// Runs the builder over every build demanded so far and waits for `name` to settle.
async fn execute(builder: &mut Builder, name: &str) -> ImageCheckBuild {
    for demanded in builder.demands() {
        let spec = builder.builds.demanded(&demanded).expect("read").expect("demanded");
        builder.build_service.expect(&spec);
    }
    builder.run();
    let settled = builder.settled(name).await;
    let log = builder.materials.logs.lock().expect("logs").get(&build_log_name(&settled.launch, 1)).cloned().expect("first try's log");
    ImageCheckBuild { launch: settled.launch, log }
}

struct ImageCheckBuild {
    launch: String,
    log: String,
}

// The ref's project layer replaces the synced one: main reproduces the
// identity admission resolves from the synced catalogue, a branch that
// changes the layer composes a different identity, and both build and probe
// through the build service, reported per layer.
#[tokio::test]
async fn a_branch_layer_change_builds_a_new_identity() {
    let (resources, branches, mut builder) = fixture().await;
    branches.layers.lock().expect("layers").insert("feature/native".into(), project_layer_files("1.1", "RUN app-install --native"));

    let main = check(&resources, &branches, &builder, &request("main")).await;
    let admitted = resolve_image(
        &flotilla_admission::image_build::read_image_catalogue(&*resources.listed::<ImageLayer>(), NS).await.expect("catalogue"),
        &ImageRequest::builder()
            .project(PROJECT.into())
            .selection(ImageSelection { base: None, layers: vec!["rust".into()] })
            .harness_adapters(BTreeSet::from(["codex".to_string()]))
            .build(),
    )
    .expect("admission composition");
    let main_build = main.build.clone().expect("main build");
    assert_eq!(main_build.identity, admitted.identity, "checking the default branch reproduces admission's identity");
    assert_eq!((main.agents.as_slice(), main.agents_from), (["codex".to_string()].as_slice(), ImageCheckAgentSource::DefaultWorkflow));

    let feature = check(&resources, &branches, &builder, &request("feature/native")).await;
    assert_eq!(
        branches.reads.lock().expect("reads").last(),
        Some(&CharterSource::Repository { repo: REPO.into(), branch: "feature/native".into(), path: PROJECT_IMAGE_LAYER_PATH.into() }),
        "the primary repository's layer directory is read at the ref"
    );
    assert_eq!((feature.revision.as_deref(), feature.project_layer.as_deref()), (Some("feature/native-head"), Some("app-native@1.1")));
    assert!(!feature.reused);
    let build = feature.build.expect("feature build");
    assert_ne!(build.identity, main_build.identity, "a changed project layer is a new identity");
    assert_eq!(builder.demands().len(), 2);
    assert_eq!((build.builder_host.as_str(), build.delivery.as_str(), build.architecture.as_str()), (HOST, "local", "amd64"));
    assert_eq!((build.phase, build.launch.as_deref()), (ImageBuildReportPhase::Queued, None), "demanded, not yet launched");
    assert!(build.layers.iter().all(|layer| layer.probe == ImageProbeReport::Pending));

    let executed = execute(&mut builder, &build.name).await;
    let built = check(&resources, &branches, &builder, &request("feature/native")).await;
    assert!(built.reused);
    let built = built.build.expect("feature build");
    assert_eq!((built.phase, built.settled), (ImageBuildReportPhase::Built, true));
    assert_eq!(built.launch.as_ref(), Some(&executed.launch));
    assert!(built.digest.is_some());
    assert!(build_log_name(&executed.launch, 1).starts_with(built.log_ref.as_deref().expect("build logs")));
    let table = built.layers.iter().map(|layer| (layer.layer.as_str(), layer.source.as_str(), layer.version.as_str())).collect::<Vec<_>>();
    assert_eq!(
        table,
        [
            ("base-ubuntu-24.04", "installation", "1.0"),
            ("rust", "installation", "1.0"),
            ("app-native", "project", "1.1"),
            ("crew-utilities", "installation", "1.0"),
            ("harness-codex", "installation", "1.0")
        ]
    );
    assert!(built.layers.iter().all(|layer| layer.probe == ImageProbeReport::InBuildLog));
    for (layer, _, _) in table {
        assert!(executed.log.contains(&format!("probe {layer}: passed\n")), "{}", executed.log);
    }

    // A ref without `.flotilla/image/` composes no project layer, even
    // though the default branch's layer is synced.
    let bare = check(&resources, &branches, &builder, &request("no-layer")).await;
    assert_eq!(bare.project_layer, None);
    assert!(bare.build.expect("bare build").layers.iter().all(|layer| layer.layer != "app-native"));
}

// A project selecting the shipped `node` and `postgres` layers resolves them, beside the
// agent runtime, with no layer of its own: `flotilla image check` composes the stdlib.
#[tokio::test]
async fn a_project_selecting_node_and_postgres_resolves_both_stdlib_layers() {
    let (resources, branches, builder) = fixture().await;
    let project = resources.keyed::<Project>().get(NS, PROJECT).await.expect("project");
    let mut spec = project.spec.clone();
    spec.image = Some(ImageSelection { base: None, layers: vec!["node".into(), "postgres".into()] });
    resources
        .keyed::<Project>()
        .update(
            NS,
            &InputMeta::builder().name(PROJECT.into()).annotations(project.metadata.annotations.clone()).build(),
            &project.metadata.resource_version,
            spec,
        )
        .await
        .expect("select layers");

    let report = check(&resources, &branches, &builder, &request("no-layer")).await;
    assert!(report.refusals.is_empty(), "{report:?}");
    let layers = report.build.expect("build").layers;
    let stdlib = layers.iter().filter(|layer| layer.source == "stdlib").map(|layer| layer.layer.as_str()).collect::<Vec<_>>();
    assert!(stdlib.contains(&"node") && stdlib.contains(&"postgres"), "{layers:?}");
}

// A recipe failure keeps every layer's probe in the build log and names the
// failing layer, with the failure class and reason. Re-checking the same
// identity reuses that build and its result: nothing is retried.
#[tokio::test]
async fn a_recipe_failure_is_reported_per_layer_and_reused_on_recheck() {
    let (resources, branches, mut builder) = fixture().await;
    branches.layers.lock().expect("layers").insert("broken".into(), project_layer_files("1.2", "RUN false"));
    let first = check(&resources, &branches, &builder, &request("broken")).await;
    let name = first.build.expect("build").name;
    *builder.build_service.behaviour.lock().expect("behaviour") = Behaviour::Fail {
        class: ImageBuildFailureClass::Recipe,
        probes: vec![
            ImageProbeOutcome::Passed,
            ImageProbeOutcome::Passed,
            ImageProbeOutcome::Failed { reason: "app: not found".into() },
            ImageProbeOutcome::NotRun,
        ],
        failed_step: None,
    };
    let executed = execute(&mut builder, &name).await;

    let again = check(&resources, &branches, &builder, &request("broken")).await;
    assert!(again.reused, "an identical identity reuses its build");
    assert!(again.failed());
    let report = again.build.expect("build");
    assert_eq!(report.name, name);
    assert_eq!((report.phase, report.settled), (ImageBuildReportPhase::Failed, true));
    assert!(report.layers.iter().all(|layer| layer.probe == ImageProbeReport::InBuildLog));
    for line in [
        "probe base-ubuntu-24.04: passed\n",
        "probe rust: passed\n",
        "probe app-native: failed: app: not found\n",
        "probe crew-utilities: not run\n",
        "probe harness-codex: passed\n",
    ] {
        assert!(executed.log.contains(line), "{}", executed.log);
    }
    let failure = report.failure.expect("failure");
    assert_eq!(failure.class, "recipe");
    assert!(failure.reason.contains("layer `app-native` 1.2 from project `app`"), "{}", failure.reason);
    assert!(report.log_ref.is_some(), "the build logs are named");
    assert_eq!(builder.demands(), [name]);
    assert_eq!(builder.build_service.calls.load(Ordering::SeqCst), 1, "a re-check never retries a recipe failure");
}

// Refusals name what they refuse and create no build: an unresolvable
// `--need`, a need two layers provide, a host need, an invalid layer
// directory at the ref, and an unknown harness.
#[tokio::test]
async fn refusals_create_no_build() {
    let (resources, branches, builder) = fixture().await;
    for name in ["dup-a", "dup-b"] {
        apply_layer(&resources, &shared(name, ImageLayerTier::Shared, &["toolchain:dup"]), BTreeMap::new()).await;
    }
    let mut invalid = project_layer_files("1.3", "RUN true");
    invalid.insert("Dockerfile.fragment".into(), b"FROM ubuntu\n".to_vec());
    branches.layers.lock().expect("layers").insert("invalid".into(), invalid);

    let cases: [(ImageCheckRequest, &[&str], &str); 5] = [
        (ImageCheckRequest { needs: vec!["toolchain:nope".into()], ..request("main") }, &[], "unresolvable image need `toolchain:nope`"),
        (
            ImageCheckRequest { needs: vec!["toolchain:dup".into()], ..request("main") },
            &["dup-a", "dup-b"],
            "duplicate providers for `toolchain:dup`: dup-a, dup-b",
        ),
        (ImageCheckRequest { needs: vec!["hardware:gpu".into()], ..request("main") }, &[], "is a host need, not an image need"),
        (request("invalid"), &[".flotilla/image/"], "FROM"),
        (ImageCheckRequest { agents: vec!["claude".into()], ..request("main") }, &[], "unresolvable image need `harness:claude`"),
    ];
    for (request, layers, message) in cases {
        let report = check(&resources, &branches, &builder, &request).await;
        assert!(report.failed() && report.build.is_none(), "{report:?}");
        let refusal =
            report.refusals.iter().find(|refusal| refusal.message.contains(message)).unwrap_or_else(|| panic!("{message}: {report:?}"));
        assert_eq!(refusal.layers, layers.iter().map(|layer| layer.to_string()).collect::<Vec<_>>());
    }
    assert!(builder.demands().is_empty(), "no refused check demands a build");

    // A duplicate provider the composition does not touch is not its refusal.
    let unrelated = check(&resources, &branches, &builder, &request("main")).await;
    assert!(unrelated.refusals.is_empty() && unrelated.build.is_some(), "{unrelated:?}");
}

// Without a fleet image cache, builds run on and for this host: another
// architecture is refused before anything is created.
#[tokio::test]
async fn another_architecture_needs_the_fleet_image_cache() {
    let (resources, branches, builder) = fixture().await;
    let error = check_image(
        &ImageCheckReads::of(&resources),
        NS,
        HOST,
        &*branches,
        &ImageCheckRequest { architecture: Some("arm64".into()), ..request("main") },
        builder.reads.clone(),
        &Default::default(),
    )
    .await
    .expect_err("refused");
    assert!(error.contains("no fleet image cache") && error.contains("arm64"), "{error}");
    assert!(builder.demands().is_empty());
}

/// The daemon's real layer read (`GitRepositoryInspector`, which fetches the
/// branch into a bare object cache through the VCS seam) over a fixture
/// repository standing in for the project's primary repository.
struct GitSources {
    inspector: GitRepositoryInspector,
    repository: String,
}

#[async_trait]
impl ImageCheckSources for GitSources {
    async fn layer_snapshot(&self, source: &CharterSource) -> Result<Option<LayerDirectorySnapshot>, String> {
        let CharterSource::Repository { repo, branch, path } = source else { panic!("the primary repository is a repository source") };
        assert_eq!(repo, REPO);
        let local = CharterSource::Repository { repo: self.repository.as_str().into(), branch: branch.clone(), path: path.clone() };
        self.inspector.image_layer_snapshot(&local).await
    }

    async fn default_harness_adapters(&self, _: &str, _: &str, _: &ProjectSpec) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::from(["codex".to_string()]))
    }
}

async fn fixture_git(root: &std::path::Path, args: &[&str]) {
    let args = [&["-c", "user.name=Test", "-c", "user.email=test@example.com"], args].concat();
    ProcessCommandRunner.run("git", &args, root, &ChannelLabel::Default).await.expect("fixture git");
}

// A ref that does not exist is an error naming the ref, never a branch that
// "composes no project layer": only a fetched branch without
// `.flotilla/image/` reports no project layer. Exercised through the real
// fetch-and-read the daemon uses.
#[tokio::test]
async fn a_missing_ref_is_an_error_not_an_absent_layer() {
    let (resources, _, builder) = fixture().await;
    let repository = tempfile::tempdir().expect("repository");
    let cache = tempfile::tempdir().expect("cache");
    let root = repository.path();
    fixture_git(root, &["init", "-q", "-b", "main"]).await;
    let layer = root.join(PROJECT_IMAGE_LAYER_PATH);
    std::fs::create_dir_all(&layer).expect("layer directory");
    for (name, contents) in project_layer_files("1.0", "RUN app-install") {
        std::fs::write(layer.join(name), contents).expect("layer file");
    }
    fixture_git(root, &["add", "."]).await;
    fixture_git(root, &["commit", "-q", "-m", "layer"]).await;
    fixture_git(root, &["checkout", "-q", "-b", "no-layer"]).await;
    fixture_git(root, &["rm", "-rq", ".flotilla"]).await;
    fixture_git(root, &["commit", "-q", "-m", "no layer"]).await;
    let runner: Arc<dyn CommandRunner> = Arc::new(ProcessCommandRunner);
    let sources = GitSources {
        inspector: GitRepositoryInspector::new(runner.clone(), test_vcs_resolver(runner), HOST).with_charter_cache(cache.path().into()),
        repository: root.to_str().expect("repository path").to_string(),
    };

    let main =
        check_image(&ImageCheckReads::of(&resources), NS, HOST, &sources, &request("main"), builder.reads.clone(), &Default::default())
            .await
            .expect("main");
    assert_eq!(main.project_layer.as_deref(), Some("app-native@1.0"));
    assert!(main.revision.is_some());

    let bare =
        check_image(&ImageCheckReads::of(&resources), NS, HOST, &sources, &request("no-layer"), builder.reads.clone(), &Default::default())
            .await
            .expect("a branch without a layer");
    assert_eq!(bare.project_layer, None);
    assert!(bare.revision.is_none() && bare.refusals.is_empty() && bare.build.is_some(), "{bare:?}");

    let builds = builder.demands();
    let error = check_image(
        &ImageCheckReads::of(&resources),
        NS,
        HOST,
        &sources,
        &request("no-such-branch"),
        builder.reads.clone(),
        &Default::default(),
    )
    .await
    .expect_err("a missing ref is an error");
    assert!(error.contains(&format!("`{PROJECT_IMAGE_LAYER_PATH}/` at no-such-branch")), "{error}");
    assert!(error.contains("refs/heads/no-such-branch"), "the fetch failure is reported: {error}");
    assert_eq!(builder.demands(), builds, "a missing ref demands no build");
}
