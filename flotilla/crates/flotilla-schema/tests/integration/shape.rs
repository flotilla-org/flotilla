//! What a described type offers beyond serde's derives (#4539). Its bytes against theirs are
//! `flotilla-protocol`'s `command_bytes` test.
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use chrono::{DateTime, Utc};
use flotilla_address::Address;
use flotilla_schema::shape::{read, read_field, write, Body, Cell, Document, Format, HasShape, Meaning, Paths, Refused, Shape, Shaped};
use flotilla_schema::Shaped;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Shaped)]
struct Session {
    #[shape(intern = "nm")]
    name: String,
    phase: Phase,
    since: DateTime<Utc>,
    #[shape(reference = "Convoy")]
    convoy: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    watchers: Vec<Address>,
    #[shape(held(Origin, json))]
    document: Option<String>,
    #[serde(flatten)]
    origin: Origin,
}

#[derive(Debug, Clone, PartialEq, Shaped)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Running,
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
    assert_eq!(field("home"), Cell::Text("feta".into()), "a field of the value flattened into it");
    assert!(read_field(Phase::SHAPE, "attempts", json!("running")).is_err(), "it has no fields of its own");
    // A variant's field, whose variant is known only once its name is read: `home` comes first.
    assert_eq!(read_field(Origin::SHAPE, "home", json!({"home": "feta", "source": "replica"})).expect("reads"), Cell::Text("feta".into()));
}

#[test]
fn a_field_is_replaced_without_the_type_and_what_is_not_known_beside_it_is_kept() {
    let mut value = written();
    value["added later"] = json!({"deep": [1, -1, 2.5, null]});
    let mut document = Document::read(Session::SHAPE, value.clone()).expect("reads");
    assert_eq!(document.get::<String>("name"), Ok(Some("coder".into())));
    assert_eq!(document.get::<Option<String>>("convoy"), Ok(Some(None)));
    assert_eq!(serde_json::to_value(&document).expect("writes"), value);

    document.replace("phase", &Phase::Running).expect("sets");
    document.replace("convoy", &Some("c1".to_string())).expect("sets");
    // A field of the value flattened into it.
    assert_eq!(document.get::<String>("home"), Ok(Some("feta".into())));
    document.replace("home", &"kiwi".to_string()).expect("sets");
    value["phase"] = json!("running");
    value["convoy"] = json!("c1");
    value["home"] = json!("kiwi");
    assert_eq!(serde_json::to_value(&document).expect("writes"), value);
    assert!(document.replace("phase", &7_u32).is_err(), "a value of another shape is refused");
    assert!(document.replace("nothing", &7_u32).is_err());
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
    document.replace("name", &"tester".to_string()).expect("sets");
    assert!(document.get::<String>("home").is_err(), "whether it is the unknown variant's cannot be told");
    let mut expected = nested;
    expected["name"] = json!("tester");
    assert_eq!(serde_json::to_value(&document).expect("writes"), expected);

    for value in [json!({"source": "teleported", "via": [1]}), json!({"source": "replica", "home": "feta", "via": 1})] {
        assert_eq!(serde_json::to_value(Document::read(Origin::SHAPE, value.clone()).expect("reads")).expect("writes"), value);
    }
    assert_eq!(serde_json::to_value(Document::read(Phase::SHAPE, json!("paused")).expect("reads")).expect("writes"), json!("paused"));
}

#[test]
fn what_is_wrong_beside_a_field_does_not_stop_its_reading() {
    let mut value = written();
    value["source"] = json!("teleported");
    assert_eq!(read_field(Session::SHAPE, "name", value.clone()).expect("reads"), Cell::Text("coder".into()));
    let refused = read_field(Session::SHAPE, "home", value).expect_err("it may be the unknown variant's").to_string();
    assert!(refused.contains("unknown variant `teleported`"), "{refused}");
}

#[test]
fn a_misspelt_name_and_a_required_field_that_is_missing_are_refused() {
    let mut value = written();
    for field in ["name", "convoy", "watchers", "home"] {
        value.as_object_mut().expect("a map").remove(field);
    }
    let field = |name: &str| read_field(Session::SHAPE, name, value.clone()).map_err(|error| error.to_string());
    assert_eq!(field("nmae"), Err("Session has no field `nmae`".into()));
    assert_eq!(field("name"), Err("missing field `name`".into()));
    assert_eq!(field("home"), Err("missing field `home`".into()));
    assert_eq!(field("convoy"), Ok(Cell::Missing));
    assert_eq!(field("watchers"), Ok(Cell::Missing));
    assert_eq!(read_field(Origin::SHAPE, "home", json!({"source": "local"})).expect("reads"), Cell::Missing, "another variant's");

    let document = Document::read(Origin::SHAPE, json!({"source": "local"})).expect("reads");
    assert_eq!(document.get::<String>("home"), Ok(None));
    assert!(document.clone().replace("home", &"feta".to_string()).is_err());
    assert_eq!(document.get::<String>("hmoe"), Err(Refused::new("Origin has no field `hmoe`")));
}

