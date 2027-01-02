//! The form against a flotilla that knows two harnesses, three models and two machines, and
//! answers a preview's request as flotilla does.

use serde_json::{json, Value};

use super::*;

const CLAUDE: &str = "claude-code";
const RUNS: [(&str, &[&str]); 2] = [(CLAUDE, &["opus", "sonnet"]), ("codex", &["astra"])];

fn flag<'a>(request: &'a [String], name: &str) -> Option<&'a str> {
    request.iter().find_map(|word| word.strip_prefix(&format!("--{name}=")))
}

fn preview(request: &[String]) -> String {
    let agent = flag(request, "agent").and_then(|agent| agent.strip_prefix("code=")).unwrap_or_default();
    let (harness, model) = agent.split_once(':').unwrap_or((agent, ""));
    let runs = |harness: &str, model: &str| RUNS.iter().any(|(name, models)| *name == harness && models.contains(&model));
    let runner = |model: &str| RUNS.iter().find(|(_, models)| models.contains(&model)).expect("a model").0;
    let clash = |field: &str, a: &str, b: &str| json!([{ "field": field, "role": "coder", "reason": format!("{a} does not run {b}") }]);
    let harnesses: Vec<Value> = RUNS
        .iter()
        .map(|(name, _)| match model.is_empty() || runs(name, model) {
            true => json!({ "value": name }),
            false => json!({ "value": name, "clashes": clash("model", name, model) }),
        })
        .collect();
    let models: Vec<Value> = ["opus", "sonnet", "astra"]
        .iter()
        .map(|name| match harness.is_empty() || runs(harness, name) {
            true => json!({ "value": name, "harness": runner(name) }),
            false => json!({ "value": name, "harness": runner(name), "clashes": clash("harness", harness, name) }),
        })
        .collect();
    let chosen = |value: &str| json!({ "value": value, "source": { "kind": "request" } });
    let (drawn_harness, drawn_model) = match (harness, model) {
        ("", "") => (
            json!({ "value": null, "source": { "kind": "draw" }, "odds": [{ "value": CLAUDE, "chance": 0.3 }, { "value": "codex", "chance": 0.7 }] }),
            json!({ "value": null, "source": { "kind": "draw" }, "odds": [{ "value": "opus", "chance": 0.3 }, { "value": "astra", "chance": 0.7 }] }),
        ),
        (harness, "") => {
            let (_, models) = RUNS.iter().find(|(name, _)| *name == harness).expect("a harness");
            (chosen(harness), json!({ "value": models[0], "source": { "kind": "project", "name": "flotilla" } }))
        }
        ("", model) => {
            let odds = json!([{ "value": runner(model), "chance": 1.0 }]);
            (json!({ "value": runner(model), "source": { "kind": "draw" }, "odds": odds }), chosen(model))
        }
        (harness, model) => (chosen(harness), chosen(model)),
    };
    let field = |name: &str, label: &str, with: Value, options: Value| {
        let mut field = json!({ "name": name, "label": label, "options": options });
        field.as_object_mut().unwrap().extend(with.as_object().unwrap().clone());
        field
    };
    let of_coder = |mut field: Value| {
        field.as_object_mut().unwrap().extend(json!({ "role": "coder", "capability": "code" }).as_object().unwrap().clone());
        field
    };
    let machine = flag(request, "fulfilment");
    let workflow = flag(request, "workflow");
    let mut fields = vec![
        field(
            "project",
            "Project",
            json!({ "value": flag(request, "project").unwrap_or("fleet"), "source": { "kind": "fleet" } }),
            json!([{ "value": "flotilla", "label": "Flotilla" }, { "value": "fleet", "label": "Fleet" }]),
        ),
        field(
            "workflow",
            "Task",
            json!({ "value": workflow.unwrap_or("talk"), "source": { "kind": "project" } }),
            json!([
                { "value": "talk", "label": "Talk it through", "help": "One agent", "prompt": "What about?", "offered": true },
                { "value": "build", "label": "Build it", "prompt": "What should be built?", "offered": true },
                { "value": "scratch", "offered": false },
            ]),
        ),
        of_coder(field("harness", "Harness", drawn_harness, json!(harnesses))),
        of_coder(field("model", "Model", drawn_model, json!(models))),
        field(
            "placement",
            "Machine",
            match machine {
                Some(machine) => {
                    json!({ "value": machine, "machine": if machine == "on-kiwi" { "kiwi" } else { "feta" }, "sandbox": machine != "host-direct-7c1", "source": { "kind": "request" } })
                }
                None => {
                    json!({ "value": "on-feta", "machine": "feta", "sandbox": true, "source": { "kind": "computed", "reason": "has room" } })
                }
            },
            json!([
                { "value": "on-feta", "label": "feta (docker-crew-image-feta)", "machine": "feta", "sandbox": true },
                { "value": "host-direct-7c1", "label": "feta (host-direct)", "machine": "feta", "sandbox": false },
                { "value": "on-kiwi", "label": "kiwi", "machine": "kiwi", "sandbox": true, "refused": "no space" },
            ]),
        ),
        field(
            "surface",
            "Surface",
            match flag(request, "surface") {
                Some(surface) => json!({ "value": surface, "source": { "kind": "request" } }),
                None => json!({ "value": "agent-view", "source": { "kind": "workflow" } }),
            },
            json!([{ "value": "cli" }, { "value": "agent-view" }, { "value": "any" }]),
        ),
        field(
            "features",
            "Features",
            json!({ "value": [], "source": { "kind": "unset" } }),
            json!([{ "value": "wire" }, { "value": "ui" }]),
        ),
        field(
            "title",
            "Title",
            json!({ "value": null, "source": { "kind": "computed", "reason": "the first message, cut short" } }),
            json!([]),
        ),
    ];
    let mut refusals = Vec::new();
    // No machine takes the harbour's crews, whichever is chosen.
    if machine == Some("on-kiwi") || flag(request, "project") == Some("harbour") {
        refusals.push(json!({ "field": "placement", "reason": "kiwi: no space" }));
    }
    if !harness.is_empty() && !model.is_empty() && !runs(harness, model) {
        refusals.push(json!({ "field": "model", "role": "coder", "reason": format!("{harness} does not run {model}") }));
    }
    if workflow == Some("build") {
        let target = flag(request, "input").and_then(|input| input.strip_prefix("target="));
        let with = json!({ "value": target, "type": "choice", "required": true, "source": { "kind": "unset" } });
        fields.push(field("inputs.target", "Target platform", with, json!([{ "value": "macos" }, { "value": "linux" }])));
        if target.is_none() {
            refusals.push(json!({ "field": "inputs.target", "reason": "this workflow needs a target" }));
        }
    }
    json!({ "ready": refusals.is_empty(), "fields": fields, "refusals": refusals }).to_string()
}

