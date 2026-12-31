//! Work about a record runs at its owner: the owner is found from the replicated records, and
//! another host's front door is reached through Tender. Each home's records are followed through
//! that same door.

use flotilla_resources::convoy_reads::ConvoyRead;
use std::time::Duration;

use flotilla_core::owner_calls::Called;
use std::{collections::BTreeSet, sync::Arc};

use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{
    call::{CallEvent, CommandCall},
    commands::CommandValue,
    result_set::front_door,
    verbs::{Invocation, Status},
    versions::{self, Interface},
    Command, CommandAction, CommandCaller, PrincipalRef, RepoSelector,
};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient};
use flotilla_resources::{ConvoyPhase, Forge, ForgeKind, ForgeSpec, Host, Repository, RepositorySpec, ResourceObject, WorkflowTemplate};
use tender_types::{api::PublicationEntry, Availability};

use crate::{lines, logged};

/// Two hosts, `there` started first: each seeds the Fleet project, and `there`'s copy, the earliest,
/// makes it the project's home, where the project's convoys are admitted.
async fn here_and_there() -> (TestDaemon, TestDaemon) {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    (here, there)
}

/// Two hosts whose daemons follow each other's records, each with its own Tender instance: the
/// second's convoy, and its name. Trusted, each follows the other through the other's front door;
/// untrusted, neither holds a Binding of the other's door, and a peering carries the records.
async fn convoy_homed_at_the_other(trusted: bool) -> (TestDaemon, TestDaemon, Option<flotilla_daemon_testkit::daemon::Linked>, String) {
    let (here, there) = here_and_there().await;
    let peering = if trusted {
        TestDaemon::trust(&here, &there).await;
        None
    } else {
        Some(TestDaemon::link(&here, &there).await)
    };
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait_convoy_named(&convoy, "the other host's convoy replicated", |_: &ConvoyRead| true).await;
    (here, there, peering, convoy)
}

fn reconcile_now(convoy: &str) -> CommandAction {
    CommandAction::ResourceReconcileNow { namespace: NAMESPACE.into(), kind: "Convoy".into(), name: convoy.to_owned() }
}

// A command about a record, typed at another host, runs at the record's home through that home's
// front door, and answers as it does there.
#[tokio::test(start_paused = true)]
async fn a_command_about_a_record_runs_at_its_home_wherever_it_is_typed() {
    let (here, _there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let ran = here.execute(reconcile_now(&convoy)).await;
    assert!(matches!(&ran, CommandValue::ResourceReconciled { name, .. } if *name == convoy), "{ran:?}");
}

// A record's home that this host's Tender cannot reach refuses a command about it at once, naming
// the home and why it is unreachable; nothing is sent.
#[tokio::test(start_paused = true)]
async fn a_command_whose_home_is_unreachable_is_refused_naming_it() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(false).await;
    let refused = here.execute(reconcile_now(&convoy)).await;
    assert_eq!(
        refused,
        CommandValue::Unreached {
            record: format!("Convoy {convoy}"),
            host: "there".into(),
            reason: format!("there's front door for home {}: this host holds no Binding of it", there.home()),
        }
    );
}

// A home that stops while this host still holds a Binding of its front door is refused as
// unreachable, by its host's name and its home's: the call never reached it, so nothing was sent.
#[tokio::test(start_paused = true)]
async fn a_command_whose_home_stopped_is_refused_naming_its_host() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let home = here.wait("the other host recorded", |host: &ResourceObject<Host>| host.spec.display_name == "there").await.metadata.name;
    let node = there.home();
    let _stopped = there.stop().await;
    let refused = here.execute(reconcile_now(&convoy)).await;
    let CommandValue::Unreached { record, host, reason } = &refused else { panic!("refused as unreachable: {refused:?}") };
    assert_eq!((record.as_str(), host.as_str()), (format!("Convoy {convoy}").as_str(), "there"));
    assert!(reason.starts_with(&format!("there's front door for home {node}: ")) && !reason.contains(&home), "{reason}");
}

