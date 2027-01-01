//! The `inbox` table as a client reads it: what waits on a person or an agent, what they set aside
//! and what is over. Every test drives a real daemon as an operator, on virtual time.
use crate::text;
use std::time::Duration;

use binnacle_described::{decode_json_line, DescribedSource, Scope, VerbTarget, Verbs};
use flotilla_daemon_testkit::{
    daemon::{TableWatch, TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{
    table::{Message as TableMessage, Row},
    CommandAction, CommandValue,
};
use flotilla_resources::CrewWorkPhase;
use serde_json::{json, Value};

use crate::person_push::get_page;
use crate::stalls_to_people::{a_day_unheld, earlier_builds_message, end, fleet, resume, start, worker_in, End};

/// The person's inbox.
const MINE: &str = r#"to == "operator""#;
/// What of it waits.
const WAITING: &str = r#"to == "operator" && state == "waiting""#;

/// Invokes `verb` on `subject` as the operator; its result.
pub(crate) async fn invoke(fleet: &TestDaemon, verb: &str, subject: &str, params: Value) -> Value {
    let sockets = tempfile::Builder::new().prefix("iv-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let (_, answer) = invoke_verb(&socket, verb, subject, params).await;
    answer["outcomes"][0].clone()
}

async fn done(fleet: &TestDaemon, verb: &str, subject: &str, params: Value) -> Value {
    let outcome = invoke(fleet, verb, subject, params).await;
    assert_eq!(outcome["status"], json!("done"), "{verb} {subject}: {outcome}");
    outcome["result"].clone()
}

/// What a client reading `table` and the verbs catalogue by their descriptions runs `verb` on for
/// its `row`, and what the row gives it.
async fn verb_target(fleet: &TestDaemon, table: &str, row: &Row, verb: &str) -> Option<VerbTarget> {
    let sockets = tempfile::Builder::new().prefix("iv-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let read = |table: &str, rows: &str| {
        let path = format!("/tables/{table}/rows?namespace={NAMESPACE}{rows}");
        let socket = &socket;
        async move {
            let (status, body) = get_page(socket, &path).await;
            assert_eq!(status, hyper::StatusCode::OK, "{path}: {body}");
            let messages = body.lines().map(|line| decode_json_line(line.as_bytes()).expect("a described message"));
            messages.collect::<Vec<_>>()
        }
    };
    let verbs = Verbs::new(Scope::new(NAMESPACE));
    for table in ["verbs", "verbs_params"] {
        read(table, "").await.into_iter().for_each(|message| verbs.receive(table, message));
    }
    let mut source = DescribedSource::new(table, Scope::new(NAMESPACE)).verbs(verbs);
    let its = url::form_urlencoded::byte_serialize(format!("address == {}", row["address"]).as_bytes()).collect::<String>();
    while source.poll_request().is_some() {}
    for message in read(table, &format!("&where={its}")).await {
        source.receive(message);
        while source.poll_request().is_some() {}
    }
    source.verb_target(source.row_keys()[0], verb)
}

/// The verbs catalogue's rows, as a client reads them.
pub(crate) async fn verbs(fleet: &TestDaemon) -> Vec<Row> {
    let sockets = tempfile::Builder::new().prefix("iv-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let (status, body) = get_page(&socket, &format!("/tables/verbs/rows?namespace={NAMESPACE}")).await;
    assert_eq!(status, hyper::StatusCode::OK, "{body}");
    let messages = body.lines().map(|line| serde_json::from_str::<Value>(line).expect("a table message"));
    let rows = messages.flat_map(|message| message["rows"].as_array().cloned().unwrap_or_default());
    rows.map(|row| serde_json::from_value(row).expect("a row")).collect()
}

/// The message verbs a surface offers a person on `row` of the inbox, read from the catalogue.
pub(crate) async fn offered(fleet: &TestDaemon, row: &Row) -> Vec<String> {
    let mut catalogue = rigging_verbs::Catalogue::new();
    for verb in verbs(fleet).await {
        catalogue.upsert_verb(verb.into_iter().collect()).expect("a verb");
    }
    let row = row.clone().into_iter().collect();
    let theirs = catalogue.verbs_for("message").filter(|verb| rigging_verbs::for_person(verb, &row));
    theirs.map(|verb| verb.name.clone()).collect()
}

/// The next count of `watch`: the rows that match, and those in its scope.
async fn counted(watch: &mut TableWatch) -> (u64, u64) {
    loop {
        if let TableMessage::Count { count, total, .. } = watch.next().await {
            return (count, total);
        }
    }
}

/// Waits until `watch` counts `count` rows.
async fn counts(watch: &mut TableWatch, count: u64) {
    while counted(watch).await.0 != count {}
}

/// Sends `body` from `sender` to `inbox`, expecting `expectation`: its address.
async fn send(fleet: &TestDaemon, name: &str, (sender, inbox): (&str, &str), body: &str, expectation: &str) -> String {
    let document = json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "Message",
        "metadata": { "name": name, "namespace": NAMESPACE },
        "spec": { "sender": sender, "inbox": inbox, "relation": "peer", "body": body, "expectation": { "kind": expectation } },
    });
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "{name}: {applied:?}");
    format!("{inbox}/message:{name}")
}

// Behaviour: a crew that stops is one row waiting on the person, with what to look at, and one
// more in the count its watch streams; carrying on, it is over and the count falls. Acknowledged
// while the crew is still stopped it is set aside, until the crew carries on; its next stop is a
// row of its own.
#[tokio::test(start_paused = true)]
async fn a_stopped_crew_waits_is_set_aside_and_is_over() {
    let fleet = fleet().await;
    let mut waiting = fleet.watch_table_as("inbox", &[("where", WAITING), ("count", "exact")]).await;
    assert_eq!(counted(&mut waiting).await.0, 0);

    let convoy = start(&fleet, "stops", "reporter ask=First?,Second?,Third?").await;
    let asks = |question: &'static str| move |row: &Row| text(row, "body").contains(question);
    let first = fleet.wait_row("the first stop", "inbox", WAITING, asks("First?")).await;
    counts(&mut waiting, 1).await;
    assert_eq!((text(&first, "kind"), text(&first, "waits_on")), ("stopped", "operator"), "{first:?}");
    assert!(text(&first, "subject").ends_with("/role:worker"), "it is about the crew: {first:?}");
    assert_eq!(text(&first, "title"), "First?", "it says what the crew asked, not that no governor took it: {first:?}");
    let told: Vec<_> = text(&first, "body").lines().take(3).collect();
    assert_eq!(told, [format!("{} stopped and needs you", text(&first, "place")).as_str(), "", "First?"], "who, then why: {first:?}");
    // The convoy's row says so too, for as long as the crew is stopped.
    let stalled = |stalled: bool| move |row: &Row| row["crew.stalled"] == json!(stalled);
    let row = fleet.wait_row("a stalled crew", "convoys", "", stalled(true)).await;
    assert_eq!((text(&row, "attention"), text(&row, "attention.reason")), ("needs you", "worker: First?"), "{row:?}");
    let place = text(&first, "place");
    assert!(!place.is_empty(), "a list names the crew that stopped: {first:?}");
    let evidence = first["evidence"].as_array().expect("evidence");
    let session = evidence.iter().find(|link| link["rel"] == "session").and_then(|link| link["address"].as_str()).expect("its session");
    let sessions = fleet.rows("agent_session", &format!("address == {}", json!(session))).await;
    assert_eq!(sessions.len(), 1, "the evidence opens the crew's session: {evidence:?}");
    assert!(evidence.iter().any(|link| link["rel"] == "convoy" && link["address"] == first["convoy"]), "{evidence:?}");

    let reaches = |address: String, state: &'static str| {
        let fleet = &fleet;
        async move {
            let its = format!("address == {}", json!(address));
            fleet.wait_row(state, "inbox", &its, |row| text(row, "state") == state).await
        }
    };
    let target = verb_target(&fleet, "inbox", &first, "convoy.resolve_stall").await.expect("the row offers the ruling");
    let mut ruling = json!({ "operation": "resume", "message": "Carry on." });
    ruling.as_object_mut().expect("params").extend(target.fills.into_iter().map(|(name, value)| (name, value.into())));
    done(&fleet, "convoy.resolve_stall", &target.address, ruling).await;
    reaches(text(&first, "address").to_owned(), "over").await;
    let row = fleet.wait_row("the crew carrying on", "convoys", "", stalled(false)).await;
    assert!(row["attention"].is_null() && row["attention.reason"].is_null(), "{row:?}");
    counts(&mut waiting, 0).await;

    let second = fleet.wait_row("the second stop", "inbox", WAITING, asks("Second?")).await;
    let address = text(&second, "address").to_owned();
    assert_ne!(address, text(&first, "address"));
    done(&fleet, "message.acknowledge", &address, json!({})).await;
    let aside = fleet.rows("inbox", &format!("address == {}", json!(address))).await;
    assert_eq!((text(&aside[0], "state"), text(&aside[0], "ended")), ("set aside", "acknowledged"), "{aside:?}");
    tokio::time::sleep(Duration::from_secs(60 * 60)).await;
    reaches(address.clone(), "set aside").await;
    assert!(fleet.rows("inbox", WAITING).await.is_empty(), "set aside, it is not told again while the crew stays stopped");

    resume(&fleet, &convoy).await;
    worker_in(&fleet, &convoy, CrewWorkPhase::Working).await;
    reaches(address.clone(), "over").await;
    let third = fleet.wait_row("the third stop", "inbox", WAITING, asks("Third?")).await;
    let states: Vec<_> =
        fleet.rows("inbox", MINE).await.iter().map(|row| (text(row, "address").to_owned(), text(row, "state").to_owned())).collect();
    assert_eq!(states[0], (text(&third, "address").to_owned(), "waiting".into()), "what waits comes first: {states:?}");
    assert_eq!(states.iter().filter(|(_, state)| state == "waiting").count(), 1, "{states:?}");
    assert!(states.contains(&(address, "over".into())), "the stop acknowledged before stays over: {states:?}");
}

