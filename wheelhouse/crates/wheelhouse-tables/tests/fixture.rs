//! The sidebar fixture (data/sidebar/fixture.jsonl) is what the provider
//! gives for a synthetic fleet's rows, as flotillad describes and sends
//! them: a project, its convoys, their agent sessions, and the change
//! requests and issue they link, with change_request rows that give every
//! readiness. The host's diagnostics and tests open it with the daily
//! driver. `WHEELHOUSE_UPDATE_FIXTURE=1` writes it again.

mod support;

use serde_json::{json, Value as Json};
use support::*;
use wheelhouse_core::MetadataTarget;
use wheelhouse_tables::Subjects;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/sidebar/fixture.jsonl");

/// A command Facet that opens a shell, saying what it opened.
fn shell(label: &str, presentation: &str, said: &str) -> Json {
    json!({"recipe": "command", "label": label, "presentation": presentation,
        "argv": ["/bin/sh", "-c", format!("printf '{said}\\n'; exec /bin/sh")]})
}

/// The tables as flotillad describes them, each opening a shell in place
/// of `flotilla attach`.
fn fixture_description(table: &str) -> Json {
    let mut described = description(table);
    let facet = match table {
        "projects" => shell("Overview", "agents", "Project fixture"),
        "convoys" => shell("Attach", "agents", "Convoy fixture"),
        "agent_session" => shell("Attach", "terminal", "Session fixture"),
        _ => return described,
    };
    described["facets"] = json!([facet]);
    described
}

fn cr(repo: &str, number: u32) -> String {
    format!("forge:fixture/repo:org%2F{repo}/cr:{number}")
}

/// What the provider gives for the fixture's rows, one patch a line.
fn provided() -> String {
    let mut subjects = Subjects::new(&listing());
    let tables: Vec<(wheelhouse_tables::TableId, String)> = subjects.tables().map(|(id, name)| (id, name.to_owned())).collect();
    let mut send = |table: &str, message: Json| {
        subjects.requests();
        let id = tables.iter().find(|(_, name)| name == table).unwrap().0;
        subjects.receive(id, binnacle_described::Message::from_json(&message).unwrap());
    };
    for (_, table) in &tables {
        send(table, json!({"type": "table", "schema": fixture_description(table)}));
    }
    let rows = |send: &mut dyn FnMut(&str, Json), table: &str, rows: Vec<Json>| send(table, json!({"type": "rows", "rows": rows}));
    rows(&mut send, "projects", vec![project("p", "Example project")]);
    rows(
        &mut send,
        "convoys",
        vec![
            convoy("build", "p", "Ship sidebar subjects", "Active"),
            convoy("multi", "p", "Example workspace", "Active"),
            convoy("readiness", "p", "Readiness chips", "Active"),
            convoy("superseded", "p", "Earlier generation", "Abandoned"),
            convoy("landed", "p", "Landed convoy", "Landed"),
        ],
    );
    let session = |name: &str, convoy: &str, role: &str, state: &str| {
        let mut row = support::session(name, convoy, role, state);
        row["resource.home"] = json!("h");
        row["address"] = json!(format!("host:h/convoy:{convoy}/role:{role}/session:{name}"));
        row
    };
    rows(
        &mut send,
        "agent_session",
        vec![
            session("s1", "multi", "coder", "Live"),
            session("s2", "build", "reviewer", "Live"),
            session("s0", "multi", "planner", "Ended"),
        ],
    );
    let issue = "forge:fixture/repo:org%2Fwheelhouse/issue:137";
    // Build links three change requests and an issue; readiness links one
    // change request of every other readiness, the last no row observes.
    let mut links = vec![
        link("build", 0, &cr("wheelhouse", 281), "branch"),
        link("build", 1, &cr("cleat", 1000), "operator"),
        link("build", 2, &cr("wheelhouse", 2508), "operator"),
        link("build", 3, issue, "branch"),
        link("superseded", 0, &cr("wheelhouse", 281), "branch"),
    ];
    links.extend((1..=8).map(|n| link("readiness", n as i64, &cr("fearnought", n), "operator")));
    for link in &mut links {
        link["resource.home"] = json!("h");
    }
    rows(&mut send, "convoy_subjects", links);
    let observed = |address: String, state, checks, mergeable, review, actionable| {
        let mut row = change_request(&address, [state, checks, mergeable, review], actionable);
        row["number"] = json!(address.rsplit(':').next().unwrap());
        row
    };
    let (open, pass, mergeable, approved) = (Some("Open"), Some("Pass"), Some("Mergeable"), Some("Approved"));
    rows(
        &mut send,
        "change_request",
        vec![
            observed(cr("wheelhouse", 281), open, pass, mergeable, approved, Some(false)),
            observed(cr("cleat", 1000), open, Some("Fail"), mergeable, approved, Some(false)),
            observed(cr("wheelhouse", 2508), open, pass, mergeable, approved, Some(true)),
            observed(cr("fearnought", 1), open, pass, Some("Conflicting"), approved, Some(false)),
            observed(cr("fearnought", 2), Some("Draft"), pass, mergeable, approved, Some(false)),
            observed(cr("fearnought", 3), open, Some("Pending"), mergeable, approved, Some(false)),
            observed(cr("fearnought", 4), open, pass, mergeable, Some("Required"), Some(false)),
            observed(cr("fearnought", 5), Some("Merged"), pass, mergeable, approved, Some(false)),
            observed(cr("fearnought", 6), Some("Closed"), None, None, None, None),
            observed(cr("fearnought", 7), open, pass, None, approved, Some(false)),
        ],
    );
    subjects.requests();
    subjects.changes();
    // Parents before their children, each kind's entities by address.
    let mut patches = subjects.snapshot();
    let rank = |kind: &str| ["project", "convoy", "session", "cr", "issue"].iter().position(|k| *k == kind);
    patches.sort_by_key(|patch| match &patch.target {
        MetadataTarget::Entity(entity) => (rank(&entity.kind), entity.id.clone()),
        _ => (None, String::new()),
    });
    patches.iter().map(|patch| format!("{}\n", line(serde_json::to_value(patch).unwrap()))).collect()
}

