//! What Claude Code 2.1.354 wrote as prompts were typed into its TUI, recorded from the real
//! harness with its ids replaced (`fixtures/prompts-2.1.354.json`): each scenario holds the hooks
//! it fired and the transcript lines it wrote, in the order they arrived.
//! `fixtures/untexted-prompts-2.1.354.json` is recorded the same way, of prompts typed while an earlier
//! one's `UserPromptSubmit` hook had yet to answer.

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
    records_in(include_str!("fixtures/prompts-2.1.354.json"), scenario)
}

fn records_in(recording: &str, scenario: &str) -> Vec<PromptRecord> {
    let fixture: Value = serde_json::from_str(recording).expect("the recording");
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
    let pasted = records("long_paste").into_iter().find(|record| record.fate == QUEUED).expect("a queued paste").text.expect("its text");
    assert!(!pasted.contains("pasted_content"), "{pasted}");
    let typed = pasted.trim().replace('\n', "\r\n").replace("    ", "\t");
    assert_eq!(fates("long_paste", &typed), [TYPED, QUEUED, TAKEN_UP]);
}

// Claude Code takes characters that show nothing out of a prompt.
#[test]
fn a_prompt_cleaned_of_unseen_characters_is_the_one_that_was_typed() {
    let mut record = records("long_paste").remove(0);
    record.text = Some("Ship it\u{1f468}\u{1f4bb}.".into());
    assert!(record.is("Ship\u{200b} it\u{1f468}\u{200d}\u{1f4bb}\u{fe0f}.\u{e0041}"));
    assert!(!record.is("Ship it."));
}

// A prompt queued before its own hooks ran is queued by a line without its text. The line that takes
// it up has the text and the time the first has, which tells two prompts of the same text apart.
#[test]
fn a_prompt_queued_without_its_text_is_told_by_when_it_was_sent() {
    let recording = include_str!("fixtures/untexted-prompts-2.1.354.json");
    for (scenario, bodies) in [
        ("queued_before_its_hooks", ["Waiting message 1.", "Waiting message 2."]),
        ("equal_prompts_in_a_new_session", ["Waiting message 1.", "Waiting message 1."]),
    ] {
        let records = records_in(recording, scenario);
        let of = |fate| records.iter().filter(move |record| record.fate == fate);
        assert!(of(QUEUED).all(|record| record.text.is_none() && record.at.is_some()), "{scenario}: {records:?}");
        assert!(of(QUEUED).map(|record| record.at).eq(of(TAKEN_UP).map(|record| record.at)), "{scenario}: {records:?}");
        assert!(of(TAKEN_UP).map(|record| record.text.clone()).eq(bodies.map(|body| Some(turn(body)))), "{scenario}: {records:?}");
        assert_eq!(of(QUEUED).count(), 2, "{scenario}");
    }
    let taken_back = records_in(recording, "taken_back_before_its_hooks");
    let untexted: Vec<PromptFate> = taken_back.iter().filter(|record| record.text.is_none()).map(|record| record.fate).collect();
    assert_eq!(untexted, [QUEUED, WITHDRAWN]);
}

// Claude Code's hooks name a turn by the last prompt given to it: a prompt that waited and got a turn has
// the id its turn's end is told by, and one put into the turn under way has none of its own.
#[test]
fn a_prompt_given_a_turn_has_the_id_its_hooks_name() {
    let ids = |scenario: &str| -> Vec<Option<String>> {
        records(scenario).into_iter().filter(|record| record.fate == TAKEN_UP).map(|record| record.id).collect()
    };
    let recording: serde_json::Value = serde_json::from_str(include_str!("fixtures/prompts-2.1.354.json")).expect("a recording");
    let events = recording["scenarios"]["taken_up_at_turn_end"].as_array().expect("the scenario");
    let end = events.last().expect("the last event")["hook"]["prompt_id"].as_str().map(str::to_owned);
    let given = ids("taken_up_at_turn_end");
    assert_eq!((given.len(), &given[1]), (2, &end));
    assert!(given[0].is_some() && given[0] != end);
    assert_eq!(ids("absorbed_mid_turn"), [None, None]);
}