/// Answers everything `form` asks.
fn answer(form: &mut Form) {
    answer_with(form, &Memory::default());
}

fn answer_with(form: &mut Form, memory: &Memory) {
    while let Some(request) = form.wants() {
        let answer = preview(&request);
        form.answered(request, Ok(&answer), memory);
    }
}

fn here() -> Origin {
    Origin::Project("flotilla".into())
}

fn picker() -> Form {
    Form::new(&here(), &Memory::default())
}

fn on(workflow: &str, memory: &Memory) -> Form {
    let mut form = Form::new(&here(), memory);
    answer_with(&mut form, memory);
    form.choose_workflow(workflow, memory);
    form.toggle_options();
    answer_with(&mut form, memory);
    form
}

/// A value's row, among the options or in the menu of its word.
fn row(form: &Form, label: &str) -> Row {
    let view = form.view();
    if let Some(row) = view.rows.iter().chain(&view.menu).find(|row| row.label == label) {
        return row.clone();
    }
    let known = form.known.as_ref().expect("an answer");
    let key = known.fields.iter().find(|field| field.label == label).and_then(Field::key).unwrap_or_else(|| panic!("no row {label}"));
    let mut form = form.clone();
    form.row = Some(key);
    form.view().menu.unwrap_or_else(|| panic!("no menu {label}"))
}

/// The sentence as it reads, a changeable value in brackets and the person's with a star.
fn reads(words: &[Word]) -> String {
    let word = |word: &Word| match (word.key.is_empty(), word.own) {
        (true, _) => word.text.clone(),
        (_, own) => format!("[{}{}]", word.text, if own { "*" } else { "" }),
    };
    words.iter().map(word).collect()
}

fn sentence(form: &Form) -> String {
    reads(&form.view().sentence)
}

fn says(form: &Form, label: &str) -> (String, String) {
    let row = row(form, label);
    (row.value, row.source)
}

fn pair(value: &str, source: &str) -> (String, String) {
    (value.to_owned(), source.to_owned())
}