/// A patch as one line, without what it leaves at its default: an empty
/// provider, an update's null TTL, precedence and ordinal.
fn line(mut value: Json) -> String {
    fn strip(value: &mut Json) {
        match value {
            Json::Object(map) => {
                map.retain(|key, v| !v.is_null() && !(key == "provider" && v == ""));
                map.values_mut().for_each(strip);
            }
            Json::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut value);
    value.to_string()
}

#[test]
fn the_sidebar_fixture_is_what_the_provider_gives() {
    let provided = provided();
    if std::env::var_os("WHEELHOUSE_UPDATE_FIXTURE").is_some() {
        std::fs::write(FIXTURE, &provided).unwrap();
    }
    let committed = std::fs::read_to_string(FIXTURE).unwrap().replace("\r\n", "\n");
    assert!(committed == provided, "data/sidebar/fixture.jsonl differs from what the provider gives; run with WHEELHOUSE_UPDATE_FIXTURE=1");
}

/// Every readiness a change request's chip can present is among the
/// fixture's, and the change request no row observes is unknown.
#[test]
fn the_fixture_gives_every_readiness() {
    let mut readiness = std::collections::BTreeMap::new();
    for line in provided().lines() {
        let patch: Json = serde_json::from_str(line).unwrap();
        if let Some(value) = patch["set"]["change_request.readiness"]["value"]["value"].as_str() {
            readiness.insert(patch["target"]["value"]["id"].as_str().unwrap().to_owned(), value.to_owned());
        }
    }
    let given: std::collections::BTreeSet<&str> = readiness.values().map(String::as_str).collect();
    assert_eq!(
        given,
        std::collections::BTreeSet::from([
            "ready_to_merge",
            "ci_failing",
            "awaiting_review_response",
            "conflicting",
            "draft",
            "checks_pending",
            "review_required",
            "merged_not_landed",
            "closed",
            "unknown",
        ])
    );
    assert_eq!(readiness[&cr("fearnought", 8)], "unknown", "linked, with no change_request row");
}
