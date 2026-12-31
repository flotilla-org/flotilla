//! A convoy asked for in a project just after a repository was added to it: the project's
//! home reads the repository's default branch from its forge in the background. While that lookup
//! runs, a start and a roll wait for it; once it has failed, they are refused with its reason.

use std::{future::Future, path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_daemon_testkit::{
    daemon::{ForgeTransport, TestDaemon},
    front_door::invoke_verb,
};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, Command, CommandAction, ConvoyPreview, DaemonEvent};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{Project, ProjectRepositorySpec, Repository, RepositorySpec, VesselRequirement, WorkflowTemplate};
use tokio::{sync::watch, time::Instant};

use crate::standing_rolls::{Standing, TERMINAL};

const ADDED: &str = "https://github.com/acme/added";
/// A workflow that authors its vessel, as a create allocates none.
const AUTHORED: &str = "authored-coder";
const REFUSED: &str = "gh: Bad credentials (HTTP 401)";

/// What GitHub says of `ADDED`'s default branch; nothing yet while it is none.
type Answer = Option<Result<&'static str, &'static str>>;

/// The host's commands: `gh` is signed in and asks GitHub for `ADDED`'s default branch, and so does
/// `git`, which reads no other remote.
struct GitHub(watch::Receiver<Answer>);

impl GitHub {
    async fn answer(&self) -> Result<&'static str, String> {
        let mut answer = self.0.clone();
        let answered = answer.wait_for(Option::is_some).await.map_err(|error| error.to_string())?;
        answered.expect("answered").map_err(str::to_owned)
    }
}

#[async_trait]
impl CommandRunner for GitHub {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match (cmd, args) {
            ("gh", ["--version"]) => Ok("gh version 2.49.0".into()),
            ("gh", ["auth", "status", ..]) => Ok(String::new()),
            ("gh", ["api", "repos/acme/added", "--jq", ".default_branch"]) => self.answer().await.map(|branch| format!("{branch}\n")),
            ("git", ["ls-remote", "--symref", ADDED, "HEAD"]) => {
                self.answer().await.map(|branch| format!("ref: refs/heads/{branch}\tHEAD\n"))
            }
            ("git", _) => ProcessCommandRunner.run(cmd, args, cwd, label).await,
            _ => Err(format!("{cmd} {} is not answered here", args.join(" "))),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        Ok(match self.run(cmd, args, cwd, label).await {
            Ok(stdout) => CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) },
            Err(stderr) => CommandOutput { stdout: String::new(), stderr, exit_code: Some(1) },
        })
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

/// The host's commands where `gh` is not installed, and Git has no login that reads `ADDED`.
struct NoGh;

