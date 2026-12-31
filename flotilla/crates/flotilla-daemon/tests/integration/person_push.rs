//! A person hears of each Message addressed to them through ntfy, and answers it on the answer
//! page (#4961).

use flotilla_resources::convoy_reads::ConvoyRead;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, BufReader},
    net::UnixStream,
    sync::watch,
};

use flotilla_client::crew_verbs;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_protocol::{commands::CommandValue, verbs::Invocation, CommandAction, PersonInboxItem};
use flotilla_provider_runtime::{ChannelLabel, HttpClient};
use flotilla_resources::{Message, ResourceObject};
use serde_json::Value;

use crate::{
    inbox_view::{invoke, offered},
    text,
};

const NTFY: &str = "https://ntfy.test/";
const TOKEN: &str = "tk_robert";

/// ntfy's JSON publishing API, as the host reaches it: each publish to its root, with its bearer
/// token, recorded as the JSON body it carried, each counted on a watch the test waits on.
struct Ntfy {
    published: Mutex<Vec<Value>>,
    count: watch::Sender<usize>,
}

impl Default for Ntfy {
    fn default() -> Self {
        Self { published: Mutex::default(), count: watch::channel(0).0 }
    }
}

#[async_trait::async_trait]
impl HttpClient for Ntfy {
    async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        let refuse = |status: u16| Ok(http::Response::builder().status(status).body(bytes::Bytes::new()).expect("response"));
        if request.method() != reqwest::Method::POST || request.url().as_str() != NTFY {
            return refuse(404);
        }
        let bearer = request.headers().get(reqwest::header::AUTHORIZATION).and_then(|value| value.to_str().ok());
        if bearer != Some(&format!("Bearer {TOKEN}")) {
            return refuse(401);
        }
        let Some(body) = request.body().and_then(reqwest::Body::as_bytes) else { return refuse(400) };
        let Ok(published) = serde_json::from_slice::<Value>(body) else { return refuse(400) };
        let mut all = self.published.lock().expect("published");
        all.push(published);
        self.count.send_replace(all.len());
        drop(all);
        Ok(http::Response::builder().status(200).body(bytes::Bytes::from_static(b"{}")).expect("response"))
    }
}

impl Ntfy {
    fn published(&self) -> Vec<Value> {
        self.published.lock().expect("published").clone()
    }

    /// The publications once there are `count`, woken by each publish and failing at a
    /// virtual-time bound.
    async fn wait_for(&self, count: usize) -> Vec<Value> {
        let mut published = self.count.subscribe();
        let reached = tokio::time::timeout(Duration::from_secs(60), published.wait_for(|published| *published >= count)).await;
        assert!(matches!(reached, Ok(Ok(_))), "{count} pushes never came: {:?}", self.published());
        self.published()
    }
}

pub(crate) async fn person_inbox(fleet: &TestDaemon) -> Vec<PersonInboxItem> {
    let CommandValue::PersonInbox(listing) = fleet.execute(CommandAction::PersonInbox { namespace: Some(NAMESPACE.into()) }).await else {
        panic!("a person inbox")
    };
    listing.items
}

/// The waiting person-inbox item whose body starts with `body`, once a Message with that body is
/// admitted.
async fn waiting_with(fleet: &TestDaemon, what: &str, body: &str) -> PersonInboxItem {
    fleet.wait(what, |message: &ResourceObject<Message>| message.spec.body.contains(body)).await;
    let waiting = person_inbox(fleet).await;
    waiting.iter().find(|item| item.body.contains(body)).cloned().unwrap_or_else(|| panic!("{what} does not wait: {waiting:?}"))
}

fn address(item: &PersonInboxItem) -> String {
    format!("{}/message:{}", item.inbox, item.message)
}

/// The seat of convoy `name`'s coder.
fn coder(name: &str) -> String {
    let project = flotilla_address::Address::project("unheld").expect("project");
    flotilla_resources::convoy::engine::seat_address(&project, name, "coder").expect("the seat").to_string()
}

