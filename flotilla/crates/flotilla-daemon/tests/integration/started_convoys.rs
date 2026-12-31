//! A started convoy's result or question reaches the seat that started it as its next turn, and
//! `convoy.wait` answers an outside caller with the same (#4969). Every test drives a real daemon
//! as an operator through the verb route, on virtual time.
use flotilla_resources::convoy_reads::ConvoyRead;
use std::time::Duration;

use flotilla_client::DaemonEndpoint;
use flotilla_daemon_testkit::{
    daemon::TestDaemon,
    front_door::{invoke_verb, invoke_verb_on},
};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{CommandAction, CommandValue};
use flotilla_resources::{ConvoyPhase, ResourceObject};
use serde_json::{json, Value};

/// A daemon whose main socket an operator's verbs are sent through, and that socket.
struct Fleet {
    fleet: TestDaemon,
    socket: std::path::PathBuf,
    _serving: flotilla_daemon_testkit::daemon::MainSocket,
    _directory: tempfile::TempDir,
}

async fn fleet() -> Fleet {
    fleet_of(TestDaemon::builder().start().await)
}

fn fleet_of(fleet: TestDaemon) -> Fleet {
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
            "workflow": flotilla_resources::TASK_WORKFLOW,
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
        let [one] = self.wait_all(&[convoy], timeout).await.try_into().expect("one convoy");
        one
    }

    /// `convoy.wait` on all of `convoys` at once: each one's answer.
    async fn wait_all(&self, convoys: &[&str], timeout: u64) -> Vec<Value> {
        let outcome = self.wait_for(convoys, &timeout.to_string()).await;
        assert_eq!(outcome["status"], json!("done"), "convoy.wait: {outcome}");
        outcome["result"]["convoys"].as_array().cloned().unwrap_or_default()
    }

    /// `convoy.wait` on `convoys` with `timeout` as given: its one outcome.
    async fn wait_for(&self, convoys: &[&str], timeout: &str) -> Value {
        let (status, answer) = invoke_verb_on(&self.socket, "convoy.wait", convoys, json!({ "timeout": timeout })).await;
        assert_eq!(status, 200, "convoy.wait: {answer}");
        answer["outcomes"][0].clone()
    }

    /// Waits on `convoy` until its question has the message it waits in.
    async fn wait_asked(&self, convoy: &str) {
        let mut answer = Value::Null;
        for _ in 0..40 {
            answer = self.wait(convoy, 30).await;
            if answer["question"]["message"].is_string() {
                return;
            }
        }
        panic!("{convoy} asks nothing: {answer}");
    }

    /// Waits on `convoy`, whose question was just answered, until it lands: no wait on the way
    /// shows a question. Its answer at the landing.
    async fn wait_answered(&self, convoy: &str) -> Value {
        let mut answer = self.wait(convoy, 0).await;
        for _ in 0..40 {
            assert!(answer["error"].is_null() && answer["question"].is_null(), "answered, it asks nothing: {answer}");
            if answer["phase"] == json!("Landed") {
                break;
            }
            answer = self.wait(convoy, 30).await;
        }
        assert_eq!(answer["phase"], json!("Landed"), "{answer}");
        answer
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
    async fn convoy(&self, name: &str) -> ConvoyRead {
        let convoys = self.fleet.convoys();
        convoys.into_iter().find(|convoy| convoy.role() == name).unwrap_or_else(|| panic!("no convoy {name}"))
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

fn landed(convoy: &ConvoyRead) -> bool {
    convoy.phase == ConvoyPhase::Landed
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
    let parent_record = fleet.convoy("parent").await.launch.name;
    fleet.fleet.wait_convoy_named(&parent_record, "the starter Landed", landed).await;

    let asked = fleet.told("Child ").await.into_iter().filter(|body| body.contains(" asks: ")).collect::<Vec<_>>();
    let [asked] = asked.try_into().unwrap_or_else(|asked| panic!("one question turn: {asked:?}"));
    assert!(asked.starts_with("Child ") && asked.contains("asks: Which file decides X?"), "{asked}");
    // (#5922) It says how to answer the child, by tool and by command, and what each answer means.
    let child = asked.lines().find_map(|line| line.strip_prefix("Convoy: ")?.split(' ').next()).expect("the child's address");
    for how in [
        "The child waits for your answer.",
        &format!("call the `convoy_resume` tool with subject `{child}`, role `worker` and your answer as `prompt`"),
        &format!("run `flotilla verb run convoy.resume --subject {child} --role worker --prompt '<answer>'`"),
        "Either one answers the child",
        "`convoy_brief_delivered`",
        "`convoy_brief_queued`",
    ] {
        assert!(asked.contains(how), "{how}: {asked}");
    }
    let reported = fleet.told("Child ").await.into_iter().filter(|body| body.contains(" landed: report follows")).collect::<Vec<_>>();
    let [reported] = reported.try_into().unwrap_or_else(|reported| panic!("one landing turn: {reported:?}"));
    assert!(reported.contains("found what it was asked to find"), "the child's report is inline: {reported}");
    assert!(reported.contains(flotilla_dummy_fleet::CHILD_ANSWER), "the starter's answer reached the child: {reported}");

    let answer = fleet.wait(&parent, 1).await;
    assert_eq!(answer["phase"], json!("Landed"), "{answer}");
    let text = answer["report"]["text"].as_str().unwrap_or_default();
    assert!(text.contains("asks: Which file decides X?") && text.contains("landed: report follows"), "the starter was told both: {answer}");
    assert!(text.contains("[from flotilla (system) · started convoys · until end]"), "the turns are framed as the child's news: {text}");
    assert_eq!(answer["report"]["truncated"], json!(false), "{answer}");
}

// Behaviour (#5123): a crew whose harness never says which thread it runs, as Gemini's and
// OpenCode's do not, is recorded as what started its child, by its session's address. The child's
// question and report reach it, and its `convoy.resume` of the child is not refused.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_harness_names_no_thread_still_started_its_child() {
    let fleet = fleet_of(TestDaemon::builder().agent("hooks_unheard = true").start().await);
    fleet.start("parent", "delegator ask=Which-file-decides-X?").await;
    let parent = fleet.convoy("parent").await.launch.name;
    let child =
        fleet.fleet.wait_convoy("the child", |convoy: &ConvoyRead| convoy.launch.name != parent && convoy.launch.starter().is_some()).await;
    let made_by = child.launch.starter().expect("who started it");
    let sessions = fleet.fleet.rows("agent_session", "").await;
    let session = sessions.iter().find(|row| row["address"] == made_by.as_str()).unwrap_or_else(|| panic!("{made_by}: {sessions:?}"));
    assert_eq!((&session["convoy"], &session["thread_id"]), (&json!(parent), &Value::Null), "{session:?}");

    // A launch that never says it takes input has each turn typed to it once its hold is over. That it
    // took one up is never known either, so its landing waits (#6008) until it is ended by hand.
    tokio::time::sleep(Duration::from_secs(40 * 60)).await;
    let child = child.launch.name;
    let end = CommandAction::ConvoyEnd { namespace: None, name: child.clone(), reason: Some("its report is in".into()) };
    let ended = fleet.fleet.execute(end).await;
    assert!(!matches!(ended, CommandValue::Error { .. }), "{ended:?}");
    fleet.fleet.wait_convoy_named(&child, "the child Landed", landed).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    let told = fleet.told("Child ").await;
    let of = |said: &str| told.iter().filter(|body| body.contains(said)).count();
    assert_eq!((of("asks: Which file decides X?"), of(" landed: report follows")), (1, 1), "{told:?}");
    assert!(told.iter().any(|body| body.contains(flotilla_dummy_fleet::CHILD_ANSWER)), "its answer reached the child: {told:?}");
    assert!(fleet.fleet.command_error_samples().is_empty(), "{:?}", fleet.fleet.command_error_samples());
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
// One that names no timeout answers within the 60 seconds a harness commonly gives a tool call.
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

    let quiet = [quiet.as_str()];
    let unnamed = invoke_verb_on(&fleet.socket, "convoy.wait", &quiet, json!({}));
    let (status, answer) = tokio::time::timeout(Duration::from_secs(55), unnamed).await.expect("answered with time to spare");
    assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "{answer}");
}

