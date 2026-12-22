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

    /// The messages waiting in the person roles' inboxes.
    async fn person_inbox(&self) -> Vec<flotilla_protocol::PersonInboxItem> {
        let listing = self
            .fleet
            .execute(flotilla_protocol::CommandAction::PersonInbox { namespace: Some(flotilla_daemon_testkit::daemon::NAMESPACE.into()) })
            .await;
        let flotilla_protocol::commands::CommandValue::PersonInbox(listing) = listing else { panic!("a person inbox: {listing:?}") };
        listing.items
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

// Behaviour (#5060): an outside caller answers a started convoy's question with `message.answer`
// on the `question.message` that `convoy.wait` answered with. A wait answers a question only with
// the message it waits in, by the address `message.answer` takes, so the caller never holds a
// question it cannot answer. The convoy was started by the person, and no one is named to
// supervise it, so the stall-judge told the person; the answer goes to the stalled seat, which
// reports what it was told and lands, and the answered message waits no more.
#[tokio::test(start_paused = true)]
async fn an_outside_caller_answers_a_waited_question_and_the_child_receives_it() {
    let fleet = fleet().await;
    let asking = fleet.start("asking", "reporter ask=Which-file?").await;
    let record = fleet.convoy("asking").await.metadata.name;
    let mut asked = Value::Null;
    for _ in 0..40 {
        let began = tokio::time::Instant::now();
        asked = fleet.wait(&asking, 30).await;
        let timed_out = began.elapsed() >= Duration::from_secs(30);
        if !asked["question"].is_null() {
            assert!(timed_out || asked["question"]["message"].is_string(), "a question answered early carries its message: {asked}");
            if asked["question"]["message"].is_string() {
                break;
            }
        }
    }
    let message = asked["question"]["message"].as_str().unwrap_or_else(|| panic!("the question's message: {asked}")).to_owned();
    let address: flotilla_address::Address = message.parse().expect("the message's address");
    assert_eq!(address.kind(), flotilla_address::Kind::Message, "{message}");
    assert_eq!(address.parent().map(|inbox| inbox.to_string()).as_deref(), Some("fleet:lab/role:operator"), "in the person's inbox");
    let waiting = fleet.person_inbox().await;
    let told = waiting.iter().find(|item| format!("{}/message:{}", item.inbox, item.message) == message);
    let told = told.unwrap_or_else(|| panic!("{message} waits for the person: {waiting:?}"));
    assert_eq!(told.sender, "fleet:lab/role:stall-judge", "the stall was told by the stall-judge: {told:?}");

    let (status, answered) = invoke_verb(&fleet.socket, "message.answer", &message, json!({ "text": "Look in main.rs." })).await;
    assert_eq!((status, &answered["outcomes"][0]["status"]), (200, &json!("done")), "message.answer: {answered}");
    let reply = answered["outcomes"][0]["result"]["reply"].as_str().expect("the reply's address").to_owned();
    let seat = flotilla_resources::convoy::engine::seat_address(
        &flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project"),
        &record,
        "worker",
    )
    .expect("the seat");
    assert!(reply.starts_with(&format!("{seat}/message:")), "to the stalled seat {seat}: {reply}");

    fleet.fleet.wait("the child Landed", landed(&record)).await;
    let answer = fleet.wait(&asking, 1).await;
    let report = answer["report"]["text"].as_str().unwrap_or_default();
    assert_eq!(report.matches("Look in main.rs.").count(), 1, "the child was told the answer, once: {answer}");
    let waiting = fleet.person_inbox().await;
    assert!(waiting.iter().all(|item| format!("{}/message:{}", item.inbox, item.message) != message), "answered, it waits no more");
}

// Behaviour (#5060): across two homes, a person at one answers the question of a convoy started
// and running at the other. `convoy.wait` at the child's home names the question's message by its
// address; the person's `message.answer` at their own home runs at the message's home and reaches
// the stalled seat, which reports what it was told and lands.
#[tokio::test(start_paused = true)]
async fn a_person_at_another_home_answers_a_waited_question() {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    let directory = tempfile::Builder::new().prefix("fh-").tempdir_in("/tmp").expect("socket directory");
    let (socket_there, socket_here) = (directory.path().join("there.sock"), directory.path().join("here.sock"));
    let serving_there = there.serve_socket(&socket_there);
    let _serving_here = here.serve_socket(&socket_here);
    let there = Fleet { fleet: there, socket: socket_there, _serving: serving_there, _directory: directory };
    let asking = there.start("asking", "reporter ask=Which-file?").await;
    let record = there.convoy("asking").await.metadata.name;
    // The child asks at its own home, where the stall-judge tells the person.
    let mut asked = Value::Null;
    for _ in 0..40 {
        asked = there.wait(&asking, 30).await;
        if asked["question"]["message"].is_string() {
            break;
        }
    }
    let message = asked["question"]["message"].as_str().unwrap_or_else(|| panic!("the question's message, there: {asked}")).to_owned();

    // The person answers once the message has replicated here.
    let named = message.rsplit_once("/message:").expect("a message address").1.to_owned();
    here.wait("the question's message here", |held: &ResourceObject<flotilla_resources::Message>| held.metadata.name == named).await;
    let (status, answered) = invoke_verb(&socket_here, "message.answer", &message, json!({ "text": "Look in main.rs." })).await;
    assert_eq!((status, &answered["outcomes"][0]["status"]), (200, &json!("done")), "message.answer here: {answered}");
    let reply = answered["outcomes"][0]["result"]["reply"].as_str().expect("the reply's address");
    assert!(reply.contains("/role:worker/message:"), "to the stalled seat: {reply}");

    there.fleet.wait("the child Landed there", landed(&record)).await;
    let answer = there.wait(&asking, 1).await;
    let report = answer["report"]["text"].as_str().unwrap_or_default();
    assert_eq!(report.matches("Look in main.rs.").count(), 1, "the child was told the answer, once: {answer}");
}

// Behaviour: with the MCP tools alone, a harness on the host calling as the user finds the tables
// and a table's columns, lists its convoys and the messages waiting for the person, and answers
// one by the address in its row, unchanged; answered, it is listed no more.
#[tokio::test(start_paused = true)]
async fn an_outside_harness_lists_its_messages_and_answers_one_through_mcp() {
    use flotilla_mcp::{
        daemon::SocketVerbs,
        server::{Caller, Server},
        tools::Context,
    };
    let fleet = fleet().await;
    let asking = fleet.start("asking", "reporter ask=Which-file?").await;
    let server = Server::new(SocketVerbs::new(fleet.socket.clone(), Default::default()), Context::default(), Caller::User);
    let call = async |tool: &str, arguments: Value| {
        let params = json!({"name": tool, "arguments": arguments});
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params}).to_string();
        let answer = server.answer(&line).await.expect("answered");
        assert_eq!(answer["result"]["isError"], json!(false), "{tool} {arguments}: {answer}");
        answer["result"]["structuredContent"].clone()
    };

    let listed = call("table_read", json!({})).await;
    let tables = listed["kinds"].as_array().expect("kinds").iter().flat_map(|kind| kind["tables"].as_array().expect("tables"));
    let tables = tables.collect::<Vec<_>>();
    assert!(tables.contains(&&json!("message")) && tables.contains(&&json!("convoys")), "{listed}");
    let described = call("table_read", json!({"table": "message", "describe": true})).await;
    let field = |name: &str| described["fields"].as_array().expect("fields").iter().find(|field| field["name"] == name).cloned();
    assert_eq!(field("inbox").expect("an inbox column")["type"], "address", "{described}");

    let convoys = call("table_read", json!({"table": "convoys", "columns": ["address", "status.phase"]})).await;
    assert!(convoys["rows"].as_array().expect("rows").iter().any(|row| row["address"] == json!(asking)), "{asking}: {convoys}");

    let inbox = "fleet:lab/role:operator";
    let open = json!({
        "table": "message",
        "where": ["state == \"Pending\"", format!("inbox == \"{inbox}\"")],
        "columns": ["address", "sender", "body"],
    });
    fleet
        .fleet
        .wait_row("the child's question told to the person", "message", &format!("inbox == \"{inbox}\""), |row| row["state"] == "Pending")
        .await;
    let messages = call("table_read", open.clone()).await;
    assert_eq!(messages["more"], json!(false), "{messages}");
    let [message] = messages["rows"].as_array().expect("rows").as_slice() else { panic!("one open message: {messages}") };
    assert!(message["body"]["tx"].as_str().is_some_and(|body| body.contains("Which file?")), "{message}");
    let answered = call("message_answer", json!({"subject": message["address"], "text": "Look in main.rs."})).await;
    assert!(answered["outcomes"][0]["result"]["reply"].is_string(), "{answered}");
    let left = call("table_read", open).await;
    assert_eq!(left["rows"], json!([]), "answered, it waits no more");
}