/// `form` posted to `path` on the main socket served at `socket`: the status and the page.
async fn post_form(socket: &std::path::Path, path: &str, form: &str) -> (hyper::StatusCode, String) {
    use http_body_util::BodyExt;
    let stream = UnixStream::connect(socket).await.expect("connect to the main socket");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::post(path)
        .header(hyper::header::HOST, "flotilla.local")
        .header(hyper::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(http_body_util::Full::new(bytes::Bytes::from(form.to_owned())))
        .expect("request");
    let response = sender.send_request(request).await.expect("response");
    let status = response.status();
    (status, String::from_utf8_lossy(&response.into_body().collect().await.expect("body").to_bytes()).into_owned())
}

pub(crate) async fn get_page(socket: &std::path::Path, path: &str) -> (hyper::StatusCode, String) {
    use http_body_util::BodyExt;
    let stream = UnixStream::connect(socket).await.expect("connect to the main socket");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await.expect("handshake");
    tokio::spawn(connection);
    let request = hyper::Request::get(path)
        .header(hyper::header::HOST, "flotilla.local")
        .body(http_body_util::Empty::<bytes::Bytes>::new())
        .expect("request");
    let response = sender.send_request(request).await.expect("response");
    let status = response.status();
    (status, String::from_utf8_lossy(&response.into_body().collect().await.expect("body").to_bytes()).into_owned())
}

// Behaviour (#4961): a crew's question to the fleet person publishes exactly one notification on
// the person's ntfy topic, titled with the conversation's name (its convoy's) and linking to the Message's
// address; a second question replacing it publishes one more. An answer posted to the answer
// page's route lands as the Message's answer, is delivered to the crew, and publishes nothing more.
#[tokio::test(start_paused = true)]
async fn each_question_to_a_person_pushes_once_and_the_answer_page_answers_it() {
    let ntfy = Arc::new(Ntfy::default());
    let settings = format!(
        "[[notify.ntfy]]\nperson = \"person:robert\"\nurl = \"{NTFY}\"\ntopic = \"robert-attention\"\ntoken_file = \"ntfy-robert-token\"\n"
    );
    let fleet =
        TestDaemon::builder().agent("stall_rate = 1.0").settings(&settings).http(Arc::clone(&ntfy) as Arc<dyn HttpClient>).start().await;
    std::fs::write(fleet.config_dir().join("ntfy-robert-token"), format!("{TOKEN}\n")).expect("the publishing token");

    // A coder whose stall escalates past its governor to the person.
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "to-the-person").await;
    fleet.wait_convoy_named(&name, "a stalled crew", |convoy: &ConvoyRead| convoy.stalled().is_some()).await;
    let question = waiting_with(&fleet, "the coder's stall", "Supervise stalled crew coder@").await;
    assert_eq!(question.sender, "fleet:lab/role:stall-judge", "{question:?}");
    let [push] = ntfy.wait_for(1).await.try_into().expect("one push");
    assert_eq!(push["topic"], "robert-attention");
    assert_eq!(push["title"], "to-the-person", "titled with what the convoy was started as: {push}");
    assert_eq!(push["click"], format!("https://flotilla.work/lab/{}", address(&question)), "{push}");
    let first_line = question.body.lines().next().expect("a body");
    assert!(push["message"].as_str().is_some_and(|message| message.starts_with(first_line)), "the first lines: {push} of {question:?}");

    // A second question replacing the first pushes one more, and only one.
    let replacing = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "which-branch", "namespace": NAMESPACE },
        "spec": {
            "sender": coder(&name),
            "inbox": question.inbox,
            "relation": "supervisor",
            "body": "Which branch should this land on?\nmain or next.",
            "supersedes": question.message,
            "expectation": { "kind": "reply" },
        },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document: replacing }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the replacing question is admitted: {applied:?}");
    let replacement = waiting_with(&fleet, "the replacing question", "Which branch").await;
    let waiting = person_inbox(&fleet).await;
    assert!(waiting.iter().all(|left| left.message != question.message), "the first waits no more: {waiting:?}");
    let row = fleet.rows("inbox", &format!("address == {}", serde_json::json!(address(&question)))).await.pop().expect("its row");
    assert_eq!((text(&row, "state"), text(&row, "ended")), ("over", "replaced"), "{row:?}");
    let pushes = ntfy.wait_for(2).await;
    assert_eq!(pushes[1]["message"], "Which branch should this land on?\nmain or next.");
    assert_eq!(pushes[1]["click"], format!("https://flotilla.work/lab/{}", address(&replacement)));

    // Acknowledged, the question still waits for its answer: the page still shows it, and nothing is
    // pushed again.
    let taken = fleet.execute(CommandAction::PersonAcknowledge { namespace: Some(NAMESPACE.into()), message: address(&replacement) }).await;
    assert!(matches!(taken, CommandValue::Ok), "{taken:?}");

    // The page shows the question; an answer posted to it is the Message's answer, delivered to the crew.
    let sockets = tempfile::Builder::new().prefix("pp-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let page = format!("/answer/{}", address(&replacement));
    let (status, shown) = get_page(&socket, &page).await;
    assert_eq!(status, hyper::StatusCode::OK, "{shown}");
    assert!(shown.contains("Which branch should this land on?") && shown.contains("<textarea"), "{shown}");
    let turns = fleet.counts().turns_received;
    let (status, answered) = post_form(&socket, &page, "body=Land+it+on+main.").await;
    assert_eq!(status, hyper::StatusCode::OK, "{answered}");
    assert!(answered.contains("Answered"), "{answered}");
    assert!(person_inbox(&fleet).await.iter().all(|left| left.message != replacement.message), "the answered question waits no more");
    // The answer is a Message to the crew; its delivery settles it, which wakes this wait.
    fleet.wait("the answer delivered to the crew", |_: &ResourceObject<Message>| fleet.counts().turns_received > turns).await;
    // Answered, the page has nothing left to answer, and no more pushes come.
    let (status, _) = get_page(&socket, &page).await;
    assert_eq!(status, hyper::StatusCode::NOT_FOUND);
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!(ntfy.published().len(), 2, "{:?}", ntfy.published());
}