// Behaviour (#5060): an outside caller answers a started convoy's question with `message.answer`
// on the `question.message` that `convoy.wait` answered with. A wait answers a question only with
// the message it waits in, by the address `message.answer` takes, so the caller never holds a
// question it cannot answer. The convoy was started by the person, and no one is named to
// supervise it, so the stall-judge told the person; the answer goes to the stalled seat, which
// reports what it was told and lands, and the answered message waits no more. From its answer on,
// no wait shows the question (#5152).
#[tokio::test(start_paused = true)]
async fn an_outside_caller_answers_a_waited_question_and_the_child_receives_it() {
    let fleet = fleet().await;
    let asking = fleet.start("asking", "reporter ask=Which-file?").await;
    let record = fleet.convoy("asking").await.launch.name;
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

    let answer = fleet.wait_answered(&asking).await;
    let report = answer["report"]["text"].as_str().unwrap_or_default();
    assert_eq!(report.matches("Look in main.rs.").count(), 1, "the child was told the answer, once: {answer}");
    let waiting = fleet.person_inbox().await;
    assert!(waiting.iter().all(|item| format!("{}/message:{}", item.inbox, item.message) != message), "answered, it waits no more");
}

/// Two fleets on two homes, `there` started first.
async fn two_homes() -> (Fleet, Fleet) {
    let there = fleet_of(TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await);
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = fleet_of(TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await);
    (here, there)
}

