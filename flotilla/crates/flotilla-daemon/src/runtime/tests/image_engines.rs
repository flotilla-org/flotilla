//! An image is built on the engine the account's Docker commands reach, however it was chosen.

use std::sync::Mutex;

use flotilla_admission::repository_inspection::{RepositoryInspection, RepositoryInspector};
use flotilla_charter::charter_store::LayerDirectorySnapshot;
use flotilla_protocol::image_check::{ImageBuildReport, ImageBuildReportPhase, ImageCheckRequest};
use flotilla_resources::{
    definition_provenance::{BOOTSTRAP_COMMIT_ANNOTATION, BOOTSTRAP_REPOSITORY_ANNOTATION},
    CharterSource, ImageLayer, ImageLayerSource, ImageLayerSpec, ImageLayerTier, ImageSelection, Project, ProjectSpec,
};
use flotilla_store::kind_ports::ApplyMeta;

use super::*;

const ROOTLESS: &str = "unix:///run/user/1000/docker.sock";
const SYSTEM: &str = "unix:///var/run/docker.sock";

/// A host's Docker CLI, whose account's current context is `rootless`: like the real one, it finds
/// the engine by `--host`, or by the contexts of its configuration directory, and a private one
/// has none. Every other program is not there.
struct RootlessDocker {
    /// Whether the rootless engine runs. The system's never does.
    running: AtomicBool,
    /// The engine the owned builder was made on.
    builder: Mutex<Option<String>>,
    /// The commands that reached the rootless engine, without their global options.
    reached: Mutex<Vec<Vec<String>>>,
    /// The `config.json` of each private configuration directory a command was given.
    logins: Mutex<Vec<String>>,
}

impl RootlessDocker {
    fn new(running: bool, builder: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            running: running.into(),
            builder: Mutex::new(builder.map(str::to_owned)),
            reached: Mutex::default(),
            logins: Mutex::default(),
        })
    }

    fn answer(&self, args: &[&str]) -> Result<String, String> {
        let (mut engine, mut private, mut rest) = (None, false, args);
        loop {
            match rest {
                ["--host", endpoint, left @ ..] => (engine, rest) = (Some(*endpoint), left),
                ["--config", directory, left @ ..] => {
                    self.logins.lock().expect("logins").extend(fs::read_to_string(Path::new(directory).join("config.json")));
                    (private, rest) = (true, left);
                }
                _ => break,
            }
        }
        let engine = engine.unwrap_or(if private { SYSTEM } else { ROOTLESS });
        match rest {
            ["--version"] | ["buildx", "version"] => return Ok("Docker version 29.0.0, build 0000000".into()),
            ["context", "inspect"] => {
                return Ok(
                    json!([{ "Name": "rootless", "Endpoints": { "docker": { "Host": engine, "SkipTLSVerify": false } } }]).to_string()
                )
            }
            // Read from the configuration directory alone.
            ["buildx", "inspect", _] => {
                let builder = self.builder.lock().expect("builder").clone().ok_or("ERROR: no builder found")?;
                return Ok(format!(
                    "Driver:        docker-container\n\nNodes:\nEndpoint:              {builder}\nStatus:                running\n"
                ));
            }
            _ => {}
        }
        if engine != ROOTLESS || !self.running.load(Ordering::SeqCst) {
            return Err(format!("Cannot connect to the Docker daemon at {engine}. Is the docker daemon running?"));
        }
        self.reached.lock().expect("reached").push(rest.iter().map(|arg| (*arg).to_owned()).collect());
        match rest {
            ["buildx", "rm", _] => *self.builder.lock().expect("builder") = None,
            ["buildx", "create", ..] => {
                let made_on = if rest.last() == Some(&"--bootstrap") { engine } else { rest.last().expect("an endpoint") };
                let before = self.builder.lock().expect("builder").replace(made_on.to_owned());
                assert_eq!(before, None, "a builder already there refuses its creation");
            }
            ["buildx", "build", ..] => assert_eq!(self.builder.lock().expect("builder").as_deref(), Some(ROOTLESS)),
            ["image", "inspect", ..] => return Ok(format!("sha256:{}", "7".repeat(64))),
            _ => {}
        }
        Ok(String::new())
    }

    fn reached(&self, verb: &[&str]) -> usize {
        self.reached.lock().expect("reached").iter().filter(|args| args.iter().zip(verb).all(|(arg, word)| arg == word)).count()
    }
}