// Behaviour (#4971): the answer page shows, above the question, the last turns of the conversation
// that asked it, found from the sender's seat: from the live thread while its crew runs, and
// once its crew is gone, from the thread's shipped session log.
#[tokio::test(start_paused = true)]
async fn the_answer_page_shows_the_conversations_last_turns() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").session_log_store(true).start().await;
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "turns-to-the-person").await;
    let question = waiting_with(&fleet, "the coder's stall", "Supervise stalled crew coder@").await;
    let sockets = tempfile::Builder::new().prefix("pt-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let page = format!("/answer/{}", address(&question));
    let said = "I am stalled: dummy crew stalled at its configured rate";

    let (status, shown) = get_page(&socket, &page).await;
    assert_eq!(status, hyper::StatusCode::OK, "{shown}");
    assert!(shown.contains("From the live thread claude-code:"), "{shown}");
    let (turn, waiting) = (shown.find(said).expect("the crew's last turn"), shown.find("Waiting for you").expect("the question"));
    assert!(turn < waiting && waiting < shown.find("<textarea").expect("the reply box"), "turns, question, reply box: {shown}");

    // Its crew gone, the turns come from what was shipped.
    assert!(fleet.end_crew(&name, "coder"), "the coder runs");
    let shipped = async {
        loop {
            let (_, shown) = get_page(&socket, &page).await;
            if shown.contains("From the shipped session log claude-code:") {
                return shown;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    };
    let shown = tokio::time::timeout(Duration::from_secs(300), shipped).await.expect("the page reads the shipped log");
    assert!(shown.contains(said), "{shown}");
}

// Behaviour (#4959, #4961): a push is titled with its conversation's title: what the convoy was started as until
// it has one, then its title.
#[tokio::test(start_paused = true)]
async fn a_push_is_titled_with_its_conversations_title() {
    let ntfy = Arc::new(Ntfy::default());
    let settings = format!(
        "[[notify.ntfy]]\nperson = \"person:robert\"\nurl = \"{NTFY}\"\ntopic = \"robert-attention\"\ntoken_file = \"ntfy-robert-token\"\n"
    );
    let fleet =
        TestDaemon::builder().agent("stall_rate = 1.0").settings(&settings).http(Arc::clone(&ntfy) as Arc<dyn HttpClient>).start().await;
    std::fs::write(fleet.config_dir().join("ntfy-robert-token"), format!("{TOKEN}\n")).expect("the publishing token");
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "titled").await;
    let question = waiting_with(&fleet, "the coder's stall", "Supervise stalled crew coder@").await;
    let [push] = ntfy.wait_for(1).await.try_into().expect("one push");
    assert_eq!(push["title"], "titled", "an untitled convoy's push is titled with what it was started as: {push}");

    let renamed = fleet.execute(CommandAction::ConvoyRename { namespace: None, name: name.clone(), title: "Land the parser".into() }).await;
    assert!(!matches!(renamed, CommandValue::Error { .. }), "{renamed:?}");
    let replacing = serde_json::json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": "which-parser", "namespace": NAMESPACE },
        "spec": {
            "sender": coder(&name),
            "inbox": question.inbox,
            "relation": "supervisor",
            "body": "Which parser?",
            "supersedes": question.message,
            "expectation": { "kind": "reply" },
        },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document: replacing }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{applied:?}");
    let pushes = ntfy.wait_for(2).await;
    assert_eq!(pushes[1]["title"], "Land the parser", "{}", pushes[1]);
}

