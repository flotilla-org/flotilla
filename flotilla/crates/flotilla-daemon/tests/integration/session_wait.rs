//! What reaches a session flotilla did not start, and how it hears it (#5459): the news of the
//! convoys it started and the messages sent to it, through `session_wait`. Every test drives a real
//! daemon through the MCP server over its main socket and reads the tables, on virtual time.
use std::time::Duration;

use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::catalog;
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{convoy_reads::ConvoyRead, Project, RoleDefinition};
use serde_json::{json, Value};

use crate::crew_away_from_home::{away, away_with, crew_on, task, Away};
use crate::outside_sessions::{text, Agent, Ending, Fleet};
use crate::stalls_over_restarts;

/// The fleet operator's inbox, where a person hears of what no project role is declared for.
const OPERATOR: &str = "fleet:lab/role:operator";

/// One session: its connection and its conversation.
struct Session {
    agent: Agent,
    thread: &'static str,
}

impl Session {
    fn of(fleet: &Fleet, thread: &'static str, works_for: Option<&str>) -> Self {
        Self { agent: fleet.agent(works_for), thread }
    }

    async fn call(&self, tool: &str, arguments: Value) -> Value {
        self.agent.call(Some(self.thread), tool, arguments).await
    }

    /// Calls `tool`, which must succeed: its one outcome's result.
    async fn done(&self, tool: &str, arguments: Value) -> Value {
        let answer = self.call(tool, arguments).await;
        assert_eq!(answer["isError"], json!(false), "{tool}: {answer}");
        answer["structuredContent"]["outcomes"][0]["result"].clone()
    }

    /// `session_wait` with `arguments`: its events.
    async fn wait(&self, arguments: Value) -> Vec<Value> {
        let answer = self.done("session_wait", arguments).await;
        answer["events"].as_array().unwrap_or_else(|| panic!("events: {answer}")).clone()
    }

    /// Waits, naming all it has read, until an event's text holds `said`: that event. Each event on
    /// the way is added to `heard`.
    async fn hear(&self, said: &str, heard: &mut Vec<Value>) -> Value {
        let mut received = Vec::new();
        for _ in 0..40 {
            let events = self.wait(json!({ "received": received, "timeout": "180s" })).await;
            received = events.iter().map(|event| event["message"].clone()).collect();
            heard.extend(events.iter().cloned());
            if let Some(event) = events.into_iter().find(|event| event["text"].as_str().is_some_and(|text| text.contains(said))) {
                return event;
            }
        }
        panic!("nothing says `{said}`: {heard:#?}");
    }

    async fn start(&self, name: &str, script: &str) -> String {
        self.agent.start(Some(self.thread), name, script).await
    }

    /// Its address, once it has called.
    async fn address(&self, fleet: &Fleet) -> String {
        self.agent.read(Some(self.thread)).await;
        let sessions = fleet.sessions().await;
        let own = sessions.iter().find(|row| text(row, "thread_id") == self.thread);
        text(own.unwrap_or_else(|| panic!("{}: {sessions:?}", self.thread)), "address")
    }
}

/// The messages in `inbox`, wherever they stand.
async fn messages(fleet: &TestDaemon, inbox: &str) -> Vec<Row> {
    fleet.rows("message", "").await.into_iter().filter(|row| text(row, "inbox") == inbox).collect()
}

/// The message at `address`, once it is in `state`.
async fn message_in(fleet: &TestDaemon, address: &str, state: &str) -> Row {
    fleet.wait_row(state, "message", "", |row| text(row, "address") == address && text(row, "state") == state).await
}

/// The message in the person's `inbox` that says `said`, once it waits there.
async fn person_told(fleet: &TestDaemon, inbox: &str, said: &str) -> String {
    let waits = |row: &Row| text(row, "inbox") == inbox && text(row, "state") == "Pending" && row["body"].to_string().contains(said);
    text(&fleet.wait_row("the person is told", "message", "", waits).await, "address")
}

