use hegel::generators as gs;
use rigging_mcp::{tools::tool_name, Tools};
use serde_json::{json, Map};

use super::*;

/// The seat of a caller whose context is `text`: a crew's, or the user's.
fn seat(text: &str, crew: bool) -> Seat {
    let caller = if crew { Caller::Crew { role: "coder".into(), convoy: "c".into() } } else { Caller::User };
    Seat { context: Context::new(Some(text.parse().expect("a context address"))), caller, named: false }
}

/// A `GET /verbs` row.
fn row(name: &str, picks: &str, effect: &str, idempotent: bool, crew: &[&str], params: Value) -> Value {
    json!({
        "name": name, "subject": "convoy", "label": "Label", "help": "Help", "effect": effect,
        "idempotent": idempotent, "picks": picks, "when": [], "crew": crew, "params": params,
    })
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
    let seat = seat("project:p", crew);
    let (tools, skipped) = Tools::new(&json!({"verbs": rows}), &seat);
    let callable: Vec<&Value> =
        rows.iter().filter(|row| row["broken"].is_null() && (!crew || !row["crew"].as_array().unwrap().is_empty())).collect();
    let mut names: Vec<String> = callable.iter().map(|row| tool_name(row["name"].as_str().unwrap())).collect();
    names.sort();
    let distinct = names.len();
    names.dedup();
    assert_eq!(tools.list().len(), names.len(), "one tool per tool name");
    assert_eq!(skipped.len(), distinct - names.len(), "each colliding verb is reported");
    for tool in tools.list() {
        let name = tool["name"].as_str().unwrap();
        assert!(!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'), "{name}");
        let first = callable.iter().filter(|row| tool_name(row["name"].as_str().unwrap()) == name).min_by_key(|row| row["name"].as_str());
        let row = first.expect("a tool comes from a callable verb");
        let effect = row["effect"].as_str().unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], effect == "read");
        assert_eq!(tool["annotations"]["destructiveHint"], effect == "destructive");
        assert_eq!(tool["annotations"]["idempotentHint"], row["idempotent"]);
        let many = row["picks"] != "one";
        let key = if many { "subjects" } else { "subject" };
        assert!(tool["inputSchema"]["properties"].get(key).is_some(), "{tool}");
        let subject = json!("convoy:c");
        let arguments = Map::from_iter([(key.to_owned(), if many { json!([subject]) } else { subject })]);
        let (verb, invocation) = tools.invocation(name, &arguments, &seat).expect("a call");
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
    let crew = seat("project:flotilla/convoy:c/role:coder", false);
    let (tools, _) = Tools::new(&listing, &crew);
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
    let nowhere = Seat { context: Context::default(), caller: Caller::User, named: false };
    let (_, unplaced) = tools.invocation("convoy_one", &arguments(json!({"subject": "convoy:lander"})), &nowhere).unwrap();
    assert_eq!(unplaced.subjects, ["convoy:lander"], "no context leaves the address for the exact lookup");
    // A call that names no subject, or names subjects the wrong way, does not run.
    for wrong in [json!({}), json!({"subjects": ["convoy:a"]}), json!({"subject": 7}), json!({"subject": "convoy:a", "invocation": 3})] {
        assert!(tools.invocation("convoy_one", &arguments(wrong.clone()), &crew).is_err(), "{wrong}");
    }
    for wrong in [json!({"subjects": []}), json!({"subject": "convoy:a"})] {
        assert!(tools.invocation("convoy_each", &arguments(wrong.clone()), &crew).is_err(), "{wrong}");
    }
}
