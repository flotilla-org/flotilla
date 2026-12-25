use flotilla_protocol::verbs::Outcome;
use hegel::generators as gs;

use super::*;

fn context(text: &str) -> Context {
    Context::new(Some(text.parse().expect("a context address")))
}

/// A `GET /verbs` row.
fn row(name: &str, picks: &str, effect: &str, idempotent: bool, crew: &[&str], params: Value) -> Value {
    json!({
        "name": name, "subject": "convoy", "label": "Label", "help": "Help", "effect": effect,
        "idempotent": idempotent, "picks": picks, "when": [], "crew": crew, "params": params,
    })
}

// Behaviour (#4201, the issue's example listing): `convoy.abandon` is the tool `convoy_abandon`,
// titled by its label, described by its help then its `when`, taking `subjects` (it picks
// `each`), its parameters, each described by its own help then its type (#5152), and an optional `invocation`, with its hints from its effect and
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
    let (tools, skipped) = Tools::new(&listing, &Context::default(), false);
    assert!(skipped.is_empty());
    assert_eq!(
        tools.list(false),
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

// Behaviour: every listed verb that is not broken (and, for a crew, that grants a crew anything)
// is one tool, whose name is legal for MCP and for the Claude API (`[A-Za-z0-9_-]`), whose
// annotations follow the verb's effect and idempotence, which takes `subjects` exactly when the
// verb picks `each` or `set`, and which calls back the verb it was generated from.
// Generator: verb names of one or two dotted segments over `[a-z_]` (so `a.b_c` and `a_b.c`
// collide as tools), every effect and picks, crew grants empty or not, broken or not, for a
// user and for a crew.
#[hegel::test(test_cases = 200)]
fn each_callable_verb_is_one_tool_that_calls_it(tc: hegel::TestCase) {
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
    let crew = tc.draw(gs::booleans());
    let segment = |tc: &hegel::TestCase| {
        let length = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
        (0..length).map(|_| ['a', 'b', '_'][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))]).collect::<String>()
    };
    let mut rows = Vec::new();
    for _ in 0..count {
        let name = match tc.draw(gs::booleans()) {
            true => format!("{}.{}", segment(&tc), segment(&tc)),
            false => segment(&tc),
        };
        let picks = ["one", "each", "set"][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
        let effect = ["read", "write", "destructive"][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
        let grants: &[&str] = if tc.draw(gs::booleans()) { &["own"] } else { &[] };
        let mut row = row(&name, picks, effect, tc.draw(gs::booleans()), grants, json!([]));
        if tc.draw(gs::booleans()) {
            row["broken"] = json!("why");
        }
        rows.push(row);
    }
    let (tools, skipped) = Tools::new(&json!({"verbs": rows}), &context("project:p"), crew);
    let callable: Vec<&Value> =
        rows.iter().filter(|row| row["broken"].is_null() && (!crew || !row["crew"].as_array().unwrap().is_empty())).collect();
    let mut names: Vec<String> = callable.iter().map(|row| tool_name(row["name"].as_str().unwrap())).collect();
    names.sort();
    let distinct = names.len();
    names.dedup();
    assert_eq!(tools.list(false).len(), names.len(), "one tool per tool name");
    assert_eq!(skipped.len(), distinct - names.len(), "each colliding verb is reported");
    for tool in tools.list(false) {
        let name = tool["name"].as_str().unwrap();
        assert!(!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{name}");
        let first = callable.iter().filter(|row| tool_name(row["name"].as_str().unwrap()) == name).min_by_key(|row| row["name"].as_str());
        let row = first.expect("a tool comes from a callable verb");
        let effect = row["effect"].as_str().unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], effect == "read");
        assert_eq!(tool["annotations"]["destructiveHint"], effect == "destructive");
        assert_eq!(tool["annotations"]["idempotentHint"], row["idempotent"]);
        let many = row["picks"] != "one";
        let key = if many { SUBJECTS } else { SUBJECT };
        assert!(tool["inputSchema"]["properties"].get(key).is_some(), "{tool}");
        let subject = json!("convoy:c");
        let arguments = Map::from_iter([(key.to_owned(), if many { json!([subject]) } else { subject })]);
        let (verb, invocation) = tools.invocation(name, &arguments, &context("project:p")).expect("a call");
        assert_eq!(verb, row["name"].as_str().unwrap(), "the tool calls the verb it lists");
        assert_eq!(invocation.subjects, ["project:p/convoy:c"]);
    }
}

// Behaviour (#4272): a call's partial subject addresses, in `subject`, `subjects` and a subject
// parameter, complete under the context; a whole one, and text that is no address, go as given.
// The call's own `invocation` id is the invocation's; without one, each call has a fresh id.
#[test]
fn a_call_completes_its_subjects_under_the_context() {
    let params = json!([{"name": "vessel", "type": "vessel", "required": false}, {"name": "note", "type": "text", "required": false}]);
    let listing = json!({"verbs": [row("convoy.one", "one", "write", false, &[], params), row("convoy.each", "each", "write", false, &[], json!([]))]});
    let crew = context("project:flotilla/convoy:c/role:coder");
    let (tools, _) = Tools::new(&listing, &crew, false);
    let arguments = |value: Value| value.as_object().cloned().unwrap();
    let (_, called) = tools
        .invocation(
            "convoy_one",
            &arguments(json!({"subject": "convoy:lander", "vessel": "convoy:c/vessel:work", "note": "convoy:x", "invocation": "i-1"})),
            &crew,
        )
        .unwrap();
    assert_eq!(called.invocation, "i-1");
    assert_eq!(called.subjects, ["project:flotilla/convoy:lander"]);
    assert_eq!(
        called.params,
        arguments(json!({"vessel": "project:flotilla/convoy:c/vessel:work", "note": "convoy:x"})),
        "only subject parameters complete"
    );
    let (_, each) = tools.invocation("convoy_each", &arguments(json!({"subjects": ["project:other/convoy:a", "lander"]})), &crew).unwrap();
    assert_eq!(each.subjects, ["project:other/convoy:a", "lander"]);
    let (_, again) = tools.invocation("convoy_each", &arguments(json!({"subjects": ["lander"]})), &crew).unwrap();
    assert_ne!(each.invocation, again.invocation, "a fresh id for each call");
    let (_, unplaced) = tools.invocation("convoy_one", &arguments(json!({"subject": "convoy:lander"})), &Context::default()).unwrap();
    assert_eq!(unplaced.subjects, ["convoy:lander"], "no context leaves the address for the exact lookup");
    // A call that names no subject, or names subjects the wrong way, does not run.
    for wrong in [json!({}), json!({"subjects": ["convoy:a"]}), json!({"subject": 7}), json!({"subject": "convoy:a", "invocation": 3})] {
        assert!(tools.invocation("convoy_one", &arguments(wrong.clone()), &crew).is_err(), "{wrong}");
    }
    for wrong in [json!({"subjects": []}), json!({"subject": "convoy:a"})] {
        assert!(tools.invocation("convoy_each", &arguments(wrong.clone()), &crew).is_err(), "{wrong}");
    }
}

// Behaviour (#4201): a call is an error exactly when some subject was not done, and its text
// says for each subject why: the failing condition, the refusal or the failure.
#[test]
fn outcomes_read_back_as_the_result() {
    let invoked = |outcomes: Vec<Outcome>| Invoked { invocation: "i".into(), outcomes };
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
