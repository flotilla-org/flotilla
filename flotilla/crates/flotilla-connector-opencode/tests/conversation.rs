//! An OpenCode session's log read as a conversation, over the log `session_log.rs` records: a tool
//! call, a turn stopped, a feeder killed in the middle of a turn, a subagent and a compaction.

use conversation_events::{Event, Outcome, Role, ToolStatus, COMPACTION};
use flotilla_agent_connector::{Conversation, SessionLogs, Speaker, ThreadId};
use flotilla_connector_opencode::OpenCode;
use serde_json::json;

const LOG: &str = include_str!("fixtures/conversation/opencode-2.7.0.jsonl");

fn opencode() -> &'static dyn Conversation {
    OpenCode.latest().conversation().expect("OpenCode's log is read as a conversation")
}

fn lines(log: &str) -> Vec<(u64, &[u8])> {
    let mut at = 0;
    let lines = log.split_inclusive('\n').map(|line| {
        let start = at;
        at += line.len() as u64;
        (start, line.trim_end_matches('\n').as_bytes())
    });
    lines.collect()
}

fn translated(log: &str, from: u64) -> Vec<Event> {
    let mut thread = opencode().translate(&ThreadId::new("ses_t").expect("a thread id"));
    let mut events: Vec<Event> =
        lines(log).into_iter().filter(|(at, _)| *at >= from).flat_map(|(at, line)| thread.line(at, line)).collect();
    events.extend(thread.end(log.len() as u64));
    events
}

/// What a person reading `events` is shown, a line each.
fn shown(events: &[Event]) -> Vec<String> {
    let mut shown = Vec::new();
    for event in events {
        match event {
            Event::TextMessageStart(start) => shown.push(format!("{:?}: ", start.role)),
            Event::TextMessageContent(content) => {
                let text = content.delta.lines().next().unwrap_or_default();
                // Ids and words of OpenCode's own.
                shown.last_mut().expect("its message").push_str(text.split(" sessionID").next().unwrap_or_default());
            }
            Event::ToolCallStart(start) => shown.push(format!("{}: ", start.title.as_deref().unwrap_or_default())),
            Event::ToolCallResult(result) => {
                let text = result.content.lines().next().unwrap_or_default();
                shown.last_mut().expect("its call").push_str(&format!(
                    "{:?} {}",
                    result.status,
                    text.split(" (").next().unwrap_or_default()
                ));
            }
            Event::Custom(custom) if custom.name == COMPACTION => shown.push("compaction".to_owned()),
            Event::RunFinished(run) if run.outcome == Some(Outcome::Cancelled) => shown.push("cancelled".to_owned()),
            Event::RunFinished(_) => shown.push("done".to_owned()),
            _ => {}
        }
    }
    shown
}

// Behaviour (#6072): a conversation reads back whole: each message once across a feeder killed in the
// middle of a turn, whose reply is kept and said to be cut off; a stopped turn ends cancelled.
#[test]
fn a_recorded_conversation_reads_back() {
    assert_eq!(
        shown(&translated(LOG, 0)),
        [
            "User: Remember the word heron.",
            "Assistant: OK",
            "done",
            "User: Run it.",
            "Assistant: I will run it.",
            "echo ran: Some(Ok) ran",
            "Assistant: That is done.",
            "done",
            "User: Wait.",
            "Assistant: Waiting.",
            "cancelled",
            "User: Wait.",
            "System: OpenCode ended before this was finished. What it was still writing may be missing.",
            "cancelled",
            "User: Go on.",
            "Assistant: OK",
            "done",
            "User: Delegate it.",
            "subagent: Some(Ok) The subagent is working in the background",
            "Assistant: That is done.",
            "done",
            "System: <background-result kind=\"subagent\"",
            "Assistant: OK",
            "done",
            "compaction",
            "done",
        ]
    );
}

// The shipped bytes are the whole file, so a subagent's messages are in what `flotilla session-log
// read` prints, each naming its parent; the parent's own turns leave them out.
#[test]
fn a_subagents_messages_are_in_its_parents_log_and_not_its_turns() {
    let parented = |line: &&str| serde_json::from_str::<serde_json::Value>(line).is_ok_and(|line| line["parent"].is_string());
    assert!(LOG.lines().filter(parented).any(|line| line.contains("Do the job.")), "the subagent's prompt");
    let turns = OpenCode.latest().turns(LOG.as_bytes());
    assert_eq!((turns[0].speaker, turns[0].text.as_str()), (Speaker::User, "Remember the word heron."));
    assert!(turns.iter().all(|turn| !turn.text.contains("Do the job.")), "{turns:?}");
}