#[test]
fn the_kinds_are_the_workflows_flotilla_offers_in_its_order() {
    let mut form = picker();
    let view = form.view();
    assert!(view.kinds.is_empty() && view.question.is_empty() && view.asking, "none is known before flotilla says");
    answer(&mut form);
    let view = form.view();
    assert_eq!(view.kinds.iter().map(|kind| kind.label.as_str()).collect::<Vec<_>>(), ["Talk it through", "Build it"]);
    assert_eq!(view.others.iter().map(|kind| kind.label.as_str()).collect::<Vec<_>>(), ["scratch"], "undescribed, by its name");

    form.choose_workflow("scratch", &Memory::default());
    let view = form.view();
    let picked: Vec<_> = view.kinds.iter().filter(|kind| kind.selected).map(|kind| kind.label.as_str()).collect();
    assert_eq!((picked, view.question.as_str()), (vec!["scratch"], "What should it do?"), "one picked is always among them");
}

fn picked(form: &Form) -> String {
    let view = form.view();
    let mut picked = view.kinds.iter().filter(|kind| kind.selected);
    let kind = picked.next().expect("one is picked");
    assert!(picked.next().is_none());
    kind.workflow.clone()
}

#[test]
fn a_picker_opens_with_flotillas_own_workflow_picked() {
    let mut form = picker();
    let request = form.wants().unwrap();
    assert_eq!(flag(&request, "workflow"), None, "flotilla says which");
    form.answered(request.clone(), Ok(&preview(&request)), &Memory::default());
    assert_eq!((picked(&form).as_str(), form.view().question.as_str()), ("talk", "What about?"));
    assert!(form.wants().is_none() && form.view().ready, "one answer is enough");
    assert!(form.start("Go").unwrap().argv(&[], "go").contains(&"--workflow=talk".to_owned()));
}

#[test]
fn a_picker_opens_with_what_was_last_started_from_where_it_is() {
    let mut memory = Memory::default();
    let start = |workflow: &str, model: &str| ConvoyStart {
        project: "flotilla".into(),
        workflow: workflow.into(),
        choices: Choices::new([("model=code".to_owned(), vec![model.to_owned()])]),
        ..Default::default()
    };
    let group = Origin::Group("g1".into());
    memory.started(&here(), &start("build", "opus"));
    memory.started(&group, &ConvoyStart { project: "fleet".into(), ..start("build", "astra") });
    let memory: Memory = serde_json::from_str(&serde_json::to_string(&memory).unwrap()).unwrap();

    let mut form = Form::new(&here(), &memory);
    assert_eq!(flag(&form.wants().unwrap(), "workflow"), Some("build"), "asked for at once");
    answer_with(&mut form, &memory);
    assert_eq!((picked(&form).as_str(), says(&form, "Model")), ("build", pair("opus", "from last time")));

    // In a group the project is flotilla's to say, and with it what was last chosen for that.
    let mut form = Form::new(&group, &memory);
    answer_with(&mut form, &memory);
    assert_eq!((picked(&form).as_str(), says(&form, "Model")), ("build", pair("astra", "from last time")));
    let mut elsewhere = Form::new(&Origin::Group("g2".into()), &memory);
    answer_with(&mut elsewhere, &memory);
    assert_eq!(picked(&elsewhere), "talk", "one that started nothing has the default");

    // What was last started is gone since: the default again.
    let mut memory = Memory::default();
    memory.started(&here(), &start("gone", "opus"));
    let mut form = Form::new(&here(), &memory);
    answer_with(&mut form, &memory);
    assert_eq!((picked(&form).as_str(), form.view().ready), ("talk", true));
}

#[test]
fn the_sentence_says_what_will_open_where_and_with_what() {
    let mut form = on("talk", &Memory::default());
    assert_eq!(sentence(&form), "Opens [a conversation] here, in [Flotilla], with [usually astra], in a sandbox on [feta].");
    form.choose("surface", "cli", &Memory::default()).unwrap();
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    answer(&mut form);
    assert_eq!(sentence(&form), "Opens [the agent's terminal*] here, in [Flotilla], with [opus*], in a sandbox on [feta].");
    form.undo("surface", &Memory::default());
    form.undo("model=code", &Memory::default());
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    assert!(form.set_stays(true));
    answer(&mut form);
    assert_eq!(
        sentence(&form),
        "Opens [a conversation] in a workspace of its own, in [Flotilla], with [opus (the usual)], in a sandbox on [feta]."
    );
}

#[test]
fn a_choice_made_with_no_project_known_is_kept() {
    let mut form = Form::new(&Origin::Outside, &Memory::default());
    let answers = |form: &mut Form| {
        while let Some(request) = form.wants() {
            let mut document: Value = serde_json::from_str(&preview(&request)).unwrap();
            named_field(document["fields"].as_array_mut().unwrap(), "project")["value"] = Value::Null;
            form.answered(request, Ok(&document.to_string()), &Memory::default());
        }
    };
    answers(&mut form);
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    answers(&mut form);
    assert_eq!(says(&form, "Model"), pair("opus", "your pick"));
}