#[async_trait]
impl CommandRunner for NoGh {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await?.into_result(cmd)
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match (cmd, args) {
            ("gh", _) => Err(flotilla_provider_runtime::program_missing("gh")),
            ("git", ["ls-remote", "--symref", ADDED, "HEAD"]) => Err("could not read Username".into()),
            _ => ProcessCommandRunner.run_output(cmd, args, cwd, label).await,
        }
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

/// A fleet whose GitHub answers `answer`, and what changes that.
async fn fleet(answer: Answer) -> (TestDaemon, watch::Sender<Answer>) {
    let (github, answers) = watch::channel(answer);
    let forges = ForgeTransport { http: Arc::new(NoHttp), commands: Arc::new(GitHub(answers)) };
    let fleet = TestDaemon::builder().tender(true).forges(forges).start().await;
    let mut authored = CrewMix::Coder.workflow(2);
    let crew = std::mem::take(&mut authored.roles);
    authored.vessels = vec![VesselRequirement::builder().name("implement".into()).crew(crew).build()];
    fleet.apply::<WorkflowTemplate>(AUTHORED, authored).await;
    (fleet, github)
}

fn added() -> RepositorySpec {
    RepositorySpec::remote(ADDED).expect("a GitHub repository")
}

/// Adds the repository to the fleet's project, naming no default branch.
async fn add(fleet: &TestDaemon) {
    add_on(fleet, None).await;
}

/// Adds the repository to the fleet's project, on `default_branch` where it names one.
async fn add_on(fleet: &TestDaemon, default_branch: Option<&str>) {
    fleet.apply::<Repository>(&added().key().to_string(), added()).await;
    let mut project = fleet.get::<Project>("fleet").await.expect("project").spec;
    let member = ProjectRepositorySpec::builder().repo(added().key()).maybe_default_branch(default_branch.map(str::to_owned)).build();
    project.repositories.push(member);
    fleet.apply::<Project>("fleet", project).await;
}

/// `flotilla convoy start` and `flotilla convoy create` of convoy `role`.
fn asked(role: &str) -> [CommandAction; 2] {
    let create = CommandAction::ConvoyCreate {
        name: format!("{role}-created"),
        workflow_ref: AUTHORED.into(),
        inputs: Vec::new(),
        r#ref: None,
        project_ref: catalog::FLEET_PROJECT.into(),
        placement_policy: Some(DUMMY_FULFILMENT_KIND.into()),
        adopted_checkout: None,
    };
    [catalog::dispatch(role, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND), create]
}

/// Has GitHub name `ADDED`'s default branch `trunk` ten seconds into `asked`, which waits for that and
/// for nothing after it, and answers what `asked` came to.
async fn once_read(github: &watch::Sender<Answer>, asked: impl Future<Output = CommandValue>) -> CommandValue {
    tokio::pin!(asked);
    let early = tokio::time::timeout(Duration::from_secs(10), &mut asked).await;
    assert!(early.is_err(), "answered with the branch still unread: {early:?}");
    github.send_replace(Some(Ok("trunk")));
    let read = Instant::now();
    let answered = asked.await;
    assert!(read.elapsed() < Duration::from_secs(1), "went on as the branch was read, at no timer: {:?}", read.elapsed());
    answered
}

/// Asserts `answered` refuses with why the lookup failed, naming the repository as a person does.
fn assert_refused(answered: CommandValue) {
    let CommandValue::Error { message } = answered else { panic!("a refusal: {answered:?}") };
    let says = format!("the default branch of repository {ADDED} could not be read: {REFUSED}");
    assert!(message.contains(&says), "{message}");
    assert!(!message.contains(&added().key().to_string()), "names no key: {message}");
}

/// Waits until the lookup GitHub refuses has failed.
async fn lookup_failed() {
    // Virtual time passes only once nothing runs.
    tokio::time::sleep(Duration::from_secs(5)).await;
}

// Behaviour: a convoy asked for while an added repository's default branch is still being
// looked up is admitted on that branch, once it is read.
#[tokio::test(start_paused = true)]
async fn a_start_waits_for_an_added_repositorys_default_branch() {
    for action in asked("early") {
        let (fleet, github) = fleet(None).await;
        add(&fleet).await;
        let started = once_read(&github, fleet.execute(action)).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. } | CommandValue::ConvoyCreated { .. }), "{started:?}");
        let convoys = fleet.convoys();
        let [convoy] = convoys.as_slice() else { panic!("one convoy: {convoys:?}") };
        let repository = convoy.launch.repositories().iter().find(|repository| repository.repo_ref == added().key());
        assert_eq!(repository.expect("the added repository").target_ref, "trunk");
    }
}

// Behaviour: once the lookup has failed, a convoy asked for is refused at once, with the
// reason and the repository's URL, and one waiting as it fails is refused then.
#[tokio::test(start_paused = true)]
async fn a_start_is_refused_with_why_the_default_branch_could_not_be_read() {
    let (fleet, github) = fleet(None).await;
    add(&fleet).await;
    let [start, create] = asked("refused");
    let (started, ()) = tokio::join!(fleet.execute(start.clone()), async {
        tokio::time::sleep(Duration::from_secs(10)).await;
        github.send_replace(Some(Err(REFUSED)));
    });
    assert_refused(started);
    for action in [start, create] {
        let asked_at = Instant::now();
        assert_refused(fleet.execute(action).await);
        assert!(asked_at.elapsed() < Duration::from_secs(1), "refused at once: {:?}", asked_at.elapsed());
    }
    assert!(fleet.convoys().is_empty(), "nothing was admitted");
}

// Behaviour: a forge that never answers ends the lookup, so a convoy waiting for it is refused.
#[tokio::test(start_paused = true)]
async fn a_start_is_refused_once_its_forge_did_not_answer() {
    let (fleet, _github) = fleet(None).await;
    add(&fleet).await;
    let [start, _] = asked("unanswered");
    let CommandValue::Error { message } = fleet.execute(start).await else { panic!("a refusal") };
    let says = format!("the default branch of repository {ADDED} could not be read: https://github.com did not answer within 30s");
    assert!(message.contains(&says), "{message}");
}