#[async_trait]
impl CommandRunner for RootlessDocker {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        if cmd != "docker" {
            return NoPrProcessRunner.run(cmd, args, cwd, label).await;
        }
        self.answer(args)
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd != "docker" {
            return NoPrProcessRunner.run_output(cmd, args, cwd, label).await;
        }
        Ok(match self.answer(args) {
            Ok(stdout) => CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) },
            Err(stderr) => CommandOutput { stdout: String::new(), stderr, exit_code: Some(1) },
        })
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.run(cmd, args, Path::new("/"), &ChannelLabel::Default).await.is_ok()
    }
}

/// A project's repository, which defines no image layer of its own.
struct NoProjectLayer;

#[async_trait]
impl RepositoryInspector for NoProjectLayer {
    async fn inspect_path(&self, path: &Path, _: Option<&str>) -> Result<RepositoryInspection, String> {
        Err(format!("{} is not looked at", path.display()))
    }

    async fn image_layer_snapshot(&self, _: &CharterSource) -> Result<Option<LayerDirectorySnapshot>, String> {
        Ok(None)
    }
}

/// A daemon whose account's Docker is `docker`, with a project whose image has never been built.
async fn start(docker: &Arc<RootlessDocker>) -> (Arc<InProcessDaemon>, DaemonRuntime, TempDir) {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"image-engines-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let mut discovery = git_process_discovery(false);
    discovery.runner = Arc::clone(docker) as Arc<dyn CommandRunner>;
    discovery.factories.environment_providers = flotilla_discovery::FactoryRegistry::default_all().environment_providers;
    let mut detectors = flotilla_discovery::detectors::default_host_detectors();
    detectors.retain(|detector| matches!(detector.binary(), Some("docker" | "docker-buildx")));
    discovery.host_detectors = Arc::new(detectors);
    let daemon =
        InProcessDaemon::new_with_resource_backend(Vec::new(), Arc::clone(&config), discovery, HostName::new("rootless-host")).await;
    let runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), config, None, RuntimeOptions::default()).await.expect("runtime");

    let reads = daemon.resource_reads();
    let mut project = ProjectSpec::builder().display_name("Demo".into()).build();
    project.image = Some(ImageSelection { base: Some("base".into()), layers: Vec::new() });
    daemon.set_repository_inspector(Arc::new(NoProjectLayer)).await;
    let repository = RepositorySpec::remote("https://github.com/example/demo").expect("repository");
    let key = repository.key().to_string();
    let meta = InputMeta::builder().name(key.clone()).build();
    reads.keyed::<Repository>().create(NAMESPACE, &meta, repository).await.expect("repository");
    let meta = InputMeta::builder()
        .name("demo".into())
        .annotations(BTreeMap::from([
            (BOOTSTRAP_REPOSITORY_ANNOTATION.to_owned(), key),
            (BOOTSTRAP_COMMIT_ANNOTATION.to_owned(), "commit".to_owned()),
        ]))
        .build();
    reads.keyed::<Project>().create(NAMESPACE, &meta, project).await.expect("project");
    for (name, tier, provides) in [
        ("base", ImageLayerTier::Base, None),
        ("crew-utilities", ImageLayerTier::AgentRuntime, Some("crew:utilities")),
        ("harness-codex", ImageLayerTier::AgentRuntime, Some("harness:codex")),
    ] {
        let layer = ImageLayerSpec::builder()
            .name(name.into())
            .version("1.0".into())
            .tier(tier)
            .source(ImageLayerSource::Installation)
            .maybe_from((tier == ImageLayerTier::Base).then(|| format!("ubuntu@sha256:{}", "1".repeat(64))))
            .fragment("FROM ${BASE}\nRUN true\n".into())
            .probe("true".into())
            .provides(provides.into_iter().map(str::to_owned).collect())
            .build();
        reads.keyed::<ImageLayer>().apply(NAMESPACE, ApplyMeta::named(layer.resource_name()), layer).await.expect("layer");
    }
    (daemon, runtime, temp)
}