/// The form once flotilla's answer about `talk` is changed by `change`.
fn told(change: impl FnOnce(&mut Vec<Value>)) -> Form {
    let mut form = on("talk", &Memory::default());
    let request = form.request(None);
    let mut document: Value = serde_json::from_str(&preview(&request)).unwrap();
    change(document["fields"].as_array_mut().unwrap());
    form.answered(request, Ok(&document.to_string()), &Memory::default());
    form
}

fn named_field<'a>(fields: &'a mut [Value], name: &str) -> &'a mut Value {
    fields.iter_mut().find(|field| field["name"] == name).unwrap_or_else(|| panic!("no field {name}"))
}

#[test]
fn the_sentence_names_each_of_several_agents() {
    let crew = |roles: &[(&str, &str, Value)]| {
        told(|fields| {
            let (harness, model) = (named_field(fields, "harness").clone(), named_field(fields, "model").clone());
            fields.retain(|field| field["name"] != "harness" && field["name"] != "model");
            for (role, capability, value) in roles {
                for field in [&harness, &model] {
                    let mut field = field.clone();
                    field["role"] = json!(role);
                    field["capability"] = json!(capability);
                    if field["name"] == "model" {
                        field.as_object_mut().unwrap().extend(value.as_object().unwrap().clone());
                    }
                    fields.push(field);
                }
            }
        })
    };
    let drawn = json!({});
    let set = json!({ "value": "opus", "source": { "kind": "project", "name": "flotilla" } });
    let form = crew(&[("coder", "code", set.clone()), ("reviewer", "review", drawn.clone())]);
    let with = "Opens [the agents' conversations] here, in [Flotilla], with";
    assert_eq!(sentence(&form), format!("{with} [opus (the usual)] as coder and [usually astra] as reviewer, in a sandbox on [feta]."));
    let form =
        crew(&[("coder", "code", set.clone()), ("fixer", "code", set), ("reviewer", "review", drawn.clone()), ("tester", "test", drawn)]);
    assert_eq!(
        sentence(&form),
        format!("{with} [opus (the usual)] as coder and fixer, [usually astra] as reviewer and [usually astra] as tester, in a sandbox on [feta]."),
        "two chosen for together are one word"
    );
}

#[test]
fn what_is_not_settled_is_said_so_and_never_guessed() {
    let unset = json!({ "value": null, "odds": [], "source": { "kind": "unset" } });
    let set = |field: &mut Value, with: &Value| field.as_object_mut().unwrap().extend(with.as_object().unwrap().clone());
    let form = told(|fields| {
        set(named_field(fields, "model"), &unset);
        set(named_field(fields, "placement"), &json!({ "value": null, "machine": null, "sandbox": null, "source": { "kind": "unset" } }));
    });
    let said = "Opens [a conversation] here, in [Flotilla], with [usually codex (model not set)], on [a machine yet to be settled].";
    assert_eq!(sentence(&form), said);

    let mut form = on("talk", &Memory::default());
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    let request = form.wants().unwrap();
    form.answered(request, Err("no daemon".into()), &Memory::default());
    assert_eq!(sentence(&form), "Opens […] here, in [Flotilla], with [opus*], on […].");
}

#[test]
fn the_machine_is_said_by_its_own_name_and_a_sandbox_only_where_flotilla_says_so() {
    let mut form = on("talk", &Memory::default());
    assert!(sentence(&form).ends_with(", in a sandbox on [feta]."));
    form.choose("placement", "host-direct-7c1", &Memory::default()).unwrap();
    assert!(sentence(&form).ends_with(", on [feta*]."), "a machine's own ground is no sandbox, said before flotilla answers");
    answer(&mut form);
    assert!(sentence(&form).ends_with(", on [feta*]."));
    form.toggle_word("placement");
    let labels: Vec<String> = form.view().menu.unwrap().choices.into_iter().map(|choice| choice.label).collect();
    assert_eq!(labels, ["feta (docker-crew-image-feta)", "feta (host-direct)", "kiwi"], "its menu tells its two kinds apart");

    let mut older = told(|fields| {
        let placement = named_field(fields, "placement").as_object_mut().unwrap();
        placement.retain(|key, _| key != "machine" && key != "sandbox");
        for offer in placement["options"].as_array_mut().unwrap() {
            offer.as_object_mut().unwrap().retain(|key, _| key != "machine" && key != "sandbox");
        }
    });
    assert!(sentence(&older).ends_with(", on [feta (docker-crew-image-feta)]."), "an older flotilla's label, and no sandbox claimed");
    older.choose("placement", "host-direct-7c1", &Memory::default()).unwrap();
    assert!(sentence(&older).ends_with(", on [feta (host-direct)*]."));
}

