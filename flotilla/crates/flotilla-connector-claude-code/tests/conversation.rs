//! The recordings Fearnought's `claude-to-events.py` is held to, read by the Rust translator.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use conversation_events::{read, Event};
use flotilla_agent_connector::{Conversation, SessionLogs, Start, ThreadId};
use flotilla_connector_claude_code::ClaudeCode;

fn claude() -> &'static dyn Conversation {
    ClaudeCode.latest().conversation().expect("Claude Code's transcripts are read as conversations")
}

struct Case {
    name: String,
    thread: ThreadId,
    transcript: Vec<u8>,
    expected: Vec<Event>,
}

fn cases() -> Vec<Case> {
    // Buck names the directory: these are another project's files.
    let fixtures = env::var_os("CLAUDE_CODE_RECORDINGS").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fearnought/crates/conversation-events/fixtures/claude-code"),
        PathBuf::from,
    );
    let files = |directory: &Path| -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = fs::read_dir(directory).expect("a directory").map(|entry| entry.expect("an entry").path()).collect();
        files.sort();
        files
    };
    let cases: Vec<Case> = files(&fixtures)
        .into_iter()
        .filter(|path| path.is_dir())
        .map(|directory| {
            let transcript =
                files(&directory).into_iter().find(|path| path.extension().is_some_and(|e| e == "jsonl")).expect("a transcript");
            let events = fs::read(directory.with_extension("events.jsonl")).expect("the case's expected events");
            Case {
                name: directory.file_name().expect("a name").to_string_lossy().into_owned(),
                thread: ThreadId::new(transcript.file_stem().expect("a name").to_string_lossy()).expect("a thread id"),
                transcript: fs::read(&transcript).expect("a transcript"),
                expected: read(&events)
                    .map(|event| event.expect("an expected event"))
                    .filter(|event| !matches!(event, Event::Hello(_)))
                    .collect(),
            }
        })
        .collect();
    assert!(cases.len() >= 19, "{} cases", cases.len());
    cases
}

/// The lines of `transcript`, each with where it starts.
fn lines(transcript: &[u8]) -> Vec<(u64, &[u8])> {
    let mut at = 0;
    let lines = transcript.split_inclusive(|byte| *byte == b'\n').map(|line| {
        let start = at;
        at += line.len() as u64;
        (start, line.strip_suffix(b"\n").unwrap_or(line))
    });
    lines.collect()
}

/// The events of `transcript` read from byte `from`, to its end when `ended`.
fn translated(case: &Case, from: u64, ended: bool) -> Vec<Event> {
    let mut thread = claude().translate(&case.thread);
    let mut events: Vec<Event> =
        lines(&case.transcript).into_iter().filter(|(at, _)| *at >= from).flat_map(|(at, line)| thread.line(at, line)).collect();
    events.extend(if ended { thread.end(case.transcript.len() as u64) } else { thread.flush() });
    events
}

/// `event` as two translators that number and cite differently both write it.
fn comparable(event: &Event) -> serde_json::Value {
    let mut event = serde_json::to_value(event).expect("an event");
    event["seq"] = 0.into();
    if let Some(delta) = event["delta"].as_str().filter(|_| event["type"] == "ToolCallArgs") {
        event["delta"] = serde_json::from_str(delta).expect("a call's input");
    }
    for truncated in ["/truncated/ref", "/value/truncated/ref"] {
        if let Some(reference) = event.pointer_mut(truncated).filter(|reference| !reference.as_str().unwrap_or("").contains('/')) {
            *reference = "the line".into();
        }
    }
    event
}