// Behaviour: of the messages about different problems that wait together, no two have the same line,
// and each says what is asked or why its crew stopped: an escalation neither who escalated it nor
// that no supervisor took it, and an undelivered message to whom it was and what it said. The
// message itself still says who it is from.
#[tokio::test(start_paused = true)]
async fn each_waiting_line_says_what_its_problem_is() {
    // Its environment takes longer to come than a message waits for a session.
    let environment = format!("realise_delay_ms = {}", 48 * 60 * 60 * 1000);
    let resync = Duration::from_secs(7 * 24 * 60 * 60);
    let fleet = TestDaemon::builder().environment(&environment).resync(resync).start().await;
    let convoy = fleet.dispatch(catalog::CrewMix::Coder, catalog::DUMMY_FULFILMENT_KIND).await;
    // What it was started as: its record's own name says nothing to a person.
    let called = fleet.convoy(&convoy).expect("the convoy").role().to_owned();
    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project");
    let seat = |role: &str| flotilla_resources::convoy::engine::seat_address(&project, &convoy, role).expect("the seat").to_string();
    send(&fleet, "unread", ("fleet:lab/role:standing", &seat("coder")), "Read the second part.\nThen stop.", "nothing").await;
    a_day_unheld().await;

    let routing = "; no live governor for project flotilla (no matching convoy in replica view)";
    let escalated = |evidence: &str| {
        format!(
            "Escalated from coder@work in {convoy}@flotilla:\n\nSupervise stalled crew coder@work in convoy {convoy}@flotilla \
             (resource ref: {convoy}). Reason: inferred stall. Evidence: {evidence}{routing}. Resume it with guidance, convert it \
             to failed, or escalate it."
        )
    };
    let stops = [
        ("asked", escalated("Which of the two readers stays?"), "Which of the two readers stays?".to_owned()),
        ("idle", escalated("idle"), format!("Stopped without finishing {called}")),
        ("input", format!("NeedsInput{routing}"), format!("Waiting for input in {called}")),
        ("ended", escalated("session dead: exited with 1"), format!("Session ended in {called}: exited with 1")),
    ];
    for (role, body, _) in &stops {
        earlier_builds_message(&fleet, role, &convoy, role, body).await;
    }
    let mut lines: Vec<_> = stops.iter().map(|(_, _, line)| line.clone()).collect();
    lines.push(format!("Not delivered to coder in {called}: Read the second part."));
    lines.sort();
    let mut waiting = fleet.watch_table_as("inbox", &[("where", WAITING), ("count", "exact")]).await;
    counts(&mut waiting, lines.len() as u64).await;
    let rows = fleet.rows("inbox", WAITING).await;
    let mut shown: Vec<_> = rows.iter().map(|row| text(row, "title").to_owned()).collect();
    shown.sort();
    assert_eq!(shown, lines);
    let idle = rows.iter().find(|row| text(row, "body").contains("Evidence: idle")).expect("the idle crew's");
    assert!(text(idle, "body").starts_with("Escalated from coder@work") && text(idle, "body").contains(routing), "{idle:?}");
}

