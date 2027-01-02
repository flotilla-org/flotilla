#![cfg(unix)]
//! `flotilla wait` against a daemon run as `flotillad` runs, on virtual time. What the command
//! prints and exits with is read from the program itself. That runs on the real clock, so a wait
//! that lasts is driven in this process.

use std::{
    path::PathBuf,
    process::{Command, Output},
    time::Duration,
};

use flotilla_cli::frontend::wait::{wait, Waited, NO_NEWS_EXIT};
use flotilla_client::{crew_verbs::open_session, DaemonEndpoint};
use flotilla_daemon_testkit::{daemon::TestDaemon, front_door::invoke_verb};
use flotilla_dummy_fleet::{
    catalog::{CrewMix, DUMMY_FULFILMENT_KIND, FLEET_PROJECT},
    DUMMY_AGENT_ADAPTER, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{table::Row, SessionOpen};
use flotilla_resources::{ConvoyPhase, TASK_WORKFLOW};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::Instant,
};

/// The conversation the agent's harness names.
const CLAUDE: (&str, &str) = ("CLAUDE_CODE_SESSION_ID", "claude-1");

/// A machine with its daemon. A test daemon serves its main socket when it runs Tender, and serves
/// it again at the same path when it starts again.
struct Desk {
    daemon: TestDaemon,
    home: tempfile::TempDir,
}

impl Desk {
    async fn start() -> Self {
        let home = tempfile::Builder::new().prefix("fw").tempdir_in("/tmp").expect("a home");
        let run = home.path().join(".config/flotilla/run");
        std::fs::create_dir_all(&run).expect("run directory");
        let daemon = TestDaemon::builder().tender(true).start().await;
        std::os::unix::fs::symlink(daemon.main_socket(), run.join("flotilla.sock")).expect("its socket");
        Self { daemon, home }
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join(".config/flotilla/run/flotilla.sock")
    }

    fn endpoint(&self) -> DaemonEndpoint {
        DaemonEndpoint::Local(self.socket())
    }

    /// The agent's MCP server, connected until it is dropped: it keeps the session between waits.
    async fn mcp_server(&self) -> impl Drop {
        let stream = self.endpoint().open().await.expect("the daemon answers");
        open_session(stream, &agent(), &Default::default()).await.expect("the session").1
    }

    /// The agent starts a crew whose reporter runs `script`.
    async fn start_crew(&self, script: &str) {
        let brief = format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} {script}");
        let what = ["convoy", "start", "--project", FLEET_PROJECT, "--name", "asked", "--workflow", TASK_WORKFLOW, "--no-attach"];
        let how = ["--agent", DUMMY_AGENT_ADAPTER, "--fulfilment", DUMMY_FULFILMENT_KIND, "--instruction", &brief];
        let started = self.run(&[CLAUDE], &[&what[..], &how[..]].concat()).await;
        assert!(started.status.success(), "{started:?}");
    }

    /// Runs `flotilla` with `args` in an environment that names only `env`.
    async fn run(&self, env: &[(&str, &str)], args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla"));
        command.env_clear().env("HOME", self.home.path()).env("TENDER_ROOT", self.home.path().join("t")).env("PATH", "/usr/bin:/bin");
        command.envs(std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile)));
        command.current_dir(self.home.path()).envs(env.iter().copied()).args(args);
        tokio::task::spawn_blocking(move || command.output().expect("flotilla runs")).await.expect("the CLI")
    }

    /// The agent's session, once its first wait made it.
    async fn session(&self) -> String {
        text(&self.daemon.wait_row("the session", "agent_session", "", |row| text(row, "thread_id") == CLAUDE.1).await, "address")
    }

    /// Sends the agent `said`: the message's address.
    async fn send(&self, said: &str) -> String {
        let (status, sent) = invoke_verb(&self.socket(), "session.send", &self.session().await, json!({ "text": said })).await;
        assert_eq!((status, &sent["outcomes"][0]["status"]), (200, &json!("done")), "{sent}");
        sent["outcomes"][0]["result"]["message"].as_str().expect("its address").to_owned()
    }
}

