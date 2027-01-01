use super::*;
use crate::Plain;

// Behaviour: `convoy.abandon` is the tool `convoy_abandon`,
// titled by its label, described by its help then its `when`, taking `subjects` (it picks
// `each`), its parameters, each described by its own help then its type, and an optional `invocation`, with its hints from its effect and
// declaration. The listing's shape is the contract a harness reads.
#[test]
fn a_verb_lists_as_the_example_tool() {
    let listing = json!({"verbs": [{
        "name": "convoy.abandon", "subject": "convoy", "label": "Abandon convoy",
        "help": "Archive work best-effort and tear the convoy down", "effect": "destructive",
        "idempotent": true, "picks": "each", "when": [".status.phase != Landed", ".status.phase != Failed"],
        "crew": ["started", "supervised"],
        "params": [
            {"name": "reason", "help": "Why it is abandoned.", "type": "string", "required": true},
            {"name": "vessel", "help": "Its vessel.", "type": "vessel", "required": false},
        ],
    }]});
    let (tools, skipped) = Tools::new(&listing, &Plain);
    assert!(skipped.is_empty());
    assert_eq!(
        tools.list(),
        [json!({
            "name": "convoy_abandon",
            "title": "Abandon convoy",
            "description": "Archive work best-effort and tear the convoy down.\nApplies when: .status.phase != Landed and .status.phase != Failed",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subjects": {"type": "array", "minItems": 1, "items": {"type": "string", "description": "convoy address, e.g. convoy:<name>"}},
                    "reason": {"type": "string", "description": "Why it is abandoned."},
                    "vessel": {"type": "string", "description": "Its vessel.\nvessel address, e.g. vessel:<name>"},
                    "invocation": {"type": "string", "description": "client id; a repeat with the same id changes nothing new"},
                },
                "required": ["subjects", "reason"],
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": true, "idempotentHint": true},
        })]
    );
}

// Behaviour: a call is an error exactly when some subject was not done, and its text
// says for each subject why: the failing condition, the refusal or the failure.
/// A service that keeps no record of an invocation.
struct Forgetful;

impl crate::Rules for Forgetful {
    fn repeats(&self) -> bool {
        false
    }
}

#[test]
fn a_service_that_forgets_an_invocation_offers_no_id_for_one() {
    let listing = json!({"verbs": [{"name": "element.press", "subject": "element"}]});
    let takes_one = |rules| {
        let (tools, _) = Tools::new(&listing, rules);
        tools.list()[0]["inputSchema"]["properties"].get("invocation").is_some()
    };
    assert!(takes_one(&Plain));
    assert!(!takes_one(&Forgetful));
}

#[test]
fn outcomes_read_back_as_the_result() {
    let invoked = |outcomes: Vec<Outcome>| Invoked { invocation: "i".into(), outcomes, renamed: Vec::new() };
    let done = result(&invoked(vec![Outcome::done("convoy:a".into(), Some(json!("delivered")))]));
    assert_eq!((done["isError"].clone(), done["content"][0]["text"].clone()), (json!(false), json!("delivered")));
    let mixed = result(&invoked(vec![
        Outcome::done("convoy:a".into(), None),
        Outcome::not_applicable("convoy:b".into(), ".status.phase != Landed".into()),
        Outcome::refused("convoy:c".into(), "not started by this crew".into()),
        Outcome::failed("convoy:d".into(), "gone".into()),
    ]));
    assert_eq!(mixed["isError"], true);
    assert_eq!(
        mixed["content"][0]["text"],
        "convoy:a: done\nconvoy:b: not applicable: `.status.phase != Landed` does not hold\nconvoy:c: refused: not started by this crew\nconvoy:d: failed: gone"
    );
    assert_eq!(mixed["structuredContent"]["outcomes"][1]["condition"], ".status.phase != Landed");
    // Each status but done is an error on its own.
    for outcome in [
        Outcome::not_applicable("convoy:b".into(), ".status.phase != Landed".into()),
        Outcome::refused("convoy:c".into(), "no".into()),
        Outcome::failed("convoy:d".into(), "gone".into()),
    ] {
        assert_eq!(result(&invoked(vec![Outcome::done("convoy:a".into(), None), outcome.clone()]))["isError"], true, "{outcome:?}");
    }
}