// Behaviour: a question waits until it is answered, whoever has received it, in a person's inbox
// and in an agent's alike; the answer is a row of its own that names the question.
#[tokio::test(start_paused = true)]
async fn a_question_waits_until_it_is_answered() {
    let fleet = fleet().await;
    let convoy = start(&fleet, "asked", "coder await-turns=9").await;
    worker_in(&fleet, &convoy, CrewWorkPhase::Working).await;
    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project");
    let seat = flotilla_resources::convoy::engine::seat_address(&project, &convoy, "worker").expect("the seat").to_string();

    let question = send(&fleet, "which", (&seat, "fleet:lab/role:operator"), "## Which file?\n\nThere are two.", "reply").await;
    let row = |address: &str| {
        let (fleet, its) = (&fleet, format!("address == {}", json!(address)));
        async move { fleet.rows("inbox", &its).await.pop().expect("the message's row") }
    };
    let asked = row(&question).await;
    assert_eq!(asked["to_person"], json!(true));
    let shown = ["kind", "title", "from", "to", "state"].map(|field| text(&asked, field).to_owned());
    assert_eq!(shown, ["question", "Which file?", seat.as_str(), "operator", "waiting"]);
    done(&fleet, "message.acknowledge", &question, json!({})).await;
    let received = row(&question).await;
    assert_eq!((text(&received, "state"), &received["ended"]), ("waiting", &Value::Null), "received, it is still unanswered");

    let reply =
        done(&fleet, "message.answer", &question, json!({ "text": "main.rs" })).await["reply"].as_str().expect("the reply").to_owned();
    let over = row(&question).await;
    assert_eq!((text(&over, "state"), text(&over, "ended")), ("over", "answered"));
    let answer = row(&reply).await;
    assert_eq!((text(&answer, "in_reply_to"), text(&answer, "to")), (question.as_str(), seat.as_str()), "{answer:?}");
    let exchange = format!("from == {0} && to == \"operator\" || from == \"operator\" && to == {0}", json!(seat));
    let said: Vec<_> = fleet.rows("inbox", &exchange).await.iter().map(|row| text(row, "address").to_owned()).collect();
    assert!(said.contains(&question) && said.contains(&reply), "their exchange holds both: {said:?}");

    let asked = send(&fleet, "status", ("fleet:lab/role:operator", &seat), "How far are you?", "reply").await;
    fleet.wait_row("its receipt", "message", "", |row| text(row, "resource.name") == asked && text(row, "state") == "Awaiting").await;
    // The answer before it reaches the crew too, by a receipt of its own that nothing orders before
    // this one's; until then it waits beside it.
    let its = format!("address == {}", json!(reply));
    fleet.wait_row("the answer's receipt", "inbox", &its, |row| text(row, "state") == "over").await;
    let theirs = format!("to == {} && state == \"waiting\"", json!(seat));
    let theirs: Vec<_> = fleet.rows("inbox", &theirs).await.iter().map(|row| text(row, "address").to_owned()).collect();
    assert_eq!(theirs, [asked.as_str()], "delivered to the agent, its question still waits on it");

    assert_eq!(offered(&fleet, &row(&question).await).await, ["message.acknowledge", "message.answer"]);
    assert_eq!(offered(&fleet, &row(&asked).await).await, [""; 0], "only the agent can take what is sent to it");
}

