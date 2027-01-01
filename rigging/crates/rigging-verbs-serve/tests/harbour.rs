//! A service of its own, with its own kind and caller, serving verbs through this crate alone.
use std::collections::BTreeSet;

use async_trait::async_trait;
use rigging_verbs::{
    Catalogue, applies,
    wire::{Invocation, Status},
};
use rigging_verbs_serve::{
    Address, Call, Catalog, Columns, Duplicate, Failure, Kind, NativeVerb, Picks, Presentation, Refusal, Row, Service, SubjectTables, Verb,
    VerbRegistry, Verbs,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

struct Harbour;

impl Service for Harbour {
    /// The harbour master's name.
    type Caller = String;
    type Terms = ();
    type Address = Address;

    fn address(text: &str) -> Result<Address, String> {
        text.parse().map_err(|error: rigging_address::Error| error.to_string())
    }

    fn kind(address: &Address) -> Kind<'_> {
        address.kind()
    }
}

struct Boats;

impl SubjectTables for Boats {
    fn columns(&self, kind: Kind<'static>) -> Option<Columns> {
        let columns = ["name", "berth", "state"].map(str::to_owned).into();
        (kind == Kind::new("boat")).then(|| Columns { table: "boats".into(), columns, listed: BTreeSet::new() })
    }

