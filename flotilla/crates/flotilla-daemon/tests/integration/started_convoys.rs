//! A started convoy's result or question reaches the seat that started it as its next turn, and
//! `convoy.wait` answers an outside caller with the same (#4969). Every test drives a real daemon
//! as an operator through the verb route, on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::{daemon::TestDaemon, front_door::invoke_verb};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    SCRIPT_LINE_PREFIX,
};
use flotilla_resources::{Convoy, ConvoyPhase, ResourceObject};
use serde_json::{json, Value};

/// A daemon whose main socket an operator's verbs are sent through, and that socket.
struct Fleet {
    fleet: TestDaemon,
    socket: std::path::PathBuf,
    _serving: flotilla_daemon_testkit::daemon::MainSocket,
    _directory: tempfile::TempDir,
}

async fn fleet() -> Fleet {
    let fleet = TestDaemon::builder().start().await;
    let directory = tempfile::Builder::new().prefix("fv-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let serving = fleet.serve_socket(&socket);
    Fleet { fleet, socket, _serving: serving, _directory: directory }
}

impl Fleet {
    /// Starts task `name` in the fleet's project whose worker runs `script`, as an operator, and
    /// answers with the convoy's address.
    async fn start(&self, name: &str, script: &str) -> String {
        let project = format!("project:{}", catalog::FLEET_PROJECT);
        let params = json!({
            "brief": format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} {script}"),
            "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
            "placement": DUMMY_FULFILMENT_KIND,
            "name": name,
        });
        let (status, answer) = invoke_verb(&self.socket, "convoy.start", &project, params).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "convoy.start: {answer}");
        answer["outcomes"][0]["result"]["convoy"].as_str().expect("the convoy's address").to_owned()
    }

    /// `convoy.wait` on `convoy` for at most `timeout` seconds, as an operator: its one convoy's
    /// answer.
    async fn wait(&self, convoy: &str, timeout: u64) -> Value {
        let (status, answer) = invoke_verb(&self.socket, "convoy.wait", convoy, json!({ "timeout": timeout.to_string() })).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "convoy.wait: {answer}");
        let [one] = answer["outcomes"][0]["result"]["convoys"].as_array().cloned().unwrap_or_default().try_into().expect("one convoy");
        one
    }

    /// The convoy record of task `name`.
    async fn convoy(&self, name: &str) -> ResourceObject<Convoy> {
        let convoys = self.fleet.list::<Convoy>().await;
        convoys.into_iter().find(|convoy| convoy.spec.role == name).unwrap_or_else(|| panic!("no convoy {name}"))
    }

    /// The bodies of the messages whose body begins with `headline`.
    async fn told(&self, headline: &str) -> Vec<String> {
        let rows = self.fleet.rows("message", "").await;
        // A message's body is its text, as `{"tx": …}`.
        let body =
            |row: &flotilla_protocol::table::Row| row.get("body").and_then(|body| body["tx"].as_str()).unwrap_or_default().to_owned();
        rows.iter().map(body).filter(|body| body.starts_with(headline)).collect()
    }
}

fn landed(name: &str) -> impl Fn(&ResourceObject<Convoy>) -> bool + '_ {
    move |convoy| convoy.metadata.name == name && convoy.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landed)
}

