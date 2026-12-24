//! The commands that read and drive a conversation, run as a shell runs them
//! against the real server.
mod common;

use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};

use common::{test_feeder, Served, SERVER};
use conversation_events::{read, Event};
use serde_json::{from_str, Value};

struct Ran {
    code: i32,
    out: String,
    err: String,
}

fn command(served: &Served, verb: &str, args: &[&str]) -> Command {
    let mut command = Command::new(SERVER);
    command.arg(verb).arg(&served.socket).args(args).stdin(Stdio::null());
    command
}

fn ran(served: &Served, verb: &str, args: &[&str]) -> Ran {
    let output = command(served, verb, args).output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    Ran { code: output.status.code().unwrap(), out: text(output.stdout), err: text(output.stderr) }
}

fn served(feeder: &str) -> Served {
    let served = Served::start(&[test_feeder(feeder)], &[]);
    let declared = |v: &Value| v.as_array().is_some_and(|threads| !threads.is_empty());
    served.until("/threads", "the thread", declared);
    served.until("/threads/t1/events?before=9000000000000000", "its status", |v| v.to_string().contains("\"idle\""));
    served
}

fn events(text: &str) -> Vec<Event> {
    read(text.as_bytes()).collect::<Result<_, _>>().unwrap()
}

// Each moment a conversation comes to ends a wait with its own exit code, and
// a wait for one it isn't at goes on until its timeout.
#[test]
fn a_wait_ends_with_the_code_of_the_moment_reached() {
    let served = served("--thread t1");
    assert_eq!(ran(&served, "wait", &[]).code, 0, "idle before anything is asked");
    assert_eq!(ran(&served, "send", &["ask", "--wait"]).code, 3);
    assert_eq!(ran(&served, "wait", &["--for", "failed,needs-input"]).code, 3);
    assert_eq!(ran(&served, "wait", &["--for", "idle", "--timeout", "1"]).code, 5);
    // A follow that is watching as the answer comes ends on what follows it.
    let mut follow = command(&served, "follow", &["--until", "idle"]).stdout(Stdio::piped()).spawn().unwrap();
    let mut shown = BufReader::new(follow.stdout.take().unwrap());
    let mut line = String::new();
    while !line.contains("waits on") {
        line.clear();
        assert_ne!(shown.read_line(&mut line).unwrap(), 0, "it ended before it showed what is waited on");
    }
    assert_eq!(ran(&served, "answer", &["approve"]).code, 0);
    let mut rest = String::new();
    shown.read_to_string(&mut rest).unwrap();
    assert_eq!(follow.wait().unwrap().code(), Some(0));
    assert!(rest.contains("answered: allow"), "{rest}");
    assert_eq!(ran(&served, "send", &["exit", "--wait"]).code, 4);
    let failed = ran(&served, "wait", &["--json"]);
    assert_eq!(failed.code, 4);
    assert!(matches!(&events(&failed.out)[..], [Event::RunError(_)]), "the event that says so: {}", failed.out);
}

// A page is short by default and says how to get the one before it; the pages
// so named, read back to the first, hold every item once.
#[test]
fn pages_lead_back_to_the_start_without_a_gap_or_a_repeat() {
    let served = served("--thread t1 --history 30");
    let first = ran(&served, "read", &[]);
    assert_eq!(first.out.matches("answer ").count(), 10, "{}", first.out);
    let mut before = None::<String>;
    let mut found = vec![];
    loop {
        let mut args = vec!["--json", "--items", "7"];
        args.extend(before.iter().flat_map(|seq| ["--before", seq]));
        let page = ran(&served, "read", &args);
        let page = events(&page.out);
        let Event::Hello(hello) = &page[0] else { panic!("no hello") };
        let snapshot = hello.snapshot.clone().unwrap();
        let items = page.iter().filter_map(|event| if let Event::TextMessageStart(e) = event { Some(e.message_id.clone()) } else { None });
        let items: Vec<String> = items.collect();
        assert_eq!(snapshot.earlier_items as usize, 60 - found.len() - items.len());
        found.splice(0..0, items);
        if snapshot.earlier_items == 0 {
            break;
        }
        before = Some(snapshot.oldest_seq.to_string());
    }
    let all: Vec<String> = (1..=30).flat_map(|turn| [format!("h{turn}-u"), format!("h{turn}-a")]).collect();
    assert_eq!(found, all);
}