// Every recording gives the events the Python translator does, but for three things: a subagent's
// own thread is not this one's; the `checklist` and `tasks` documents need the whole transcript;
// and output kept in a file beside the transcript is not read from it. It says besides when each
// turn starts and ends.
#[test]
fn the_recordings_give_their_expected_events() {
    for case in cases() {
        let mut expected: Vec<_> = case
            .expected
            .iter()
            .filter(|event| event.thread_id() == case.thread.as_str() && !matches!(event, Event::StateSnapshot(_)))
            .map(comparable)
            .collect();
        let events = translated(&case, 0, true);
        let mut read: Vec<_> = events.iter().filter(|event| !matches!(event, Event::StateSnapshot(_))).map(comparable).collect();
        if case.name == "spilled-output" {
            let spilled = |event: &serde_json::Value| event["toolCallId"] == "toolu_spill" && event["type"] == "ToolCallResult";
            let read = read.iter_mut().find(|event| spilled(event)).expect("the result");
            let expected = expected.iter_mut().find(|event| spilled(event)).expect("the result");
            assert!(read["content"].as_str().is_some_and(|content| content.contains("Preview (first 2KB)")), "{read}");
            assert_eq!(read["truncated"]["ref"], expected["truncated"]["ref"]);
            (read["content"], read["truncated"]) = (expected["content"].clone(), expected["truncated"].clone());
        }
        for (index, (read, expected)) in read.iter().zip(&expected).enumerate() {
            assert_eq!(read, expected, "{}: event {index}", case.name);
        }
        assert_eq!(read.len(), expected.len(), "{}", case.name);
    }
}

// An event's seq grows, is within its line, and stays an exact JavaScript number.
#[test]
fn a_seq_grows_and_names_its_line() {
    for case in cases() {
        let seqs: Vec<u64> = translated(&case, 0, true).iter().map(Event::seq).collect();
        assert!(seqs[0] >= 1 && seqs.windows(2).all(|pair| pair[0] < pair[1]), "{}: {seqs:?}", case.name);
        for (at, line) in lines(&case.transcript) {
            for event in claude().translate(&case.thread).line(at, line) {
                let byte = claude().byte_of(event.seq());
                assert!((at..at + line.len() as u64).contains(&byte), "{}: {event:?}", case.name);
                assert!(event.seq() >= claude().seq_at(at) && event.seq() < claude().seq_at(at + line.len() as u64 + 1), "{event:?}");
            }
        }
    }
    let last = claude().seq_at(1 << 40);
    assert!(last < 1 << 53, "a transcript of a TiB");
}

// Begun at any turn, or at the first line of any of the agent's messages, a reading gives the
// items the whole one does, each with the same seq and id; what it leaves out is only which run it
// began in.
#[test]
fn a_reading_begun_partway_gives_the_same_items() {
    let mut begun = 0;
    for case in cases() {
        let whole = translated(&case, 0, true);
        let mut message = None;
        for (at, line) in lines(&case.transcript) {
            match claude().start(line) {
                Some(Start::Turn) => message = None,
                Some(Start::Message(id)) if message.replace(id.clone()) != Some(id.clone()) => {}
                _ => continue,
            }
            begun += 1;
            let run = |event: &&Event| !matches!(event, Event::RunStarted(_) | Event::RunFinished(_) | Event::StateSnapshot(_));
            let from = claude().seq_at(at);
            let expected: Vec<_> = whole.iter().filter(run).filter(|event| event.seq() >= from).collect();
            let read = translated(&case, at, true);
            let read: Vec<_> = read.iter().filter(run).collect();
            // At the end each call left open is cancelled: one from before the reading began is not known.
            let known = |event: &&&Event| read.contains(event) || event.seq() < claude().seq_at(case.transcript.len() as u64);
            assert_eq!(read, expected.iter().filter(known).copied().collect::<Vec<_>>(), "{}: from byte {at}", case.name);
        }
    }
    assert!(begun > 60, "{begun} places to begin");
}

/// One line's events, from a transcript's start.
fn line(record: serde_json::Value) -> Vec<Event> {
    claude().translate(&ThreadId::new("t").expect("a thread id")).line(0, record.to_string().as_bytes())
}

