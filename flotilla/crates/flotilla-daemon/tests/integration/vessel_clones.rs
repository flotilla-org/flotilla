//! A vessel that clones inside itself has only its crew's grants to sign in with, so its
//! kind is refused to a start whose crew could not clone a private repository there. One host on
//! virtual time offers two kinds: a Docker one, whose host clones with its own sign-in, and a
//! drydock one, whose vessels clone inside themselves.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_config::dummy_fleet::DEFAULT_DUMMY_FORGE_SERVICE_URL;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND as DRYDOCK, DUMMY_FULFILMENT_KIND as HOST};
use flotilla_protocol::{CommandAction, CommandValue, ConvoyExplanation, ConvoyPreview, ConvoyStartIntent};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{
    convoy_reads::ConvoyRead, ConvoyPhase, CredentialGrant, CredentialSpec, Host, Project, ProjectRepositorySpec, ProjectSpec, Repository,
    RepositorySpec, ResourceObject,
};
use serde_json::json;

use crate::dummy_fleet::convoy_named;

const PRIVATE: &str = "https://git.example/acme/private";
const PUBLIC: &str = "https://git.example/acme/public";
/// Its server answers nothing to a reader without a credential.
const SILENT: &str = "https://git.example/acme/silent";
const REFUSED: &str = "fatal: could not read Username for 'https://git.example': terminal prompts disabled";

/// The git process boundary. The host's own Git reads every repository here, from `upstream`. A
/// read that carries no credential, which runs under `env`, is answered as each repository's
/// server does.
struct Remotes {
    upstream: PathBuf,
}

impl Remotes {
    fn git(&self, cmd: &str, args: &[&str]) -> Result<Vec<String>, String> {
        if cmd == "env" {
            return match args {
                _ if args.contains(&PRIVATE) => Err(REFUSED.to_owned()),
                _ if args.contains(&PUBLIC) => Ok(vec!["true".to_owned()]),
                _ => Err("fatal: unable to access: Could not resolve host: git.example".to_owned()),
            };
        }
        let served = format!("url.{}.insteadOf=https://git.example/acme/", self.upstream.display());
        let config = if cmd == "git" { vec!["-c".to_owned(), served] } else { Vec::new() };
        Ok(config.into_iter().chain(args.iter().map(|arg| (*arg).to_owned())).collect())
    }
}

#[async_trait]
impl CommandRunner for Remotes {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let args = self.git(cmd, args)?;
        ProcessCommandRunner.run(cmd, &args.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let args = self.git(cmd, args)?;
        ProcessCommandRunner.run_output(cmd, &args.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        cmd == "git"
    }
}

/// No forge answers over HTTP.
struct NoHttp;

#[async_trait]
impl HttpClient for NoHttp {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        Err(format!("{} {} is not available", request.method(), request.url()))
    }
}

struct Fleet {
    daemon: TestDaemon,
    _directory: tempfile::TempDir,
}

/// A daemon on a host that reads the repositories as [`Remotes`] serves them.
async fn fleet() -> Fleet {
    let directory = tempfile::tempdir().expect("tempdir");
    for (name, url) in [("private", PRIVATE), ("public", PUBLIC), ("silent", SILENT)] {
        init_git_repo_with_remote(&directory.path().join(name), url);
    }
    let commands = Arc::new(Remotes { upstream: directory.path().join("") });
    let daemon = TestDaemon::builder().forges(ForgeTransport { http: Arc::new(NoHttp), commands }).start().await;
    Fleet { daemon, _directory: directory }
}

impl Fleet {
    /// Declares project `name` on `repository`, its crews granted `credential` where one is named.
    async fn project(&self, name: &str, repository: RepositorySpec, credential: Option<&str>) {
        let project = ProjectSpec::builder()
            .display_name(name.to_owned())
            .default_workflow_ref(CrewMix::Coder.workflow_name().to_owned())
            .repositories(vec![ProjectRepositorySpec::builder().repo(repository.key()).default_branch("main".to_owned()).build()])
            .build();
        let url = repository.forge().expect("a forge").url();
        let server = url.split('/').nth(2).expect("a server").to_owned();
        self.daemon.apply::<Repository>(&repository.key().to_string(), repository).await;
        self.daemon.apply::<Project>(name, project).await;
        let Some(credential) = credential else { return };
        let secret = self.daemon.config_dir().join(format!("{credential}.token"));
        std::fs::write(&secret, "not a secret").expect("a token");
        // One signs in to the repositories' server, the other to a registry on it.
        let consumer = match credential {
            "git" => json!({ "adapter": "git-http-token", "host": server, "username": "crew" }),
            _ => json!({ "adapter": "docker-registry", "registry": server, "username": "crew" }),
        };
        let spec = json!({ "consumer": consumer, "lifecycle": "static", "source": { "kind": "file", "path": secret } });
        self.daemon.apply::<CredentialSpec>(credential, serde_json::from_value(spec).expect("a credential")).await;
        let grant = json!({ "credentials": [credential], "selector": { "projects": [name] } });
        self.daemon.apply::<CredentialGrant>(credential, serde_json::from_value(grant).expect("a grant")).await;
        let holds = |host: &ResourceObject<Host>| {
            host.status.as_ref().and_then(|status| status.held_credentials().ok()).is_some_and(|held| held.contains(credential))
        };
        self.daemon.wait("the host holds the credential", holds).await;
    }

