//! Codex's rollouts read as conversations, over recordings (`fixtures/conversation/README.md`).

use std::{
    fs,
    path::{Path, PathBuf},
};

use conversation_events::{read, Event, Outcome, ToolCallResult, ToolCallStart, ToolStatus};
use flotilla_agent_connector::{Conversation, SessionLogs, Speaker, Start, ThreadId};
use flotilla_connector_codex::Codex;
use serde_json::{json, Value};

fn codex() -> &'static dyn Conversation {
    Codex.latest().conversation().expect("Codex's rollouts are read as conversations")
}

struct Case {
    name: String,
    thread: ThreadId,
    rollout: Vec<u8>,
    directory: PathBuf,
}

fn cases() -> Vec<Case> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/conversation");
    let paths = |directory: &Path| fs::read_dir(directory).expect("a directory").map(|entry| entry.expect("an entry").path());
    let cases: Vec<Case> = paths(&fixtures)
        .filter(|path| path.is_dir())
        .map(|directory| {
            let rollout = paths(&directory).next().expect("a rollout");
            Case {
                name: directory.file_name().expect("a name").to_string_lossy().into_owned(),
                thread: ThreadId::new(rollout.file_stem().expect("a name").to_string_lossy()).expect("a thread id"),
                rollout: fs::read(&rollout).expect("a rollout"),
                directory,
            }
        })
        .collect();
    assert_eq!(cases.len(), 3);
    cases
}

/// The lines of `rollout`, each with where it starts.
fn lines(rollout: &[u8]) -> Vec<(u64, &[u8])> {
    let mut at = 0;
    let lines = rollout.split_inclusive(|byte| *byte == b'\n').map(|line| {
        let start = at;
        at += line.len() as u64;
        (start, line.strip_suffix(b"\n").unwrap_or(line))
    });
    lines.collect()
}

/// The events of `case` read from byte `from` to its end.
fn translated(case: &Case, from: u64) -> Vec<Event> {
    let mut thread = codex().translate(&case.thread);
    let mut events: Vec<Event> =
        lines(&case.rollout).into_iter().filter(|(at, _)| *at >= from).flat_map(|(at, line)| thread.line(at, line)).collect();
    events.extend(thread.end(case.rollout.len() as u64));
    events
}

fn comparable(event: &Event) -> Value {
    let mut event = serde_json::to_value(event).expect("an event");
    event["seq"] = 0.into();
    if let Some(delta) = event["delta"].as_str().filter(|_| event["type"] == "ToolCallArgs") {
        event["delta"] = serde_json::from_str(delta).expect("a call's input");
    }
    event
}

#[test]
fn a_rollout_gives_what_the_feeder_gives() {
    for case in cases().into_iter().filter(|case| !case.name.ends_with("-tui")) {
        let expected = fs::read(case.directory.with_file_name(format!("{}.events.jsonl", case.name))).expect("the case's events");
        let expected: Vec<Value> = read(&expected).map(|event| comparable(&event.expect("an event"))).collect();
        let events = translated(&case, 0);
        let read: Vec<Value> = events.iter().filter(|event| !matches!(event, Event::StateSnapshot(_))).map(comparable).collect();
        // 0.174.0 writes a command its turn's interruption ended, once it has ended.
        let late = |event: &Value| event["toolCallId"] == "call_sleep";
        assert_eq!(read.iter().filter(|event| late(event)).count(), if case.name == "codex-0.174.0" { 4 } else { 0 });
        let read: Vec<Value> = read.into_iter().filter(|event| !late(event)).collect();
        for (index, (read, expected)) in read.iter().zip(&expected).enumerate() {
            assert_eq!(read, expected, "{}: event {index}", case.name);
        }
        assert_eq!(read.len(), expected.len(), "{}", case.name);
    }
}