#[test]
fn an_answer_about_no_workflow_is_not_taken_for_the_one_then_picked() {
    let mut form = picker();
    let request = form.wants().unwrap();
    let mut document: Value = serde_json::from_str(&preview(&request)).unwrap();
    named_field(document["fields"].as_array_mut().unwrap(), "workflow")["value"] = Value::Null;
    form.answered(request, Ok(&document.to_string()), &Memory::default());
    let view = form.view();
    assert_eq!((picked(&form).as_str(), view.asking, view.ready), ("talk", true, false), "the first offered, not yet said to be ready");
    let request = form.wants().expect("it is asked about");
    assert_eq!(flag(&request, "workflow"), Some("talk"));
    form.answered(request.clone(), Ok(&preview(&request)), &Memory::default());
    assert!(form.wants().is_none() && form.view().ready);
}

#[test]
fn a_choice_the_sentence_has_no_place_for_is_said_beside_it() {
    let mut form = on("talk", &Memory::default());
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    form.type_text("title", &"A long name for it\n".repeat(4));
    answer(&mut form);
    assert!(form.view().picked.is_empty(), "the options show it");
    form.toggle_options();
    let said = "Also picked: harness [claude-code*], title [A long name for it A long name for it A…*].";
    assert_eq!(reads(&form.view().picked), said);

    form.toggle_word("harness=code");
    assert_eq!(form.view().menu.map(|menu| menu.key), Some("harness=code".to_owned()));
    form.toggle_word("title");
    let view = form.view();
    assert!(view.options && view.menu.is_none() && view.picked.is_empty(), "what is typed is typed among the options");
}

#[test]
fn each_value_shows_where_it_comes_from_and_a_draw_never_as_settled() {
    let form = on("talk", &Memory::default());
    assert_eq!(says(&form, "Project"), pair("Flotilla", "the project you were in"));
    assert_eq!(says(&form, "Harness"), pair("Usually codex", "drawn at start: codex 70%, claude-code 30%"));
    assert_eq!(says(&form, "Machine"), pair("feta (docker-crew-image-feta)", "has room"));
    assert_eq!(row(&form, "Title").placeholder, "");
    assert_eq!(row(&form, "Title").source, "the first message, cut short");
}

#[test]
fn until_flotilla_answers_each_value_stays_what_it_was() {
    let mut form = on("talk", &Memory::default());
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    assert_eq!(says(&form, "Harness"), pair(CLAUDE, "your pick"));
    assert_eq!(says(&form, "Model"), pair("Usually astra", "drawn at start: astra 70%, opus 30%"));
    assert!(form.view().asking && !form.view().ready);
    assert!(form.start("Go").is_err(), "nothing starts before flotilla says it would be admitted");

    // The answer to choices since changed says nothing of these.
    let request = form.wants().unwrap();
    form.choose("model=code", "sonnet", &Memory::default()).unwrap();
    let stale = preview(&request);
    form.answered(request, Ok(&stale), &Memory::default());
    assert!(form.view().asking);
    answer(&mut form);
    assert_eq!(says(&form, "Model"), pair("sonnet", "your pick"));
    assert!(form.start("Go").is_ok());
}

#[test]
fn a_model_picked_alone_brings_the_harness_that_goes_with_it() {
    let mut form = on("talk", &Memory::default());
    let options = |form: &Form, label: &str| -> Vec<(String, String, bool)> {
        row(form, label).choices.into_iter().map(|choice| (choice.value, choice.note, choice.dimmed)).collect()
    };
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    assert_eq!(says(&form, "Harness"), pair(CLAUDE, "goes with opus"), "before flotilla has answered");
    answer(&mut form);
    assert_eq!((says(&form, "Harness"), row(&form, "Harness").own), (pair(CLAUDE, "goes with opus"), false));
    assert!(form.start("Go").unwrap().argv(&[], "go").contains(&"--agent=code=claude-code:opus".to_owned()));
    let codex = ("codex".to_owned(), "codex does not run opus · will change model".to_owned(), true);
    assert_eq!(options(&form, "Harness")[1], codex, "one that cannot run it stays, and says why");
    assert_eq!(
        options(&form, "Model")[2],
        ("astra".to_owned(), String::new(), false),
        "it changes with the model, so it clashes with none"
    );

    form.choose("model=code", "astra", &Memory::default()).unwrap();
    answer(&mut form);
    assert_eq!((says(&form, "Harness"), form.view().changed), (pair("codex", "goes with astra"), String::new()));

    // The next picker has it from the model again; a harness that was picked is a pick there too.
    let next = |form: &Form| {
        let mut memory = Memory::default();
        memory.started(&here(), &form.start("Go").unwrap());
        let form = on("talk", &memory);
        (says(&form, "Model"), says(&form, "Harness"))
    };
    assert_eq!(next(&form), (pair("astra", "from last time"), pair("codex", "goes with astra")));
    form.choose("harness=code", "codex", &Memory::default()).unwrap();
    answer(&mut form);
    assert_eq!(next(&form), (pair("astra", "from last time"), pair("codex", "from last time")));
}