fn said(event: &Value) -> &str {
    event["text"].as_str().unwrap_or_default()
}

// Behaviour (#5459): two sessions flotilla did not start each start a convoy, and each hears only
// its own: the question its crew asks, which it answers at the one address the event names, then
// the end with its report. Both were listening, so no person is told of either question.
#[tokio::test(start_paused = true)]
async fn each_session_hears_only_what_its_own_convoys_come_to() {
    let fleet = Fleet::start().await;
    let hears = |thread: &'static str, name: &'static str, asks: &'static str, asked: &'static str| {
        let session = Session::of(&fleet, thread, Some("robert"));
        async move {
            let convoy = session.start(name, &format!("reporter ask={asks}")).await;
            let mut heard = Vec::new();
            let question = session.hear(asked, &mut heard).await;
            assert_eq!(question["needs_answer"], question["message"], "answered at its own address: {question}");
            assert!(question["from"].as_str().is_some_and(|from| from.ends_with("/role:worker")), "from the crew that asks: {question}");
            assert!(!said(&question).contains("flotilla verb run"), "one way to answer: {question}");
            session.done("message_answer", json!({"subject": question["needs_answer"], "text": format!("{name} looks in main.rs.")})).await;
            let ended = session.hear("landed: report follows", &mut heard).await;
            assert_eq!(ended["from"], json!("started-convoys"), "{ended}");
            assert!(ended["needs_answer"].is_null(), "{ended}");
            assert!(said(&ended).contains(&format!("{name} looks in main.rs.")), "the report says what it was told: {ended}");
            assert_eq!(heard.len(), 2, "one question and one end: {heard:#?}");
            assert!(heard.iter().all(|event| said(event).contains(&convoy)), "only its own: {heard:#?}");
        }
    };
    tokio::join!(hears("one", "first", "Which-file?", "Which file?"), hears("two", "second", "Which-crate?", "Which crate?"));
    assert_eq!(messages(&fleet.fleet, OPERATOR).await, Vec::<Row>::new(), "no person was asked");
}

// Behaviour (#5459): a wait's answer is no receipt. A message whose answer the harness lost is
// returned by the next wait, marked `again`, and stays until the session names it in `received`,
// which writes the one receipt; then no wait returns it. A wait that is dropped while nothing has
// come takes nothing with it.
#[tokio::test(start_paused = true)]
async fn a_message_is_returned_until_the_session_says_it_read_it() {
    let fleet = Fleet::start().await;
    let (session, sender) = (Session::of(&fleet, "one", None), Session::of(&fleet, "two", None));
    let address = session.address(&fleet).await;
    let dropped = tokio::time::timeout(Duration::from_secs(10), session.wait(json!({}))).await;
    assert!(dropped.is_err(), "nothing waits yet: {dropped:?}");
    let sent = sender.done("session_send", json!({"subject": address, "text": "The build is green."})).await;

    let [first] = session.wait(json!({})).await.try_into().expect("the message");
    assert_eq!((&first["message"], said(&first)), (&sent["message"], "The build is green."), "{first}");
    assert_eq!(first["from"], json!(sender.address(&fleet).await), "{first}");
    assert!(first["again"].is_null() && first["needs_answer"].is_null(), "{first}");
    let [second] = session.wait(json!({})).await.try_into().expect("the same message");
    assert_eq!((&second["message"], &second["again"]), (&sent["message"], &json!(true)), "{second}");

    let began = tokio::time::Instant::now();
    assert_eq!(session.wait(json!({"received": [sent["message"]], "timeout": "20s"})).await, Vec::<Value>::new());
    assert_eq!(began.elapsed().as_secs(), 20, "with nothing waiting it waits its whole timeout");
    message_in(&fleet.fleet, sent["message"].as_str().expect("an address"), "Settled").await;
}