#[test]
fn a_seq_grows_and_names_its_line() {
    for case in cases() {
        let seqs: Vec<u64> = translated(&case, 0).iter().map(Event::seq).collect();
        assert!(seqs[0] >= 1 && seqs.windows(2).all(|pair| pair[0] < pair[1]), "{}: {seqs:?}", case.name);
        for (at, line) in lines(&case.rollout) {
            for event in codex().translate(&case.thread).line(at, line) {
                assert_eq!(codex().byte_of(event.seq()), at, "{}: {event:?}", case.name);
                assert!(event.seq() >= codex().seq_at(at) && event.seq() < codex().seq_at(at + 1), "{event:?}");
            }
        }
    }
}

// Begun at any line, one a page can begin at or not, a reading gives the events the whole one does.
#[test]
fn a_reading_begun_partway_gives_the_same_events() {
    let mut starts = 0;
    for case in cases() {
        let whole = translated(&case, 0);
        let last = codex().seq_at(case.rollout.len() as u64);
        // Whether a turn is under way is said again, and a turn cut off is ended if its start was read.
        let told = |event: &&Event| !matches!(event, Event::StateSnapshot(_)) && event.seq() < last;
        for (at, line) in lines(&case.rollout) {
            starts += usize::from(codex().start(line).is_some());
            let expected: Vec<_> = whole.iter().filter(told).filter(|event| event.seq() >= codex().seq_at(at)).collect();
            let read = translated(&case, at);
            assert_eq!(read.iter().filter(told).collect::<Vec<_>>(), expected, "{}: from byte {at}", case.name);
        }
    }
    assert!(starts > 30, "{starts} places to begin");
}

// A page begins at a turn, or at any item that is shown.
#[test]
fn every_item_shown_is_a_place_to_begin() {
    for case in cases() {
        for (at, line) in lines(&case.rollout) {
            let events = codex().translate(&case.thread).line(at, line);
            let begins = events.iter().any(|event| !matches!(event, Event::StateSnapshot(_) | Event::RunFinished(_) | Event::RunError(_)));
            assert_eq!(codex().start(line).is_some(), begins, "{}: {events:?}", case.name);
        }
    }
}

#[test]
fn a_thread_stopped_mid_turn_ends_cancelled() {
    let case = cases().into_iter().find(|case| case.name.ends_with("-tui")).expect("the terminal's");
    let events = translated(&case, 0);
    let [.., Event::RunFinished(finished), Event::StateSnapshot(status)] = events.as_slice() else { panic!("{events:#?}") };
    assert_eq!((finished.outcome.as_ref(), &status.snapshot), (Some(&Outcome::Cancelled), &json!("idle")));
}

#[test]
fn a_recorded_threads_turns_are_what_was_said() {
    for case in cases().into_iter().filter(|case| !case.name.ends_with("-tui")) {
        let turns = Codex.latest().turns(&case.rollout);
        let said: Vec<_> = turns.iter().map(|turn| (turn.speaker, turn.text.as_str())).collect();
        assert_eq!(
            said,
            [
                (Speaker::User, "Look around and take a note."),
                (Speaker::Assistant, "I will look at the directory.\n\nDone."),
                (Speaker::User, "Wait a while.\n\nGo on."),
                (Speaker::Assistant, "OK"),
                (Speaker::User, "Fail now."),
            ],
            "{}",
            case.name
        );
    }
}

fn line(record: Value) -> Vec<Event> {
    codex().translate(&ThreadId::new("t").expect("a thread id")).line(0, record.to_string().as_bytes())
}

/// The call that `item` is shown as.
fn call(item: Value) -> (ToolCallStart, ToolCallResult) {
    let events = line(json!({"type": "event_msg", "payload": {"type": "item_completed", "turn_id": "u", "item": item}}));
    let [Event::ToolCallStart(start), Event::ToolCallArgs(_), Event::ToolCallEnd(_), Event::ToolCallResult(result), ..] = events.as_slice()
    else {
        panic!("{events:#?}")
    };
    (start.clone(), result.clone())
}

