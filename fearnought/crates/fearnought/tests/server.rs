//! The server with the test feeder: synthetic conversations only, as the
//! repo is public.
mod common;

use std::thread;
use std::time::Duration;

use common::{is_text, prompt, settle, test_feeder, test_feeder_path, waker, Served, Watcher, WITHIN};
use conversation_events::{Capabilities, FileKind, Hello, TaskOutput};
use fearnought_client::{Connection, Output, PostStatus, Update};
use serde_json::{json, Value};

fn hello_of(watcher: &Watcher) -> Hello {
    watcher.seen.iter().find_map(|u| if let Update::Hello(h) = u { Some(h.clone()) } else { None }).expect("a hello")
}

#[test]
fn two_feeders_are_served_at_once() {
    let served = Served::start(&[test_feeder("--thread a"), test_feeder("--thread b")], &[]);
    let listed = served.until("/threads", "both threads", |v| v.as_array().is_some_and(|t| t.len() == 2));
    let mut ids: Vec<&str> = listed.as_array().unwrap().iter().map(|t| t["threadId"].as_str().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["a", "b"]);
    assert!(listed
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["title"] == format!("Thread {}", t["threadId"].as_str().unwrap()) && t["cwd"] == "/w"));
    let endpoint = served.endpoint();
    let (mut a, mut b) = (Watcher::open(&endpoint, "a"), Watcher::open(&endpoint, "b"));
    assert_eq!(prompt(&endpoint, "a", "to a"), PostStatus::Accepted);
    assert_eq!(prompt(&endpoint, "b", "to b"), PostStatus::Accepted);
    a.until_event("a's echo", is_text("echo: to a"));
    b.until_event("b's echo", is_text("echo: to b"));
    assert!(!a.events().iter().any(is_text("echo: to b")) && !b.events().iter().any(is_text("echo: to a")));
    let feeders = served.get("/feeders").1;
    assert_eq!(feeders.as_array().unwrap().iter().map(|f| f["state"].as_str().unwrap()).collect::<Vec<_>>(), ["running", "running"]);
}

#[test]
fn a_feeder_that_exits_mid_run_ends_its_run_with_an_error() {
    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "t1");
    assert_eq!(prompt(&endpoint, "t1", "exit"), PostStatus::Accepted);
    let error = watcher.until_event("the run's error", |e| e["type"] == "RunError");
    assert_eq!(error["code"], "feeder_exited");
    let events = watcher.events();
    let at = |matches: &dyn Fn(&Value) -> bool| events.iter().rposition(matches).unwrap();
    assert!(at(&|e| e["type"] == "RunStarted") < at(&|e| e["type"] == "RunError"));
    watcher.until_event("the thread idle again", |e| {
        e["type"] == "StateSnapshot" && e["key"] == "status" && e["snapshot"] == "idle" && e["seq"].as_u64() > error["seq"].as_u64()
    });
    let PostStatus::Failed(why) = prompt(&endpoint, "t1", "again") else { panic!("input to a feeder that has exited") };
    assert!(why.contains("has exited"), "{why}");
    let mut late = Watcher::open(&endpoint, "t1");
    late.until("a hello", |seen| seen.iter().any(|u| matches!(u, Update::Hello(_))));
    let capabilities = hello_of(&late).capabilities.unwrap();
    assert!(!capabilities.input && capabilities.roots.iter().all(|r| r.search.is_none()), "{capabilities:?}");
    let feeders = served.until("/feeders", "the feeder exited", |v| v[0]["state"] == "exited");
    assert!(feeders[0]["why"].as_str().unwrap().contains('3'), "{feeders}");
}

#[test]
fn a_feeder_added_to_a_running_server_is_served() {
    let served = Served::start(&[], &[]);
    assert_eq!(served.get("/threads"), (200, json!([])));
    let (status, added) = served.post("/feeders", json!({"argv": [test_feeder_path(), "--thread", "late"]}));
    assert_eq!(status, 201, "{added}");
    served.until("/threads", "the added feeder's thread", |v| v.as_array().is_some_and(|t| t.len() == 1 && t[0]["threadId"] == "late"));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "late");
    assert_eq!(prompt(&endpoint, "late", "hello"), PostStatus::Accepted);
    watcher.until_event("its echo", is_text("echo: hello"));
    let (status, refused) = served.post("/feeders", json!({"argv": ["fearnought-no-such-feeder"]}));
    assert_eq!(status, 400, "{refused}");
    let (status, _) = served.post("/feeders", json!({"command": test_feeder("--thread later")}));
    assert_eq!(status, 201);
    served.until("/threads", "the second added feeder's thread", |v| v.as_array().is_some_and(|t| t.len() == 2));
}

