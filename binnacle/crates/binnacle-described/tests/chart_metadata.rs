//! A schema's chart metadata: every property and role a described field
//! may declare for charts reads as its facts, and whatever this crate does
//! not know is kept as it came.

use binnacle_described::Schema;
use binnacle_format::facts::{CategoryFacts, DefaultAggregate, NaturalRange, Threshold};
use binnacle_format::interval::Step;
use binnacle_format::palette::{Color, Level, Rgb};
use serde_json::json;

fn schema() -> Schema {
    Schema::from_json(&json!({
        "fields": [
            {"name": "latency", "type": "number", "unit": "ms",
             "aggregate": "average",
             "range": {"min": 0, "max": 2000},
             "thresholds": [
                 {"value": 500, "level": "warn"},
                 {"value": 1000, "level": "critical"},
                 {"value": 1500, "level": "mauve"}
             ]},
            {"name": "bytes", "type": "integer", "unit": "By", "counter": true,
             "aggregate": {"name": "percentile", "params": [95]}},
            {"name": "state", "type": "string", "roles": ["state"],
             "categories": [
                 {"value": "running", "label": "Running", "level": "ok"},
                 {"value": "failed", "level": "critical", "color": "#d93a2b"},
                 {"value": "odd", "level": "purple"},
                 "idle"
             ]},
            {"name": "state_since", "type": "datetime", "roles": ["since"]},
            {"name": "finished", "type": "datetime", "roles": ["end"], "start": "started"},
            {"name": "started", "type": "datetime", "roles": ["time"], "interval": "PT15S"},
            {"name": "seen", "type": "datetime", "roles": ["time", "weather"], "irregular": true,
             "flavour": "salty"},
            {"name": "sequence", "type": "integer", "roles": ["sequence"]},
            {"name": "from", "type": "string", "roles": ["transition-from"]},
            {"name": "to", "type": "string", "roles": ["transition-to"]},
            {"name": "colour", "type": "string", "roles": ["color"]},
            {"name": "instant", "type": "datetime", "roles": ["time"], "interval": "PT0S"},
            {"name": "odd", "type": "number", "aggregate": 7, "range": "wide",
             "interval": "soon", "thresholds": "many", "start": "started"}
        ]
    }))
    .expect("the schema reads")
}

#[test]
fn a_measure_reads_its_aggregate_range_thresholds_and_counter() {
    let s = schema();
    let latency = s.fields[0].facts();
    assert!(latency.measure());
    assert_eq!(
        latency.aggregate,
        Some(DefaultAggregate {
            name: "average".into(),
            params: vec![]
        })
    );
    assert!(!latency.from_zero());
    assert_eq!(
        latency.range,
        Some(NaturalRange {
            min: Some(0.0),
            max: Some(2000.0)
        })
    );
    // A level this crate does not know is left out.
    assert_eq!(
        latency.thresholds,
        [
            Threshold {
                value: 500.0,
                level: Level::Warn
            },
            Threshold {
                value: 1000.0,
                level: Level::Critical
            },
        ]
    );
    assert_eq!(latency.level_at(499.0), None);
    assert_eq!(latency.level_at(500.0), Some(Level::Warn));
    assert_eq!(latency.level_at(1999.0), Some(Level::Critical));
    let bytes = s.fields[1].facts();
    assert!(bytes.counter);
    assert_eq!(
        bytes.aggregate,
        Some(DefaultAggregate {
            name: "percentile".into(),
            params: vec!["95".into()]
        })
    );
    assert!(!latency.counter);
}

#[test]
fn categories_read_their_levels_and_colours_in_their_declared_order() {
    let s = schema();
    let state = &s.fields[2];
    let categories = state.categories.as_ref().expect("categories");
    assert_eq!(categories[0].label.as_deref(), Some("Running"));
    assert_eq!(categories[0].level, Some(Level::Ok));
    assert_eq!(categories[1].color, Color::parse("#D93A2B"));
    assert_eq!(categories[2].level, None, "an unknown level is none");
    assert_eq!(categories[3].value, "idle");
    let facts = state.facts();
    let levels: Vec<&CategoryFacts> = facts.categories.iter().collect();
    assert_eq!(
        levels.iter().map(|c| c.value.as_str()).collect::<Vec<_>>(),
        ["running", "failed", "odd", "idle"]
    );
    assert_eq!(facts.category_level("failed"), Some(Level::Critical));
    assert_eq!(facts.category_level("idle"), None);
    assert!(!facts.measure());
}