    /// The start of convoy `name` of `project`, on `kind` or wherever admission places it.
    fn intent(name: &str, project: &str, kind: Option<&str>) -> ConvoyStartIntent {
        let CommandAction::ConvoyStart { mut intent } = catalog::dispatch(name, CrewMix::Coder.workflow_name(), HOST) else {
            unreachable!("a convoy start")
        };
        intent.project_ref = project.into();
        intent.placement_policy = kind.map(str::to_owned);
        intent.escalation_reason = kind.map(|_| "the test names its kind".to_owned());
        *intent
    }

    async fn request(&self, name: &str, project: &str, kind: Option<&str>) -> CommandValue {
        self.daemon.execute(CommandAction::ConvoyStart { intent: Box::new(Self::intent(name, project, kind)) }).await
    }

    async fn preview(&self, project: &str, kind: Option<&str>) -> ConvoyPreview {
        let preview = CommandAction::ConvoyPreview { intent: Box::new(Self::intent("preview", project, kind)) };
        let CommandValue::ConvoyPreviewed { preview } = self.daemon.execute(preview).await else { panic!("a preview") };
        serde_json::from_value(preview).expect("a preview")
    }

    /// Starts convoy `name`, and explains it.
    async fn started(&self, name: &str, project: &str, kind: Option<&str>) -> (String, ConvoyExplanation) {
        let started = self.request(name, project, kind).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
        let convoy = convoy_named(&self.daemon, name).await;
        let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.clone() };
        let CommandValue::ConvoyExplanation(explained) = self.daemon.execute(explain).await else { panic!("an explanation of {name}") };
        (convoy, *explained)
    }

    /// Convoy `name` once it has ended Failed.
    async fn failed(&self, name: &str) -> ConvoyRead {
        for _ in 0..600 {
            let convoy = self.daemon.convoy(name).expect("the convoy by name");
            if convoy.phase == ConvoyPhase::Failed && convoy.finished_at().is_some() {
                return convoy;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{name} did not end Failed: {:#?}", self.daemon.convoy(name));
    }
}

fn remote(url: &str) -> RepositorySpec {
    RepositorySpec::remote(url).expect("a repository")
}

/// Why `preview` says `kind` cannot be used, as the start picker lists it.
fn unusable(preview: &ConvoyPreview, kind: &str) -> Option<String> {
    let placement = preview.fields.iter().find(|field| field.name == "placement").expect("a placement field");
    let option = placement.options.iter().find(|option| option.value == kind).unwrap_or_else(|| panic!("{kind} is listed: {placement:?}"));
    option.refused.clone()
}

// Behaviour: a crew granted nothing that signs in to a private repository's server is placed where
// the host clones it. The preview, the picker, the explanation and a start pinned to the drydock
// kind all give the same reason, naming the repository. One granted a sign-in may have either.
#[tokio::test(start_paused = true)]
async fn a_private_repository_keeps_a_crew_that_cannot_clone_it_off_a_drydock() {
    let fleet = fleet().await;
    for (project, credential) in [("bare", None), ("registry", Some("registry"))] {
        fleet.project(project, remote(PRIVATE), credential).await;
        let (_, explained) = fleet.started(&format!("{project}-one"), project, None).await;
        let placement = explained.placement.expect("a placement");
        assert_ne!(placement.kind, DRYDOCK, "{project}: {placement:?}");
        let refusal = placement.refused_candidates.iter().find(|refusal| refusal.kind == DRYDOCK);
        let reason = &refusal.unwrap_or_else(|| panic!("the drydock is refused: {placement:?}")).reason;
        assert!(reason.contains(PRIVATE) && reason.contains("no credential for git.example"), "{reason}");

        assert_eq!(unusable(&fleet.preview(project, None).await, DRYDOCK).as_ref(), Some(reason), "{project}");
        let pinned = fleet.request(&format!("{project}-pinned"), project, Some(DRYDOCK)).await;
        let CommandValue::Error { message } = &pinned else { panic!("{project}: a start pinned there is refused: {pinned:?}") };
        assert!(message.contains(reason), "{message}");
    }

    fleet.project("granted", remote(PRIVATE), Some("git")).await;
    assert_eq!(unusable(&fleet.preview("granted", None).await, DRYDOCK), None);
    let (_, explained) = fleet.started("granted-any", "granted", None).await;
    let placement = explained.placement.expect("a placement");
    let passed = placement.viable_not_selected.iter().find(|passed| passed.kind == DRYDOCK);
    let reason = &passed.unwrap_or_else(|| panic!("the drydock was passed over: {placement:?}")).reason;
    assert!(reason.contains("not known whether it holds the image"), "its image cost is told: {reason}");
    let (_, explained) = fleet.started("granted-one", "granted", Some(DRYDOCK)).await;
    assert_eq!(explained.placement.expect("a placement").kind, DRYDOCK);
}

// Behaviour: a public repository is no obstacle to a crew with no grant, and one whose server did
// not say is not taken for private: the drydock is still offered, and the preview and the start say
// what is not known.
#[tokio::test(start_paused = true)]
async fn a_public_repository_is_no_obstacle_and_an_unknown_one_is_said_to_be() {
    let fleet = fleet().await;
    for (project, url, unknown) in [("open", PUBLIC, false), ("silent", SILENT, true)] {
        fleet.project(project, remote(url), None).await;
        // The project's home asks as it observes the repository.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let preview = fleet.preview(project, Some(DRYDOCK)).await;
        assert_eq!(unusable(&preview, DRYDOCK), None, "{project}");
        let says = |lines: &[String]| lines.iter().any(|line| line.contains(url) && line.contains("is not known"));
        assert_eq!(says(&preview.unchecked), unknown, "{project}: {:?}", preview.unchecked);
        let started = fleet.request(&format!("{project}-one"), project, Some(DRYDOCK)).await;
        let CommandValue::ConvoyStarted { .. } = &started else { panic!("{project}: {started:?}") };
        assert_eq!(format!("{started:?}").contains("is not known"), unknown, "{project}: {started:?}");
    }
}

// Behaviour: a clone refused inside a vessel, of a repository not known to need a sign-in, refuses
// that kind to the next start with the same grants, the daemon's restart included, and not to a
// crew granted something else.
#[tokio::test(start_paused = true)]
async fn a_clone_refused_in_a_vessel_refuses_its_kind_to_the_same_grants_only() {
    // The dummy forge's repository, whose server no command here reaches.
    let daemon = TestDaemon::builder().vcs(&format!("clone_error = {}", json!(REFUSED))).start().await;
    let mut fleet = Fleet { daemon, _directory: tempfile::tempdir().expect("tempdir") };
    let repository = catalog::repository(&catalog::forge(DEFAULT_DUMMY_FORGE_SERVICE_URL)).expect("the dummy repository");
    let url = repository.forge().expect("a forge").url();
    fleet.project("bare", repository.clone(), None).await;
    fleet.project("granted", repository, Some("git")).await;
    let (first, _) = fleet.started("first", "bare", Some(DRYDOCK)).await;
    let message = fleet.failed(&first).await.message().unwrap_or_default().to_owned();
    assert!(message.contains(&url) && message.contains(REFUSED), "{message}");

    for restarted in [false, true] {
        if restarted {
            fleet.daemon = fleet.daemon.restart().await;
        }
        let reason = unusable(&fleet.preview("bare", None).await, DRYDOCK).expect("the drydock is refused");
        assert!(reason.contains(&url) && reason.contains(REFUSED), "{reason}");
        assert_eq!(unusable(&fleet.preview("granted", None).await, DRYDOCK), None, "another grant");
    }
    let (_, explained) = fleet.started("next", "bare", None).await;
    assert_ne!(explained.placement.expect("a placement").kind, DRYDOCK);
    let (_, explained) = fleet.started("other", "granted", Some(DRYDOCK)).await;
    assert_eq!(explained.placement.expect("a placement").kind, DRYDOCK);

    // No clock lifts a refusal. A mended credential is told by being declared anew.
    fleet.failed(&convoy_named(&fleet.daemon, "other").await).await;
    tokio::time::sleep(Duration::from_secs(2 * 24 * 60 * 60)).await;
    let reason = unusable(&fleet.preview("granted", None).await, DRYDOCK).expect("the drydock is refused");
    assert!(reason.contains("once `git` is declared anew"), "{reason}");
    let spec = fleet.daemon.get::<CredentialSpec>("git").await.expect("the credential").spec;
    let delete = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "CredentialSpec".into(),
        name: "git".into(),
        replica_origin: None,
    };
    let deleted = fleet.daemon.execute(delete).await;
    assert!(matches!(deleted, CommandValue::ResourceDeleted(_)), "{deleted:?}");
    fleet.daemon.apply::<CredentialSpec>("git", spec).await;
    assert_eq!(unusable(&fleet.preview("granted", None).await, DRYDOCK), None, "its credential is another now");
    assert!(unusable(&fleet.preview("bare", None).await, DRYDOCK).is_some(), "nothing of this start's changed");
}
