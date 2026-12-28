//! What a described type offers beyond serde's derives (#4539). Its bytes against theirs are
//! `flotilla-protocol`'s `command_bytes` test.
use chrono::{DateTime, Utc};
use flotilla_address::Address;
use flotilla_schema::shape::{read, read_field, write, Body, Cell, Document, Meaning, Shaped};
use flotilla_schema::Shaped;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Shaped)]
struct Session {
    #[shape(number = 1, intern = "nm")]
    name: String,
    #[shape(number = 4)]
    phase: Phase,
    #[shape(number = 2)]
    since: DateTime<Utc>,
    #[shape(number = 3, reference = "Convoy")]
    convoy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    watchers: Vec<Address>,
    #[shape(held)]
    document: Option<String>,
    #[serde(flatten)]
    origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Shaped)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[shape(number = 1)]
    Running,
    #[shape(number = 2)]
    Lost { attempts: u8 },
}

#[derive(Debug, Clone, PartialEq, Shaped)]
#[serde(tag = "source", rename_all = "snake_case")]
enum Origin {
    Local,
    Replica { home: String },
}

fn written() -> Value {
    json!({
        "name": "coder", "phase": {"lost": {"attempts": 2}}, "since": "2026-12-27T01:02:03Z", "convoy": null,
        "watchers": ["host:feta"], "document": "sha256:ab", "source": "replica", "home": "feta",
    })
}

#[test]
fn a_field_is_read_without_reading_the_others() {
    let mut value = written();
    // Were it read, this would refuse the whole.
    value["since"] = json!({"not": "a time"});
    let field = |name: &str| read_field(Session::SHAPE, name, value.clone()).expect("the field reads");
    assert_eq!(field("name"), Cell::Text("coder".into()));
    assert_eq!(Phase::build(field("phase")), Ok(Phase::Lost { attempts: 2 }));
    assert_eq!(field("convoy"), Cell::Null);
    assert_eq!(field("no such field"), Cell::Missing);
    assert_eq!(field("home"), Cell::Text("feta".into()), "a field of the value flattened into it");
    assert!(read_field(Phase::SHAPE, "attempts", json!("running")).is_err(), "it has no fields of its own");
    // A variant's field, whose variant is known only once its name is read: `home` comes first.
    assert_eq!(read_field(Origin::SHAPE, "home", json!({"home": "feta", "source": "replica"})).expect("reads"), Cell::Text("feta".into()));
}

#[test]
fn a_field_is_replaced_without_the_type_and_what_is_not_known_is_kept() {
    let mut value = written();
    value["added later"] = json!({"deep": [1, -1, 2.5, null]});
    let mut document = Document::read(Session::SHAPE, value.clone()).expect("reads");
    assert_eq!(document.get::<String>("name"), Ok(Some("coder".into())));
    assert_eq!(document.get::<Option<String>>("convoy"), Ok(Some(None)));
    assert_eq!(serde_json::to_value(&document).expect("writes"), value);

    document.set("phase", &Phase::Running).expect("sets");
    document.set("convoy", &Some("c1".to_string())).expect("sets");
    value["phase"] = json!("running");
    value["convoy"] = json!("c1");
    assert_eq!(serde_json::to_value(&document).expect("writes"), value);
    assert!(document.set("phase", &7_u32).is_err(), "a value of another shape is refused");
    assert!(document.set("nothing", &7_u32).is_err());
    // The type itself still reads it, and knows only its own fields.
    assert_eq!(read::<Session, _>(value).expect("reads").phase, Phase::Running);
}

#[test]
fn a_variant_of_a_later_build_is_kept_where_the_type_refuses_it() {
    let nested = json!({"added": 1, "home": "feta", "source": "teleported", "name": "coder", "phase": {"paused": {"until": 3}},
        "since": "2026-12-27T01:02:03Z", "convoy": null, "document": null});
    let refused = read::<Session, _>(nested.clone()).expect_err("an unknown variant").to_string();
    assert!(refused.contains("unknown variant"), "{refused}");
    let mut document = Document::read(Session::SHAPE, nested.clone()).expect("reads");
    document.set("name", &"tester".to_string()).expect("sets");
    let mut expected = nested;
    expected["name"] = json!("tester");
    assert_eq!(serde_json::to_value(&document).expect("writes"), expected);

    for value in [json!({"source": "teleported", "via": [1]}), json!({"source": "replica", "home": "feta", "via": 1})] {
        assert_eq!(serde_json::to_value(Document::read(Origin::SHAPE, value.clone()).expect("reads")).expect("writes"), value);
    }
    assert_eq!(serde_json::to_value(Document::read(Phase::SHAPE, json!("paused")).expect("reads")).expect("writes"), json!("paused"));
}

#[test]
fn a_description_holds_numbers_and_meanings() {
    let Body::Record(fields) = Session::SHAPE.body else { panic!("a record") };
    let of = |name: &str| fields.iter().find(|field| field.name == name).expect("the field");
    assert_eq!((of("name").number, of("name").meaning()), (Some(1), Meaning::Name("nm")));
    assert_eq!((of("since").number, of("since").meaning()), (Some(2), Meaning::Time));
    assert_eq!((of("convoy").number, of("convoy").meaning()), (Some(3), Meaning::Reference("Convoy")));
    assert_eq!((of("document").number, of("document").meaning()), (None, Meaning::Held));
    assert_eq!(Address::SHAPE.meaning, Meaning::Reference(""));
}

#[test]
fn a_refusal_says_where() {
    let mut value = written();
    value["watchers"] = json!(["host:feta", "not an address"]);
    let refused = read::<Session, _>(value).expect_err("not an address").to_string();
    assert!(refused.starts_with("watchers.1: "), "{refused}");
    let session: Session = read(written()).expect("reads");
    assert_eq!(write(&session, serde_json::value::Serializer).expect("writes"), written());
}

#[test]
fn an_authoring_surface_still_names_each_unknown_field() {
    // How `manifest apply` and `flotillad validate` find them: the format's reader is wrapped.
    let mut value = written();
    value["phase"]["lost"]["atempts"] = json!(3);
    value["typo"] = json!({"deep": true});
    let mut unknown = Vec::new();
    let mut note = |path: serde_ignored::Path<'_>| unknown.push(path.to_string());
    let read: Session = read(serde_ignored::Deserializer::new(value, &mut note)).expect("reads");
    assert_eq!(read.phase, Phase::Lost { attempts: 2 });
    unknown.sort();
    assert_eq!(unknown, ["phase.lost.atempts", "typo"]);
}