    fn check_pick(&self, _: Kind<'static>, _: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Verb, Deserialize)]
#[verb(name = "boat.moor", subject = "boat", effect = "write", service = Harbour)]
struct Moor {
    /// Where to moor it.
    berth: i64,
    #[param(options("bow", "stern"), default = "bow")]
    line: String,
}

struct Mooring;

#[async_trait]
impl NativeVerb for Mooring {
    type Params = Moor;

    async fn run(&self, call: Call<'_, Harbour>, params: &Moor) -> Result<Option<Value>, Failure> {
        let [boat] = call.subjects else { return Err("one boat at a time".into()) };
        if params.berth > 9 {
            return Err(Failure::RefusedWith { reason: "no such berth".into(), detail: json!({"last": 9}) });
        }
        if params.berth < 0 {
            return Err(Failure::Refused("no such berth".into()));
        }
        Ok(Some(json!(format!("{} moors {} at {} by the {}", call.caller, boat.address.name(), params.berth, params.line))))
    }
}

#[derive(Verb, Deserialize)]
#[verb(name = "boat.scuttle", subject = "boat", effect = "destructive", service = Harbour)]
struct Scuttle {}

struct Scuttling;

#[async_trait]
impl NativeVerb for Scuttling {
    type Params = Scuttle;

    async fn run(&self, _: Call<'_, Harbour>, _: &Scuttle) -> Result<Option<Value>, Failure> {
        Ok(None)
    }
}

fn harbour() -> VerbRegistry<Harbour> {
    let mut registry = VerbRegistry::new();
    registry.register(Mooring).unwrap();
    registry.register(Scuttling).unwrap();
    registry
}

fn moor() -> Presentation {
    Presentation { picks: Picks::Each, when: vec![".state != moored".into()], ..Presentation::new("boat.moor") }
}

fn boat(state: &str) -> Row {
    Row::from([("state".into(), json!(state))])
}

fn fields(row: &Row) -> Map<String, Value> {
    row.clone().into_iter().collect()
}

// Behaviour: a service declares, registers and runs a verb on a kind of its own: each subject is
// checked against `when`, and its handler answers with the caller and typed parameters, defaults
// filled. The client side reads the same rows and judges `when` the same.
#[tokio::test]
async fn a_service_serves_a_verb_on_its_own_kind() {
    let mut registry = harbour();
    registry.present([moor()]).unwrap();
    let (catalog, unmatched) = Catalog::new(registry, &Boats);
    assert!(unmatched.is_empty());
    let entry = catalog.callable("boat.moor").unwrap();
    let request = Invocation {
        invocation: "i".into(),
        subjects: vec!["boat:ada".into(), "boat:bea".into()],
        params: Map::from_iter([("berth".into(), json!(3))]),
    };
    let addresses = entry.addresses(&request).unwrap();
    let params = entry.params(request.params.clone()).unwrap();
    let ada = entry.subject(&addresses[0], boat("adrift")).unwrap();
    let bea = entry.subject(&addresses[1], boat("moored")).unwrap_err();
    assert_eq!((bea.status, bea.condition.as_deref()), (Status::NotApplicable, Some(".state != moored")));
    let outcomes = entry.run(&"Grace".to_owned(), &[ada], &request.invocation, &params).await;
    assert_eq!(outcomes[0].result, Some(json!("Grace moors ada at 3 by the bow")));

    let mut client = Catalogue::new();
    client.upsert_verb(fields(&entry.row())).unwrap();
    entry.param_rows().for_each(|row| client.upsert_param(fields(&row)).unwrap());
    let verb = client.verb("boat.moor").unwrap();
    assert_eq!(verb.label, "Moor");
    for state in ["adrift", "moored"] {
        let served = entry.subject(&addresses[0], boat(state)).is_ok();
        assert_eq!(applies(verb, &fields(&boat(state))) == rigging_verbs::Applicability::Applies, served, "{state}");
    }
}

// Behaviour: a request that does not fit the declaration is refused whole, and a handler's own
// refusal is its subject's outcome.
#[tokio::test]
async fn a_request_that_does_not_fit_is_refused() {
    let mut registry = harbour();
    registry.present([moor()]).unwrap();
    let (catalog, _) = Catalog::new(registry, &Boats);
    let entry = catalog.callable("boat.moor").unwrap();
    let naming = |subjects: &[&str]| {
        let subjects = subjects.iter().map(|subject| (*subject).to_owned()).collect();
        entry.addresses(&Invocation { invocation: "i".into(), subjects, params: Map::new() }).map(|_| ())
    };
    for wrong in [&[][..], &["ada"], &["buoy:ada"], &["boat:ada", "boat:ada"]] {
        assert!(matches!(naming(wrong), Err(Refusal::Invalid(_))), "{wrong:?}");
    }
    for wrong in [json!({}), json!({"berth": "3"}), json!({"berth": 3, "line": "keel"}), json!({"berth": 3, "colour": "red"})] {
        assert!(matches!(entry.params(wrong.as_object().unwrap().clone()), Err(Refusal::Invalid(_))), "{wrong}");
    }
    let params = entry.params(Map::from_iter([("berth".into(), json!(-1))])).unwrap();
    let ada = entry.subject(&"boat:ada".parse().unwrap(), boat("adrift")).unwrap();
    let outcomes = entry.run(&"Grace".to_owned(), std::slice::from_ref(&ada), "i", &params).await;
    assert_eq!((outcomes[0].status, outcomes[0].reason.as_deref()), (Status::Refused, Some("no such berth")));
    let params = entry.params(Map::from_iter([("berth".into(), json!(10))])).unwrap();
    let outcomes = entry.run(&"Grace".to_owned(), &[ada], "i", &params).await;
    assert_eq!((outcomes[0].status, &outcomes[0].detail), (Status::Refused, &Some(json!({"last": 9}))));
    assert!(matches!(catalog.callable("boat.sink"), Err(Refusal::UnknownVerb(_))));
}

// Behaviour: a verb that fails the load check is listed with every reason and refused, not dropped.
#[test]
fn a_broken_verb_is_listed_with_its_reasons() {
    let mut registry = harbour();
    let when = vec!["state == adrift".into(), ".depth > 3".into()];
    registry.present([Presentation { when, ..Presentation::new("boat.scuttle") }, Presentation::new("boat.gone")]).unwrap();
    let (catalog, unmatched) = Catalog::new(registry, &Boats);
    assert_eq!(unmatched, ["boat.gone"]);
    assert_eq!(catalog.entries().count(), 2);
    let row = catalog.get("boat.scuttle").unwrap().row();
    assert_eq!(
        row["broken"],
        "condition `state == adrift`: expected a column path starting with `.`; `depth` is not a column of `boats`; \
         a destructive verb needs a confirm"
    );
    assert!(matches!(catalog.callable("boat.scuttle"), Err(Refusal::Conflict(_))));
}

// Behaviour: verbs and their entries from several declaring crates meet in one registry, each name
// once; a verb without an entry is presented by its name alone, and an entry naming no verb is set
// aside for the load check to report.
#[test]
fn verbs_and_entries_are_registered_once_and_matched_by_name() {
    let mut registry = VerbRegistry::new();
    registry.register(Mooring).unwrap();
    assert_eq!(registry.register(Mooring), Err(Duplicate::Verb("boat.moor")));
    registry.present([moor(), Presentation::new("boat.gone")]).unwrap();
    assert_eq!(registry.present([Presentation::new("boat.moor")]), Err(Duplicate::Presentation("boat.moor".into())));
    let Verbs { verbs, unmatched } = registry.clone().into_verbs();
    assert_eq!(verbs.len(), 1);
    assert_eq!(verbs[0].presentation, moor());
    assert_eq!(unmatched, [Presentation::new("boat.gone")]);
    let mut bare = VerbRegistry::<Harbour>::new();
    bare.register(Mooring).unwrap();
    assert_eq!(bare.into_verbs().verbs[0].presentation, Presentation::new("boat.moor"));
}