/// `flotilla image check --project demo`, once its build says what `told` looks for.
async fn image_check(daemon: &Arc<InProcessDaemon>, told: impl Fn(&ImageBuildReport) -> bool) -> ImageBuildReport {
    let mut events = daemon.subscribe();
    let request = ImageCheckRequest::builder().project("demo".into()).git_ref("main".into()).agents(vec!["codex".into()]).build();
    let command = Command::builder().action(CommandAction::ImageCheck { request }).build();
    let id = daemon.execute(command).await.expect("execute");
    let answer = wait_for_command_result(&mut events, id).await;
    let CommandValue::ImageCheck(report) = answer else { panic!("no image check report: {answer:?}") };
    let name = report.build.clone().unwrap_or_else(|| panic!("a build: {report:?}")).name;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3600);
    loop {
        let query = Command::builder().action(CommandAction::QueryImageBuild { name: name.clone() }).build();
        let CommandValue::ImageBuild(build) = daemon.execute_query(query, uuid::Uuid::new_v4()).await.expect("query") else {
            panic!("no build report")
        };
        if told(&build) {
            return *build;
        }
        assert!(tokio::time::Instant::now() < deadline, "last: {build:?}");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

// Behaviour (#5936): on a host whose rootless engine is chosen by the account's Docker context
// alone, an image builds there, with its builder and its probes; the private configuration they
// run with holds nothing of the account's.
#[tokio::test(start_paused = true)]
async fn an_image_builds_on_the_engine_of_the_accounts_docker_context() {
    let docker = RootlessDocker::new(true, None);
    let (daemon, runtime, _temp) = start(&docker).await;
    let built = image_check(&daemon, |build| build.settled).await;
    assert_eq!((built.phase, built.failure), (ImageBuildReportPhase::Built, None));
    assert_eq!((docker.reached(&["buildx", "create"]), docker.reached(&["buildx", "build"])), (1, 1));
    assert_eq!(docker.reached(&["run"]), 3, "each layer's probe ran on that engine");
    assert_eq!(*docker.logins.lock().expect("logins"), Vec::<String>::new());
    runtime.shutdown().await;
}

// Behaviour (#5936): the owned builder of an earlier run, on another engine, is made again on this
// one before the build.
#[tokio::test(start_paused = true)]
async fn a_builder_made_on_another_engine_is_made_again() {
    let docker = RootlessDocker::new(true, Some(SYSTEM));
    let (daemon, runtime, _temp) = start(&docker).await;
    let built = image_check(&daemon, |build| build.settled).await;
    assert_eq!((built.phase, built.failure), (ImageBuildReportPhase::Built, None));
    assert_eq!((docker.reached(&["buildx", "rm"]), docker.reached(&["buildx", "create"])), (1, 1));
    assert_eq!(docker.builder.lock().expect("builder").as_deref(), Some(ROOTLESS));
    runtime.shutdown().await;
}

// Behaviour (#5936): a build whose engine does not answer names the endpoint and what chose it.
#[tokio::test(start_paused = true)]
async fn a_build_without_an_engine_names_the_endpoint_and_its_source() {
    let docker = RootlessDocker::new(false, None);
    let (daemon, runtime, _temp) = start(&docker).await;
    let failed = image_check(&daemon, |build| build.failure.is_some()).await;
    let reason = failed.failure.expect("a failure").reason;
    let named = format!("no Docker engine answers at {ROOTLESS}, from the account's current Docker context `rootless`");
    assert!(reason.contains(&named), "{reason}");
    runtime.shutdown().await;
}