// Behaviour (#5459): a daemon that restarts while messages wait loses none: the session's next call
// after it is answered with them. A question asked before the restart is asked once, goes to a person
// too when the session does not take it, and is still the session's to answer.
#[tokio::test(start_paused = true)]
async fn what_waited_over_a_restart_is_returned_after_it() {
    let fleet = Fleet::start().await;
    let (session, sender) = (Session::of(&fleet, "one", Some("robert")), Session::of(&fleet, "two", None));
    session.start("asking", "reporter ask=Which-file?").await;
    let address = session.address(&fleet).await;
    sender.done("session_send", json!({"subject": address, "text": "Before the restart."})).await;
    let question = |row: &Row| text(row, "inbox") == address && row["body"].to_string().contains("Which file?");
    let question = text(&fleet.fleet.wait_row("the question", "message", "", question).await, "address");

    let fleet = fleet.restarted().await;
    let events = session.wait(json!({})).await;
    assert_eq!(events.iter().map(|event| event["message"].clone()).collect::<Vec<_>>().len(), 2, "{events:#?}");
    assert!(events.iter().any(|event| said(event) == "Before the restart."), "{events:#?}");
    person_told(&fleet.fleet, OPERATOR, "Which file?").await;
    message_in(&fleet.fleet, &question, "Pending").await;
    session.done("message_answer", json!({"subject": question, "text": "Look in main.rs."})).await;
    let mut heard = Vec::new();
    let ended = session.hear("landed: report follows", &mut heard).await;
    assert!(said(&ended).contains("Look in main.rs."), "{ended}");
    let asked = messages(&fleet.fleet, &address).await.iter().filter(|row| row["body"].to_string().contains("Which file?")).count();
    assert_eq!(asked, 1, "asked once");
}

// Behaviour (#5459, #5484): a question that has reached its second supervising crew when the daemon
// restarts goes on up its ladder from there: each supervisor, the session and the person are asked once, and the session's
// answer still reaches the crew.
#[tokio::test(start_paused = true)]
async fn a_question_a_supervisor_holds_too_is_asked_of_each_once_over_a_restart() {
    let fleet = Fleet::of(stalls_over_restarts::fleet().await).await;
    let session = Session::of(&fleet, "one", Some("robert"));
    session.start("asking", "reporter ask=Which-file?").await;
    let address = session.address(&fleet).await;
    let supervisor = |role: &str| format!("/convoy:{}/", fleet.fleet.convoy_of(role).launch.name.replace('#', "%23"));
    let supervisors = ["first", "second"].map(supervisor);
    let asks = |row: &Row| row["body"].to_string().contains("Which file?");
    fleet.fleet.wait_row("the second is asked", "message", "", |row| asks(row) && text(row, "inbox").contains(&supervisors[1])).await;
    let copy = fleet.fleet.wait_row("the session is asked", "message", "", |row| asks(row) && text(row, "inbox") == address).await;

    let fleet = fleet.restarted().await;
    person_told(&fleet.fleet, OPERATOR, "Which file?").await;
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    let mut asked: Vec<_> = fleet.fleet.rows("message", "").await.iter().filter(|row| asks(row)).map(|row| text(row, "inbox")).collect();
    for inbox in [&supervisors[0], &supervisors[1], &address, OPERATOR] {
        assert_eq!(asked.extract_if(.., |asked| asked.contains(inbox)).count(), 1, "{inbox} is asked once");
    }
    assert_eq!(asked, Vec::<String>::new(), "nobody else is");
    session.done("message_answer", json!({"subject": text(&copy, "address"), "text": "Look in main.rs."})).await;
    let ended = session.hear("landed: report follows", &mut Vec::new()).await;
    assert!(said(&ended).contains("Look in main.rs."), "{ended}");
}