// Behaviour (#5060, #5089): across two homes, `convoy.wait` at a home other than the child's
// answers as it does at the child's home. A person waiting `here` on a convoy started and running
// `there` is answered its question with the message it waits in, though no copy of the convoy here
// holds its stalls; their `message.answer` here reaches the stalled seat, which reports what it
// was told and lands, no wait here showing the question from then on (#5152); and the wait here
// then answers the report's text, as the wait there does.
#[tokio::test(start_paused = true)]
async fn a_person_at_another_home_waits_on_a_convoy_answers_it_and_reads_its_report() {
    let (here, there) = two_homes().await;
    TestDaemon::trust(&here.fleet, &there.fleet).await;
    let asking = there.start("asking", "reporter ask=Which-file?").await;
    let record = there.convoy("asking").await.launch.name;
    here.fleet.wait_convoy_named(&record, "the convoy's copy here", |_: &ConvoyRead| true).await;
    let mut asked = Value::Null;
    for _ in 0..40 {
        asked = here.wait(&asking, 30).await;
        assert!(asked["error"].is_null() && asked["unreached"].is_null(), "its home answers: {asked}");
        if asked["question"]["message"].is_string() {
            break;
        }
    }
    assert_eq!(asked["question"]["text"], json!("Which file?"), "{asked}");
    let began = tokio::time::Instant::now();
    let again = here.wait(&asking, 30).await;
    assert!(began.elapsed() < Duration::from_secs(30) && again == asked, "asked, it answers at once: {again}");
    let at_home = there.wait(&asking, 1).await;
    assert_eq!(asked, at_home, "as at its home");
    let message = asked["question"]["message"].as_str().unwrap_or_else(|| panic!("the question's message: {asked}")).to_owned();

    // The person answers once the message has replicated here.
    let named = message.rsplit_once("/message:").expect("a message address").1.to_owned();
    here.fleet.wait("the question's message here", |held: &ResourceObject<flotilla_resources::Message>| held.metadata.name == named).await;
    let (status, answered) = invoke_verb(&here.socket, "message.answer", &message, json!({ "text": "Look in main.rs." })).await;
    assert_eq!((status, &answered["outcomes"][0]["status"]), (200, &json!("done")), "message.answer here: {answered}");
    let reply = answered["outcomes"][0]["result"]["reply"].as_str().expect("the reply's address");
    assert!(reply.contains("/role:worker/message:"), "to the stalled seat: {reply}");

    let answer = here.wait_answered(&asking).await;
    let report = answer["report"]["text"].as_str().unwrap_or_default();
    assert_eq!(report.matches("Look in main.rs.").count(), 1, "the child was told the answer, once: {answer}");
    assert_eq!(answer, there.wait(&asking, 1).await, "as at its home");
}