// A queued message is waited for past the turn it is queued behind, and one
// that a stop drops is said not to have been taken, not to have gone idle.
#[test]
fn a_queued_message_dropped_by_a_stop_is_said_to_be() {
    let served = served("--thread t1");
    assert_eq!(ran(&served, "send", &["hang"]).code, 0);
    let mut queued = command(&served, "send", &["later", "--queue", "--wait"]).stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    BufReader::new(queued.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
    assert!(line.starts_with("sent"), "{line}");
    assert!(ran(&served, "list", &[]).out.starts_with("running"));
    assert_eq!(ran(&served, "stop", &["--json"]).out, "{\"stopped\":true}\n");
    assert_eq!(finished(&mut queued), 1);
    assert_eq!(ran(&served, "stop", &["--json"]).out, "{\"stopped\":false}\n");
}

// A harness may hold a message until its open question is answered, so the
// question ends the wait: going on would hang on an answer nobody was told of.
#[test]
fn a_message_sent_at_a_question_is_not_waited_for_past_it() {
    let served = served("--thread t1");
    assert_eq!(ran(&served, "send", &["ask", "--wait"]).code, 3);
    let held = ran(&served, "send", &["later", "--queue", "--wait", "--timeout", "20"]);
    assert!(held.code == 3 && held.out.contains("Run the tests?"), "{}{}", held.out, held.err);
}

fn finished(child: &mut Child) -> i32 {
    child.wait().unwrap().code().unwrap()
}

// A list has each conversation once, with what it waits on; subagents only
// when asked for. A server with several needs one named.
#[test]
fn a_list_names_each_conversation_and_what_it_waits_on() {
    let served = served("--thread t1 --thread t2");
    served.until("/threads", "both threads", |v| v.as_array().is_some_and(|threads| threads.len() == 2));
    let unnamed = ran(&served, "read", &[]);
    assert!(unnamed.code == 1 && unnamed.err.contains("t1") && unnamed.err.contains("t2"), "{}", unnamed.err);
    assert_eq!(ran(&served, "send", &["--thread", "t1", "spawn", "--wait"]).code, 0);
    assert_eq!(ran(&served, "send", &["--thread", "t2", "ask", "--wait"]).code, 3);
    let listed = |args: &[&str]| -> Vec<Value> {
        ran(&served, "list", &[&["--json"], args].concat()).out.lines().map(|line| from_str(line).unwrap()).collect()
    };
    let mains = listed(&[]);
    assert_eq!(mains.iter().map(|t| t["threadId"].as_str().unwrap()).collect::<Vec<_>>(), ["t1", "t2"]);
    assert_eq!((&mains[0]["status"], &mains[1]["status"]), (&"idle".into(), &"needs-input".into()));
    assert_eq!(mains[1]["interrupts"][0]["message"], "Run the tests?");
    assert_eq!(listed(&["--all"]).iter().filter(|t| t["threadId"] == "t1-sub").count(), 1);
}

// A server that goes says nothing of how its conversation ended, so a wait
// goes on to its timeout and says what it is waiting through.
#[test]
fn a_wait_outlives_its_server_and_says_so() {
    let served = served("--thread t1 --history 1");
    let mut wait = command(&served, "follow", &["--until", "failed", "--timeout", "3"]);
    let mut wait = wait.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // It shows its page once it has its place in the conversation.
    let mut shown = BufReader::new(wait.stdout.take().unwrap());
    assert_ne!(shown.read_line(&mut String::new()).unwrap(), 0);
    drop(served);
    let mut said = String::new();
    wait.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    assert_eq!(finished(&mut wait), 5, "{said}");
    assert_eq!(said.matches("lost its server").count(), 1, "{said}");
}

// Someone else may answer first and the agent ask for something new meanwhile:
// an answer meant for the request read is refused, and never approves the next.
#[test]
fn an_answer_to_a_request_already_answered_leaves_the_newer_one_open() {
    let served = served("--thread t1");
    let hinted = |out: &str| -> String {
        let line = out.lines().find_map(|line| line.strip_prefix("answer: ")).unwrap_or_else(|| panic!("no answer line: {out}"));
        line.split(' ').skip_while(|word| *word != "--id").nth(1).expect("it names the request").to_owned()
    };
    let first = hinted(&ran(&served, "send", &["ask", "--wait"]).out);
    assert_eq!(ran(&served, "answer", &["--id", &first, "approve"]).code, 0);
    let second = hinted(&ran(&served, "send", &["ask", "--wait"]).out);
    assert_ne!(first, second);

    let late = ran(&served, "answer", &["--id", &first, "approve"]);
    assert_eq!((late.code, late.out.as_str()), (1, ""), "{}", late.err);
    let still = ran(&served, "wait", &[]);
    assert_eq!((still.code, hinted(&still.out)), (3, second.clone()));
    let followed = ran(&served, "follow", &["--until", "needs-input"]);
    assert_eq!((followed.code, hinted(&followed.out)), (3, second));
}

// What can't be done is an error, never an exit code that reads as a moment.
#[test]
fn a_refusal_exits_with_1() {
    let served = served("--thread t1 --watch-only");
    let refused: [(&str, &[&str]); 5] =
        [("send", &["hello"]), ("send", &["hello", "--queue"]), ("answer", &["approve"]), ("stop", &[]), ("wait", &["--thread", "t9"])];
    for (verb, args) in refused {
        let ran = ran(&served, verb, args);
        assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{verb} {args:?}: {}", ran.err);
    }
}