#[test]
fn a_menu_opens_from_a_row_or_its_word_and_closes_on_a_choice() {
    let mut form = on("talk", &Memory::default());
    let shown = |form: &Form| {
        let view = form.view();
        (
            view.menu.map(|menu| menu.key),
            view.more,
            view.sentence.iter().chain(&view.picked).any(|word| word.open),
            view.rows.iter().any(|row| row.open),
        )
    };
    let model = || Some("model=code".to_owned());
    form.toggle_word("model=code");
    assert_eq!(shown(&form), (model(), false, true, false));
    form.toggle_row("harness=code");
    assert_eq!(shown(&form), (Some("harness=code".to_owned()), false, false, true));
    form.toggle_more();
    assert_eq!(shown(&form), (None, true, false, false), "one at a time");
    form.toggle_word("model=code");
    assert_eq!(shown(&form), (model(), false, true, false), "nor More with a word's");
    form.close_menu();
    assert_eq!(shown(&form), (None, false, false, false));
    form.toggle_word("model=code");
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    assert_eq!(shown(&form), (None, false, false, false));
}

#[test]
fn no_answer_changes_the_project() {
    for origin in [Origin::Project("flotilla".into()), Origin::Outside] {
        let mut form = Form::new(&origin, &Memory::default());
        answer(&mut form);
        form.choose_workflow("talk", &Memory::default());
        form.toggle_options();
        answer(&mut form);
        let before = says(&form, "Project").0;
        form.choose(PROJECT, "fleet", &Memory::default()).unwrap();
        assert_eq!(says(&form, "Project").0, "Fleet");
        answer(&mut form);
        form.undo(PROJECT, &Memory::default());
        assert_eq!(says(&form, "Project").0, before, "at once");
        form.answered(form.request(None), Err("no daemon".into()), &Memory::default());
        assert_eq!(says(&form, "Project").0, before, "with flotilla unreachable too");
    }
}

#[test]
fn undoing_a_choice_says_what_it_goes_back_to() {
    let mut form = on("talk", &Memory::default());
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    answer(&mut form);
    assert_eq!(says(&form, "Model"), pair("opus", "set by the flotilla project"), "a value not chosen moves by itself");
    form.toggle_row("harness=code");
    answer(&mut form);
    assert_eq!(row(&form, "Harness").back_to, "Usually codex");
    form.undo("harness=code", &Memory::default());
    answer(&mut form);
    assert_eq!(row(&form, "Harness").value, "Usually codex");
}

#[test]
fn what_no_draw_settles_on_can_be_chosen_and_says_so() {
    let mut form = on("talk", &Memory::default());
    let request = form.request(None);
    let mut document: Value = serde_json::from_str(&preview(&request)).unwrap();
    let models = document["fields"].as_array_mut().unwrap().iter_mut().find(|field| field["name"] == "model").unwrap();
    models["options"][0]["never_drawn"] = json!("the weights give it none");
    form.answered(request, Ok(&document.to_string()), &Memory::default());
    let opus = row(&form, "Model").choices.into_iter().find(|choice| choice.value == "opus").unwrap();
    assert_eq!((opus.note.as_str(), opus.dimmed, opus.refused), ("never drawn, only chosen: the weights give it none", false, false));
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    assert_eq!(row(&form, "Model").value, "opus");
}

#[test]
fn a_model_no_harness_can_run_says_why_each_cannot() {
    let mut form = on("talk", &Memory::default());
    let request = form.request(None);
    let mut document: Value = serde_json::from_str(&preview(&request)).unwrap();
    let mut noted = |form: &mut Form, details: Value| {
        let models = document["fields"].as_array_mut().unwrap().iter_mut().find(|field| field["name"] == "model").unwrap();
        models["options"][0]["refused"] = json!("no harness that can be used runs it");
        models["options"][0]["details"] = details;
        form.answered(request.clone(), Ok(&document.to_string()), &Memory::default());
        row(form, "Model").choices.into_iter().find(|choice| choice.value == "opus").unwrap()
    };
    let opus = noted(&mut form, json!(["claude-code: no account", "opencode: no shape"]));
    assert_eq!((opus.note.as_str(), opus.dimmed, opus.refused), ("claude-code: no account; opencode: no shape", true, true));
    assert_eq!(noted(&mut form, json!([])).note, "no harness that can be used runs it");
}

