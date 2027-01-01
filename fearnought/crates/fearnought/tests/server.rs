//! The server with the test feeder: synthetic conversations only, as the
//! repo is public.
mod common;

#[cfg(unix)]
use std::future::pending;
use std::io::{ErrorKind, Read};
use std::net::TcpListener;
use std::thread;
use std::time::{Duration, Instant};

use common::{is_text, prompt, settle, test_feeder, test_feeder_path, waker, Served, Watcher, WITHIN};
use conversation_events::{Capabilities, FileKind, Hello, Root, TaskOutput};
#[cfg(unix)]
use fearnought::{serve, Options};
use fearnought_client::{Connection, Output, PostStatus, Update};
use reqwest::Method;
#[cfg(unix)]
use reqwest::Request;
#[cfg(unix)]
use rigging_http_client::{ChannelLabel, HttpClient, ReqwestHttpClient};
use serde_json::{from_slice, from_value, json, Value};
#[cfg(unix)]
use tokio::{
    sync::oneshot,
    time::{pause, resume},
};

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

// Behaviour (#5547): feeders are controlled on the control socket and nowhere
// else. The conversation socket, by which a conversation is read and joined,
// answers every such request as any route it doesn't know, and does nothing of
// it; so does a server given no control socket, whose feeders are those it was
// started with. The control socket serves no conversation.
#[test]
fn feeders_are_controlled_on_the_control_socket_alone() {
    for controlled in [true, false] {
        let feeders = [test_feeder("--thread t1")];
        let served = if controlled { Served::start(&feeders, &[]) } else { Served::uncontrolled(&feeders) };
        served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
        let on = |socket, method, path, body| served.ask(socket, method, path, body);
        let unknown = on(&served.socket, Method::GET, "/no-such-route", None);
        assert_eq!(unknown.0, 404);
        let added = json!({"argv": [test_feeder_path(), "--thread", "t2"], "until": "declared"});
        for (method, path, body) in
            [(Method::GET, "/feeders", None), (Method::POST, "/feeders", Some(added)), (Method::DELETE, "/feeders/1", None)]
        {
            assert_eq!(on(&served.socket, method.clone(), path, body), unknown, "{method} {path}, controlled: {controlled}");
        }
        let endpoint = served.endpoint();
        let mut watcher = Watcher::open(&endpoint, "t1");
        assert_eq!(prompt(&endpoint, "t1", "hello"), PostStatus::Accepted);
        watcher.until_event("its echo", is_text("echo: hello"));
        assert_eq!(served.get("/threads").1.as_array().unwrap().len(), 1, "no feeder was added");
        if controlled {
            assert_eq!(on(&served.control, Method::GET, "/feeders", None).1[0]["state"], "running");
            assert_eq!(on(&served.control, Method::GET, "/threads", None).0, 404);
        } else {
            #[cfg(unix)]
            assert!(!served.control.exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn each_socket_is_its_owners_alone() {
    use std::os::unix::fs::PermissionsExt;

    let served = Served::start(&[], &[]);
    for socket in [&served.socket, &served.control] {
        assert_eq!(socket.metadata().unwrap().permissions().mode() & 0o777, 0o600, "{}", socket.display());
    }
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

// A caller that lost the reply to its start asks again of the feeder it finds
// listed, and waits as the reply would have: for its thread, or its exit.
#[test]
fn a_listed_feeder_is_read_once_it_has_declared() {
    let served = Served::start(&[], &[]);
    let slow = |thread: &str, ms: &str| json!([test_feeder_path(), "--start-after", ms, "--thread", thread]);
    let (_, never) = served.post("/feeders", json!({"argv": slow("never", "60000")}));
    assert_eq!(served.get(&format!("/feeders/{}", never["id"])).1["state"], "starting", "asked for no wait");
    let (_, added) = served.post("/feeders", json!({"argv": slow("t1", "300")}));
    let (status, read) = served.get(&format!("/feeders/{}?until=declared", added["id"]));
    assert_eq!((status, read["state"].clone()), (200, json!("running")), "{read}");
    assert_eq!(read["threads"][0]["threadId"], "t1", "{read}");

    let (_, exiting) = served.post("/feeders", json!({"argv": ["sh", "-c", "exit 4"]}));
    let (_, read) = served.get(&format!("/feeders/{}?until=declared", exiting["id"]));
    assert_eq!(read["state"], "exited", "{read}");
    assert_eq!(served.get("/feeders/99").0, 404);
    // Not left asleep where a feeder doesn't die with its server.
    assert_eq!(served.delete("/feeders/1").0, 200);
}

// Asked to wait for a feeder's exit, the server answers as it exits and not before, and at once
// for one that has.
#[test]
fn a_feeders_exit_is_told_as_it_exits() {
    let served = Served::start(&[], &[]);
    let (_, added) = served.post("/feeders", json!({"argv": [test_feeder_path(), "--thread", "t1"], "until": "declared"}));
    let exit = format!("/feeders/{}?until=exited", added["id"]);
    thread::scope(|scope| {
        let told = scope.spawn(|| served.get(&exit).1);
        thread::sleep(Duration::from_millis(200));
        assert!(!told.is_finished(), "told while it runs");
        assert_eq!(served.delete(&format!("/feeders/{}", added["id"])).0, 200);
        assert_eq!(told.join().expect("told")["why"], "it was stopped");
    });
    assert_eq!(served.get(&exit).1["state"], "exited");
}

// A feeder slow to start is listed starting with no thread; asked to wait,
// the reply lists the thread it declared, which then takes a run at once.
// One that exits first is listed exited, with what it said last.
#[test]
fn a_feeder_added_until_declared_is_answered_once_its_thread_is() {
    let served = Served::start(&[], &[]);
    let slow = |thread: &str, ms: &str| json!([test_feeder_path(), "--start-after", ms, "--thread", thread]);
    // Far slower than any reply, so the reply without the wait is never late enough to list it.
    let (status, added) = served.post("/feeders", json!({"argv": slow("early", "60000")}));
    assert_eq!(status, 201, "{added}");
    assert_eq!((added["state"].clone(), added["threads"].clone()), (json!("starting"), json!([])));
    let (status, added) = served.post("/feeders", json!({"argv": slow("late", "300"), "until": "declared"}));
    assert_eq!(status, 201, "{added}");
    assert_eq!((added["state"].clone(), added["threads"].clone()), (json!("running"), json!([{"threadId": "late"}])));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "late");
    assert_eq!(prompt(&endpoint, "late", "hello"), PostStatus::Accepted);
    watcher.until_event("its echo", is_text("echo: hello"));
    let (status, exited) = served.post("/feeders", json!({"argv": ["sh", "-c", "echo not signed in >&2; exit 4"], "until": "declared"}));
    assert_eq!(status, 201, "{exited}");
    assert_eq!(exited["state"], "exited");
    // The status alone, by which Flotilla knows it; what it said is told beside it.
    assert!(exited["why"].as_str().unwrap().ends_with(": 4"), "{exited}");
    assert_eq!(exited["output"], "not signed in");
    // Not left asleep where a feeder doesn't die with its server.
    assert_eq!(served.delete("/feeders/1").0, 200);
}

#[test]
fn a_feeder_sees_the_env_it_was_added_with_and_another_does_not() {
    let served = Served::start(&[], &[]);
    let feeder = |thread: &str, env: Value| {
        let argv = [test_feeder_path(), "--thread".into(), thread.into(), "--title-env".into(), "FN_TEST_AGENT_HOME".into()];
        let (status, added) = served.post("/feeders", json!({"argv": argv, "env": env}));
        assert_eq!(status, 201, "{added}");
    };
    feeder("a", json!({"FN_TEST_AGENT_HOME": "/homes/a"}));
    feeder("b", json!({}));
    let threads = served.until("/threads", "both threads", |v| v.as_array().is_some_and(|t| t.len() == 2));
    let title = |id: &str| threads.as_array().unwrap().iter().find(|t| t["threadId"] == id).unwrap()["title"].clone();
    assert_eq!(title("a"), "/homes/a");
    assert_eq!(title("b"), "FN_TEST_AGENT_HOME unset");
}

#[test]
fn a_feeders_threads_are_listed_as_they_are_declared() {
    let served = Served::start(&[test_feeder("--thread a --thread b")], &[]);
    let threads = |feeders: &Value| feeders[0]["threads"].clone();
    let listed = served.until("/feeders", "both threads", |v| threads(v).as_array().is_some_and(|t| t.len() == 2));
    assert_eq!(threads(&listed), json!([{"threadId": "a"}, {"threadId": "b"}]));
    let endpoint = served.endpoint();
    assert_eq!(prompt(&endpoint, "b", "spawn"), PostStatus::Accepted);
    let listed = served.until("/feeders", "the subagent", |v| threads(v).as_array().is_some_and(|t| t.len() == 3));
    assert_eq!(threads(&listed)[2], json!({"threadId": "b-sub", "parent": {"threadId": "b", "toolCallId": "c1"}}));
}

#[test]
fn a_stopped_feeder_ends_its_open_run_and_its_threads_stay_readable() {
    let served = Served::start(&[test_feeder("--thread t1 --history 1"), test_feeder("--thread t2")], &[]);
    served.until("/threads", "both threads", |v| v.as_array().is_some_and(|t| t.len() == 2));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "t1");
    assert_eq!(prompt(&endpoint, "t1", "hang"), PostStatus::Accepted);
    watcher.until_event("the run open", |e| e["type"] == "RunStarted" && e["runId"] == "r1");
    let (status, stopped) = served.delete("/feeders/1");
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(stopped["state"], "exited");
    let error = watcher.until_event("the run's error", |e| e["type"] == "RunError");
    assert_eq!(error["code"], "feeder_exited");
    let mut late = Watcher::open(&endpoint, "t1");
    late.until_event("its history", is_text("answer 1"));
    assert_eq!(served.get("/feeders").1[1]["state"], "running");
    assert_eq!(served.delete("/feeders/9").0, 404);
    assert_eq!(served.delete("/feeders/1").0, 200);
}

// Behaviour (#5924): a feeder and what it started end when it is stopped, and when its server is
// killed outright, which leaves the server nothing to do about it.
#[test]
fn a_feeder_and_its_child_end_with_a_stop_and_with_their_server() {
    let test = TcpListener::bind("127.0.0.1:0").unwrap();
    let feeder = test_feeder(&format!("--with-child {}", test.local_addr().unwrap()));
    for stopped in [true, false] {
        let served = Served::start(std::slice::from_ref(&feeder), &[]);
        let connections = [(); 2].map(|()| test.accept().unwrap().0);
        if stopped {
            assert_eq!(served.delete("/feeders/1").1["why"], "it was stopped");
        } else {
            // Its drop kills it.
            drop(served);
        }
        for mut connection in connections {
            connection.set_read_timeout(Some(WITHIN)).unwrap();
            // Windows resets the connection of a process it ends.
            let ended = match connection.read(&mut [0]) {
                Ok(read) => read == 0,
                Err(error) => error.kind() == ErrorKind::ConnectionReset,
            };
            assert!(ended, "a process outlived its {}", if stopped { "stop" } else { "server" });
        }
    }
}

#[cfg(unix)]
#[test]
fn a_feeder_that_ignores_term_is_killed_after_the_grace() {
    let served = Served::start(&[test_feeder("--thread t1 --ignore-term")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let (status, stopped) = served.delete("/feeders/1");
    assert_eq!(status, 200, "{stopped}");
    assert_eq!(stopped["state"], "exited");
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
    // The feeder writes its thread's status after its history.
    served.until("/threads/t1/events?before=9000000000000000", "the whole history", |v| v.to_string().contains("\"idle\""));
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
    let output: TaskOutput = from_value(tasks["snapshot"][0]["output"].clone()).unwrap();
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
    // Its root would search, but a feeder that takes no controls can't.
    let root = Root { path: "/w".into(), ..Root::default() };
    assert_eq!(hello_of(&watcher).capabilities.unwrap(), Capabilities { roots: vec![root], ..Capabilities::default() });
    assert_eq!(prompt(&endpoint, "log", "hello"), PostStatus::Failed(json!({"error": "thread log takes no input"}).to_string()));
    assert_eq!(served.post("/threads/log/stop", json!({})).0, 409);
    assert_eq!(served.get("/threads/log/files?q=x").0, 409);
}

#[test]
fn a_queued_prompt_is_withdrawn_through_its_feeder() {
    let served = Served::start(&[test_feeder("--thread t1"), test_feeder("--thread t2 --no-withdraw")], &[]);
    served.until("/threads", "both threads", |v| v.as_array().is_some_and(|t| t.len() == 2));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "t1");
    watcher.until("a hello", |seen| seen.iter().any(|u| matches!(u, Update::Hello(_))));
    assert!(hello_of(&watcher).capabilities.unwrap().withdraw);
    assert_eq!(prompt(&endpoint, "t1", "hang"), PostStatus::Accepted);
    let queued = json!({"mode": "queue", "messages": [{"id": "q1", "role": "user", "content": "later"}]});
    assert_eq!(served.post("/threads/t1/run", queued).0, 202);
    let withdraw = |thread: &str, message: &str| served.post(&format!("/threads/{thread}/withdraw"), json!({"messageId": message}));
    // Through the client, as Wheelhouse reads it.
    let withdrawn = endpoint.post("/threads/t1/withdraw", json!({"messageId": "q1"}).to_string().into_bytes());
    let deadline = Instant::now() + WITHIN;
    while withdrawn.status() == PostStatus::Sending && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(withdrawn.status(), PostStatus::Accepted);
    assert_eq!(from_slice::<Value>(&withdrawn.reply().unwrap()).unwrap(), json!({"withdrawn": true}));
    assert_eq!(withdraw("t1", "q1"), (200, json!({"withdrawn": false})));
    assert_eq!(withdraw("t1", "nowhere"), (200, json!({"withdrawn": false})));
    assert_eq!(withdraw("t2", "q1"), (409, json!({"error": "thread t2 can't withdraw a queued prompt"})));
    assert_eq!(withdraw("t3", "q1").0, 404);
    assert_eq!(served.post("/threads/t1/stop", json!({})), (200, json!({"stopped": true})));
    assert_eq!(prompt(&endpoint, "t1", "after"), PostStatus::Accepted);
    watcher.until_event("a run after the stop", is_text("echo: after"));
}

fn run_of(id: &str, content: &str) -> Value {
    json!({"messages": [{"id": id, "role": "user", "content": content}]})
}

/// The user messages the first thread shows, by id and in order.
fn shown(served: &Served) -> Vec<String> {
    let page = served.get(&format!("/threads/t1/events?before={}&limit=500", u64::MAX)).1;
    let events = page["events"].as_array().unwrap().iter();
    events.filter(|e| e["type"] == "TextMessageStart" && e["role"] == "user").map(|e| e["messageId"].as_str().unwrap().to_owned()).collect()
}

fn given(served: &Served) -> Value {
    let (status, given) = served.get("/threads/t1/given");
    assert_eq!((status, &given["repeats"]), (200, &json!(true)));
    given["messages"].clone()
}

// Behaviour (#5561): a thread takes no prompt before its feeder declares it, which one resuming it does
// once its history is told: until then the server cannot tell a prompt it was given before.
#[test]
fn a_thread_takes_no_prompt_while_its_history_is_told() {
    let served = Served::start(&[test_feeder("--thread t1 --history 1 --undeclared")], &[]);
    served.until("/threads", "the thread", |v| v[0]["threadId"] == "t1");
    assert_eq!(served.post("/threads/t1/run", run_of("early", "hello")), (409, json!({"error": "thread t1 takes no input"})));
}

// Behaviour (#5561): a message offered again under its id reaches the agent
// once, whether its first run is still to be answered, waits in the queue or is
// in the thread, there from this server or from the history its feeder read
// back. The first run's answer is its repeats' answer too.
#[test]
fn a_message_offered_again_is_given_once() {
    const RUN: &str = "/threads/t1/run";
    let served = Served::start(&[test_feeder("--thread t1 --history 1")], &[]);
    served.until("/feeders", "the thread declared", |v| !v[0]["threads"].as_array().unwrap().is_empty());
    let accepted = (202, json!({"accepted": true}));

    assert_eq!(served.post(RUN, run_of("h1-u", "question 1")), accepted, "it is in the history");
    // The feeder answers a late run as its next control comes.
    let offered = |content: &str, times: usize| {
        thread::scope(|scope| {
            let offers: Vec<_> = (0..times).map(|_| scope.spawn(|| served.post(RUN, run_of(content, content)))).collect();
            served.until("/threads/t1/given", "the run given", |v| v["messages"] == json!([{"id": content, "content": content}]));
            assert_eq!(served.get("/threads/t1/files?q=x").0, 200);
            offers.into_iter().map(|offer| offer.join().unwrap()).collect::<Vec<_>>()
        })
    };
    assert_eq!(offered("late", 3), [accepted.clone(), accepted.clone(), accepted.clone()]);
    assert_eq!(offered("late no", 1), [(400, json!({"error": "too late"}))]);
    assert_eq!(given(&served), json!([]));
    assert_eq!(served.post(RUN, run_of("late", "late")), accepted, "it is in the thread");
    assert_eq!(served.post(RUN, run_of("late no", "yes")), accepted, "a refused one was not given, so it may be");

    assert_eq!(served.post(RUN, run_of("h", "hang")), accepted);
    let queued = |id: &str| json!({"mode": "queue", "messages": [{"id": id, "role": "user", "content": "later"}]});
    for id in ["q1", "q2", "q1", "q2"] {
        assert_eq!(served.post(RUN, queued(id)), accepted);
    }
    assert_eq!(given(&served), json!([{"id": "q1", "content": "later"}, {"id": "q2", "content": "later"}]));
    let withdraw = || served.post("/threads/t1/withdraw", json!({"messageId": "q1"}));
    assert_eq!([withdraw(), withdraw()], [true, false].map(|withdrawn| (200, json!({"withdrawn": withdrawn}))), "it was queued once");
    assert_eq!(given(&served), json!([{"id": "q2", "content": "later"}]));
    // A stop drops the queue, so neither was given.
    assert_eq!(served.post("/threads/t1/stop", json!({})).0, 200);
    served.until("/threads/t1/given", "nothing given once idle", |v| v["messages"] == json!([]));
    assert_eq!(served.post(RUN, run_of("q2", "at last")), accepted);
    assert_eq!(shown(&served), ["h1-u", "late", "late no", "h", "q2"]);
    assert_eq!(served.get("/threads/nope/given").0, 404);
}

// Behaviour (#5561): a run its feeder answers only after the server stopped
// waiting is refused as unanswered (504), and is still the one its repeat is
// answered by.
#[cfg(unix)]
#[tokio::test]
async fn a_run_answered_after_the_wait_for_it_is_not_given_again() {
    let dir = common::private_dir();
    let socket = dir.path().join("s.sock");
    let feeder = vec![common::test_feeder_path(), "--thread".into(), "t1".into()];
    let (listening, listens) = oneshot::channel::<()>();
    let ready = move || drop(listening);
    let bound = socket.clone();
    tokio::spawn(async move { serve(&bound, None, Options::default(), vec![feeder], ready, pending()).await.unwrap() });
    let _ = listens.await;
    let call = |method: Method, path: &str, body: Option<Value>| {
        let mut request = Request::new(method, format!("http://agent{path}").parse().unwrap());
        if let Some(body) = body {
            request.headers_mut().insert("content-type", "application/json".parse().unwrap());
            *request.body_mut() = Some(body.to_string().into());
        }
        let client = ReqwestHttpClient::local(&socket).unwrap();
        async move {
            let response = client.execute(request, &ChannelLabel::Default).await.unwrap();
            (response.status().as_u16(), from_slice::<Value>(response.body()).unwrap())
        }
    };
    while call(Method::GET, "/threads", None).await.1 == json!([]) {}
    let late = || call(Method::POST, "/threads/t1/run", Some(run_of("m", "late")));

    // The wait for the feeder is the clock's next timer, and nothing answers first.
    pause();
    assert_eq!(late().await, (504, json!({"error": "the feeder didn't answer"})));
    assert_eq!(late().await.0, 504, "its repeat waits for the same answer");
    resume();
    assert_eq!(call(Method::GET, "/threads/t1/files?q=x", None).await.0, 200, "its feeder answers it");
    assert_eq!(late().await, (202, json!({"accepted": true})));
    // A run given again would be waiting for this control.
    assert_eq!(call(Method::GET, "/threads/t1/files?q=x", None).await.0, 200);
    let page = call(Method::GET, "/threads/t1/events?before=99999999999999999", None).await.1.to_string();
    assert_eq!(page.matches("echo: late").count(), 1, "{page}");
}

// A server told to stop does so though someone waits for a feeder's exit, which its stop brings.
#[cfg(unix)]
#[tokio::test]
async fn a_wait_for_a_feeders_exit_holds_up_no_stop() {
    let dir = common::private_dir();
    let (socket, control) = (dir.path().join("s.sock"), dir.path().join("c.sock"));
    let feeder = vec![common::test_feeder_path(), "--thread".into(), "t1".into()];
    let ((listening, listens), (stop, stopping)) = (oneshot::channel::<()>(), oneshot::channel::<()>());
    let (bound, controlled) = (socket.clone(), control.clone());
    let ready = move || drop(listening);
    let stopping = async move { drop(stopping.await) };
    let server = tokio::spawn(async move { serve(&bound, Some(&controlled), Options::default(), vec![feeder], ready, stopping).await });
    let _ = listens.await;
    let request = Request::new(Method::GET, "http://agent/feeders/1?until=exited".parse().unwrap());
    let waiting = tokio::spawn(async move {
        let client = ReqwestHttpClient::local(&control).unwrap();
        client.execute(request, &ChannelLabel::Default).await.unwrap().status().as_u16()
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!waiting.is_finished(), "answered while it runs");
    drop(stop);
    assert_eq!(tokio::time::timeout(WITHIN, waiting).await.expect("answered").unwrap(), 503);
    tokio::time::timeout(WITHIN, server).await.expect("stopped").unwrap().unwrap();
}

#[test]
fn an_answer_whose_sender_lets_go_is_still_settled_by_its_feeder() {
    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let endpoint = served.endpoint();
    let mut watcher = Watcher::open(&endpoint, "t1");
    assert_eq!(prompt(&endpoint, "t1", "ask"), PostStatus::Accepted);
    let finished = watcher.until_event("the interrupt", |e| e["type"] == "RunFinished" && e["outcome"]["type"] == "interrupt");
    let interrupt = finished["outcome"]["interrupts"][0]["id"].clone();
    let answer = |decision: &str| json!({"resume": [{"interruptId": interrupt, "status": "resolved", "payload": {"decision": decision}}]});
    assert!(served.post_within("/threads/t1/run", answer("slow"), Duration::from_millis(200)).is_err(), "a slow answer given up on");
    // The feeder refuses the slow answer after its sender has gone, which
    // leaves the interrupt open for another.
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(served.post("/threads/t1/run", answer("allow")), (202, json!({"accepted": true})));
    watcher.until_event("the answer's effect", is_text("answered: allow"));
}

#[test]
fn cursors_that_are_not_seqs_are_refused_and_limits_clamped() {
    let served = Served::start(&[test_feeder("--thread t1 --history 3")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    assert_eq!(served.get("/threads/t1/events?before=abc"), (400, json!({"error": "before takes a seq"})));
    assert_eq!(served.get("/threads/t1/events?after=-1"), (400, json!({"error": "after takes a seq"})));
    let everything =
        |limit: &str| served.get(&format!("/threads/t1/events?before={}&limit={limit}", u64::MAX)).1["events"].as_array().unwrap().len();
    // Three turns of eight events, and the status document after them.
    assert_eq!([everything("0"), everything("x"), everything("99999")], [25, 25, 25]);
    assert_eq!(everything("2"), 9, "the newest turn holds two items, from its start");
    assert_eq!(served.get("/threads/nope/events?before=1").0, 404);
}

#[test]
fn a_task_output_cut_short_fails_rather_than_reading_as_whole() {
    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let output = TaskOutput { url: Some("/threads/t1/tasks/cut/output".into()), ..TaskOutput::default() };
    let (wake, woken) = waker();
    let reading = Output::open(Some(&served.endpoint()), &output, false, wake).unwrap();
    let end = loop {
        if let Some(end) = reading.take().end {
            break end;
        }
        woken.recv_timeout(WITHIN).expect("the output's end");
    };
    assert!(end.is_err(), "{end:?}");
}

#[cfg(unix)]
#[test]
fn a_watcher_too_far_behind_loses_its_stream() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    let served = Served::start(&[test_feeder("--thread t1")], &[]);
    served.until("/threads", "the thread", |v| v.as_array().is_some_and(|t| !t.is_empty()));
    let mut stream = UnixStream::connect(&served.socket).unwrap();
    stream.write_all(b"GET /threads/t1/events HTTP/1.1\r\nHost: agent\r\n\r\n").unwrap();
    // Thousands of events while this watcher reads none: more than the
    // socket and the server hold for it.
    assert_eq!(served.post("/threads/t1/run", json!({"messages": [{"id": "m1", "role": "user", "content": "flood"}]})).0, 202);
    thread::sleep(Duration::from_millis(500));
    stream.set_read_timeout(Some(WITHIN)).unwrap();
    // A cut stream ends cleanly, its last chunk sent, for the watcher to
    // resume; the connection itself stays open.
    let (mut body, mut chunk) = (vec![], [0; 65536]);
    while !body.ends_with(b"0\r\n\r\n") {
        let read = stream.read(&mut chunk).expect("the stream ends rather than waiting");
        assert!(read > 0, "the connection closed");
        body.extend_from_slice(&chunk[..read]);
    }
    assert!(!String::from_utf8_lossy(&body).contains("flood 19999"), "not every event reached a watcher so far behind");
}

#[cfg(unix)]
#[test]
fn a_feeder_that_closes_its_stdout_is_ended() {
    let served = Served::start(&[], &[]);
    let script = r#"echo '{"type":"Hello","contract":2}'; exec >&-; sleep 30"#;
    assert_eq!(served.post("/feeders", json!({"argv": ["sh", "-c", script]})).0, 201);
    let feeders = served.until("/feeders", "the feeder ended", |v| v[0]["state"] == "exited");
    assert_eq!(feeders[0]["why"], "it closed its stdout");
}
