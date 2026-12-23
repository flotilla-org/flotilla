//! What Claude Code 2.1.354 wrote as prompts were typed into its TUI, recorded from the real
//! harness with its ids replaced (`fixtures/prompts-2.1.354.json`): each scenario holds the hooks
//! it fired and the transcript lines it wrote, in the order they arrived.

use flotilla_agent_connector::{PromptFate, PromptRecord, SessionLogs};
use flotilla_connector_claude_code::ClaudeCode;
use serde_json::Value;

const QUEUED: PromptFate = PromptFate::Queued;
const TAKEN_UP: PromptFate = PromptFate::TakenUp { queued: true };
const TYPED: PromptFate = PromptFate::TakenUp { queued: false };
const WITHDRAWN: PromptFate = PromptFate::Withdrawn;

/// The operator's `body` as flotilla types it.
fn turn(body: &str) -> String {
    format!("[from the operator (supervisor)]\n\n{body}")
}

/// Every prompt record in `scenario`'s transcript.
fn records(scenario: &str) -> Vec<PromptRecord> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/prompts-2.1.354.json")).expect("the recording");
    let log = ClaudeCode.session_log(fixture["version"].as_str().expect("a version")).expect("the recorded version is declared");
    let events = fixture["scenarios"][scenario].as_array().expect("a recorded scenario");
    events.iter().filter_map(|event| log.prompt(event.get("line")?.to_string().as_bytes())).collect()
}

/// What became of `prompt` in `scenario`, in order.
fn fates(scenario: &str, prompt: &str) -> Vec<PromptFate> {
    records(scenario).iter().filter(|record| record.is(prompt)).map(|record| record.fate).collect()
}

#[test]
fn a_transcript_tells_what_became_of_each_prompt() {
    for (scenario, body, expected) in [
        ("idle", "Idle message 1.", &[TYPED, TYPED][..]),
        ("absorbed_mid_turn", "Turn A. RUN[sleep 5]", &[TYPED]),
        ("absorbed_mid_turn", "Waiting message 1.", &[QUEUED, TAKEN_UP]),
        ("absorbed_mid_turn", "Waiting message 2.", &[QUEUED, TAKEN_UP]),
        ("taken_up_at_turn_end", "Waiting message 3.", &[QUEUED, TAKEN_UP]),
        ("taken_up_at_turn_end", "Waiting message 4.", &[QUEUED, TAKEN_UP]),
        ("taken_back", "Taken back 1.", &[QUEUED, WITHDRAWN]),
        ("killed_while_queued_then_resumed", "Waiting message 8.", &[QUEUED, TYPED]),
        ("absorbed_mid_turn", "Waiting message", &[]),
    ] {
        assert_eq!(fates(scenario, &turn(body)), expected, "{scenario}: {body}");
    }
}

// Claude Code wraps a long paste in tags and rewrites its whitespace; it is still the prompt typed.
#[test]
fn a_long_paste_is_the_prompt_that_was_typed() {
    let pasted = records("long_paste").into_iter().find(|record| record.fate == QUEUED).expect("a queued paste").text;
    assert!(!pasted.contains("pasted_content"), "{pasted}");
    let typed = pasted.trim().replace('\n', "\r\n").replace("    ", "\t");
    assert_eq!(fates("long_paste", &typed), [TYPED, QUEUED, TAKEN_UP]);
}