#[test]
fn a_clashing_choice_wins_and_undo_restores_both() {
    let mut form = on("talk", &Memory::default());
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    form.choose("model=code", "opus", &Memory::default()).unwrap();
    answer(&mut form);
    let astra = row(&form, "Model").choices.into_iter().find(|choice| choice.value == "astra").unwrap();
    assert!(astra.dimmed && !astra.refused);
    assert_eq!(astra.note, "claude-code does not run astra · will change harness");

    form.choose("model=code", "astra", &Memory::default()).unwrap();
    answer(&mut form);
    assert_eq!(form.view().changed, "Changed harness to codex: claude-code does not run astra.");
    assert_eq!((row(&form, "Harness").own, says(&form, "Model")), (false, pair("astra", "your pick")));

    form.restore();
    answer(&mut form);
    assert_eq!((says(&form, "Harness").0, says(&form, "Model").0), (CLAUDE.into(), "opus".into()));
    assert_eq!(form.view().changed, "");
}

#[test]
fn a_start_that_would_be_refused_says_so_with_what_mends_it() {
    let mut memory = Memory::default();
    let choices = Choices::new([("placement".into(), vec!["on-kiwi".into()])]);
    memory.started(&here(), &ConvoyStart { project: "flotilla".into(), workflow: "talk".into(), choices, ..Default::default() });
    let mut form = on("talk", &memory);
    assert_eq!(says(&form, "Machine"), pair("kiwi", "from last time"));
    let trouble = &form.view().troubles[0];
    assert_eq!((trouble.text.as_str(), trouble.fix.as_str()), ("kiwi: no space", "Use feta (docker-crew-image-feta) instead"));
    assert!(!form.view().ready && form.start("Go").is_err());

    let undo = trouble.undo.clone();
    form.undo(&undo, &memory);
    answer(&mut form);
    assert!(form.view().ready && form.view().troubles.is_empty());
    assert!(form.choose("placement", "on-kiwi", &memory).is_err(), "what flotilla refuses cannot be chosen");
}

#[test]
fn a_refusal_with_more_to_say_keeps_it_until_asked_why() {
    let mut form = on("talk", &Memory::default());
    let request = form.request(None);
    let mut document: Value = serde_json::from_str(&preview(&request)).unwrap();
    let details = ["feta: astra 0.158", "kiwi: no astra"];
    let summary = "No machine here has astra 0.160 or newer";
    document["ready"] = json!(false);
    document["refusals"] = json!([{ "field": "placement", "reason": "candidates: 11, 12", "summary": summary, "details": details }]);
    form.answered(request, Ok(&document.to_string()), &Memory::default());
    let shown = |form: &Form| {
        let trouble = form.view().troubles[0].clone();
        (trouble.text, trouble.why, trouble.why_open)
    };
    assert_eq!(shown(&form), (summary.into(), details.join("\n"), false));
    assert_eq!(form.start("Go").unwrap_err(), summary);
    form.toggle_why(summary);
    assert!(shown(&form).2);
    form.toggle_why(summary);
    assert!(!shown(&form).2);
}

#[test]
fn undoing_a_choice_is_offered_only_when_it_mends_the_start() {
    let mut form = Form::new(&Origin::Project("harbour".into()), &Memory::default());
    answer(&mut form);
    form.choose_workflow("talk", &Memory::default());
    form.choose("placement", "on-feta", &Memory::default()).unwrap();
    answer(&mut form);
    let view = form.view();
    assert_eq!((view.troubles.len(), view.troubles[0].fix.as_str(), view.ready), (1, "", false));
}

#[test]
fn a_needed_input_shows_without_opening_options() {
    let mut form = picker();
    answer(&mut form);
    form.choose_workflow("build", &Memory::default());
    answer(&mut form);
    let view = form.view();
    assert_eq!(view.rows.iter().map(|row| (row.label.as_str(), row.source.as_str())).collect::<Vec<_>>(), [("Target platform", "needed")]);
    assert!(!view.ready);
    form.choose("inputs.target", "linux", &Memory::default()).unwrap();
    answer(&mut form);
    assert!(form.start("Go").unwrap().argv(&[], "go").contains(&"--input=target=linux".to_owned()));
}

#[test]
fn features_are_turned_on_and_off_one_by_one() {
    let mut form = on("talk", &Memory::default());
    for feature in ["wire", "ui", "wire"] {
        form.choose("features", feature, &Memory::default()).unwrap();
    }
    assert_eq!(row(&form, "Features").value, "ui");
}