// Behaviour (#5089): one wait may name convoys of several homes, and answers for each as its home
// does, in the order named. It answers at once with the one homed here that already asks, and still
// says what the one homed elsewhere asks, though the wait there was cut short; a wait on the one
// elsewhere beside one that settles without asking answers its question too.
#[tokio::test(start_paused = true)]
async fn one_wait_spans_convoys_of_two_homes() {
    let (here, there) = two_homes().await;
    // Started before the homes meet, while each is its own project's home, so each keeps its own.
    let elsewhere = there.start("elsewhere", "reporter ask=Which-file?").await;
    let own = here.start("own", "reporter ask=Which-line?").await;
    let quiet = here.start("quiet", "supervisor").await;
    TestDaemon::trust(&here.fleet, &there.fleet).await;
    let copy = here.fleet.wait_convoy("the convoy's copy here", |convoy: &ConvoyRead| convoy.role() == "elsewhere").await;
    let home = |convoy: &ConvoyRead| convoy.origin().map(str::to_owned);
    assert_eq!((home(&copy), home(&here.convoy("own").await)), (Some(there.fleet.home()), None), "each at its own home");
    for (named, asks) in
        [([&quiet, &elsewhere], [None, Some("Which file?")]), ([&own, &elsewhere], [Some("Which line?"), Some("Which file?")])]
    {
        if named[0] == &own {
            // `elsewhere` asks by now, so a wait on both answers at once and lets no time pass:
            // only a wait on `own` alone waits for its question.
            here.wait_asked(&own).await;
        }
        let mut answers = Vec::new();
        for _ in 0..40 {
            answers = here.wait_all(&named.map(String::as_str), 30).await;
            // A wait another convoy's change ended may show a question before its message exists.
            if answers.iter().zip(asks).all(|(answer, asks)| answer["question"]["message"].is_string() == asks.is_some()) {
                break;
            }
        }
        assert_eq!(answers.len(), 2, "{answers:?}");
        for ((answer, convoy), asks) in answers.iter().zip(named).zip(asks) {
            assert_eq!(answer["convoy"], json!(convoy), "in the order named: {answers:?}");
            assert!(answer["error"].is_null() && answer["unreached"].is_null(), "{answer}");
            assert_eq!(answer["question"]["text"].as_str(), asks, "{answer}");
            assert_eq!(answer["question"]["message"].is_string(), asks.is_some(), "{answer}");
        }
    }
}

// Behaviour (#5089): while a convoy's home does not answer, a wait elsewhere still answers from the
// copy it holds and says the home was not reached, so a question it cannot see is not taken for
// none; and it never calls the report gone, since the home may hold it.
#[tokio::test(start_paused = true)]
async fn a_wait_whose_convoys_home_is_unreachable_says_so_and_answers_from_its_copy() {
    let (here, there) = two_homes().await;
    // Linked without trust: each home's records replicate, but Tender holds no way to call it.
    let _linked = TestDaemon::link(&here.fleet, &there.fleet).await;
    let child = there.start("child", "reporter").await;
    let record = there.convoy("child").await.launch.name;
    here.fleet.wait_convoy_named(&record, "the child's copy Landed here", landed).await;
    let answer = here.wait(&child, 1).await;
    assert_eq!(answer["phase"], json!("Landed"), "{answer}");
    assert!(answer["unreached"].as_str().unwrap_or_default().contains("there's front door"), "names the home: {answer}");
    let report = &answer["report"];
    assert!(report["artifact"].as_str().unwrap_or_default().starts_with("artifact/"), "{answer}");
    // The report's record is held here as a copy; its body is not, and the home that has it is named.
    let error = report["error"].as_str().unwrap_or_default();
    assert!(error.contains("body") && error.contains("there's front door"), "{answer}");
}