fn text(row: &Row, column: &str) -> String {
    row.get(column).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The events `output` printed, having exited with `status`.
fn events(output: &Output, status: i32) -> Vec<Value> {
    assert_eq!(output.status.code(), Some(status), "{output:?}");
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"));
    answer["events"].as_array().expect("events").clone()
}

/// What `output` says on stderr, having failed.
fn refusal(output: &Output) -> String {
    assert_eq!((output.status.code(), output.stdout.as_slice()), (Some(1), &[][..]), "{output:?}");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn agent() -> SessionOpen {
    SessionOpen { harness: "claude-code".into(), conversation: CLAUDE.1.into(), on_behalf_of: None }
}

/// The one event `waited` brought.
fn news(waited: Result<Waited, String>) -> Value {
    let Ok(Waited::News(answer)) = waited else { panic!("no news: {waited:?}") };
    let [event] = answer["events"].as_array().expect("events").as_slice() else { panic!("one event: {answer}") };
    event.clone()
}

// Behaviour (#6198): a message that already waits is printed at once, and again by each later wait
// until one names it in `--received`, which settles it. With none the exit status says so.
#[tokio::test(start_paused = true)]
async fn a_waiting_message_comes_again_until_it_is_named_as_read() {
    let desk = Desk::start().await;
    let _mcp = desk.mcp_server().await;
    assert_eq!(events(&desk.run(&[CLAUDE], &["wait", "--timeout", "0"]).await, NO_NEWS_EXIT), Vec::<Value>::new());
    let sent = desk.send("The build is green.").await;
    let [first] = events(&desk.run(&[CLAUDE], &["wait", "--timeout", "30"]).await, 0).try_into().expect("the message");
    assert_eq!((&first["message"], &first["text"], &first["again"]), (&json!(sent), &json!("The build is green."), &Value::Null));
    let [second] = events(&desk.run(&[CLAUDE], &["--json", "wait", "--timeout", "30"]).await, 0).try_into().expect("the same message");
    assert_eq!((&second["message"], &second["again"]), (&json!(sent), &json!(true)));
    let read = desk.run(&[CLAUDE], &["wait", "--timeout", "0", "--received", &sent]).await;
    assert_eq!(events(&read, NO_NEWS_EXIT), Vec::<Value>::new());
    desk.daemon.wait_row("read", "message", "", |row| text(row, "address") == sent && text(row, "state") == "Settled").await;
}

// Behaviour (#6198): with nothing waiting, the command ends when a message comes.
#[tokio::test(start_paused = true)]
async fn a_message_that_comes_ends_the_wait() {
    let desk = Desk::start().await;
    let (waited, sent) = tokio::join!(desk.run(&[CLAUDE], &["wait", "--timeout", "30"]), desk.send("Which port?"));
    let [event] = events(&waited, 0).try_into().expect("the message");
    assert_eq!(event["message"], json!(sent));
}

// Behaviour (#6198): one `session.wait` is at most 180 seconds, and the command waits as long as it
// was told: to its own timeout, and with none until news comes.
#[tokio::test(start_paused = true)]
async fn a_wait_outlasts_the_longest_call() {
    let desk = Desk::start().await;
    let daemon = desk.endpoint();
    let began = Instant::now();
    let waited = wait(&daemon, &agent(), &[], Some(Duration::from_secs(400))).await;
    assert!(matches!(&waited, Ok(Waited::NoNews(answer)) if answer["events"] == json!([])), "{waited:?}");
    assert_eq!(began.elapsed().as_secs(), 400);

    let began = Instant::now();
    let (agent, later) = (agent(), async {
        tokio::time::sleep(Duration::from_secs(2 * 60 * 60)).await;
        desk.send("Landed.").await
    });
    let (waited, _) = tokio::join!(wait(&daemon, &agent, &[], None), later);
    assert_eq!((&news(waited)["text"], began.elapsed().as_secs()), (&json!("Landed."), 2 * 60 * 60));
}

// Behaviour (#6198): an agent that started a crew and waits is woken by the crew's question, and, having
// answered it, again by the crew's end.
#[tokio::test(start_paused = true)]
async fn a_crew_wakes_the_agent_that_started_it() {
    let desk = Desk::start().await;
    desk.start_crew("reporter ask=Which-file?").await;
    let question = news(wait(&desk.endpoint(), &agent(), &[], None).await);
    let asked = question["needs_answer"].as_str().unwrap_or_else(|| panic!("a question: {question}")).to_owned();
    assert!(question["text"].as_str().is_some_and(|text| text.contains("Which file?")), "{question}");
    let answered = desk.run(&[CLAUDE], &["message", "answer", &asked, "Look in main.rs."]).await;
    assert!(answered.status.success(), "{answered:?}");
    let ended = news(wait(&desk.endpoint(), &agent(), &[asked], None).await);
    assert!(ended["text"].as_str().is_some_and(|text| text.contains("landed: report follows")), "{ended}");
}

// Behaviour (#6198, #6205): the daemon stops while the command waits and is away for some minutes. The
// wait goes on once it is back, as the same session though nothing else holds it, so a message sent to
// the address it had ends the wait, and what it was told was read stays read. Away
// when the timeout ends, it is a failure: whether there is news is not known.
#[tokio::test(start_paused = true)]
async fn a_wait_goes_on_over_a_restart_of_the_daemon() {
    let desk = Desk::start().await;
    let (daemon, agent) = (desk.endpoint(), agent());
    assert!(matches!(wait(&daemon, &agent, &[], Some(Duration::ZERO)).await, Ok(Waited::NoNews(_))));
    let session = desk.session().await;
    let read = [desk.send("Before.").await];
    let restart = async {
        desk.daemon.wait_row("read", "message", "", |row| text(row, "address") == read[0] && text(row, "state") == "Settled").await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        let Desk { daemon, home } = desk;
        let stopped = daemon.stop().await;
        tokio::time::sleep(Duration::from_secs(300)).await;
        let desk = Desk { daemon: stopped.start().await, home };
        tokio::time::sleep(Duration::from_secs(20 * 60)).await;
        assert_eq!(desk.session().await, session, "the same session");
        desk.send("After.").await;
        desk
    };
    // Judged as it ends, so a wait that ends early fails at once.
    let waiting = async { assert_eq!(news(wait(&daemon, &agent, &read, None).await)["text"], json!("After.")) };
    let ((), desk) = tokio::join!(waiting, restart);

    let Desk { daemon: serving, home: _home } = desk;
    let stopped = serving.stop().await;
    let away = wait(&daemon, &agent, &[], Some(Duration::from_secs(30))).await;
    assert!(away.as_ref().is_err_and(|why| why.contains("did not answer")), "{away:?}");
    drop(stopped);
}

// Behaviour (#6198): a daemon that restarts between two of the command's connections does not know
// the session the first opened, and one that crashes leaves a call unanswered: either is waited out,
// and what was read is said again until an answer comes, and not after. What could not be received
// is told with the news, though an earlier call said it. A stand-in answers, to end each call at
// that point.
#[tokio::test(start_paused = true)]
async fn a_call_the_daemon_did_not_answer_is_made_again() {
    let home = tempfile::Builder::new().prefix("fw").tempdir_in("/tmp").expect("a home");
    let socket = home.path().join("d.sock");
    let listener = tokio::net::UnixListener::bind(&socket).expect("the stand-in's socket");
    let http = |status: &str, body: Value| {
        let body = format!("{body}\n");
        format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\n\r\n{body}", body.len())
    };
    let done =
        |result: Value| http("200 OK", json!({ "invocation": "i", "outcomes": [{ "subject": "s", "status": "done", "result": result }] }));
    let not_received = json!([{ "message": "m1", "why": "answered meanwhile" }]);
    let none = done(json!({ "events": [], "more": false, "not_received": not_received }));
    let news = done(json!({ "events": [{ "text": "News." }], "more": false }));
    // Each connection's calls, by whether they say what was read.
    let connections = [
        vec![(true, http("409 Conflict", json!({ "message": "not connected" })))],
        vec![(true, String::new())],
        vec![(true, none), (false, news)],
    ];
    let stand_in = async {
        for calls in connections {
            let (mut held, _) = listener.accept().await.expect("the session's stream");
            assert!(request(&mut held).await.starts_with("POST /v1/session "));
            let opened = http("200 OK", json!({ "session": "host:h/session:outside-1" }));
            held.write_all(opened.as_bytes()).await.expect("opened");
            for (says, answer) in calls {
                let (mut call, _) = listener.accept().await.expect("the call");
                let asked = request(&mut call).await;
                assert!(asked.starts_with("POST /verbs/session.wait ") && asked.contains("m1") == says, "{asked}");
                call.write_all(answer.as_bytes()).await.expect("answered");
            }
            // The session's stream stays open until the command gives it up.
            let _ = held.read_to_end(&mut Vec::new()).await;
        }
    };
    let (daemon, agent, read) = (DaemonEndpoint::Local(socket.clone()), agent(), ["m1".to_owned()]);
    let waiting = async {
        let waited = wait(&daemon, &agent, &read, None).await;
        let Ok(Waited::News(answer)) = waited else { panic!("no news: {waited:?}") };
        assert_eq!((&answer["events"][0]["text"], &answer["not_received"]), (&json!("News."), &not_received));
    };
    tokio::join!(waiting, stand_in);
}

// Behaviour (#6198): a daemon that takes the connection and never answers does not hold the command
// past its timeout.
#[tokio::test(start_paused = true)]
async fn a_daemon_that_never_answers_fails_the_wait_at_its_timeout() {
    let home = tempfile::Builder::new().prefix("fw").tempdir_in("/tmp").expect("a home");
    let socket = home.path().join("d.sock");
    let _wedged = tokio::net::UnixListener::bind(&socket).expect("the stand-in's socket");
    let (daemon, agent) = (DaemonEndpoint::Local(socket), agent());
    let waiting = wait(&daemon, &agent, &[], Some(Duration::from_secs(30)));
    let waited = tokio::time::timeout(Duration::from_secs(60), waiting).await.expect("the wait ends");
    assert!(waited.as_ref().is_err_and(|why| why.contains("did not answer")), "{waited:?}");
}

/// One request read whole from `stream`.
async fn request(stream: &mut tokio::net::UnixStream) -> String {
    let mut read = Vec::new();
    loop {
        stream.read_buf(&mut read).await.expect("a request");
        let text = String::from_utf8_lossy(&read).into_owned();
        let Some((head, body)) = text.split_once("\r\n\r\n") else { continue };
        let length = head.lines().find_map(|line| line.strip_prefix("Content-Length: ")).expect("its length");
        if body.len() >= length.parse().expect("a number") {
            return text;
        }
    }
}

// Behaviour (#6198): whoever has no session of its own is refused with why, and what only a
// condition uses is refused without one. Nothing is asked of the daemon, so no session is made.
#[tokio::test(start_paused = true)]
async fn a_wait_that_is_not_an_agents_is_refused() {
    let desk = Desk::start().await;
    // A person's shell and a harness that names no conversation look alike.
    let person = refusal(&desk.run(&[], &["wait"]).await);
    assert!(person.contains("no agent's conversation is named") && person.contains("flotilla message inbox"), "{person}");
    let crew = refusal(&desk.run(&[CLAUDE, ("FLOTILLA_CREW_ROLE", "coder")], &["wait"]).await);
    assert!(crew.contains("typed to it"), "{crew}");
    for (flag, value) in [("--namespace", "flotilla"), ("--fresher-than", "2026-12-31T00:00:00Z")] {
        let refused = refusal(&desk.run(&[CLAUDE], &["wait", flag, value]).await);
        assert!(refused.contains(flag) && refused.contains("`--for`"), "{refused}");
    }
    let unread = refusal(&desk.run(&[CLAUDE], &["wait", "--timeout", "0", "--received", "m1"]).await);
    assert!(unread.contains("`m1` is no message address"), "{unread}");
    // Nothing holds that session once the command ends, so it may have retired: its table then has no
    // row of it, and its log keeps that it was made.
    let log = desk.daemon.rows("agent_session.log", "").await;
    let made = log.iter().filter(|entry| text(entry, "cause") == "Create").count();
    assert_eq!(made, 1, "the last alone called as its session: {log:?}");
}

// Behaviour: `flotilla wait --for`, run by a person, prints the condition that holds, and one that
// does not hold by its timeout is an error.
#[tokio::test(start_paused = true)]
async fn a_condition_is_waited_for_as_before() {
    let desk = Desk::start().await;
    let convoy = desk.daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    desk.daemon.wait_convoy("at work", |convoy| convoy.phase == ConvoyPhase::Active).await;
    let holds = desk.run(&[], &["wait", "--for", &format!("convoy/{convoy} .status.phase == Active")]).await;
    assert_eq!(holds.status.code(), Some(0), "{holds:?}");
    assert!(String::from_utf8_lossy(&holds.stdout).starts_with("condition fired: "), "{holds:?}");
    let lost = desk.run(&[], &["wait", "--timeout", "0", "--for", &format!("convoy/{convoy} .status.phase == Abandoned")]).await;
    assert!(refusal(&lost).contains("timed out waiting for condition after 0s"), "{lost:?}");
}