// A home is followed through its front door while Tender holds a Binding of it: from the moment it
// is published, no longer once it is withdrawn, and again once it is published anew.
#[tokio::test(start_paused = true)]
async fn a_home_is_followed_through_its_front_door_while_it_is_published() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (here, there) = here_and_there().await;
    TestDaemon::trust(&here, &there).await;
    let home = there.home();
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait_convoy_named(&convoy, "the other host's convoy followed", |_: &ConvoyRead| true).await;

    let stopped = there.stop().await;
    let unfollowed = format!("stopped following a home: its front door is gone home={home}");
    logged(&logs, &[&unfollowed]).await;

    let there = stopped.start().await;
    let after = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait_convoy_named(&after, "the restarted host's convoy followed", |_: &ConvoyRead| true).await;
    let followed = format!("following a home through its front door home={home}");
    assert!(logs.lines().iter().filter(|line| line.contains(&followed)).count() >= 2, "{}", logs.text());
}

// A home that stops answering while its front door stays published is asked again at a paced
// backoff, never in a burst, and followed again soon after it answers, with what it wrote meanwhile.
#[tokio::test(start_paused = true)]
async fn a_home_that_stops_answering_behind_its_published_door_is_followed_once_it_answers() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (here, there) = here_and_there().await;
    TestDaemon::trust(&here, &there).await;
    let home = there.home();
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait_convoy_named(&convoy, "the other host's convoy followed", |_: &ConvoyRead| true).await;

    there.stop_answering();
    let retried = format!("change stream round failed; asking its front door again home={home}");
    logged(&logs, &[&retried]).await;
    let stopped = tokio::time::Instant::now();
    // A template, unlike a convoy, is still there however long the outage lasts.
    there.apply::<WorkflowTemplate>("written-while-unanswered", CrewMix::Coder.workflow(0)).await;
    tokio::time::sleep_until(stopped + Duration::from_secs(100)).await;
    let rounds = logs.lines().iter().filter(|line| line.contains(&retried)).count();
    // A second's backoff, doubling to half a minute: about eight refused rounds in 100 s.
    assert!((5..=9).contains(&rounds), "{rounds} failed rounds in 100 s: {}", logs.text());

    there.answer_again();
    let resumed = tokio::time::Instant::now();
    here.wait("the template written meanwhile followed", |record: &ResourceObject<WorkflowTemplate>| {
        record.metadata.name == "written-while-unanswered"
    })
    .await;
    assert!(resumed.elapsed() <= Duration::from_secs(60), "followed again {:?} after the home answered", resumed.elapsed());
    logged(&logs, &[&format!("change stream resumed home={home}")]).await;
    let unfollowed = format!("stopped following a home: its front door is gone home={home}");
    assert!(!logs.text().contains(&unfollowed), "the door stayed published: {}", logs.text());
}

// A call runs its command at the home and streams its progress there before its outcome.
#[tokio::test(start_paused = true)]
async fn a_call_streams_the_commands_progress_before_its_outcome() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let call = CommandCall { command: Command::builder().action(reconcile_now(&convoy)).build(), on_behalf_of: None };
    let (called, progress) = here.call_home(&there.home(), call).await;
    let Called::Answered(answer, _) = &called else { panic!("answered by the home: {called:?}") };
    assert!(matches!(&**answer, CommandValue::ResourceReconciled { name, .. } if *name == convoy), "{answer:?}");
    assert!(matches!(progress.first(), Some(CallEvent::Started { .. })), "{progress:?}");
}