// Behaviour: an answer is offered where someone reads it: on a crew's message though it expects none,
// and on what the stall judge says of a stopped crew, whose crew hears it. On what a fleet role says
// for itself, and on what was withdrawn, there is nothing to type.
#[tokio::test(start_paused = true)]
async fn an_answer_is_offered_only_where_someone_reads_it() {
    let fleet = fleet().await;
    let convoy = start(&fleet, "says", "reporter ask=Which?").await;
    let stopped = fleet.wait_row("the stop", "inbox", WAITING, |row| text(row, "kind") == "stopped").await;
    assert!(text(&stopped, "sender").ends_with("/role:stall-judge"), "{stopped:?}");
    assert_eq!(offered(&fleet, &stopped).await, ["message.acknowledge", "message.answer"], "the stopped crew hears it");

    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project");
    let seat = flotilla_resources::convoy::engine::seat_address(&project, &convoy, "worker").expect("the seat").to_string();
    let me = "fleet:lab/role:operator";
    for (name, sender, body, verbs) in [
        ("note", seat.as_str(), "The tests take an hour.", &["message.acknowledge", "message.answer"][..]),
        ("fault", "fleet:lab/role:capabilities", "A token stopped refreshing.", &["message.acknowledge"][..]),
    ] {
        let sent = send(&fleet, name, (sender, me), body, "nothing").await;
        let row = fleet.wait_row(name, "inbox", WAITING, |row| text(row, "address") == sent).await;
        assert_eq!((text(&row, "expects"), offered(&fleet, &row).await), ("nothing", verbs.iter().map(|verb| verb.to_string()).collect()));
    }

    resume(&fleet, &convoy).await;
    let its = format!("address == {}", stopped["address"]);
    let over = fleet.wait_row("the stop over", "inbox", &its, |row| text(row, "state") == "over").await;
    assert_eq!(text(&over, "ended"), "withdrawn");
    assert_eq!(offered(&fleet, &over).await, ["message.acknowledge"], "withdrawn, it is no question any more: {over:?}");
}