// Behaviour (#5152): a wait takes a duration as people write one, or plain seconds, and refuses
// anything else naming what it takes; one asked for longer than the longest wait runs that long
// and says it was cut, also when the convoy is homed elsewhere.
#[tokio::test(start_paused = true)]
async fn a_wait_takes_durations_and_says_when_it_cut_one() {
    let (here, there) = two_homes().await;
    TestDaemon::trust(&here.fleet, &there.fleet).await;
    // A crew that waits for turns and never acts: once settled, its convoy stops changing.
    let quiet = there.start("quiet", "supervisor").await;
    here.fleet.wait_convoy("the convoy's copy here", |convoy: &ConvoyRead| convoy.role() == "quiet").await;
    for (at, timeout, seconds, cut) in [(&there, "90s", 90, false), (&here, "5m", 180, true)] {
        let mut ran = false;
        for _ in 0..20 {
            let began = tokio::time::Instant::now();
            let outcome = at.wait_for(&[&quiet], timeout).await;
            assert_eq!(outcome["status"], json!("done"), "{timeout}: {outcome}");
            assert!(began.elapsed() < Duration::from_secs(seconds + 5), "{timeout}: at most {seconds} s: {:?}", began.elapsed());
            let said = outcome["result"]["timeout_cut"].as_str().map(|said| said.contains(timeout) && said.contains("180"));
            assert_eq!(said, cut.then_some(true), "{timeout}: {outcome}");
            assert!(outcome["result"]["convoys"][0]["unreached"].is_null(), "{timeout}: {outcome}");
            ran = began.elapsed() >= Duration::from_secs(seconds);
            if ran {
                break;
            }
        }
        assert!(ran, "{timeout}: a wait that ran to its timeout");
        let refused = at.wait_for(&[&quiet], "soon").await;
        assert_eq!(refused["status"], json!("refused"), "{refused}");
        assert!(refused["reason"].as_str().unwrap_or_default().contains("`90s`"), "names a form it takes: {refused}");
    }
}

// Behaviour (#5152): every answer that says a convoy Failed says why, at the convoy's home and at
// another alike. (Before its end is recorded: `verbs::wait::tests` in flotilla-crew.)
#[tokio::test(start_paused = true)]
async fn a_wait_that_answers_failed_says_why() {
    let (here, there) = two_homes().await;
    TestDaemon::trust(&here.fleet, &there.fleet).await;
    there.fleet.vendor().refuse_provisioning(true);
    here.fleet.vendor().refuse_provisioning(true);
    for (at, name) in [(&there, "failing-there"), (&here, "failing-here")] {
        let failing = there.start(name, "reporter").await;
        here.fleet.wait_convoy("the convoy's copy here", |convoy: &ConvoyRead| convoy.role() == name).await;
        let mut answer = Value::Null;
        for _ in 0..40 {
            answer = at.wait(&failing, 30).await;
            if answer["phase"] == json!("Failed") {
                break;
            }
        }
        assert_eq!(answer["phase"], json!("Failed"), "{answer}");
        assert!(answer["unreached"].is_null(), "{answer}");
        let why = answer["message"].as_str().unwrap_or_default();
        assert!(why.contains("dummy vendor refuses to provision"), "the reason its work failed: {answer}");
    }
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
    let server =
        Server::new(SocketVerbs::new(DaemonEndpoint::Local(fleet.socket.clone()), Default::default()), Context::default(), Caller::User);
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
