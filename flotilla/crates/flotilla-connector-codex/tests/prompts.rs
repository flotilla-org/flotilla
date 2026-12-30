//! What Codex 0.179.0 wrote as prompts were typed into its TUI, recorded from the real harness
//! (`fixtures/prompts-0.179.0.json`), over a stand-in model on loopback: each scenario holds the hooks it
//! fired and the rollout lines of its turns and items, in the order they arrived.

use flotilla_agent_connector::{PromptFate, PromptRecord, SessionLogs};
use flotilla_connector_codex::Codex;
use serde_json::Value;

/// The operator's `body` as flotilla types it.
fn turn(body: &str) -> String {
    format!("[from the operator (supervisor) · until end]\n\n{body}\n\n[end]")
}

// Each prompt Codex takes up is in its rollout once, with the text its hook is given: two that waited
// behind a turn on their own, and two that an interrupt made one prompt of as one.
#[test]
fn a_rollout_has_each_prompt_taken_up_as_its_hook_does() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/prompts-0.179.0.json")).expect("the recording");
    let log = Codex.session_log(fixture["version"].as_str().expect("a version")).expect("the recorded version is declared");
    let joined = format!("{}\n{}", turn("Waiting message 3."), turn("Waiting message 4."));
    for (scenario, expected) in [
        ("idle", [turn("Idle message 1."), turn("Idle message 2.")].to_vec()),
        ("absorbed_mid_turn", [turn("Turn A. RUN[4]"), turn("Waiting message 1."), turn("Waiting message 2.")].to_vec()),
        ("joined_by_an_interrupt", [turn("Turn B. RUN[25]"), joined].to_vec()),
    ] {
        let events = fixture["scenarios"][scenario].as_array().expect("a recorded scenario");
        let prompts: Vec<PromptRecord> = events.iter().filter_map(|event| log.prompt(event.get("line")?.to_string().as_bytes())).collect();
        assert!(prompts.iter().all(|prompt| prompt.at.is_some() && prompt.fate == PromptFate::TakenUp { queued: false }), "{prompts:?}");
        let texts: Vec<&str> = prompts.iter().filter_map(|prompt| prompt.text.as_deref()).collect();
        let hooked: Vec<&str> = events
            .iter()
            .filter(|event| event["hook"]["hook_event_name"] == "UserPromptSubmit")
            .filter_map(|event| event["hook"]["prompt"].as_str())
            .collect();
        assert_eq!(texts, hooked, "{scenario}");
        assert_eq!(texts[1..], expected, "{scenario}, after the brief");
    }
}