// Behaviour: the verbs that act as the crew calling them, or as the session calling them (#5459), are
// for no person, and the daemon refuses a person one.
#[tokio::test(start_paused = true)]
async fn the_crews_own_verbs_are_for_no_person() {
    let fleet = fleet().await;
    let verbs = verbs(&fleet).await;
    let crews: Vec<_> = verbs.iter().filter(|verb| verb["crew_only"] == json!(true)).map(|verb| text(verb, "name")).collect();
    let own = ["artifact.put", "convoy.artifacts", "convoy.handoff", "convoy.promise", "convoy.retract", "convoy.stall", "convoy.submit"];
    assert_eq!(crews, [&own[..], &["project.artifact", "project.artifacts", "session.wait"]].concat());

    let convoy = start(&fleet, "crewed", "reporter ask=Which?").await;
    worker_in(&fleet, &convoy, CrewWorkPhase::Working).await;
    let stopped = fleet.wait_row("the stop", "inbox", WAITING, |row| text(row, "kind") == "stopped").await;
    let project = flotilla_address::Address::project(catalog::FLEET_PROJECT).expect("project").to_string();
    for (verb, subject) in [("convoy.artifacts", text(&stopped, "convoy")), ("project.artifacts", project.as_str())] {
        let refused = invoke(&fleet, verb, subject, json!({})).await;
        assert_eq!(refused["status"], json!("refused"), "{verb}: {refused}");
    }
}

// Behaviour: a person settles a promise by its verb, on the convoy a message row names: kept or
// retracted, with the reason, which must be given.
#[tokio::test(start_paused = true)]
async fn a_person_settles_a_promise() {
    let fleet = fleet().await;
    for (name, outcome, state) in [("kept", "keep", "kept"), ("dropped", "retract", "retracted")] {
        start(&fleet, name, "reporter ask=Which-way?").await;
        let stopped = fleet.wait_row("the stop", "inbox", WAITING, |row| text(row, "body").contains(name)).await;
        let convoy = text(&stopped, "convoy");
        let settled = |reason: &str| json!({ "promise": "template/report", "outcome": outcome, "reason": reason });
        let refused = invoke(&fleet, "convoy.settle_promise", convoy, settled(" ")).await;
        assert_eq!(refused["status"], json!("refused"), "{refused}");
        done(&fleet, "convoy.settle_promise", convoy, settled("the report was given aloud")).await;
        let explained = done(&fleet, "convoy.explain", convoy, json!({})).await.to_string();
        let explained: Value = serde_json::from_str(&explained).expect("an explanation");
        let promises = explained.pointer("/ConvoyExplanation/promises").or_else(|| explained.get("promises"));
        let promise = &promises.unwrap_or_else(|| panic!("its promises: {explained}"))[0];
        assert_eq!(promise["state"], json!(state), "{promise}");
    }
}