#[test]
fn time_fields_read_their_spacing_and_an_end_field_its_start() {
    let s = schema();
    let started = s.fields[5].facts();
    assert_eq!(started.interval, Some(Step::Millis(15_000)));
    assert!(!started.irregular);
    assert!(s.fields[6].facts().irregular);
    assert_eq!(s.fields[4].facts().start.as_deref(), Some("started"));
    assert_eq!(s.fields[11].facts().interval, None, "a spacing of nothing");
}

#[test]
fn every_new_role_is_listed_and_unknown_roles_and_properties_are_kept() {
    let s = schema();
    let roles: Vec<Vec<&str>> = (s.fields.iter())
        .map(|f| f.roles.iter().map(String::as_str).collect())
        .collect();
    for (at, role) in [
        (2, "state"),
        (3, "since"),
        (4, "end"),
        (5, "time"),
        (7, "sequence"),
        (8, "transition-from"),
        (9, "transition-to"),
        (10, "color"),
    ] {
        assert!(s.fields[at].has_role(role), "{role}");
        assert_eq!(
            binnacle_format::Role::from_name(role).name(),
            role,
            "binnacle-format knows {role}"
        );
    }
    assert_eq!(roles[6], ["time", "weather"]);
    assert_eq!(s.fields[6].property("flavour"), Some(&json!("salty")));
    assert_eq!(
        s.fields[0]
            .property("thresholds")
            .map(|t| t.as_array().map(Vec::len)),
        Some(Some(3))
    );
}

#[test]
fn properties_of_the_wrong_shape_say_nothing_but_are_kept() {
    let s = schema();
    let odd = &s.fields[12];
    let facts = odd.facts();
    assert_eq!(facts.aggregate, None);
    assert_eq!(facts.range, None);
    assert_eq!(facts.interval, None);
    assert!(facts.thresholds.is_empty());
    assert_eq!(facts.start, None, "only an end field pairs with a start");
    assert_eq!(odd.property("range"), Some(&json!("wide")));
}

#[test]
fn a_column_formats_by_time_wherever_its_field_lists_it_else_its_first_known_role() {
    use binnacle_described::{DescribedSource, HostRequest, Message, Received, Scope};
    use binnacle_format::Role;
    let mut source = DescribedSource::new("convoys", Scope::new("flotilla"));
    assert!(matches!(
        source.poll_request(),
        Some(HostRequest::OpenWatch(_))
    ));
    let table = json!({"type": "table", "schema": {"fields": [
        {"name": "id", "type": "integer", "roles": ["key"]},
        {"name": "since", "type": "datetime", "roles": ["since"]},
        {"name": "both", "type": "datetime", "roles": ["since", "time"]},
        {"name": "state", "type": "string", "roles": ["weather", "state"]},
    ], "primaryKey": ["id"]}});
    let message = Message::from_json(&table).unwrap();
    assert!(matches!(source.receive(message), Received::Applied(_)));
    let role = |name| (source.column(source.column_key(name).unwrap()).unwrap()).role();
    assert_eq!(role("id"), Role::None);
    assert_eq!(role("since"), Role::Since);
    assert_eq!(role("both"), Role::Time, "dates still draw relative");
    assert_eq!(role("state"), Role::State);
}

#[test]
fn a_colour_is_a_hex_for_both_themes_or_a_light_and_a_dark_and_a_field_names_its_source() {
    let s = Schema::from_json(&json!({
        "fields": [
            {"name": "provider", "type": "string", "color": "provider_colour",
             "categories": [
                 {"value": "aws", "color": "#ff9900"},
                 {"value": "gcp", "color": {"light": "#4285F4", "dark": "#8AB4F8"}},
                 {"value": "azure", "color": "blue"},
                 {"value": "oci", "color": {"light": "#C74634"}}
             ]},
            {"name": "provider_colour", "type": "string", "roles": ["color"]}
        ]
    }))
    .expect("the schema reads");
    let facts = s.fields[0].facts();
    let colors: Vec<Option<Color>> = facts.categories.iter().map(|c| c.color).collect();
    assert_eq!(
        colors,
        [
            Some(Color::both(Rgb(0xFF, 0x99, 0x00))),
            Some(Color {
                light: Rgb(0x42, 0x85, 0xF4),
                dark: Rgb(0x8A, 0xB4, 0xF8)
            }),
            None,
            None,
        ],
        "a name and a half pair are no colour"
    );
    assert_eq!(facts.category_color("aws"), colors[0]);
    assert_eq!(facts.color.as_deref(), Some("provider_colour"));
    assert_eq!(s.fields[1].facts().color, None);
}