// Behaviour (#5459): a question no wait of the session's takes is a person's too, within the few
// seconds a quiet supervisor is given: a connection alone is not listening. Whoever answers first
// answers for both, and the other's copy closes.
#[tokio::test(start_paused = true)]
async fn a_question_nobody_waits_for_goes_to_a_person_and_the_first_answer_closes_both() {
    let fleet = Fleet::start().await;
    let session = Session::of(&fleet, "one", Some("robert"));
    let address = session.address(&fleet).await;
    for (name, script, asks, by_person) in
        [("by-person", "reporter ask=Which-file?", "Which file?", true), ("by-session", "reporter ask=Which-crate?", "Which crate?", false)]
    {
        session.start(name, script).await;
        let in_session = |row: &Row| text(row, "inbox") == address && row["body"].to_string().contains(asks);
        let copy = text(&fleet.fleet.wait_row("the session is asked", "message", "", in_session).await, "address");
        let asked = tokio::time::Instant::now();
        let persons = person_told(&fleet.fleet, OPERATOR, asks).await;
        assert!(asked.elapsed() <= Duration::from_secs(10), "within the grace: {:?}", asked.elapsed());
        message_in(&fleet.fleet, &copy, "Pending").await;
        let (answered, other) = if by_person {
            let (status, answer) =
                invoke_verb(&fleet.socket, "message.answer", &persons, json!({"text": format!("{name} looks in main.rs.")})).await;
            assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "{answer}");
            (persons, copy)
        } else {
            session.done("message_answer", json!({"subject": copy, "text": format!("{name} looks in main.rs.")})).await;
            (copy, persons)
        };
        message_in(&fleet.fleet, &answered, "Settled").await;
        message_in(&fleet.fleet, &other, "Dropped").await;
        let mut heard = Vec::new();
        let ended = session.hear("landed: report follows", &mut heard).await;
        assert!(said(&ended).contains(&format!("{name} looks in main.rs.")), "{ended}");
        assert_eq!(heard.len(), 1, "the closed question is no news: {heard:#?}");
        session.done("message_acknowledge", json!({"subject": ended["message"]})).await;
    }
}

// Behaviour (#5459): a session that was handed a question and never says it read it, as one whose
// app closed, leaves it to a person after the two minutes a crew has to take up a turn, not sooner.
#[tokio::test(start_paused = true)]
async fn a_question_handed_to_a_session_that_never_takes_it_goes_to_a_person_later() {
    let fleet = Fleet::start().await;
    let session = Session::of(&fleet, "one", Some("robert"));
    session.start("asking", "reporter ask=Which-file?").await;
    session.hear("Which file?", &mut Vec::new()).await;
    let handed = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(messages(&fleet.fleet, OPERATOR).await, Vec::<Row>::new(), "the session is given time to take it");
    person_told(&fleet.fleet, OPERATOR, "Which file?").await;
    let later = handed.elapsed();
    assert!((Duration::from_secs(110)..Duration::from_secs(150)).contains(&later), "about two minutes: {later:?}");
}

// Behaviour (#5459): the person a session's question goes to is the one it works for, else whoever
// the project's charter says holds its operator role.
#[tokio::test(start_paused = true)]
async fn a_session_that_works_for_nobody_leaves_its_questions_to_the_projects_operator() {
    let fleet = Fleet::start().await;
    let mut project = fleet.fleet.get::<Project>(catalog::FLEET_PROJECT).await.expect("the project").spec;
    let holder = RoleDefinition { principal: Some("person:alice".into()), ..Default::default() };
    project.role_definitions.insert("operator".into(), holder);
    fleet.fleet.apply::<Project>(catalog::FLEET_PROJECT, project).await;
    let operator = format!("project:{}/role:operator", catalog::FLEET_PROJECT);
    for (thread, works_for, inbox) in [("one", None, operator.as_str()), ("two", Some("robert"), OPERATOR)] {
        let session = Session::of(&fleet, thread, works_for);
        session.start(thread, &format!("reporter ask=Which-file-for-{thread}?")).await;
        person_told(&fleet.fleet, inbox, &format!("Which file for {thread}?")).await;
    }
}

/// The host sessions are on, and the one their project is homed at.
async fn two_hosts() -> (Fleet, TestDaemon) {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start().await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    (Fleet::of(here).await, there)
}

