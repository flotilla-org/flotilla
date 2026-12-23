//! What a host's refused clone of a repository comes to: its convoy fails, naming why, and the host
//! is offered to no project needing that repository until a clone there succeeds or a credential of
//! the host changes. Two hosts on virtual time: `closed`, whose git holds no access to the private
//! repository, and `open`, whose git has it.
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{table::Row, CommandAction, CommandValue, ConvoyExplanation, PersonInboxItem};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{
    Convoy, ConvoyPhase, CredentialConsumer, CredentialLifecycle, CredentialSource, CredentialSpec, CredentialSpecSpec, FulfilmentKind,
    Host, Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec, ResourceObject,
};

use crate::dummy_fleet::convoy_named;

const PRIVATE: &str = "https://git.example/acme/private";
const REFUSED: &str = "fatal: could not read Username for 'https://git.example': terminal prompts disabled";
/// The project whose one repository is the private one.
const SECRET_PROJECT: &str = "secret";

/// The git process boundary: the private repository's remote is `upstream` once `access` is given,
/// and refuses as a host with no credential for it is refused until then.
struct PrivateRemote {
    process: ProcessCommandRunner,
    upstream: PathBuf,
    access: Arc<AtomicBool>,
}

impl PrivateRemote {
    /// `args` with the private remote served from `upstream`, or the refusal.
    fn git(&self, cmd: &str, args: &[&str]) -> Result<Vec<String>, String> {
        if cmd != "git" {
            return Ok(args.iter().map(|arg| (*arg).to_owned()).collect());
        }
        if !self.access.load(Ordering::SeqCst) && args.iter().any(|arg| arg.contains(PRIVATE)) && args.contains(&"clone") {
            return Err(REFUSED.to_owned());
        }
        let served = format!("url.{}.insteadOf={PRIVATE}", self.upstream.display());
        Ok(["-c".to_owned(), served].into_iter().chain(args.iter().map(|arg| (*arg).to_owned())).collect())
    }
}