// Behaviour (#4969): a crew starts a child task and ends its turn. The child asks a question by
// stalling: the question reaches the starting seat as its next turn, and the seat's answer, sent
// with `convoy.resume`, reaches the child as its next turn. The child reports what it was told and
// lands, and its report reaches the starting seat as one turn, once. The starter reports the turns
// it was told, which `convoy.wait` reads back inline.
#[tokio::test(start_paused = true)]
async fn a_starting_seat_is_told_its_childs_question_and_then_its_report() {
    let fleet = fleet().await;
    let parent = fleet.start("parent", "delegator ask=Which-file-decides-X?").await;
    let parent_record = fleet.convoy("parent").await.metadata.name;
    fleet.fleet.wait("the starter Landed", landed(&parent_record)).await;

    let asked = fleet.told("Child ").await.into_iter().filter(|body| body.contains(" asks: ")).collect::<Vec<_>>();
    let [asked] = asked.try_into().unwrap_or_else(|asked| panic!("one question turn: {asked:?}"));
    assert!(asked.starts_with("Child ") && asked.contains("asks: Which file decides X?"), "{asked}");
    let reported = fleet.told("Child ").await.into_iter().filter(|body| body.contains(" landed: report follows")).collect::<Vec<_>>();
    let [reported] = reported.try_into().unwrap_or_else(|reported| panic!("one landing turn: {reported:?}"));
    assert!(reported.contains("found what it was asked to find"), "the child's report is inline: {reported}");
    assert!(reported.contains(flotilla_dummy_fleet::CHILD_ANSWER), "the starter's answer reached the child: {reported}");

    let answer = fleet.wait(&parent, 1).await;
    assert_eq!(answer["phase"], json!("Landed"), "{answer}");
    let text = answer["report"]["text"].as_str().unwrap_or_default();
    assert!(text.contains("asks: Which file decides X?") && text.contains("landed: report follows"), "the starter was told both: {answer}");
    assert!(text.contains("[from flotilla (system) · started convoys]"), "the turns are framed as the child's news: {text}");
    assert_eq!(answer["report"]["truncated"], json!(false), "{answer}");
}

// Behaviour (#4969): an outside caller, who cannot be pushed a turn, calls `convoy.wait` again
// until the child lands, each call answering when the child changes; at its landing the answer
// carries the report inline with its artifact.
#[tokio::test(start_paused = true)]
async fn a_wait_answers_at_the_childs_landing_with_its_report() {
    let fleet = fleet().await;
    let child = fleet.start("child", "reporter").await;
    let mut answer = Value::Null;
    for _ in 0..40 {
        answer = fleet.wait(&child, 30).await;
        if answer["phase"] == json!("Landed") {
            break;
        }
        assert!(answer["error"].is_null(), "{answer}");
    }
    assert_eq!(answer["phase"], json!("Landed"), "the wait answered at the landing: {answer}");
    assert_eq!(answer["convoy"], json!(child), "{answer}");
    assert!(answer["question"].is_null(), "{answer}");
    let report = &answer["report"];
    assert!(report["text"].as_str().unwrap_or_default().contains("found what it was asked to find"), "{answer}");
    assert!(report["artifact"].as_str().unwrap_or_default().starts_with("artifact/"), "{answer}");
}

// Behaviour (#4969): a wait on a convoy that asks a question answers at once with it; a wait on
// a convoy that does not change answers at its timeout with where the convoy stands, without error.
#[tokio::test(start_paused = true)]
async fn a_wait_answers_a_question_at_once_and_otherwise_at_its_timeout() {
    let fleet = fleet().await;
    // A reporter asking a question no one answers stays stalled on it.
    let asking = fleet.start("asking", "reporter ask=Which-file?").await;
    let mut asked = Value::Null;
    for _ in 0..40 {
        asked = fleet.wait(&asking, 30).await;
        if !asked["question"].is_null() {
            break;
        }
    }
    assert_eq!(asked["question"]["text"], json!("Which file?"), "{asked}");
    assert_eq!(asked["question"]["seat"], json!("work/worker"), "{asked}");
    let began = tokio::time::Instant::now();
    let again = fleet.wait(&asking, 30).await;
    assert!(began.elapsed() < Duration::from_secs(30) && again["question"] == asked["question"], "asked, it answers at once: {again}");

    // A crew that waits for turns and never acts: once settled, its convoy stops changing.
    let quiet = fleet.start("quiet", "supervisor").await;
    let mut timed_out = None;
    for _ in 0..20 {
        let began = tokio::time::Instant::now();
        let answer = fleet.wait(&quiet, 30).await;
        if began.elapsed() >= Duration::from_secs(30) {
            timed_out = Some(answer);
            break;
        }
    }
    let answer = timed_out.expect("a wait that ran to its timeout");
    assert!(answer["error"].is_null() && answer["question"].is_null(), "the current state, without error: {answer}");
    assert!(!["Landed", "Failed", "Abandoned"].contains(&answer["phase"].as_str().unwrap_or_default()), "{answer}");
}