// Behaviour (#5459): a session on one host starts a convoy in a project homed at another. Its wait,
// on its own host, is answered the convoy's question, no person hears it as the session was
// listening, its answer reaches the crew, and its wait is then answered the end with the report.
#[tokio::test(start_paused = true)]
async fn a_session_hears_a_convoy_held_on_another_host() {
    let (here, there) = two_hosts().await;
    let session = Session::of(&here, "one", None);
    session.start("asking", "reporter ask=Which-file?").await;
    assert_eq!(text(&here.convoy("asking").await, "resource.home"), there.home(), "homed at its project's home");
    let mut heard = Vec::new();
    let question = session.hear("Which file?", &mut heard).await;
    session.done("message_answer", json!({"subject": question["needs_answer"], "text": "Look in main.rs."})).await;
    let ended = session.hear("landed: report follows", &mut heard).await;
    assert!(said(&ended).contains("Look in main.rs."), "{ended}");
    assert_eq!(heard.len(), 2, "{heard:#?}");
    assert_eq!(messages(&there, OPERATOR).await, Vec::<Row>::new(), "the session was listening");
}

// Behaviour (#6138): the home of a convoy asks the home of the session that started it whether the session was
// handed the convoy's question. It was, so a person hears the question only once the session has not taken it up
// for two minutes, as where both have one home.
#[tokio::test(start_paused = true)]
async fn a_question_handed_to_a_session_on_another_host_is_left_to_it_as_long() {
    let (here, there) = two_hosts().await;
    let session = Session::of(&here, "one", Some("robert"));
    session.start("asking", "reporter ask=Which-file?").await;
    session.hear("Which file?", &mut Vec::new()).await;
    let handed = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(messages(&there, OPERATOR).await, Vec::<Row>::new(), "the session is given time to take it");
    person_told(&there, OPERATOR, "Which file?").await;
    let later = handed.elapsed();
    assert!((Duration::from_secs(110)..Duration::from_secs(150)).contains(&later), "about two minutes: {later:?}");
}

// Behaviour (#5459): a session's own message is answered to it: the reply is an event of its next
// wait, naming the message it answers. A person may send to a session as an agent may.
#[tokio::test(start_paused = true)]
async fn a_reply_to_a_message_the_session_sent_comes_back_to_it() {
    let fleet = Fleet::start().await;
    let (one, two) = (Session::of(&fleet, "one", None), Session::of(&fleet, "two", None));
    let (one_at, two_at) = (one.address(&fleet).await, two.address(&fleet).await);
    let asked = one.done("session_send", json!({"subject": two_at, "text": "Which port?", "expects": "reply"})).await;
    let [question] = two.wait(json!({})).await.try_into().expect("the question");
    assert_eq!((&question["needs_answer"], &question["from"]), (&asked["message"], &json!(one_at)), "{question}");
    two.done("message_answer", json!({"subject": question["needs_answer"], "text": "8080."})).await;
    let [reply] = one.wait(json!({})).await.try_into().expect("the reply");
    assert_eq!((said(&reply), &reply["in_reply_to"]), ("8080.", &asked["message"]), "{reply}");
    assert_eq!(two.wait(json!({"timeout": "1s"})).await, Vec::<Value>::new(), "answering it was its receipt");

    let (status, sent) = invoke_verb(&fleet.socket, "session.send", &one_at, json!({"text": "Lunch."})).await;
    assert_eq!((status, &sent["outcomes"][0]["status"]), (200, &json!("done")), "{sent}");
    let [lunch] = one.wait(json!({"received": [reply["message"]]})).await.try_into().expect("the person's");
    assert_eq!((said(&lunch), &lunch["from"]), ("Lunch.", &json!("operator")), "{lunch}");
    // The inbox table serves a session's inbox as it does a crew's.
    let waiting = fleet.fleet.rows("inbox", &format!("to == {}", json!(one_at))).await;
    assert!(waiting.iter().any(|row| text(row, "address") == lunch["message"].as_str().unwrap_or_default()), "{waiting:#?}");
}