// The turn's state is said as it changes: running from a prompt, idle once the agent stops for
// anything but a call, and after an interrupt or a command Claude Code ran itself.
#[test]
fn a_turns_start_and_end_are_said() {
    let said = |records: &[serde_json::Value]| -> Vec<String> {
        let mut thread = claude().translate(&ThreadId::new("t").expect("a thread id"));
        let events = records.iter().enumerate().flat_map(|(at, record)| thread.line(at as u64 * 10_000, record.to_string().as_bytes()));
        events
            .filter_map(|event| match event {
                Event::StateSnapshot(state) => Some(state.snapshot.as_str().expect("a status").to_owned()),
                _ => None,
            })
            .collect()
    };
    let user = |text: &str| serde_json::json!({"type": "user", "uuid": text, "message": {"content": text}});
    let agent = |stop: &str, block: serde_json::Value| serde_json::json!({"type": "assistant", "message": {"id": "m", "stop_reason": stop, "content": [block]}});
    let call = serde_json::json!({"type": "tool_use", "id": "c", "name": "Bash", "input": {}});
    let text = serde_json::json!({"type": "text", "text": "Done."});
    assert_eq!(said(&[user("Build."), agent("tool_use", call), agent("end_turn", text)]), ["running", "idle"]);
    assert_eq!(said(&[user("Build."), user("[Request interrupted by user]")]), ["running", "idle"]);
    assert_eq!(
        said(&[user("<command-name>/model</command-name>"), user("<local-command-stdout>Set.</local-command-stdout>")]),
        ["running", "idle"]
    );
}

// A prompt that is one paste is read without the tags Claude Code puts around it; one with a paste in
// it, or tags that do not match, stays as written.
#[test]
fn a_pasted_prompt_is_read_without_its_tags() {
    let said = |text: &str| {
        let events = line(serde_json::json!({"type": "user", "uuid": "u", "message": {"content": text}}));
        events.into_iter().find_map(|event| match event {
            Event::TextMessageContent(content) => Some(content.delta),
            _ => None,
        })
    };
    let paste = "<pasted_content id=\"a1\">\nOne.\n\nTwo.\n</pasted_content id=\"a1\">";
    assert_eq!(said(&format!("\n\n{paste}\n")).as_deref(), Some("One.\n\nTwo."));
    for text in [format!("Look: {paste}"), paste.replace("</pasted_content id=\"a1\">", "</pasted_content id=\"b2\">")] {
        assert_eq!(said(&text), Some(text));
    }
}

// A call's result is sent though its call is further back, a shell's still as one; output past the
// cap is cut at a character and says how much there was, and where.
#[test]
fn a_result_without_its_call_is_sent_and_long_output_is_cut() {
    let output = format!("x{}", "é".repeat(40_000));
    let events = line(serde_json::json!({
        "type": "user",
        "message": {"content": [{"type": "tool_result", "tool_use_id": "c", "content": output}]},
        "toolUseResult": {"stdout": "", "stderr": "", "interrupted": false},
    }));
    let Some(Event::ToolCallResult(result)) = events.first() else { panic!("{events:?}") };
    assert_eq!((result.tool_call_id.as_str(), result.media_type.as_deref()), ("c", Some("text/x-ansi")));
    assert_eq!(result.content.len(), 64 * 1024 - 1);
    let truncated = result.truncated.as_ref().expect("cut");
    assert_eq!((truncated.total_bytes, truncated.reference.as_str()), (80_001, "t.jsonl@0"));
}

// A call's input is passed on as written, its fields in order: its title is the first text of a
// tool this does not know.
#[test]
fn a_calls_input_keeps_its_order() {
    let record = r#"{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Odd","input":{"z":"first","a":"second"}}]}}"#;
    let events = claude().translate(&ThreadId::new("t").expect("a thread id")).line(0, record.as_bytes());
    let title = events.iter().find_map(|event| if let Event::ToolCallStart(call) = event { call.title.clone() } else { None });
    let input = events.iter().find_map(|event| if let Event::ToolCallArgs(call) = event { Some(call.delta.clone()) } else { None });
    assert_eq!((title.as_deref(), input.as_deref()), (Some("first"), Some(r#"{"z":"first","a":"second"}"#)));
}