// The kinds no recording has, as Codex's `protocol/src/items.rs` writes them.
#[test]
fn the_other_tools_are_shown_as_the_feeder_shows_them() {
    let (start, result) = call(json!({"type": "McpToolCall", "id": "m", "server": "docs", "tool": "find", "arguments": {"q": 1},
        "status": "completed", "result": {"content": [{"type": "text", "text": "a, \"b\": {"}], "isError": false}}));
    assert_eq!((start.tool_call_name.as_str(), start.title.as_deref()), ("mcpToolCall", Some("docs.find")));
    let shown: Value = serde_json::from_str(&result.content).expect("JSON");
    assert_eq!(result.content, serde_json::to_string_pretty(&shown).expect("JSON"));

    let (start, result) = call(json!({"type": "CollabAgentToolCall", "id": "c", "tool": "spawn_agent", "status": "interrupted",
        "sender_thread_id": "t", "prompt": "Read  it", "agents_states": {"a": "pending_init", "b": {"completed": "All read."}}}));
    assert_eq!(start.title.as_deref(), Some("spawnAgent: Read it"));
    assert_eq!((result.content.as_str(), result.status), ("a: pendingInit\n\nb: completed\nAll read.", Some(ToolStatus::Cancelled)));

    let (start, result) = call(json!({"type": "Extension", "kind": "web.search", "id": "w", "query": "q",
        "action": {"type": "findInPage", "url": "https://e.example", "pattern": "p"},
        "results": [{"title": "A [b]", "url": "https://e.example", "domain": "e.example", "snippet": "one\n two"}]}));
    assert_eq!(start.title.as_deref(), Some("“p” in https://e.example"));
    assert_eq!(result.content, "- [A b](https://e.example) · e.example\n  one two");

    let (start, result) = call(json!({"type": "FileChange", "id": "f", "status": "declined", "changes": {
        "/w/b": {"type": "update", "unified_diff": "@@ -1 +1 @@\n-a\n+b\n", "move_path": "/w/c"}, "/w/a": {"type": "delete", "content": "x\n"}}}));
    assert_eq!((start.title.as_deref(), result.status), (Some("/w/a, /w/b"), Some(ToolStatus::Failed)));
    assert_eq!(result.content, "--- a//w/a\n+++ b//w/a\nx\n\n--- a//w/b\n+++ b//w/b\n@@ -1 +1 @@\n-a\n+b\n\n\nMoved to: /w/c");

    let (start, _) = call(json!({"type": "ImageView", "id": "i", "path": "file:///w/a%20b.png"}));
    assert_eq!(start.title.as_deref(), Some("/w/a b.png"));
}

#[test]
fn long_output_is_cut_and_says_so() {
    let output = "é".repeat(40 * 1024);
    let (_, result) = call(json!({"type": "CommandExecution", "id": "x", "command": ["yes"], "cwd": "file:///w", "status": "completed",
        "aggregated_output": output, "exit_code": 0}));
    assert_eq!((result.content.len(), result.truncated.expect("it was cut").total_bytes), (64 * 1024, 80 * 1024));
}

// A rollout that holds only part of its thread, or holds it in an older form, says so first.
#[test]
fn a_rollout_without_the_whole_conversation_says_so() {
    for meta in [json!({"id": "t"}), json!({"id": "t", "history_mode": "paginated", "history_base": {"thread_id": "s"}})] {
        let record = json!({"type": "session_meta", "payload": meta});
        assert!(matches!(codex().start(record.to_string().as_bytes()), Some(Start::Message(_))));
        let events = line(record);
        assert!(matches!(&events[1], Event::TextMessageContent(content) if content.delta.contains("not shown here")), "{events:?}");
    }
    assert_eq!(line(json!({"type": "session_meta", "payload": {"id": "t", "history_mode": "paginated"}})), []);
}