// Behaviour (#6205): a session that awaits a reply is held until it comes, over a restart of the daemon
// and with its app closed for longer than an idle session is kept. The reply is sent to the address
// it had, and waits for it there.
#[tokio::test(start_paused = true)]
async fn a_reply_awaited_over_a_restart_reaches_the_session_that_asked() {
    let fleet = Fleet::start().await;
    let (one, two) = (Session::of(&fleet, "one", None), Session::of(&fleet, "two", None));
    let (one_at, two_at) = (one.address(&fleet).await, two.address(&fleet).await);
    let asked = one.done("session_send", json!({"subject": two_at, "text": "Which port?", "expects": "reply"})).await;
    let away = async { drop(one) };
    let fleet = fleet.restarted_after(Ending::Stop, away).await;
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    two.done("message_answer", json!({"subject": asked["message"], "text": "8080."})).await;

    let one = Session::of(&fleet, "one", None);
    let [reply] = one.wait(json!({})).await.try_into().expect("the reply");
    assert_eq!((said(&reply), &reply["in_reply_to"]), ("8080.", &asked["message"]), "{reply}");
    assert_eq!(one.address(&fleet).await, one_at, "the same session");
    assert_eq!(one.wait(json!({"received": [reply["message"]], "timeout": "1s"})).await, Vec::<Value>::new());
    drop(one);
    fleet.until_gone(&one_at).await;
}

// Behaviour (#5459): `session.wait` is for a session alone. A person at a shell, and an agent whose
// harness names no conversation, are refused and pointed to the inbox, and no message of the
// person's is taken; a session cannot wait as another.
#[tokio::test(start_paused = true)]
async fn a_persons_wait_is_refused_and_takes_none_of_their_messages() {
    let fleet = Fleet::start().await;
    let document = crate::message_delivery::operator_message("waiting", OPERATOR);
    let applied = fleet.fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{applied:?}");
    let session = Session::of(&fleet, "one", None);
    let address = session.address(&fleet).await;
    let (status, refused) = invoke_verb(&fleet.socket, "session.wait", &address, json!({})).await;
    assert_eq!(status, 403, "{refused}");
    assert!(refused.to_string().contains("flotilla message inbox"), "it says where to look: {refused}");
    let unnamed = fleet.agent(None).call(None, "session_wait", json!({})).await;
    assert_eq!(unnamed["isError"], json!(true), "{unnamed}");
    assert!(unnamed.to_string().contains("flotilla message inbox"), "{unnamed}");
    let other = Session::of(&fleet, "two", None).call("session_wait", json!({"subject": address})).await;
    assert_eq!(other["isError"], json!(true), "{other}");
    let [waiting] = messages(&fleet.fleet, OPERATOR).await.try_into().expect("the person's message");
    assert_eq!(text(&waiting, "state"), "Pending", "nothing was taken: {waiting:?}");
}

// Behaviour (#5459): a session flotilla did not start waits with `session_wait` alone. Where its
// conversation is known as its tools are listed, as Claude Code's is, `convoy_wait` is not among
// them; Codex names it only in a call, which is refused naming `session_wait`. An agent with no
// conversation id has only `convoy_wait`, and keeps it.
#[tokio::test(start_paused = true)]
async fn convoy_wait_is_not_a_sessions() {
    let fleet = Fleet::start().await;
    let named = |key: &str| (key == "CLAUDE_CODE_SESSION_ID").then(|| "claude-1".to_owned());
    let claude = Agent(fleet.agent(None).0.in_conversation(flotilla_mcp::daemon::conversation_from(named)));
    let codex = Session::of(&fleet, "one", None);
    for (agent, offered) in [(&claude, false), (&codex.agent, true)] {
        let listed = agent.request("tools/list", json!({})).await;
        let tools: Vec<_> = listed["result"]["tools"].as_array().expect("tools").iter().map(|tool| tool["name"].clone()).collect();
        assert_eq!((tools.contains(&json!("convoy_wait")), tools.contains(&json!("session_wait"))), (offered, true), "{tools:?}");
    }
    let convoy = codex.start("held", "supervisor").await;
    let refused = codex.call("convoy_wait", json!({"subjects": [convoy], "timeout": "1"})).await;
    assert_eq!(refused["isError"], json!(true), "{refused}");
    assert!(refused.to_string().contains("session_wait"), "{refused}");
    let waited = fleet.agent(None).call(None, "convoy_wait", json!({"subjects": [convoy], "timeout": "1"})).await;
    assert_eq!(waited["isError"], json!(false), "{waited}");
}