#[async_trait]
impl CommandRunner for PrivateRemote {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let args = self.git(cmd, args)?;
        self.process.run(cmd, &args.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let args = self.git(cmd, args)?;
        self.process.run_output(cmd, &args.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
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

struct Hosts {
    /// The projects' home, where every convoy is admitted.
    closed: TestDaemon,
    _open: TestDaemon,
    /// Whether `closed`'s git may read the private repository.
    access: Arc<AtomicBool>,
    directory: tempfile::TempDir,
}

async fn hosts() -> Hosts {
    let directory = tempfile::tempdir().expect("tempdir");
    let upstream = directory.path().join("upstream");
    init_git_repo_with_remote(&upstream, PRIVATE);
    let access = Arc::new(AtomicBool::new(false));
    let host = async |name: &str, access: Arc<AtomicBool>| {
        let commands = Arc::new(PrivateRemote { process: ProcessCommandRunner, upstream: upstream.clone(), access });
        TestDaemon::builder()
            .settings(&format!("host_name = \"{name}\"\n"))
            .tender(true)
            .forges(ForgeTransport { http: Arc::new(NoHttp), commands })
            .start()
            .await
    };
    let closed = host("closed", Arc::clone(&access)).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let open = host("open", Arc::new(AtomicBool::new(true))).await;
    TestDaemon::trust(&open, &closed).await;
    open.at_least(&closed.written()).await;
    closed.at_least(&open.written()).await;
    let own = open.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("open's own kind").spec.host_ref;
    closed
        .wait("open's host probed for its kinds", |host: &ResourceObject<Host>| {
            let probed =
                |status: &flotilla_resources::HostStatus| status.fulfilment_facts.values().any(|facts| !facts.harnesses.is_empty());
            host.metadata.name == own && host.status.as_ref().is_some_and(probed)
        })
        .await;
    let repository = RepositorySpec::remote(PRIVATE).expect("the private repository");
    let project = ProjectSpec::builder()
        .display_name("Secret".to_string())
        .default_workflow_ref(CrewMix::Coder.workflow_name().to_string())
        .repositories(vec![ProjectRepositorySpec::builder().repo(repository.key()).default_branch("main".to_string()).build()])
        .build();
    closed.apply::<Repository>(&repository.key().to_string(), repository).await;
    closed.apply::<Project>(SECRET_PROJECT, project).await;
    Hosts { closed, _open: open, access, directory }
}

impl Hosts {
    /// Asks for convoy `name` of `project`, on `kind` or wherever admission places it.
    async fn request(&self, name: &str, project: &str, kind: Option<&str>) -> CommandValue {
        let mut start = catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.project_ref = project.into();
        intent.placement_policy = kind.map(str::to_owned);
        self.closed.execute(start).await
    }

    async fn start(&self, name: &str, project: &str, kind: Option<&str>) -> String {
        let started = self.request(name, project, kind).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
        convoy_named(&self.closed, name).await
    }

    /// Starts the private project's convoy `name` on `closed`, and waits until it has failed.
    async fn refused(&self, name: &str) -> ResourceObject<Convoy> {
        let convoy = self.start(name, SECRET_PROJECT, Some(DUMMY_FULFILMENT_KIND)).await;
        self.ended(&convoy).await
    }

    /// Convoy `name` once it has ended Failed. It is read by name: nothing holds an ended launch
    /// that made nothing, so it may leave the listings before they show its end.
    async fn ended(&self, name: &str) -> ResourceObject<Convoy> {
        for _ in 0..600 {
            let convoy = self.closed.get::<Convoy>(name).await.expect("the convoy by name");
            let status = convoy.status.as_ref().expect("its status");
            if status.phase == ConvoyPhase::Failed && status.finished_at.is_some() {
                return convoy;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("{name} did not end Failed: {:#?}", self.explain(name).await);
    }

    async fn explain(&self, name: &str) -> ConvoyExplanation {
        let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: name.into() };
        let CommandValue::ConvoyExplanation(explained) = self.closed.execute(explain).await else { panic!("an explanation of {name}") };
        *explained
    }

    async fn inbox(&self) -> Vec<PersonInboxItem> {
        let listing = self.closed.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await;
        let CommandValue::PersonInbox(listing) = listing else { panic!("a person inbox: {listing:?}") };
        listing.items
    }
}

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

// Behaviour: a convoy whose repository's clone is refused fails before any crew runs, naming the
// repository, the host and git's error; its host's slot is free again; and a person is told once,
// until they acknowledge it.
#[tokio::test(start_paused = true)]
async fn a_refused_clone_fails_its_convoy_frees_its_slot_and_tells_a_person() {
    let hosts = hosts().await;
    let failed = hosts.refused("refused").await;
    let name = failed.metadata.name;
    let reason = failed.status.and_then(|status| status.message).unwrap_or_default();
    for part in [PRIVATE, "closed", REFUSED] {
        assert!(reason.contains(part), "the convoy names {part}: {reason}");
    }
    assert_eq!(hosts.closed.counts().sessions_launched, 0, "no crew ran");
    let live = |row: &Row| matches!(text(row, "state"), "Requested" | "Realised" | "Releasing");
    let vessels = hosts.closed.rows("vessel", "").await;
    assert!(!vessels.iter().any(|row| text(row, "convoy") == name && live(row)), "its slot is free: {vessels:#?}");

    tokio::time::sleep(Duration::from_secs(2 * 60)).await;
    let told = hosts.inbox().await;
    let [item] = told.as_slice() else { panic!("one message waits: {told:#?}") };
    assert!(item.body.contains(REFUSED) && item.body.contains(PRIVATE), "{item:?}");
    let acknowledge = CommandAction::PersonAcknowledge { namespace: Some(NAMESPACE.into()), message: item.message.clone() };
    assert_eq!(hosts.closed.execute(acknowledge).await, CommandValue::Ok);
    tokio::time::sleep(Duration::from_secs(2 * 60)).await;
    assert!(hosts.inbox().await.is_empty(), "an acknowledged failure is not told again");
}

// Behaviour: once a host's clone of a repository was refused, the next convoy needing it is placed
// on another host, its explanation says why the first was refused, and a convoy pinned there is
// refused with that reason; a project not needing the repository is still placed there.
#[tokio::test(start_paused = true)]
async fn a_host_refused_a_repository_is_offered_only_to_projects_not_needing_it() {
    let hosts = hosts().await;
    hosts.refused("refused").await;

    let next = hosts.start("next", SECRET_PROJECT, None).await;
    let explained = hosts.explain(&next).await;
    let placement = explained.placement.expect("a placement");
    assert_eq!(placement.target_host.display_name, "open");
    let refusal = placement.refused_candidates.iter().find(|refusal| refusal.kind == DUMMY_FULFILMENT_KIND);
    let reason = &refusal.unwrap_or_else(|| panic!("closed is refused: {placement:?}")).reason;
    for part in [PRIVATE, "closed", REFUSED] {
        assert!(reason.contains(part), "the refusal names {part}: {reason}");
    }

    let pinned = hosts.request("pinned", SECRET_PROJECT, Some(DUMMY_FULFILMENT_KIND)).await;
    let CommandValue::Error { message } = &pinned else { panic!("a convoy pinned to a refused host is refused: {pinned:?}") };
    assert!(message.contains(REFUSED), "{message}");

    let other = hosts.start("other", catalog::FLEET_PROJECT, Some(DUMMY_FULFILMENT_KIND)).await;
    hosts
        .closed
        .wait("Landed", |convoy: &ResourceObject<Convoy>| {
            convoy.metadata.name == other && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landed)
        })
        .await;
}

/// What gives a host access to the repository again.
#[derive(Debug, Clone, Copy)]
enum Mended {
    /// The host gains a declared credential.
    Credential,
    /// An operator has its git log in, and its clone tried again.
    TriedAgain,
}

// Behaviour: a refused host is offered again for the repository once a clone there succeeds, tried
// again because a credential of the host changed or an operator asked, and not before, its daemon's
// restart included.
#[tokio::test(start_paused = true)]
async fn a_refused_host_is_offered_again_once_its_access_works() {
    for mended in [Mended::Credential, Mended::TriedAgain] {
        let mut hosts = hosts().await;
        hosts.refused("refused").await;
        hosts.closed = hosts.closed.restart().await;
        hosts.access.store(true, Ordering::SeqCst);
        // Many of the host's heartbeats, each reading its credentials.
        tokio::time::sleep(Duration::from_secs(2 * 60)).await;
        let early = hosts.request("early", SECRET_PROJECT, Some(DUMMY_FULFILMENT_KIND)).await;
        assert!(matches!(early, CommandValue::Error { .. }), "{mended:?}: nothing tried the clone again: {early:?}");

        let clone = |state: &'static str| move |row: &Row| text(row, "state") == state;
        let clones = hosts.closed.rows("clone", "").await;
        let gave_up = clones.iter().find(|row| clone("GaveUp")(row)).unwrap_or_else(|| panic!("a clone gave up: {clones:#?}"));
        match mended {
            Mended::Credential => {
                let token = hosts.directory.path().join("token");
                std::fs::write(&token, "not a secret").expect("token file");
                let credential = CredentialSpecSpec::builder()
                    .consumer(CredentialConsumer::Gh)
                    .source(CredentialSource::File { path: token.to_string_lossy().into_owned().into() })
                    .lifecycle(CredentialLifecycle::Static)
                    .build();
                hosts.closed.apply::<CredentialSpec>("git-example", credential).await;
            }
            Mended::TriedAgain => {
                let name = text(gave_up, "resource.name").to_owned();
                let again = CommandAction::ResourceReconcileNow { namespace: NAMESPACE.into(), kind: "clone".into(), name };
                let asked = hosts.closed.execute(again).await;
                assert!(!matches!(asked, CommandValue::Error { .. }), "{asked:?}");
            }
        }
        hosts.closed.wait_row("a clone made", "clone", "", clone("Realised")).await;
        let offered = hosts.start("offered", SECRET_PROJECT, Some(DUMMY_FULFILMENT_KIND)).await;
        let placed = hosts.explain(&offered).await.placement.expect("a placement");
        assert_eq!((placed.kind.as_str(), placed.target_host.display_name.as_str()), (DUMMY_FULFILMENT_KIND, "closed"), "{mended:?}");
    }
}