#[test]
fn of_two_watchers_answering_one_interrupt_the_first_answer_wins() {
    let served = Served::start(&[test_feeder("--thread t1")], &["--page", "1"]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let (first, second) = (served.endpoint(), served.endpoint());
    let (mut one, mut two) = (Watcher::open(&first, "t1"), Watcher::open(&second, "t1"));
    assert_eq!(prompt(&first, "t1", "ask"), PostStatus::Accepted);
    let interrupted = |e: &Value| e["type"] == "RunFinished" && e["outcome"]["type"] == "interrupt";
    let finished = one.until_event("the interrupt", interrupted);
    assert_eq!(two.until_event("the interrupt, seen twice", interrupted), finished);
    let interrupt = finished["outcome"]["interrupts"][0]["id"].as_str().unwrap().to_owned();
    let answer = |decision: &str| json!({"resume": [{"interruptId": interrupt, "status": "resolved", "payload": {"decision": decision}}]});
    let (allow, deny) = (
        first.post("/threads/t1/run", answer("allow").to_string().into_bytes()),
        second.post("/threads/t1/run", answer("deny").to_string().into_bytes()),
    );
    let outcomes = [settle(allow), settle(deny)];
    let won = outcomes.iter().position(|o| *o == PostStatus::Accepted).expect("one answer taken");
    let PostStatus::Failed(why) = &outcomes[1 - won] else { panic!("both answers taken: {outcomes:?}") };
    assert!(why.contains("answered"), "{why}");
    let decision = ["allow", "deny"][won];
    for watcher in [&mut one, &mut two] {
        let resumed = watcher.until_event("the answered run", |e| e["type"] == "RunStarted" && e["input"]["resume"].is_array());
        assert_eq!(resumed["input"]["resume"][0]["payload"]["decision"], decision);
        watcher.until_event("the answer's effect", is_text(&format!("answered: {decision}")));
    }
    let PostStatus::Failed(why) = settle(first.post("/threads/t1/run", answer("allow").to_string().into_bytes())) else {
        panic!("a late answer taken")
    };
    assert!(why.contains("answered") && why.contains(decision), "{why}");
    let PostStatus::Failed(why) =
        settle(first.post("/threads/t1/run", json!({"resume": [{"interruptId": "nope", "status": "resolved"}]}).to_string().into_bytes()))
    else {
        panic!("an answer to no interrupt taken")
    };
    assert!(why.contains("no interrupt nope"), "{why}");
    // The run the answer started continues the asking turn: a snapshot
    // starts at that turn, not at the answer.
    let mut late = Watcher::open(&first, "t1");
    late.until_event("the answer, restated", is_text(&format!("answered: {decision}")));
    assert_eq!(late.events()[0]["runId"], finished["runId"], "{:#?}", late.events());
}

// The client's watch, paging, task and search calls against the real server:
// fearnought-client's protocol, served from the feeder's events.
#[test]
fn a_watcher_joins_at_a_snapshot_of_whole_turns_pages_back_and_follows() {
    let served = Served::start(&[test_feeder("--thread t1 --history 40")], &["--page", "600"]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "t1");
    watcher.until("the snapshot", |seen| seen.iter().any(|u| matches!(u, Update::Connection(Connection::Open))));
    thread::sleep(Duration::from_millis(100));
    watcher.seen.extend(watcher.watch.take());
    let snapshot = hello_of(&watcher).snapshot.expect("a snapshot for a watcher with no cursor");
    let events = watcher.events();
    assert_eq!(events[0]["type"], "RunStarted", "a snapshot starts at a turn");
    assert_eq!(events[0]["seq"].as_u64(), Some(snapshot.oldest_seq));
    assert!(snapshot.earlier_items > 0 && snapshot.earlier_items.is_multiple_of(2), "{snapshot:?}");
    watcher.watch.older(snapshot.oldest_seq, 6, Duration::ZERO);
    watcher.until("a page", |seen| seen.iter().any(|u| matches!(u, Update::Page(_))));
    let page = watcher.seen.iter().find_map(|u| if let Update::Page(p) = u { Some(p.clone()) } else { None }).unwrap().unwrap();
    assert_eq!(page.events.len(), 3 * 8, "three whole turns");
    assert_eq!(page.events.last().unwrap().seq() + 1, snapshot.oldest_seq);
    assert_eq!(page.earlier_items, snapshot.earlier_items - 6);
    assert_eq!(prompt(&endpoint, "t1", "live"), PostStatus::Accepted);
    watcher.until_event("a live event", is_text("echo: live"));
    let hello = hello_of(&watcher).capabilities.unwrap();
    assert!(hello.input && hello.commands && hello.modes == ["steer", "queue"], "{hello:?}");
    assert_eq!(hello.roots[0].search.as_deref(), Some("/threads/t1/files"));
}

#[test]
fn a_thread_the_server_does_not_have_fails_for_good() {
    let served = Served::start(&[], &[]);
    let mut watcher = Watcher::open(&served.endpoint(), "nope");
    watcher.until("failure", |seen| seen.iter().any(|u| matches!(u, Update::Connection(Connection::Failed(_)))));
    assert_eq!(watcher.seen, [Update::Connection(Connection::Failed(json!({"error": "no thread nope"}).to_string()))]);
}

#[test]
fn tasks_stop_and_stream_their_output_and_roots_search() {
    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "t1");
    assert_eq!(prompt(&endpoint, "t1", "task"), PostStatus::Accepted);
    let tasks = watcher.until_event("the task", |e| e["type"] == "StateSnapshot" && e["key"] == "tasks");
    assert_eq!(settle(endpoint.stop_task("t1", "k1")), PostStatus::Accepted);
    assert_eq!(settle(endpoint.stop_task("t1", "k2")), PostStatus::Failed(json!({"error": "no task k2"}).to_string()));
    let output: TaskOutput = serde_json::from_value(tasks["snapshot"][0]["output"].clone()).unwrap();
    let (wake, woken) = waker();
    let reading = Output::open(Some(&endpoint), &output, false, wake).unwrap();
    let mut text = String::new();
    let end = loop {
        let read = reading.take();
        text.push_str(&read.text);
        if let Some(end) = read.end {
            break end;
        }
        woken.recv_timeout(WITHIN).expect("the output");
    };
    assert_eq!((end, text.as_str()), (Ok(()), "part one\npart two\n"));
    let (status, found) = served.get("/threads/t1/files?q=lib&limit=1");
    assert_eq!((status, found), (200, json!([{"path": "src/lib.rs", "kind": "file"}])));
    let (wake, woken) = waker();
    let search = endpoint.search("/threads/t1/files", wake).unwrap();
    search.query("main", 5);
    woken.recv_timeout(WITHIN).expect("an answer");
    let matches = search.take().unwrap().matches.unwrap();
    assert_eq!(
        matches.iter().map(|m| (m.path.as_str(), m.kind)).collect::<Vec<_>>(),
        [("src/main.rs", FileKind::File), ("src", FileKind::Dir)]
    );
    assert_eq!(served.post("/threads/t1/stop", json!({})), (200, json!({"stopped": false})));
}

#[test]
fn a_watch_only_feeder_is_served_but_takes_no_input() {
    let served = Served::start(&[test_feeder("--thread log --history 2 --watch-only")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "log");
    watcher.until_event("its history", is_text("answer 2"));
    assert_eq!(hello_of(&watcher).capabilities.unwrap(), Capabilities::default());
    assert_eq!(prompt(&endpoint, "log", "hello"), PostStatus::Failed(json!({"error": "thread log takes no input"}).to_string()));
    assert_eq!(served.post("/threads/log/stop", json!({})).0, 409);
    assert_eq!(served.get("/threads/log/files?q=x").0, 409);
}