// Behaviour: a roll with nothing to apply needs no branch, so it does not wait for one its project
// lacks.
#[tokio::test(start_paused = true)]
async fn a_roll_with_no_drift_waits_for_no_default_branch() {
    let (fleet, _github) = fleet(None).await;
    let standing = Standing::over(fleet, DUMMY_FULFILMENT_KIND.to_owned()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    standing.active_convoy().await;
    add(&standing.fleet).await;

    let asked_at = Instant::now();
    let rolled = standing.fleet.execute(standing.rolling()).await;
    assert!(asked_at.elapsed() < Duration::from_secs(1), "answered at once: {:?}", asked_at.elapsed());
    let CommandValue::ResourceReconciled { message, .. } = rolled else { panic!("a roll: {rolled:?}") };
    assert!(message.contains("already runs its declared settings"), "{message}");
}

// Behaviour: a roll onto an added repository whose default branch is still being looked up
// relaunches the role's crew once it is read, and holds up no other request meanwhile.
#[tokio::test(start_paused = true)]
async fn a_roll_waits_for_an_added_repositorys_default_branch() {
    let (fleet, github) = fleet(None).await;
    let standing = Standing::over(fleet, DUMMY_FULFILMENT_KIND.to_owned()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    standing.fleet.apply::<Repository>(&added().key().to_string(), added()).await;
    standing.declare(vec![standing.repository.key(), added().key()], TERMINAL).await;

    let rolled = once_read(&github, async {
        let (rolled, ()) = tokio::join!(standing.fleet.execute(standing.rolling()), async {
            let asked_at = Instant::now();
            standing.fleet.get::<Project>("fleet").await.expect("the project, read while the roll waits");
            assert!(asked_at.elapsed() < Duration::from_secs(1), "{:?}", asked_at.elapsed());
        });
        rolled
    })
    .await;
    let CommandValue::ResourceReconciled { message, .. } = rolled else { panic!("a roll: {rolled:?}") };
    assert!(message.contains(&format!("relaunched convoy {convoy} in place")), "{message}");
    let rolled = standing.fleet.convoy(&convoy).expect("the rolled convoy");
    let branches: Vec<_> = rolled.launch.repositories().iter().map(|repository| repository.target_ref.as_str()).collect();
    assert!(branches.contains(&"trunk"), "{branches:?}");
}

// Behaviour (#5633): a roll waits for an added repository's default branch as well where it opens
// an ended role again, the repository added before it ended, and where it starts the convoy a change
// to an ended role's entry opened.
#[tokio::test(start_paused = true)]
async fn a_roll_of_an_ended_role_waits_for_an_added_repositorys_default_branch() {
    for added_first in [true, false] {
        let (fleet, github) = fleet(None).await;
        let standing = Standing::over(fleet, DUMMY_FULFILMENT_KIND.to_owned()).await;
        standing.declare(vec![standing.repository.key()], TERMINAL).await;
        let convoy = standing.active_convoy().await;
        let add = async || {
            standing.fleet.apply::<Repository>(&added().key().to_string(), added()).await;
            standing.declare(vec![standing.repository.key(), added().key()], TERMINAL).await;
        };
        if added_first {
            add().await;
        }
        let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.clone(), reason: "rest".into() };
        let abandoned = standing.fleet.execute(abandon).await;
        assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
        standing.fleet.wait_convoy_named(&convoy, "the role's ended convoy", |ended| ended.is_over()).await;
        if !added_first {
            add().await;
        }

        let rolled = once_read(&github, standing.fleet.execute(standing.rolling())).await;
        assert!(matches!(rolled, CommandValue::ResourceReconciled { .. }), "{rolled:?}");
        let started = standing.active_convoy().await;
        assert_ne!(started, convoy);
        let started = standing.fleet.convoy(&started).expect("the role's convoy");
        assert!(started.launch.repositories().iter().any(|repository| repository.target_ref == "trunk"), "{started:?}");
    }
}

// Behaviour: a roll onto an added repository whose lookup failed is refused at once with
// the reason, and leaves the role's convoy as it was.
#[tokio::test(start_paused = true)]
async fn a_roll_is_refused_with_why_the_default_branch_could_not_be_read() {
    let (fleet, _github) = fleet(Some(Err(REFUSED))).await;
    let standing = Standing::over(fleet, DUMMY_FULFILMENT_KIND.to_owned()).await;
    standing.declare(vec![standing.repository.key()], TERMINAL).await;
    let convoy = standing.active_convoy().await;
    standing.fleet.apply::<Repository>(&added().key().to_string(), added()).await;
    standing.declare(vec![standing.repository.key(), added().key()], TERMINAL).await;
    lookup_failed().await;

    let asked_at = Instant::now();
    assert_refused(standing.fleet.execute(standing.rolling()).await);
    assert!(asked_at.elapsed() < Duration::from_secs(1), "refused at once: {:?}", asked_at.elapsed());
    let kept = standing.fleet.convoy(&convoy).expect("the role's convoy");
    assert_eq!(kept.launch.repositories().len(), 1, "still on the repository it had");
}

// Behaviour: a command waiting for a default branch can be cancelled, and admits nothing
// once the branch is read.
#[tokio::test(start_paused = true)]
async fn a_cancelled_wait_admits_nothing() {
    let (fleet, github) = fleet(None).await;
    add(&fleet).await;
    let client = flotilla_client::SocketDaemon::connect(&fleet.main_socket()).await.expect("a client");
    let client: Arc<dyn flotilla_daemon_api::daemon::DaemonHandle> = client;
    for action in asked("cancelled") {
        let mut events = client.subscribe();
        let id = client.execute(Command::builder().action(action).build()).await.expect("asked");
        tokio::time::sleep(Duration::from_secs(5)).await;
        client.cancel(id).await.expect("cancelled while it waits");
        let result = loop {
            match events.recv().await.expect("an event") {
                DaemonEvent::CommandFinished { command_id, result, .. } if command_id == id => break result,
                _ => {}
            }
        };
        assert_eq!(result, CommandValue::Cancelled);
    }
    github.send_replace(Some(Ok("trunk")));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(fleet.convoys().is_empty(), "nothing was admitted: {:?}", fleet.convoys());
}

// Behaviour: a project added from a clone of a `file://` repository takes a convoy after a restart
// without being added again: its default branch is read from that repository, as a forge's is.
#[tokio::test(start_paused = true)]
async fn a_file_url_project_is_ready_after_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (origin, clone) = (dir.path().join("origin.git"), dir.path().join("clone"));
    let remote = format!("file://{}", origin.display());
    init_git_repo_with_remote(&clone, &remote);
    let mirrored = std::process::Command::new("git").args(["clone", "--quiet", "--bare"]).args([&clone, &origin]).status();
    assert!(mirrored.expect("git clone").success());

    let (fleet, _github) = fleet(None).await;
    let add =
        CommandAction::ProjectAdd { target: clone.display().to_string(), name: Some("local".into()), display_name: None, remote: None };
    assert_eq!(fleet.execute(add).await, CommandValue::ProjectAdded { name: "local".into() });
    // No convoy before the restart: the clone its vessel makes would keep the branch known.
    let fleet = fleet.restart().await;

    let mut start = catalog::dispatch("after", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.project_ref = "local".into();
    let started = fleet.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
}

// Behaviour: on a home without `gh`, a start in a project on GitHub is refused naming it, whether or
// not the default branch is known; the preview refuses for the same reason; and the fleet's health
// names the program and the project that needs it.
#[tokio::test(start_paused = true)]
async fn a_home_without_gh_says_so() {
    for default_branch in [None, Some("trunk")] {
        let forges = ForgeTransport { http: Arc::new(NoHttp), commands: Arc::new(NoGh) };
        let fleet = TestDaemon::builder().tender(true).forges(forges).start().await;
        add_on(&fleet, default_branch).await;
        lookup_failed().await;

        let directory = tempfile::Builder::new().prefix("ng-").tempdir_in("/tmp").expect("socket directory");
        let socket = directory.path().join("flotilla.sock");
        let _serving = fleet.serve_socket(&socket);
        let params = serde_json::json!({
            "brief": "Look.",
            "workflow": CrewMix::Coder.workflow_name(),
            "placement": DUMMY_FULFILMENT_KIND,
        });
        let subject = format!("project:{}", catalog::FLEET_PROJECT);
        let (status, answer) = invoke_verb(&socket, "convoy.preview", &subject, params).await;
        assert_eq!(status, 200, "{answer}");
        let preview: ConvoyPreview = serde_json::from_value(answer["outcomes"][0]["result"].clone()).expect("a preview");

        let [start, _] = asked("without-gh");
        let CommandValue::Error { message } = fleet.execute(start).await else { panic!("a refusal") };
        assert!(message.contains("has no gh"), "{message}");
        if default_branch.is_none() {
            let says = format!("the default branch of repository {ADDED} could not be read: cannot run `gh`: ");
            assert!(message.contains(&says), "{message}");
        }
        let reasons: Vec<_> = preview.refusals.iter().map(|refusal| refusal.reason.as_str()).collect();
        assert_eq!((preview.ready, reasons), (false, vec![message.as_str()]));

        let CommandValue::FleetHealth(health) = fleet.execute(CommandAction::QueryFleetHealth {}).await else { panic!("fleet health") };
        let here = health.hosts.iter().find(|host| host.is_local).expect("this host");
        let [missing] = here.missing_programs.as_slice() else { panic!("gh alone: {:?}", here.missing_programs) };
        assert!(missing.contains("`gh`") && missing.ends_with(catalog::FLEET_PROJECT), "{missing}");
        assert!(here.degraded_conditions.contains(missing), "{here:?}");
    }
}