// Behaviour: a read says which participant, message or subject it is about; one that would have to
// look at every message is refused, saying what to name. So the listing doesn't name the inbox among
// the tables of subjects, which a surface reads whole.
#[tokio::test(start_paused = true)]
async fn a_read_that_names_no_key_is_refused() {
    let fleet = TestDaemon::builder().start().await;
    let sockets = tempfile::Builder::new().prefix("iv-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let (_, listing) = get_page(&socket, "/tables").await;
    let listing: Value = serde_json::from_str(&listing).expect("a listing");
    let inbox = listing["kinds"].as_array().expect("kinds").iter().find(|kind| kind["root"] == "inbox").expect("the inbox is listed");
    assert!(inbox.get("subjects").is_none() && inbox.get("facets").is_none(), "{inbox}");
    for served in ["", "where=state%3D%3D%22waiting%22", "sort=title&where=to%3D%3D%22operator%22"] {
        let (status, body) = get_page(&socket, &format!("/tables/inbox/rows?{served}")).await;
        assert_eq!(status, hyper::StatusCode::OK, "{served}: {body}");
    }
    for refused in ["sort=title", "where=kind%3D%3D%22fault%22"] {
        let (status, body) = get_page(&socket, &format!("/tables/inbox/rows?{refused}")).await;
        assert_eq!(status, hyper::StatusCode::BAD_REQUEST, "{refused}: {body}");
        assert!(body.contains("unsupported_filter") && body.contains("in_reply_to"), "{refused}: {body}");
    }
}

// Behaviour: a crew member's row in `crew` names a verb exactly while flotilla takes a message for
// it, and what the row gives that verb reaches that member's inbox and no other's.
#[tokio::test(start_paused = true)]
async fn each_crew_member_is_sent_messages_by_its_own_row_while_it_takes_them() {
    let fleet = fleet().await;
    let convoy = fleet.dispatch(CrewMix::CoderReviewer, DUMMY_FULFILMENT_KIND).await;
    let (coder, reviewer) = (|row: &Row| text(row, "role") == "coder", |row: &Row| text(row, "role") == "reviewer");
    let row = fleet.wait_row("the coder at work", "crew", "", |row| coder(row) && row["message_verb"].is_string()).await;
    let idle = fleet.wait_row("the reviewer's row", "crew", "", reviewer).await;
    assert_eq!((text(&idle, "phase"), &idle["message_verb"]), ("Pending", &Value::Null), "{idle:?}");
    let verb = text(&row, "message_verb").to_owned();
    let convoy_address = text(&row, "convoy").to_owned();
    let to = |role: &str| json!({ "text": "Hello.", "role": role });
    let refused = invoke(&fleet, &verb, &convoy_address, to("reviewer")).await;
    assert!(refused.to_string().contains("no active or completed crew work"), "{refused}");

    let begun = fleet.wait_row("the reviewer at work", "crew", "", |row| reviewer(row) && row["message_verb"].is_string()).await;
    let sent = |row: Row, words: &'static str| {
        let (fleet, verb) = (&fleet, verb.clone());
        async move {
            let target = verb_target(fleet, "crew", &row, &verb).await.expect("the row gives the verb what it needs");
            let mut params = json!({ "text": words });
            params.as_object_mut().expect("params").extend(target.fills.into_iter().map(|(name, value)| (name, value.into())));
            done(fleet, &verb, &target.address, params).await;
            let its = format!("to == {}", row["address"]);
            fleet.wait_row("the message", "inbox", &its, |message| text(message, "body") == words).await
        }
    };
    let sessions = fleet.rows("agent_session", "").await;
    for (row, words, other) in [(&row, "For the coder.", &begun), (&begun, "For the reviewer.", &row)] {
        assert!(sessions.iter().any(|session| session["inbox"] == row["address"]), "its session says the same inbox: {row:?}");
        let message = sent(row.clone(), words).await;
        assert_eq!(text(&message, "from"), "operator");
        let theirs = fleet.rows("inbox", &format!("to == {}", other["address"])).await;
        assert!(theirs.iter().all(|message| text(message, "body") != words), "{theirs:?}");
    }

    end(&fleet, &convoy, End::Abandoned).await;
    let left = fleet.rows("crew", "").await;
    assert!(left.is_empty(), "an ended convoy's crew takes no messages: {left:?}");
    let refused = invoke(&fleet, &verb, &convoy_address, to("coder")).await;
    assert!(refused.to_string().contains("terminal phase"), "{refused}");
}