#[test]
fn an_unreachable_flotilla_shows_no_values_and_can_be_asked_again() {
    let mut form = on("talk", &Memory::default());
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    let request = form.wants().unwrap();
    form.answered(request, Err("no daemon".into()), &Memory::default());
    let view = form.view();
    assert!(view.unreachable && !view.ready && view.troubles[0].text.ends_with("no daemon"));
    assert_eq!(row(&form, "Model").value, "…");
    assert_eq!(form.wants(), None, "it is asked again only when told to");
    form.retry();
    answer(&mut form);
    assert!(form.view().ready && !form.view().unreachable);
}

#[test]
fn choices_are_remembered_per_project_and_workflow_without_the_title() {
    let mut form = on("talk", &Memory::default());
    form.type_text(TITLE, "One convoy's name");
    form.choose("model=code", "sonnet", &Memory::default()).unwrap();
    answer(&mut form);
    let mut memory = Memory::default();
    memory.started(&here(), &form.start("Go").unwrap());
    let memory: Memory = serde_json::from_str(&serde_json::to_string(&memory).unwrap()).unwrap();
    assert_eq!(memory.choices("flotilla", "talk"), Choices::new([("model=code".into(), vec!["sonnet".into()])]));
    assert_eq!(memory.choices("flotilla", "build"), Choices::default());
    assert_eq!(memory.choices("fleet", "talk"), Choices::default());

    // Another workflow and back keeps what was chosen here.
    form.choose_workflow("build", &memory);
    form.choose_workflow("talk", &memory);
    assert_eq!(says(&form, "Model"), pair("sonnet", "your pick"));
    // Another project has its own.
    form.choose(PROJECT, "fleet", &memory).unwrap();
    answer(&mut form);
    assert_eq!((says(&form, "Project"), row(&form, "Model").own), (pair("Fleet", "your pick"), false));
}

#[test]
fn a_picker_outside_any_project_takes_the_one_flotilla_names() {
    let mut form = Form::new(&Origin::Outside, &Memory::default());
    assert_eq!(flag(&form.wants().unwrap(), "project"), None);
    answer(&mut form);
    form.choose_workflow("talk", &Memory::default());
    answer(&mut form);
    assert_eq!(form.start("Go").unwrap().project, "fleet");
}

#[test]
fn a_start_runs_what_its_command_says() {
    let mut form = on("talk", &Memory::default());
    form.type_text(TITLE, "Rob's plan");
    form.type_text("needs", "gui, tool:gh");
    form.choose("harness=code", CLAUDE, &Memory::default()).unwrap();
    answer(&mut form);
    let start = form.start("- fix it\nthen say so").unwrap();
    let name = start.name(b"picker-1");
    assert!(name.starts_with("rob-s-plan-"), "{name}");
    assert_ne!(name, start.name(b"picker-2"), "two pickers name two convoys");
    let argv = start.argv(&[], &name);
    let flags = ["--project=flotilla", "--workflow=talk", "--instruction=- fix it\nthen say so", "--need=gui", "--need=tool:gh"];
    assert_eq!(argv[..3], ["flotilla", "convoy", "start"]);
    assert_eq!(argv[3..8], flags);
    assert_eq!(argv[8..], ["--title=Rob's plan", "--agent=code=claude-code", &format!("--name={name}"), "--no-attach"]);
    assert_eq!(
        form.command("- fix it").unwrap(),
        "flotilla convoy start --project=flotilla --workflow=talk --instruction='- fix it' --need=gui --need=tool:gh \
         --title='Rob'\\''s plan' --agent=code=claude-code"
    );
}

#[test]
fn a_name_is_a_slug_of_at_most_its_words_and_tag() {
    for words in ["", "!!!", "ÅÄÖ only", &"word ".repeat(30), "Title"] {
        let name = ConvoyStart { brief: words.into(), ..Default::default() }.name(b"x");
        assert!(name.len() <= NAME_WORDS + 7, "{name}");
        assert!(name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'), "{name}");
        assert!(!name.starts_with('-') && !name.contains("--"), "{name}");
    }
}

/// Two fleets answer for themselves: when the one a picker is in becomes
/// known, or another, what the first said is not taken for the second's.
#[test]
fn a_picker_moved_to_another_daemon_asks_it_again() {
    let mut form = picker();
    answer(&mut form);
    assert_eq!(form.wants(), None);
    let daemon = ["--daemon", "tender/ab12:flotilla/http/lab/feta"].map(str::to_owned);
    assert!(form.ask_at(daemon.to_vec()));
    assert_eq!(form.wants().unwrap()[1..5], [&daemon[..], &["convoy", "preview"].map(str::to_owned)].concat());
    assert!(!form.ask_at(daemon.to_vec()));
}