// Behaviour (#5459): a started convoy whose host went before it could be placed there says why to who
// started it, once for that reason however long it waits: a session through its wait, a crew as its
// next turn.
#[tokio::test(start_paused = true)]
async fn a_refused_placement_is_told_once_to_its_starter() {
    let Away { here, there, .. } = away().await;
    let fleet = Fleet::of(there).await;
    let session = Session::of(&fleet, "one", None);
    session.start("parent", "coder await-turns=100").await;
    let parent = fleet.convoy("parent").await;
    let crew = crew_on(&fleet.fleet, &text(&parent, "resource.name"), "worker").await;
    // The host goes as the convoys are admitted to it: its last heartbeat still counts.
    drop(here);
    let Value::Object(mut child) = task("child", "reporter") else { panic!("parameters are an object") };
    child.insert("subject".into(), json!(format!("project:{}", catalog::FLEET_PROJECT)));
    crew.done("convoy.start", &format!("project:{}", catalog::FLEET_PROJECT), task("crews", "reporter")).await;
    session.done("convoy_start", Value::Object(child)).await;

    // Its last heartbeat goes stale, which nothing writes.
    let mut heard = Vec::new();
    let refused = session.hear("can't be placed yet", &mut heard).await;
    assert!(
        said(&refused).contains("is unavailable (it has gone silent)") && refused["needs_answer"].is_null(),
        "with the reason: {refused}"
    );
    let to_crew = |row: &Row| row["body"].to_string().contains("can't be placed yet") && text(row, "inbox").ends_with("/role:worker");
    fleet.fleet.wait_row("the crew is told", "message", "", to_crew).await;
    // The reason stands over another start.
    let fleet = fleet.restarted().await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    let told = fleet.fleet.rows("message", "").await;
    let told: Vec<_> =
        told.iter().filter(|row| row["body"].to_string().contains("can't be placed yet")).map(|row| text(row, "inbox")).collect();
    assert_eq!(told.len(), 2, "each starter once: {told:?}");
}