// A host's call names the person it acts for, and the home runs the command as theirs.
#[tokio::test(start_paused = true)]
async fn a_hosts_call_runs_as_the_person_it_acts_for() {
    let (here, there, _peering, _convoy) = convoy_homed_at_the_other(true).await;
    let alice = PrincipalRef { namespace: NAMESPACE.into(), name: "alice".into() };
    let call = CommandCall {
        command: Command::builder().action(catalog::dispatch("for-alice", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).build(),
        on_behalf_of: Some(CommandCaller { principal_ref: alice.clone(), process: None, crew: None, host: None, via: None, session: None }),
    };
    let (called, _) = here.call_home(&there.home(), call).await;
    assert!(matches!(&called, Called::Answered(answer, _) if matches!(**answer, CommandValue::ConvoyStarted { .. })), "{called:?}");
    let started = there.wait_convoy("alice's convoy", |convoy: &ConvoyRead| convoy.role() == "for-alice").await;
    assert_eq!(started.launch.dispatching_principal(), Some(&alice));
}

/// The home's `gh`: opening a change request in the browser starts and never finishes, until the
/// work asking for it is dropped.
#[derive(Default)]
struct BrowserThatNeverOpens {
    opening: tokio::sync::Notify,
    abandoned: tokio::sync::Notify,
}

/// Notifies `abandoned` when the opening it stands for is dropped.
struct Opening<'a>(&'a tokio::sync::Notify);

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl CommandRunner for BrowserThatNeverOpens {
    async fn run(&self, cmd: &str, args: &[&str], _cwd: &std::path::Path, _label: &ChannelLabel) -> Result<String, String> {
        match (cmd, args) {
            ("gh", ["pr", "view", .., "--web"]) => {
                let _opening = Opening(&self.abandoned);
                self.opening.notify_one();
                std::future::pending().await
            }
            ("git", ["--version"]) => Ok("git version 2.43.0".into()),
            ("gh", ["--version"]) => Ok("gh version 2.49.0".into()),
            _ => Err(format!("{cmd} {args:?} is not available")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &std::path::Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.run(cmd, args, cwd, label).await.map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

/// Answers no HTTP: the home's GitHub is reached through `gh`.
struct NoHttp;

#[async_trait::async_trait]
impl HttpClient for NoHttp {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        Err(format!("{} {} is not available", request.method(), request.url()))
    }
}

// Closing a call cancels its command at the home: the work it started there is dropped.
#[tokio::test(start_paused = true)]
async fn closing_a_call_cancels_its_command_at_the_home() {
    let browser = Arc::new(BrowserThatNeverOpens::default());
    let forges = ForgeTransport { http: Arc::new(NoHttp), commands: Arc::clone(&browser) as Arc<dyn CommandRunner> };
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).forges(forges).start()
    );
    TestDaemon::trust(&here, &there).await;
    let spec = github_repository(&there).await;

    let command = Command::builder()
        .action(CommandAction::OpenChangeRequest { id: "7".into() })
        .context_repo(RepoSelector::Repository(spec.key()))
        .build();
    let home = there.home();
    let call = here.call_home(&home, CommandCall { command, on_behalf_of: None });
    tokio::select! {
        called = call => panic!("the browser never opens, yet the call ended: {called:?}"),
        () = browser.opening.notified() => {}
    }
    tokio::time::timeout(Duration::from_secs(60), browser.abandoned.notified())
        .await
        .expect("the home dropped the command's work once its call closed");
}

/// The home's `gh`, recording each change request it opens in the browser.
#[derive(Default)]
struct Browser {
    opened: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl CommandRunner for Browser {
    async fn run(&self, cmd: &str, args: &[&str], _cwd: &std::path::Path, _label: &ChannelLabel) -> Result<String, String> {
        match (cmd, args) {
            ("gh", ["pr", "view", id, .., "--web"]) => {
                self.opened.lock().expect("opened").push((*id).to_owned());
                Ok(String::new())
            }
            ("git", ["--version"]) => Ok("git version 2.43.0".into()),
            ("gh", ["--version"]) => Ok("gh version 2.49.0".into()),
            _ => Err(format!("{cmd} {args:?} is not available")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &std::path::Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.run(cmd, args, cwd, label).await.map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

/// A GitHub repository declared at `daemon`, whose forge it reaches through `gh`.
async fn github_repository(daemon: &TestDaemon) -> RepositorySpec {
    let github = ForgeSpec::builder()
        .forge_id("github".into())
        .kind(ForgeKind::Github)
        .hosts(BTreeSet::from(["github.com".into()]))
        .https_url("https://github.com".into())
        .git_ssh_host("github.com".into())
        .build();
    daemon.apply::<Forge>("github", github.clone()).await;
    let spec = RepositorySpec::remote("https://github.com/acme/app").expect("remote").on_forge(&github).expect("Forge identity");
    daemon.apply::<Repository>(&spec.key().to_string(), spec.clone()).await;
    spec
}

// `host NAME ...` runs any command at that host's home, through its front door.
#[tokio::test(start_paused = true)]
async fn a_command_for_another_host_runs_there() {
    let browser = Arc::new(Browser::default());
    let forges = ForgeTransport { http: Arc::new(NoHttp), commands: Arc::clone(&browser) as Arc<dyn CommandRunner> };
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).forges(forges).start()
    );
    TestDaemon::trust(&here, &there).await;
    let repository = github_repository(&there).await.key();
    here.wait("the other host's repository followed", |record: &ResourceObject<Repository>| record.metadata.name == repository.to_string())
        .await;
    let opened = here.execute_at(&there.home(), Some(&repository), CommandAction::OpenChangeRequest { id: "7".into() }).await;
    assert_eq!(opened, CommandValue::Ok);
    assert_eq!(*browser.opened.lock().expect("opened"), vec!["7".to_owned()]);
}

/// `call` posted to the front door served at `socket`, stating the host interface `versions`:
/// the response's status and body.
async fn post_call(socket: &std::path::Path, versions: &str, call: &impl serde::Serialize) -> (hyper::StatusCode, Vec<u8>) {
    use http_body_util::BodyExt;
    let stream = tokio::net::UnixStream::connect(socket).await.expect("connect to the main socket");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::post("/v1/commands")
        .header(hyper::header::HOST, "flotilla.local")
        .header(hyper::header::ACCEPT, "application/jsonl")
        .header(hyper::header::CONTENT_TYPE, "application/json")
        .header(versions::HEADER, versions)
        .body(http_body_util::Full::new(bytes::Bytes::from(serde_json::to_vec(call).expect("encode the call"))))
        .expect("request");
    let response = sender.send_request(request).await.expect("response");
    let status = response.status();
    (status, response.into_body().collect().await.expect("body").to_bytes().to_vec())
}

// Only another host's flotillad may name whom a call acts for: this machine's user is refused.
#[tokio::test(start_paused = true)]
async fn a_call_acting_for_someone_is_refused_from_anyone_but_a_host() {
    let daemon = TestDaemon::builder().start().await;
    let sockets = tempfile::Builder::new().prefix("oc-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = daemon.serve_socket(&socket);
    let alice = PrincipalRef { namespace: NAMESPACE.into(), name: "alice".into() };
    let call = CommandCall {
        command: Command::builder().action(CommandAction::QueryHostList {}).build(),
        on_behalf_of: Some(CommandCaller { principal_ref: alice, process: None, crew: None, host: None, via: None, session: None }),
    };
    let (status, body) = post_call(&socket, &Interface::Hosts.range().to_string(), &call).await;
    assert_eq!(status, hyper::StatusCode::FORBIDDEN, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("only another host's flotillad names whom a call acts for"));
}

// A call from a build sharing no version of the host interface with the home is refused, naming
// both ranges.
#[tokio::test(start_paused = true)]
async fn a_call_sharing_no_host_interface_version_is_refused_naming_both() {
    let daemon = TestDaemon::builder().start().await;
    let sockets = tempfile::Builder::new().prefix("oc-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = daemon.serve_socket(&socket);
    let call = CommandCall { command: Command::builder().action(CommandAction::QueryHostList {}).build(), on_behalf_of: None };
    let (status, body) = post_call(&socket, "1-1", &call).await;
    let refusal = String::from_utf8_lossy(&body);
    assert_eq!(status, hyper::StatusCode::CONFLICT, "{refusal}");
    assert!(refusal.contains("1-1") && refusal.contains(&Interface::Hosts.range().to_string()), "{refusal}");
}

// A call whose command the home's build does not have is refused with a code that says so (#5633).
#[tokio::test(start_paused = true)]
async fn a_command_the_home_cannot_read_is_refused_by_its_code() {
    let daemon = TestDaemon::builder().start().await;
    let sockets = tempfile::Builder::new().prefix("oc-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = daemon.serve_socket(&socket);
    let known = CommandCall { command: Command::builder().action(CommandAction::QueryHostList {}).build(), on_behalf_of: None };
    let mut later = serde_json::to_value(&known).expect("the call");
    let read = later["command"]["action"].as_str() == Some("query_host_list");
    assert!(read, "a command names its action: {later}");
    later["command"]["action"] = "a_later_builds_command".into();
    let (status, body) = post_call(&socket, &Interface::Hosts.range().to_string(), &later).await;
    let refusal: serde_json::Value = serde_json::from_slice(&body).expect("a refusal");
    assert_eq!((status, &refusal["code"]), (hyper::StatusCode::BAD_REQUEST, &serde_json::json!("unreadable_command")), "{refusal}");
}

// A home on a build this host cannot call is said in the log once, however often it is called, until
// it links again (#5633).
#[tokio::test(start_paused = true)]
async fn a_home_that_takes_no_call_is_logged_once() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let host = here.list::<Host>().await.into_iter().find(|host| host.spec.display_name == "here").expect("here's host");
    let mut status = serde_json::to_value(host.status.expect("its status")).expect("a status");
    status["interface_versions"] = "hosts=1-1".into();
    let (namespace, name) = (NAMESPACE.into(), host.metadata.name.clone());
    let patched = here.execute(CommandAction::ResourceStatusPatch { namespace, kind: "Host".into(), name, status }).await;
    assert!(!matches!(patched, CommandValue::Error { .. }), "{patched:?}");
    let states_it = |read: &flotilla_resources::ResourceObject<Host>| {
        read.metadata.name == host.metadata.name
            && read.status.as_ref().and_then(|status| status.interface_versions.as_deref()) == Some("hosts=1-1")
    };
    there.wait("the older build stated", states_it).await;
    for _ in 0..3 {
        let call = CommandCall { command: Command::builder().action(reconcile_now(&convoy)).build(), on_behalf_of: None };
        let (called, _) = there.call_home(&here.home(), call).await;
        assert!(matches!(called, Called::Incompatible(_)), "{called:?}");
    }
    assert_eq!(lines(&logs, &["a home does not take this host's calls"]), 1, "{}", logs.text());
}

// A home asked to run a command whose record is homed elsewhere refuses, naming the real home: a
// call is not forwarded.
#[tokio::test(start_paused = true)]
async fn a_call_about_a_record_homed_elsewhere_is_refused_naming_its_home() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let call = CommandCall { command: Command::builder().action(reconcile_now(&convoy)).build(), on_behalf_of: None };
    let (called, _) = there.call_home(&here.home(), call).await;
    let Called::Refused(message) = &called else { panic!("refused by the home asked: {called:?}") };
    assert!(message.contains("runs at its home on there") && message.contains(&there.home()), "{message}");
}

/// The address `convoy` is invoked on, as `daemon` holds it.
async fn subject(daemon: &TestDaemon, convoy: &str) -> String {
    let record = daemon.convoy(convoy).expect("the convoy");
    format!("project:{}/convoy:{}", record.launch.project, record.role())
}

// A verb invoked by an operator on one host, about a convoy homed on another, runs at the
// convoy's home, called by that host, and answers with the home's outcome.
#[tokio::test(start_paused = true)]
async fn a_verb_about_a_record_runs_at_its_home_wherever_it_is_invoked() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let subject = subject(&here, &convoy).await;
    let sockets = tempfile::Builder::new().prefix("vh-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = here.serve_socket(&socket);

    let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(
        &socket,
        "convoy.abandon",
        &subject,
        serde_json::json!({ "reason": "done with it" }),
    )
    .await;
    assert_eq!((status, &answer["outcomes"]), (200, &serde_json::json!([{ "subject": subject, "status": "done" }])), "{answer}");
    there.wait_convoy_named(&convoy, "abandoned at its home", |record: &ConvoyRead| record.phase == ConvoyPhase::Abandoned).await;
    // The home ran it as the calling host's.
    logged(&logs, &[r#"verb.caller="host:here""#, r#"verb.name="convoy.abandon""#, r#"verb invoked outcomes=[{"subject""#]).await;
}

// A host called to run a verb about a subject it does not hold, which it sees homed at another
// host, refuses it naming that home: a call is not passed on.
#[tokio::test(start_paused = true)]
async fn a_verb_called_where_its_subject_is_not_homed_is_refused_naming_its_home() {
    let (here, there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let subject = subject(&here, &convoy).await;
    let invocation = Invocation {
        invocation: "abandon-once".into(),
        subjects: vec![subject.clone()],
        params: serde_json::json!({ "reason": "done with it" }).as_object().cloned().expect("params"),
    };
    let action = CommandAction::InvokeVerb { namespace: NAMESPACE.into(), verb: "convoy.abandon".into(), invocation };
    let call = CommandCall { command: Command::builder().action(action).build(), on_behalf_of: None };
    let (called, _) = there.call_home(&here.home(), call).await;
    let Called::Answered(answer, _) = &called else { panic!("answered by the host called: {called:?}") };
    let CommandValue::VerbInvoked { invoked } = &**answer else { panic!("the verb's outcomes: {answer:?}") };
    let [outcome] = invoked.outcomes.as_slice() else { panic!("one outcome: {invoked:?}") };
    assert_eq!((outcome.subject.as_str(), outcome.status), (subject.as_str(), Status::Refused));
    let reason = outcome.reason.as_deref().unwrap_or_default();
    assert!(reason.contains("at its home on there") && reason.contains(&there.home()), "{reason}");
}

/// Whether `listed` has `home`'s front door available.
fn door_available(listed: &[PublicationEntry], home: &str) -> bool {
    listed.iter().any(|entry| {
        front_door(&entry.publication.id.name).is_some_and(|(_, door)| door == home)
            && entry.publication.availability == Availability::Available
    })
}

/// Waits, in virtual time, until the Tender `daemon` publishes through has each of `homes`' front
/// doors available.
async fn doors_available(daemon: &TestDaemon, homes: &[String]) {
    for _ in 0..600 {
        let listed = daemon.publications().await;
        if homes.iter().all(|home| door_available(&listed, home)) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("the front doors of {homes:?} are not all available: {:?}", daemon.publications().await);
}

/// Two daemons of one account, sharing its Tender, each with its front door available.
async fn two_daemons_on_one_tender() -> (TestDaemon, TestDaemon) {
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender_of(&first).start().await;
    doors_available(&first, &[first.home(), second.home()]).await;
    (first, second)
}

// Two daemons on one account's Tender each publish their own home's front door. Either one's
// restart leaves the other's door available, and brings its own back.
#[tokio::test(start_paused = true)]
async fn two_daemons_on_one_tender_keep_both_doors_across_either_ones_restart() {
    let (first, second) = two_daemons_on_one_tender().await;
    let homes = [first.home(), second.home()];
    let second = second.restart().await;
    doors_available(&first, &homes).await;
    let _first = first.restart().await;
    doors_available(&second, &homes).await;
}

// A daemon that stops cleanly withdraws its own front door, and only its own.
#[tokio::test(start_paused = true)]
async fn a_cleanly_stopped_daemons_door_is_withdrawn() {
    let (first, second) = two_daemons_on_one_tender().await;
    let stopped = second.home();
    let _stopped = second.stop().await;
    let listed = first.publications().await;
    assert!(!door_available(&listed, &stopped), "{listed:?}");
    assert!(door_available(&listed, &first.home()), "{listed:?}");
}