#[test]
fn replacing_a_field_is_not_a_patch() {
    let mut value = written();
    value["phase"]["lost"]["added later"] = json!(1);
    let mut document = Document::read(Session::SHAPE, value.clone()).expect("reads");
    assert_eq!(serde_json::to_value(&document).expect("writes"), value);
    document.replace("phase", &Phase::Lost { attempts: 3 }).expect("sets");
    assert_eq!(serde_json::to_value(&document).expect("writes")["phase"], json!({"lost": {"attempts": 3}}));
}

#[derive(Debug, Clone, PartialEq, Shaped)]
struct Since(DateTime<Utc>);

#[derive(Debug, Clone, PartialEq, Shaped)]
struct Seat(Address);

#[derive(Debug, Clone, PartialEq, Shaped)]
#[shape(reference = "Convoy")]
struct ConvoyId(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Shaped)]
#[serde(rename_all = "snake_case")]
enum Colour {
    Red,
    DeepBlue,
}

#[derive(Debug, Clone, PartialEq, Shaped)]
#[shape(serde)]
struct Collections {
    #[shape(intern = "nm")]
    names: Option<BTreeSet<String>>,
    seats: Vec<Seat>,
    #[shape(intern = "nm")]
    by_name: BTreeMap<String, ConvoyId>,
    by_colour: BTreeMap<Colour, u8>,
    by_time: BTreeMap<DateTime<Utc>, u8>,
}

#[test]
fn a_meaning_is_the_innermost_values() {
    let field = |shape: &Shape, name: &str| {
        let Body::Record(fields) = shape.body else { panic!("a record") };
        *fields.iter().find(|field| field.name == name).expect("the field")
    };
    assert!(matches!(field(Session::SHAPE, "name").meaning(), Meaning::Name("nm")));
    assert!(matches!(field(Session::SHAPE, "convoy").meaning(), Meaning::Reference("Convoy")));
    assert!(matches!(field(Session::SHAPE, "watchers").meaning(), Meaning::Reference("")));
    let Meaning::Held { shape, format: Format::Json } = field(Session::SHAPE, "document").meaning() else { panic!("a held document") };
    assert_eq!(shape.name, "Origin");

    assert!(matches!(Since::SHAPE.body, Body::Time));
    assert!(matches!(Seat::SHAPE.meaning, Meaning::Reference("")));
    assert!(matches!(field(Collections::SHAPE, "names").meaning(), Meaning::Name("nm")));
    assert!(matches!(field(Collections::SHAPE, "seats").meaning(), Meaning::Reference("")));
    // A map's keys have the meaning written on it, and its values their own.
    let by_name = field(Collections::SHAPE, "by_name");
    assert!(matches!(by_name.meaning(), Meaning::Name("nm")));
    assert!(matches!(by_name.shape.body, Body::Map(_, Shape { meaning: Meaning::Reference("Convoy"), .. })));
}

// A derived type makes this check in a constant, so there it stops the build.
#[test]
#[should_panic(expected = "say what text means")]
fn a_meaning_with_no_text_to_land_on_is_refused() {
    let _ = Meaning::Name("nm").on(<Vec<DateTime<Utc>>>::SHAPE.body);
}

#[test]
fn a_set_is_not_a_list_and_a_map_has_keys_of_its_own() {
    let Body::Record([names, _, _, by_colour, by_time]) = Collections::SHAPE.body else { panic!("a record") };
    assert!(matches!(names.shape.body, Body::Optional(Shape { body: Body::Set(Shape { body: Body::Text, .. }), .. })));
    assert!(matches!(by_colour.shape.body, Body::Map(Shape { name: "Colour", body: Body::Choice(_), .. }, _)));
    assert!(matches!(by_time.shape.body, Body::Map(Shape { body: Body::Time, .. }, _)));

    let value = json!({"names": ["a", "b"], "seats": ["host:feta"], "by_name": {"a": "c1"},
        "by_colour": {"deep_blue": 2, "red": 1}, "by_time": {"2026-12-27T01:02:03.500Z": 1}});
    let read: Collections = read(value.clone()).expect("reads");
    assert_eq!(read.by_colour, BTreeMap::from([(Colour::Red, 1), (Colour::DeepBlue, 2)]));
    assert_eq!(write(&read, serde_json::value::Serializer).expect("writes"), value);
    let cbor = flotilla_cbor::to_vec(&read, &flotilla_cbor::Limits::default()).expect("writes CBOR");
    let again = flotilla_cbor::from_slice::<Collections>(&cbor, &flotilla_cbor::Limits::default()).expect("reads CBOR");
    assert_eq!(again, read);
}