// Behaviour (#5002): the user answers a message waiting for them through `message.answer` on the
// main socket, as `message answer` does: from the role it was addressed to, back to the crew's
// seat, which receives it; a repeat is the answer already sent. The user's `message.send` to the
// crew's convoy is from a person's role and reaches the crew's seat. A message in no person role's
// inbox is refused to the user.
#[tokio::test(start_paused = true)]
async fn the_user_answers_and_sends_through_the_message_verbs_as_the_person() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "verbs-to-the-person").await;
    let question = waiting_with(&fleet, "the coder's stall", "Supervise stalled crew coder@").await;
    let sockets = tempfile::Builder::new().prefix("pv-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let turns = fleet.counts().turns_received;

    // `convoy.wait` names the escalation as the address `message.answer` takes (#5060).
    let convoy = flotilla_address::Address::root(flotilla_address::Kind::Convoy, &name).expect("a convoy address").to_string();
    let waited = verb(&socket, "convoy.wait", &convoy, serde_json::json!({ "timeout": "1" })).await;
    let waited = &done(&waited)["convoys"][0];
    assert_eq!(waited["question"]["message"], address(&question).as_str(), "{waited}");

    let answer = serde_json::json!({ "text": "Carry on with main." });
    let answered = verb(&socket, "message.answer", &address(&question), answer.clone()).await;
    let reply = done(&answered)["reply"].as_str().expect("the reply's address").to_owned();
    assert!(reply.starts_with(&format!("{}/message:", coder(&name))), "back to the crew's seat: {reply}");
    assert!(person_inbox(&fleet).await.iter().all(|left| left.message != question.message), "the answered question waits no more");
    fleet.wait("the answer delivered to the crew", |_: &ResourceObject<Message>| fleet.counts().turns_received > turns).await;
    let again = verb(&socket, "message.answer", &address(&question), answer).await;
    assert_eq!(done(&again)["reply"], reply.as_str(), "one answer per message");

    let sent = verb(&socket, "message.send", &convoy, serde_json::json!({ "text": "One more thing." })).await;
    let message = done(&sent)["message"].as_str().expect("the message's address").to_owned();
    assert!(message.starts_with(&format!("{}/message:", coder(&name))), "to the crew's seat: {message}");
    let held = fleet.wait("the user's message", |message: &ResourceObject<Message>| message.spec.body == "One more thing.").await;
    assert!(!held.spec.sender.contains("convoy:"), "from a person's role, not a seat: {}", held.spec.sender);

    let refused = verb(&socket, "message.acknowledge", &message, serde_json::json!({})).await;
    assert_eq!(refused["outcomes"][0]["status"], "refused", "{refused}");
    let reason = refused["outcomes"][0]["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("in no person role's inbox"), "{refused}");
}

// Behaviour (#5921): a message is accepted before its sender is answered, so one whose connection breaks in
// between is told that it may have been accepted. Repeated as the invocation it is told, it is not sent again.
#[tokio::test(start_paused = true)]
async fn a_sender_not_answered_is_told_that_its_message_may_have_been_accepted() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "a-sender-not-answered").await;
    waiting_with(&fleet, "the coder's stall", "Supervise stalled crew coder@").await;
    let sockets = tempfile::Builder::new().prefix("pv-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let convoy = flotilla_address::Address::root(flotilla_address::Kind::Convoy, &name).expect("a convoy address").to_string();
    let params = serde_json::json!({ "text": "One more thing." }).as_object().cloned().expect("parameters");
    let invocation = Invocation { invocation: "once".into(), subjects: vec![convoy], params };

    // The daemon's answer is read off its socket, and the sender's connection closed instead.
    let (sender, mut wire) = tokio::io::duplex(1 << 16);
    let mut daemon = UnixStream::connect(&socket).await.expect("the main socket");
    let relay = async {
        let (mut asked, mut answer) = (BufReader::new(&mut wire), Vec::new());
        let (mut answers, mut asks) = daemon.split();
        tokio::select! {
            _ = tokio::io::copy(&mut asked, &mut asks) => {}
            read = answers.read_to_end(&mut answer) => { read.expect("the daemon's answer"); }
        }
        drop(wire);
        String::from_utf8_lossy(&answer).into_owned()
    };
    let claims = std::collections::BTreeMap::new();
    let (sent, answer) = tokio::join!(crew_verbs::post(sender, "message.send", &invocation, &claims), relay);
    assert!(answer.contains(r#""status":"done""#), "{answer}");
    let told = sent.expect_err("no answer came");
    assert!(told.contains("may have been accepted") && told.contains("invocation `once`"), "{told}");
    let is_it = |message: &ResourceObject<Message>| message.spec.body == "One more thing.";
    let accepted = fleet.wait("the message it was not told of", is_it).await;

    let again = UnixStream::connect(&socket).await.expect("the main socket");
    let again = crew_verbs::post(again, "message.send", &invocation, &claims).await.expect("an answer");
    let message = again.outcomes[0].result.as_ref().expect("sent")["message"].as_str().expect("the message's address").to_owned();
    assert!(message.ends_with(&format!("/message:{}", accepted.metadata.name)), "{message}");
    assert_eq!(fleet.list::<Message>().await.iter().filter(|message| is_it(message)).count(), 1);
}

// Behaviour (#4961): a crew's question found by its address alone, as Wheelhouse's page opens it, is
// offered `message.answer`; the answer reaches the crew once, as the person's, however often it is
// sent, and the question then says it was answered.
#[tokio::test(start_paused = true)]
async fn a_question_opened_by_its_address_is_answered_once_as_the_person() {
    let fleet = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
    let name = crate::dummy_fleet::stalling_convoy_in(&fleet, "unheld", &[], "opened-by-its-address").await;
    let question = address(&waiting_with(&fleet, "the coder's stall", "Supervise stalled crew coder@").await);
    let its = format!("address == {}", serde_json::json!(question));
    let row = || async { fleet.rows("inbox", &its).await.pop().expect("the question's row") };
    let asked = row().await;
    assert_eq!((text(&asked, "state"), text(&asked, "subject")), ("waiting", coder(&name).as_str()), "it names who asked");
    assert!(offered(&fleet, &asked).await.contains(&"message.answer".to_owned()));

    let turns = fleet.counts().turns_received;
    let params = serde_json::json!({ "text": "Land it on main." });
    let answered = invoke(&fleet, "message.answer", &question, params.clone()).await;
    assert_eq!(answered["status"], "done", "{answered}");
    fleet.wait("the answer delivered to the crew", |_: &ResourceObject<Message>| fleet.counts().turns_received > turns).await;
    assert_eq!(invoke(&fleet, "message.answer", &question, params).await["result"], answered["result"], "sent again, it is the same one");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(fleet.counts().turns_received, turns + 1, "the crew hears it once");

    assert_eq!((text(&row().await, "state"), text(&row().await, "ended")), ("over", "answered"));
    let replies = fleet.rows("inbox", &format!("in_reply_to == {}", serde_json::json!(question))).await;
    let [reply] = replies.as_slice() else { panic!("one answer: {replies:?}") };
    assert_eq!(["from", "to", "body"].map(|field| text(reply, field)), ["operator", coder(&name).as_str(), "Land it on main."]);
}

/// `verb` on `subject` with `params`, invoked on the main socket at `socket` as the CLI invokes it.
async fn verb(socket: &std::path::Path, verb: &str, subject: &str, params: Value) -> Value {
    let (status, answer) = flotilla_daemon_testkit::front_door::invoke_verb(socket, verb, subject, params).await;
    assert_eq!(status, 200, "{verb}: {answer}");
    answer
}

/// The result of an invocation's one outcome, which is done.
fn done(invoked: &Value) -> Value {
    assert_eq!(invoked["outcomes"][0]["status"], "done", "{invoked}");
    invoked["outcomes"][0]["result"].clone()
}
