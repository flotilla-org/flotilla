mod common;

use common::{fields, verb_row};
use rigging_verbs::{Catalogue, Effect, Note, Picks};
use serde_json::json;

fn names<'a>(catalogue: &'a Catalogue, kind: &'a str) -> Vec<&'a str> {
    catalogue.verbs_for(kind).map(|verb| verb.name.as_str()).collect()
}

#[test]
fn verbs_are_kept_by_kind_under_upsert_and_delete() {
    let mut catalogue = Catalogue::new();
    catalogue.upsert_verb(verb_row("convoy.abandon", "convoy", false, &[])).unwrap();
    catalogue.upsert_verb(verb_row("convoy.explain", "convoy", false, &[])).unwrap();
    catalogue.upsert_verb(verb_row("project.start_convoy", "project", false, &[])).unwrap();
    assert_eq!(names(&catalogue, "convoy"), ["convoy.abandon", "convoy.explain"]);
    assert_eq!(names(&catalogue, "project"), ["project.start_convoy"]);
    assert_eq!(names(&catalogue, "vessel"), Vec::<&str>::new());

    let mut moved = verb_row("convoy.explain", "vessel", false, &[]);
    moved.insert("picks".into(), json!("set"));
    catalogue.upsert_verb(moved).unwrap();
    assert_eq!(names(&catalogue, "convoy"), ["convoy.abandon"]);
    assert_eq!(names(&catalogue, "vessel"), ["convoy.explain"]);
    assert_eq!(catalogue.verb("convoy.explain").unwrap().picks, Picks::Set);

    catalogue.delete_verb("convoy.abandon");
    assert_eq!(names(&catalogue, "convoy"), Vec::<&str>::new());
    assert!(catalogue.verb("convoy.abandon").is_none());
}

#[test]
fn a_verb_only_a_crew_runs_is_no_persons() {
    let mut catalogue = Catalogue::new();
    let mut handoff = verb_row("convoy.handoff", "convoy", true, &[]);
    handoff.insert("crew_only".into(), json!(true));
    catalogue.upsert_verb(handoff).unwrap();
    catalogue.upsert_verb(verb_row("convoy.open", "convoy", true, &[])).unwrap();
    assert_eq!(names(&catalogue, "convoy"), ["convoy.open"]);
    assert_eq!(catalogue.default_for("convoy").unwrap().name, "convoy.open");
    assert_eq!(catalogue.notes(), []);
    assert!(catalogue.verb("convoy.handoff").is_some_and(|verb| verb.crew_only), "still catalogued");
}

#[test]
fn a_kinds_verbs_come_in_their_order_without_the_unlisted() {
    let mut catalogue = Catalogue::new();
    for (name, order, unlisted) in
        [("convoy.abandon", 2, false), ("convoy.end", 1, false), ("convoy.rename", 0, false), ("convoy.poke", 0, true)]
    {
        let mut row = verb_row(name, "convoy", unlisted, &[]);
        row.extend([("order".to_owned(), json!(order)), ("unlisted".to_owned(), json!(unlisted))]);
        catalogue.upsert_verb(row).unwrap();
    }
    assert_eq!(names(&catalogue, "convoy"), ["convoy.rename", "convoy.end", "convoy.abandon"]);
    assert!(catalogue.default_for("convoy").is_none(), "no row runs an unlisted verb");
    assert!(catalogue.verb("convoy.poke").is_some(), "still catalogued");
}

#[test]
fn a_row_reads_as_its_columns() {
    let mut catalogue = Catalogue::new();
    catalogue.upsert_verb(verb_row("convoy.abandon", "convoy", true, &[".status.phase != Landed"])).unwrap();
    let verb = catalogue.verb("convoy.abandon").unwrap();
    assert_eq!((verb.label.as_str(), verb.key.as_deref(), verb.default), ("Abandon", Some("a"), true));
    assert_eq!((verb.effect, verb.idempotent, verb.picks), (Effect::Destructive, true, Picks::Each));
    assert_eq!(verb.conditions[0].text(), ".status.phase != Landed");
    assert_eq!(
        (verb.reads.as_slice(), verb.result_subject.as_deref(), verb.broken.as_deref()),
        (&["status.phase".to_owned()][..], None, None)
    );
}

#[test]
fn a_row_that_does_not_fit_the_table_is_refused() {
    let mut catalogue = Catalogue::new();
    let mut row = verb_row("convoy.abandon", "convoy", false, &[]);
    row.insert("picks".into(), json!("many"));
    assert!(catalogue.upsert_verb(row).is_err());
    assert!(catalogue.verb("convoy.abandon").is_none());
}

#[test]
fn params_are_kept_by_verb_under_upsert_and_delete() {
    let param = |verb: &str, name: &str, ty: &str| {
        fields(json!({
            "verb": verb, "name": name, "label": name, "type": ty, "required": false, "default": null,
            "options": if ty == "enum" { json!(["soft", "hard"]) } else { json!(null) },
            "pick_view": null, "pick_where": null,
        }))
    };
    let mut catalogue = Catalogue::new();
    catalogue.upsert_param(param("convoy.abandon", "reason", "text")).unwrap();
    catalogue.upsert_param(param("convoy.abandon", "mode", "enum")).unwrap();
    catalogue.upsert_param(param("convoy.explain", "depth", "integer")).unwrap();
    let of =
        |catalogue: &Catalogue, verb: &str| catalogue.params(verb).map(|param| (param.name.clone(), param.ty.clone())).collect::<Vec<_>>();
    assert_eq!(of(&catalogue, "convoy.abandon"), [("mode".into(), "enum".into()), ("reason".into(), "text".into())]);
    assert_eq!(catalogue.params("convoy.abandon").next().unwrap().options.as_deref(), Some(&["soft".to_owned(), "hard".to_owned()][..]));

    catalogue.upsert_param(param("convoy.abandon", "reason", "string")).unwrap();
    catalogue.delete_param("convoy.abandon", "mode");
    assert_eq!(of(&catalogue, "convoy.abandon"), [("reason".into(), "string".into())]);
    assert_eq!(of(&catalogue, "convoy.explain"), [("depth".into(), "integer".into())]);
}

#[test]
fn the_first_default_of_a_kind_wins_and_the_rest_are_noted() {
    let mut catalogue = Catalogue::new();
    catalogue.upsert_verb(verb_row("convoy.open", "convoy", true, &[])).unwrap();
    catalogue.upsert_verb(verb_row("convoy.explain", "convoy", true, &[])).unwrap();
    catalogue.upsert_verb(verb_row("convoy.abandon", "convoy", false, &[])).unwrap();
    catalogue.upsert_verb(verb_row("project.start_convoy", "project", true, &[])).unwrap();
    assert_eq!(catalogue.default_for("convoy").unwrap().name, "convoy.explain");
    assert_eq!(catalogue.default_for("project").unwrap().name, "project.start_convoy");
    assert_eq!(
        catalogue.notes(),
        [Note::ExtraDefault { kind: "convoy".into(), kept: "convoy.explain".into(), ignored: "convoy.open".into() }]
    );

    catalogue.delete_verb("convoy.explain");
    assert_eq!(catalogue.default_for("convoy").unwrap().name, "convoy.open");
    assert_eq!(catalogue.notes(), []);
}