// Behaviour (#5506): a convoy whose host is another home's and full says so in `convoy.wait` at its
// own home, and its starter is told, once for each reason: the full host, then its silence. Heard from
// again, the host is what it was, which `convoy.wait` shows and nobody is told twice; once the slot is
// free the convoy is placed.
#[tokio::test(start_paused = true)]
async fn a_full_hosts_refusal_is_told_at_the_convoys_home() {
    let Away { here, there, .. } = away_with("max_vessels = 1\n", None).await;
    let fleet = Fleet::of(there).await;
    let session = Session::of(&fleet, "one", None);
    let start = |name: &str| {
        let Value::Object(mut start) = task(name, "supervisor") else { panic!("parameters are an object") };
        start.insert("subject".into(), json!(format!("project:{}", catalog::FLEET_PROJECT)));
        session.done("convoy_start", Value::Object(start))
    };
    let first = start("first").await["convoy"].as_str().expect("an address").to_owned();
    let taken = fleet.fleet.wait_row("the slot is taken", "vessel", "", |row| text(row, "state") == "Realised").await;
    let second = start("second").await["convoy"].as_str().expect("an address").to_owned();
    let refused = async |said: &str| {
        let (_, waited) = invoke_verb(&fleet.socket, "convoy.wait", &second, json!({ "timeout": "0" })).await;
        let refusal = &waited["outcomes"][0]["result"]["convoys"][0]["refusal"];
        assert!(refusal.as_str().is_some_and(|refusal| refusal.contains(said)), "{waited}");
    };
    const FULL: &str = "placement refused on host `here`: all 1 of its vessel slots are leased";
    const SILENT: &str = "it has gone silent";
    let mut heard = Vec::new();
    session.hear(FULL, &mut heard).await;
    refused(FULL).await;

    TestDaemon::cut(&here, &fleet.fleet).await;
    session.hear(SILENT, &mut heard).await;
    refused(SILENT).await;
    TestDaemon::heal(&here, &fleet.fleet).await;
    let full_again = |convoy: &ConvoyRead| convoy.role() == "second" && convoy.stalls().any(|stall| stall.evidence.contains(FULL));
    fleet.fleet.wait_convoy("the host is full again", full_again).await;
    refused(FULL).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    let rows = fleet.fleet.rows("message", "").await;
    for reason in [FULL, SILENT] {
        assert_eq!(rows.iter().filter(|row| row["body"].to_string().contains(reason)).count(), 1, "{reason}: {rows:#?}");
    }

    session.done("convoy_abandon", json!({"subjects": [first], "reason": "done"})).await;
    let placed = |row: &Row| row["convoy"] != taken["convoy"] && text(row, "state") == "Realised";
    fleet.fleet.wait_row("the second is placed", "vessel", "", placed).await;
}

// Behaviour (#5459): news waits for a session whose app is closed: the convoy it started ends while
// it is gone, and when the conversation returns, later, its first wait is answered the end.
#[tokio::test(start_paused = true)]
async fn a_closed_session_hears_its_news_when_it_returns() {
    let fleet = Fleet::start().await;
    let gone = Session::of(&fleet, "one", None);
    gone.start("asking", "reporter").await;
    let address = gone.address(&fleet).await;
    drop(gone);
    fleet.until(&address, "channel", "Detached").await;
    fleet.fleet.wait_row("the end is told", "message", "", |row| text(row, "inbox") == address).await;
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;

    let back = Session::of(&fleet, "one", None);
    let [ended] = back.wait(json!({})).await.try_into().expect("the end");
    assert!(said(&ended).contains("landed: report follows"), "{ended}");
    assert_eq!(back.address(&fleet).await, address, "the same session");
    assert_eq!(back.wait(json!({"received": [ended["message"]], "timeout": "1s"})).await, Vec::<Value>::new());
    drop(back);
    fleet.until_gone(&address).await;
}

// Behaviour (#5459): one wait answers with as much as fits, oldest first, and says there is more;
// the next, naming those read, answers with the rest. A timeout past the longest wait is cut, and
// the answer says so.
#[tokio::test(start_paused = true)]
async fn a_wait_answers_what_fits_and_says_there_is_more() {
    let fleet = Fleet::start().await;
    let (session, sender) = (Session::of(&fleet, "one", None), Session::of(&fleet, "two", None));
    let address = session.address(&fleet).await;
    for body in ["a", "b", "c"] {
        sender.done("session_send", json!({"subject": address, "text": body.repeat(30 * 1024)})).await;
    }
    let first = session.done("session_wait", json!({"timeout": "10m"})).await;
    assert!(first["timeout_cut"].as_str().is_some_and(|cut| cut.contains("180 seconds")), "{}", first["timeout_cut"]);
    let events = first["events"].as_array().expect("events");
    let initials = |events: &[Value]| events.iter().map(|event| said(event)[..1].to_owned()).collect::<String>();
    assert_eq!((initials(events).as_str(), &first["more"]), ("ab", &json!(true)));
    let received: Vec<_> = events.iter().map(|event| event["message"].clone()).collect();
    let rest = session.done("session_wait", json!({ "received": received })).await;
    assert_eq!((initials(rest["events"].as_array().expect("events")).as_str(), &rest["more"]), ("c", &json!(false)));
}