#[test]
fn a_reading_begun_partway_gives_the_same_events() {
    let whole = translated(LOG, 0);
    let seqs: Vec<u64> = whole.iter().map(Event::seq).collect();
    assert!(seqs[0] >= 1 && seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
    // A reading begun inside a turn does not know its end, and says again whether one is under way.
    let told = |event: &&Event| !matches!(event, Event::StateSnapshot(_) | Event::RunFinished(_));
    let mut starts = 0;
    for (at, line) in lines(LOG).into_iter().filter(|(_, line)| opencode().start(line).is_some()) {
        starts += 1;
        let expected: Vec<_> = whole.iter().filter(told).filter(|event| event.seq() >= opencode().seq_at(at)).collect();
        assert_eq!(translated(LOG, at).iter().filter(told).collect::<Vec<_>>(), expected, "from byte {at}");
        for event in opencode().translate(&ThreadId::new("ses_t").expect("a thread id")).line(at, line) {
            let byte = opencode().byte_of(event.seq());
            assert!(byte >= at && byte < at + line.len() as u64, "{event:?}");
        }
    }
    assert!(starts > 10, "{starts} places to begin");
}

// What could not be kept, and a turn that failed, are shown as such.
#[test]
fn what_is_missing_or_failed_is_shown() {
    let failed = json!({"type": "provider.quota", "message": "Usage limit reached"});
    let log = [
        json!({"of": "ses_t", "missing": "Messages may be missing."}),
        json!({"of": "ses_t", "turn": true, "message": {"id": "msg_1", "type": "user", "text": "Go.", "time": {"created": 1}}}),
        json!({"of": "ses_t", "message": {"id": "msg_2", "type": "idle", "outcome": "failed", "error": failed, "time": {"created": 2}}}),
    ];
    let log: String = log.iter().map(|line| format!("{line}\n")).collect();
    let events = translated(&log, 0);
    assert!(matches!(&events[0], Event::TextMessageStart(start) if start.role == Role::System));
    let error = events.iter().find_map(|event| if let Event::RunError(error) = event { Some(error) } else { None }).expect("its error");
    assert_eq!((error.message.as_str(), error.code.as_deref()), ("Usage limit reached", Some("provider.quota")));
}

// A turn OpenCode ended in the middle of is over, with why, whatever it was doing: before its model
// had said anything, and while it compacted the conversation.
#[test]
fn a_turn_cut_off_ends_where_it_was() {
    let prompt = json!({"id": "msg_1", "type": "user", "text": "Go.", "time": {"created": 1}});
    let compaction = json!({"id": "msg_2", "type": "compaction", "status": "failed", "time": {"created": 2}});
    for (cut, why) in [
        (json!({"of": "ses_t", "missing": "Ended early."}), "System: Ended early."),
        (json!({"of": "ses_t", "cutOff": "Cut off.", "message": compaction}), "System: Cut off."),
    ] {
        let log = format!("{}\n{cut}\n", json!({"of": "ses_t", "turn": true, "message": prompt}));
        let mut thread = opencode().translate(&ThreadId::new("ses_t").expect("a thread id"));
        let events: Vec<Event> = lines(&log).into_iter().flat_map(|(at, line)| thread.line(at, line)).collect();
        assert_eq!(shown(&events), ["User: Go.", why, "cancelled"]);
        assert!(matches!(events.last(), Some(Event::StateSnapshot(status)) if status.snapshot == "idle"), "{events:?}");
    }
}

#[test]
fn a_call_cut_off_is_cancelled_and_an_edit_is_its_diff() {
    let tool = |name: &str, state| json!({"type": "tool", "id": name, "name": name, "state": state, "time": {"created": 1}});
    let error = json!({"type": "aborted", "message": "Tool execution interrupted"});
    let content = json!([
        tool(
            "edit",
            json!({"status": "completed", "input": {"path": "a"}, "content": [{"type": "text", "text": "Edited."}],
            "metadata": {"files": [{"file": "a", "patch": "--- a\n+++ a\n@@ -1 +1 @@\n-x\n+y\n"}]}})
        ),
        tool("shell", json!({"status": "error", "input": {"command": "sleep 9"}, "error": error})),
    ]);
    let line = json!({"of": "ses_t", "message": {"id": "msg_1", "type": "assistant", "content": content, "time": {"created": 1}}});
    let events = translated(&format!("{line}\n"), 0);
    let results = events.iter().filter_map(|event| if let Event::ToolCallResult(result) = event { Some(result) } else { None });
    let results: Vec<_> = results.map(|result| (result.status, result.media_type.as_deref(), result.content.as_str())).collect();
    assert_eq!(
        results,
        [
            (Some(ToolStatus::Ok), Some("text/x-diff"), "--- a\n+++ a\n@@ -1 +1 @@\n-x\n+y\n"),
            (Some(ToolStatus::Cancelled), Some("text/x-ansi"), "Tool execution interrupted"),
        ]
    );
}