#[test]
fn text_is_borrowed_until_a_type_keeps_it() {
    let text = written().to_string();
    let field = read_field(Session::SHAPE, "name", &mut serde_json::Deserializer::from_str(&text)).expect("reads");
    assert!(matches!(field, Cell::Text(Cow::Borrowed("coder"))));
    // Nor does a record that lies flat in memory have to give its text away.
    let flat = String::from("coder");
    assert_eq!(String::build(Cell::Text(Cow::Borrowed(&flat))), Ok(flat.clone()));
}

// Contract: what serde's derive leaves out when empty is left out, whatever it is made of.
#[test]
fn an_empty_field_is_left_out() {
    #[derive(Shaped)]
    #[shape(serde)]
    struct Role {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        workflow: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        overrides: Vec<String>,
        title: String,
    }
    let role = |workflow: &str| Role { workflow: workflow.into(), overrides: Vec::new(), title: String::new() };
    assert_eq!(serde_json::to_value(role("")).expect("writes"), json!({"title": ""}));
    assert_eq!(serde_json::to_value(role("govern")).expect("writes"), json!({"workflow": "govern", "title": ""}));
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

/// Described in part: enough to read some of its fields.
#[derive(flotilla_schema::HasShape)]
#[allow(dead_code)]
struct Launch {
    #[serde(default, rename = "ensure")]
    standing: Option<Seated>,
    seats: Vec<Seated>,
    #[serde(default)]
    pins: BTreeMap<String, Seated>,
    #[shape(undescribed)]
    rest: std::rc::Rc<()>,
}

#[derive(flotilla_schema::HasShape)]
#[allow(dead_code)]
struct Seated {
    role: String,
    #[serde(flatten)]
    place: Place,
}

#[derive(flotilla_schema::HasShape)]
#[allow(dead_code)]
struct Place {
    #[serde(default)]
    host: Option<String>,
}

fn found(paths: &[&str], text: &str) -> Result<Vec<(usize, Option<String>, String)>, String> {
    let mut all = Vec::new();
    Paths::new(Launch::SHAPE, paths)
        .map_err(|error| error.to_string())?
        .read(&mut serde_json::Deserializer::from_str(text), &mut |path, key, cell| {
            assert!(matches!(cell, Cell::Text(Cow::Borrowed(_))), "{cell:?} was copied");
            all.push((path, key.map(str::to_owned), String::build(cell).expect("text")));
        })
        .map_err(|error| error.to_string())?;
    Ok(all)
}

#[test]
fn several_fields_are_read_in_one_pass_at_any_depth() {
    let text = r#"{"ensure": {"role": "governor"}, "later": 1, "rest": {"x": [2]},
        "seats": [{"role": "coder", "host": "feta"}, {"role": "reviewer"}], "pins": {"work": {"role": "a", "host": "kiwi"}}}"#;
    let one = |path: usize, key: Option<&str>, text: &str| (path, key.map(str::to_owned), text.to_owned());
    assert_eq!(
        found(&["seats.role", "ensure.role", "pins.host", "seats.host"], text),
        Ok(vec![
            one(1, None, "governor"),
            one(0, None, "coder"),
            one(3, None, "feta"),
            one(0, None, "reviewer"),
            one(2, Some("work"), "kiwi")
        ])
    );
    // A field that may be left out is not handed over; one that must be written refuses the whole.
    assert_eq!(found(&["ensure.role"], "{}"), Ok(Vec::new()));
    assert_eq!(found(&["ensure.role"], r#"{"ensure": null}"#), Ok(Vec::new()));
    let refused = |paths: &[&str], text: &str| found(paths, text).expect_err("refused");
    assert!(refused(&["ensure.role"], r#"{"ensure": {}}"#).starts_with("missing field `role`"));
    assert!(refused(&["seats.role"], "{}").starts_with("missing field `seats`"));
    assert!(refused(&["ensure.role"], r#"{"ensure": {"role": "a", "role": "b"}}"#).starts_with("duplicate field `role`"));
    // Slips in a path are found before anything is read.
    assert_eq!(refused(&["ensure.rolle"], "{}"), "`ensure.rolle`: Seated has no field `rolle`");
    assert_eq!(refused(&["rest.x"], "{}"), "`rest.x`: a value not described yet is not a record");
    assert_eq!(refused(&["ensure.role", "ensure"], "{}"), "`ensure.role` lies within `ensure`");
}

// Contract: a part flattened in and not described yet is carried whole, beside what is described.
#[test]
fn a_flattened_part_not_described_is_kept_as_it_was_read() {
    #[derive(flotilla_schema::HasShape)]
    #[allow(dead_code)]
    struct Role {
        role: String,
        #[serde(flatten)]
        #[shape(undescribed)]
        rest: std::rc::Rc<()>,
    }
    let value = json!({"role": "governor", "repositories": ["flotilla"]});
    assert_eq!(serde_json::to_value(Document::read(Role::SHAPE, value.clone()).expect("reads")).expect("writes"), value);
    let refused = Paths::new(Role::SHAPE, &["repositories"]).expect_err("its fields are not known").to_string();
    assert_eq!(refused, "`repositories`: Role has no field `repositories`");
}
