//! The catalog's load check, and invocations' per-subject checks, `set` runs and parameters.
use std::{marker::PhantomData, sync::Arc};

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_protocol::{
    table::Row,
    verbs::{Invocation, Invoked, Status},
    By, CommandCaller,
};
use flotilla_schema::{ColumnDef, ColumnType, Table};
use flotilla_verbs::{Call, Failure, NativeVerb, ParamPresentation, Picks, Presentation, Verb, VerbRegistry};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::{
    catalog::{Catalog, Subjects},
    invoke::{AllowAll, Arrival, Policy, Refusal, Verbs},
    subjects::StoredSubjects,
};
use crate::server::{
    tables::{self, Held},
    tests::convoys_table,
};

#[derive(Verb, Deserialize)]
#[verb(name = "convoy.wipe", subject = "convoy", effect = "destructive", invocation)]
struct Wipe {}

#[derive(Verb, Deserialize)]
#[verb(name = "vessel.peek", subject = "vessel", effect = "read")]
struct PeekVessel {}

#[derive(Verb, Deserialize)]
#[verb(name = "convoy.retry", subject = "convoy", effect = "write")]
struct Retry {
    #[param(default = "lots")]
    _times: Option<i64>,
    #[param(options("a", "b"), default = "c")]
    _style: Option<String>,
    #[param(subject = "convoy", default = "project:flotilla")]
    _after: Option<Address>,
}

/// A verb that does nothing, over parameters `P`.
struct Inert<P>(PhantomData<P>);

fn inert<P: Verb + DeserializeOwned + Send + Sync + 'static>() -> Inert<P> {
    Inert::<P>(PhantomData)
}

#[async_trait]
impl<P: Verb + DeserializeOwned + Send + Sync + 'static> NativeVerb for Inert<P> {
    type Params = P;

    async fn run(&self, _call: Call<'_>, _params: &P) -> Result<Option<Value>, Failure> {
        Ok(None)
    }
}

struct Convoys;

#[async_trait]
impl Subjects for Convoys {
    fn table(&self, kind: flotilla_verbs::Kind<'static>) -> Option<Table> {
        (kind == Kind::Convoy.token()).then(convoys_table)
    }

    async fn held(&self, _namespace: &str, _address: &Address) -> Result<Held, String> {
        Ok(Held::Nowhere)
    }
}

fn broken(catalog: &Catalog, name: &str) -> Option<String> {
    catalog.get(name).expect("listed").broken.clone()
}

// Behaviour: the load check lists a verb that cannot run as
// broken, with every reason, rather than dropping it: a `when` that does not parse or reads no
// column of the subject's table, a confirm naming no column, a destructive verb without a
// confirm, `picks: set` on a verb that takes one subject a run, a second default of a kind, a
// subject kind no table serves, a default that does not fit its parameter, or a picker on a
// parameter that is no subject or whose `pick_where` reads what the picked kind's table lacks.
// An entry naming no verb is set aside as unmatched.
#[test]
fn the_load_check_lists_broken_verbs_with_their_reasons() {
    let mut registry = VerbRegistry::new();
    registry.register(inert::<Wipe>()).unwrap();
    registry.register(inert::<PeekVessel>()).unwrap();
    registry.register(inert::<Retry>()).unwrap();
    registry.register(inert::<Group>()).unwrap();
    registry.register(inert::<Tag>()).unwrap();
    let when = [".status.nothing == x", "status.phase", ".status.phase != Landed"].map(str::to_owned).to_vec();
    registry
        .present([
            Presentation { when, picks: Picks::Set, default: true, ..Presentation::new("convoy.wipe") },
            Presentation {
                confirm: Some("Retry {metadata.name} of {elsewhere} after {status.nothing}?".into()),
                params: [("_after", "nothing == row.subject"), ("_times", "metadata.name == row.subject")]
                    .map(|(name, pick)| (name.to_owned(), ParamPresentation { pick_where: Some(pick.into()), pick_view: None }))
                    .into(),
                ..Presentation::new("convoy.retry")
            },
            Presentation { default: true, picks: Picks::Set, ..Presentation::new("convoy.group") },
            Presentation::new("convoy.gone"),
        ])
        .unwrap();
    // A column of another table that lists convoys may be named; one of a table of other subjects may not.
    for (kind, column) in [(Kind::Convoy, "elsewhere"), (Kind::Vessel, "status.nothing")] {
        let mut listing = Table { name: "listing".into(), key: Vec::new(), ..convoys_table() };
        listing.columns = vec![ColumnDef::new(column, ColumnType::Text, false), ColumnDef::new("address", ColumnType::Text, false)];
        listing.columns[1].address = true;
        listing.declare_subject(Some(kind.token()), "address");
        registry.register_listing(listing);
    }
    let (catalog, unmatched) = Catalog::checked(registry, &Convoys);
    let wipe = broken(&catalog, "convoy.wipe").expect("broken");
    assert_eq!(
        wipe,
        "condition `status.phase`: expected a column path starting with `.`; `status.nothing` is not a column of `convoys`; \
         a destructive verb needs a confirm; the verb takes one subject at a time, so it cannot pick a set; \
         `convoy.group` is already the `convoy` default"
    );
    assert_eq!(broken(&catalog, "convoy.group"), None, "the first default by name, over a verb that takes a set");
    assert_eq!(broken(&catalog, "convoy.tag"), None);
    assert_eq!(unmatched, ["convoy.gone"]);
    assert_eq!(broken(&catalog, "vessel.peek").expect("broken"), "no table serves `vessel` subjects");
    assert_eq!(
        broken(&catalog, "convoy.retry").expect("broken"),
        "confirm names `status.nothing`, which is not a column of `convoys`; parameter `_after`: pick_where `nothing == row.subject`: \
         unknown field nothing; parameter `_times` is not a subject, so it has no picker; parameter `_times`: default `lots` does not parse as integer; \
         parameter `_style`: default `c` is not one of a, b; parameter `_after`: default `project:flotilla` is not a convoy address"
    );
    let (verbs, params) = catalog.rows();
    assert_eq!(verbs.len(), 5);
    let wipe = verbs.iter().find(|row| row["name"] == "convoy.wipe").expect("row");
    assert_eq!(wipe["reads"], json!(["status.nothing", "status.phase"]), "the conditions that parse");
    assert_eq!(wipe["label"], "Wipe");
    let style = params.iter().find(|row| row["name"] == "_style").expect("param");
    assert_eq!((&style["type"], &style["default"], &style["options"]), (&"enum".into(), &"c".into(), &json!(["a", "b"])));
}

// Behaviour: the verbs the composition root registers, with the
// entries their crates baked from `verbs/<kind>.yaml`, pass the load check against the tables the
// stores serve: every entry names a registered verb, every `when` parses and reads a column of
// its kind's table, every confirm names columns of it, every destructive verb asks, and a baked
// entry's label and `when` reach the `verbs` rows.
#[tokio::test]
async fn the_registered_verbs_are_not_broken() {
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let registry = crate::runtime::verb_registry(Some(Arc::clone(&daemon)), Some(Arc::new(Unrouted))).expect("each verb registered once");
    let subjects = tables::SubjectTables::new(registry.subjects());
    let stores = tables::Catalog::stores(
        daemon.resource_reads(),
        Some(daemon.decided_store()),
        daemon.memory_tables(),
        subjects,
        daemon.fleet_people().clone(),
        "test".into(),
    );
    let (subjects, undescribed) = StoredSubjects::new(stores);
    assert!(undescribed.is_empty(), "subject tables a daemon cannot describe: {undescribed:?}");
    let (catalog, unmatched) = Catalog::checked(registry, &subjects);
    for entry in catalog.entries() {
        assert_eq!(entry.broken, None, "{}", entry.declaration.name);
    }
    assert!(unmatched.is_empty(), "entries naming no verb: {unmatched:?}");
    let (verbs, _) = catalog.rows();
    let explain = verbs.iter().find(|row| row["name"] == "convoy.explain").expect("convoy.explain");
    assert_eq!((&explain["label"], &explain["picks"]), (&json!("Explain convoy"), &json!("each")));
    let abandon = verbs.iter().find(|row| row["name"] == "convoy.abandon").expect("convoy.abandon");
    assert_eq!((&abandon["label"], &abandon["person_when"][2]), (&json!("Abandon convoy"), &json!(".status.phase != Ended")));
}

/// A verb over a set of convoys.
#[derive(Verb, Deserialize, Serialize)]
#[verb(name = "convoy.group", subject = "convoy", effect = "write", invocation, set)]
struct Group {}

/// A verb with one parameter of each kind of type and default.
#[derive(Verb, Deserialize, Serialize)]
#[verb(name = "convoy.tag", subject = "convoy", effect = "write")]
struct Tag {
    count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    ratio: Option<f64>,
    #[param(options("a", "b"), default = "a")]
    mode: Option<String>,
    #[param(default = "3")]
    retries: Option<i64>,
    #[param(subject = "convoy")]
    #[serde(skip_serializing_if = "Option::is_none")]
    other: Option<Address>,
}

/// Answers with the subjects it ran over and the parameters it was given.
struct Echo<P>(PhantomData<P>);

fn echo<P: Verb + DeserializeOwned + Serialize + Send + Sync + 'static>() -> Echo<P> {
    Echo::<P>(PhantomData)
}

#[async_trait]
impl<P: Verb + DeserializeOwned + Serialize + Send + Sync + 'static> NativeVerb for Echo<P> {
    type Params = P;

    async fn run(&self, call: Call<'_>, params: &P) -> Result<Option<Value>, Failure> {
        let subjects: Vec<_> = call.subjects.iter().map(|subject| subject.address.to_string()).collect();
        Ok(Some(json!({"subjects": subjects, "params": params})))
    }
}

const RUNNING: &str = "project:flotilla/convoy:running";
const OTHER: &str = "project:flotilla/convoy:other";
const LANDED: &str = "project:flotilla/convoy:landed";

/// Convoy rows by address.
struct Rows;

#[async_trait]
impl Subjects for Rows {
    fn table(&self, kind: flotilla_verbs::Kind<'static>) -> Option<Table> {
        Convoys.table(kind)
    }

    async fn held(&self, _namespace: &str, address: &Address) -> Result<Held, String> {
        let phase = match address.as_str() {
            RUNNING | OTHER => "Running",
            LANDED => "Landed",
            _ => return Ok(Held::Nowhere),
        };
        Ok(Held::Here(Row::from([("status.phase".into(), json!(phase))])))
    }
}

const AWAY: &str = "project:flotilla/convoy:away";

/// [`Rows`], and `AWAY` held at home `there`.
struct RowsAndAway;

#[async_trait]
impl Subjects for RowsAndAway {
    fn table(&self, kind: flotilla_verbs::Kind<'static>) -> Option<Table> {
        Convoys.table(kind)
    }

    async fn held(&self, namespace: &str, address: &Address) -> Result<Held, String> {
        match address.as_str() {
            AWAY => Ok(Held::At("there".into())),
            _ => Rows.held(namespace, address).await,
        }
    }
}

/// A home that runs every subject it is called with.
struct Running;

#[async_trait]
impl super::Homes for Running {
    async fn invoke(
        &self,
        _: &str,
        _: &CommandCaller,
        _: &str,
        _: &flotilla_verbs::VerbDeclaration,
        request: Invocation,
    ) -> Result<Invoked, super::invoke::NotRun> {
        let outcomes = request.subjects.into_iter().map(|subject| flotilla_protocol::verbs::Outcome::done(subject, None)).collect();
        Ok(Invoked { invocation: request.invocation, outcomes, renamed: Vec::new() })
    }

    async fn name(&self, home: &str) -> String {
        home.to_owned()
    }
}

// Behaviour: a set whose subjects are held at different homes cannot run once with them all, so
// it runs nowhere; each of its subjects says so. Held at one other home, the set runs there.
#[tokio::test]
async fn a_set_held_at_different_homes_runs_nowhere() {
    let Verbs { catalog, .. } = verbs(Arc::new(AllowAll));
    let verbs = Verbs { catalog, subjects: Arc::new(RowsAndAway), policy: Arc::new(AllowAll), homes: Arc::new(Running) };
    let invoked = call(&verbs, "convoy.group", &[RUNNING, AWAY], json!({})).await.unwrap();
    assert_eq!(statuses(&invoked), [Status::Failed, Status::Failed]);
    assert!(invoked
        .outcomes
        .iter()
        .all(|outcome| outcome.error.as_deref() == Some("not run: the set's subjects are held at different homes")));
    let invoked = call(&verbs, "convoy.group", &[AWAY], json!({})).await.unwrap();
    assert_eq!(statuses(&invoked), [Status::Done]);
}

const RENAMED: &[(&str, u32)] = &[("hosts", 9)];

#[derive(Verb, Deserialize, Serialize)]
#[verb(name = "convoy.hail", was("convoy.ahoy", RENAMED), subject = "convoy", effect = "write")]
struct Hail {
    #[param(was("shout", RENAMED))]
    words: String,
    times: Option<u8>,
}

// Behaviour: a verb, and a parameter of one, runs by its old name; the answer says each old name
// the call used and what it is called now, and each is counted. No listing shows one, and a
// parameter given by both its names is refused.
#[tokio::test]
async fn a_renamed_verb_runs_by_its_old_name_and_says_its_new_one() {
    let mut registry = VerbRegistry::new();
    registry.register(echo::<Hail>()).unwrap();
    registry.present([Presentation { picks: Picks::Each, ..Presentation::new("convoy.hail") }]).unwrap();
    let catalog = Catalog::new(registry, &Rows);
    let verbs = Verbs { catalog, subjects: Arc::new(Rows), policy: Arc::new(AllowAll), homes: Arc::new(Running) };

    let old = call(&verbs, "convoy.ahoy", &[RUNNING], json!({"shout": "all hands", "times": 2})).await.unwrap();
    let new = call(&verbs, "convoy.hail", &[RUNNING], json!({"words": "all hands", "times": 2})).await.unwrap();
    assert_eq!(old.outcomes, new.outcomes);
    assert_eq!(statuses(&old), [Status::Done]);
    let said: Vec<_> = old.renamed.iter().map(ToString::to_string).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("the verb `convoy.ahoy` is now called `convoy.hail`"), "{said:?}");
    assert!(said[1].starts_with("the parameter `shout` is now called `words`"), "{said:?}");
    assert!(new.renamed.is_empty());

    let declaration = &verbs.catalog.get("convoy.ahoy").expect("the verb by its old name").declaration;
    assert_eq!(declaration.old_names().map(|old| old.uses()).collect::<Vec<_>>(), [1, 1]);
    let to = |version| declaration.spoken_to("hosts", version, Map::from_iter([("words".to_owned(), json!("hey"))]));
    assert_eq!(to(8), ("convoy.ahoy", Map::from_iter([("shout".to_owned(), json!("hey"))])));
    assert_eq!(to(9), ("convoy.hail", Map::from_iter([("words".to_owned(), json!("hey"))])));

    let listed = verbs.listing().to_string();
    assert!(listed.contains("convoy.hail") && !listed.contains("ahoy") && !listed.contains("shout"), "{listed}");
    let twice = call(&verbs, "convoy.hail", &[RUNNING], json!({"words": "a", "shout": "b"})).await;
    assert!(matches!(twice, Err(Refusal::Invalid(_))), "{twice:?}");
}

/// A verb run where the caller connects, as an artifact's put is.
#[derive(Verb, Deserialize, Serialize)]
#[verb(name = "convoy.peek", subject = "convoy", effect = "read", here)]
struct Peek {}

/// Refuses every caller on `AWAY`.
struct NotAway;

#[async_trait::async_trait]
impl Policy for NotAway {
    async fn allows(&self, _: &CommandCaller, _: &str, _: &flotilla_verbs::VerbDeclaration, subject: &Address) -> Result<(), String> {
        if subject.as_str() == AWAY {
            Err("not away".into())
        } else {
            Ok(())
        }
    }
}

// Behaviour: a verb declared to run where the caller connects runs at the daemon the caller
// reached even when its subject is held at another home, where the caller's files and session
// are not (#4967: a crew's artifact put on b5's smoke convoy, homed on another host, found no
// crew session there). Its subject is still checked against the caller first. Any other verb
// on that subject runs at the subject's home.
#[tokio::test]
async fn a_verb_run_here_is_not_passed_to_its_subjects_home() {
    let mut registry = VerbRegistry::new();
    registry.register(echo::<Peek>()).unwrap();
    registry.register(echo::<Tag>()).unwrap();
    registry
        .present([
            Presentation { picks: Picks::Each, ..Presentation::new("convoy.peek") },
            Presentation { picks: Picks::Each, ..Presentation::new("convoy.tag") },
        ])
        .unwrap();
    let catalog = Catalog::new(registry, &Rows);
    let verbs = Verbs { catalog, subjects: Arc::new(RowsAndAway), policy: Arc::new(AllowAll), homes: Arc::new(Running) };

    let here = call(&verbs, "convoy.peek", &[AWAY], json!({})).await.unwrap();
    assert_eq!(statuses(&here), [Status::Done]);
    assert_eq!(here.outcomes[0].result, Some(json!({"subjects": [AWAY], "params": {}})), "run here, by this daemon's handler");

    let there = call(&verbs, "convoy.tag", &[AWAY], json!({"count": 1})).await.unwrap();
    assert_eq!(statuses(&there), [Status::Done]);
    assert_eq!(there.outcomes[0].result, None, "run at its home, which answers with nothing");

    let Verbs { catalog, .. } = verbs;
    let refusing = Verbs { catalog, subjects: Arc::new(RowsAndAway), policy: Arc::new(NotAway), homes: Arc::new(Running) };
    let refused = call(&refusing, "convoy.peek", &[AWAY], json!({})).await;
    assert!(matches!(refused, Err(Refusal::Unauthorized { ref subject, .. }) if subject == AWAY), "{refused:?}");
}

/// Refuses every caller on `OTHER`.
struct NotOther;

#[async_trait::async_trait]
impl Policy for NotOther {
    async fn allows(&self, _: &CommandCaller, _: &str, _: &flotilla_verbs::VerbDeclaration, subject: &Address) -> Result<(), String> {
        if subject.as_str() == OTHER {
            Err("not on other".into())
        } else {
            Ok(())
        }
    }
}

fn verbs(policy: Arc<dyn Policy>) -> Verbs {
    let mut registry = VerbRegistry::new();
    registry.register(echo::<Group>()).unwrap();
    registry.register(echo::<Tag>()).unwrap();
    let group = Presentation { picks: Picks::Set, when: vec![".status.phase != Landed".into()], ..Presentation::new("convoy.group") };
    registry.present([group, Presentation { picks: Picks::Each, ..Presentation::new("convoy.tag") }]).unwrap();
    let catalog = Catalog::new(registry, &Rows);
    for entry in catalog.entries() {
        assert_eq!(entry.broken, None, "{}", entry.declaration.name);
    }
    Verbs { catalog, subjects: Arc::new(Rows), policy, homes: Arc::new(super::commands::NoHomes) }
}

async fn call(verbs: &Verbs, verb: &str, subjects: &[&str], params: Value) -> Result<Invoked, Refusal> {
    let params = params.as_object().cloned().unwrap_or_default();
    verbs
        .invoke(
            Arrival::Client,
            &CommandCaller { by: By::NotKnown, ..Default::default() },
            "default",
            verb,
            Invocation { invocation: "id".into(), subjects: subjects.iter().map(|s| (*s).to_owned()).collect(), params },
        )
        .await
}

fn statuses(invoked: &Invoked) -> Vec<Status> {
    invoked.outcomes.iter().map(|outcome| outcome.status).collect()
}

// Behaviour (#4182 ruling 4): under `picks: set` the verb runs once with every subject, and each
// subject's outcome is that run's. When any subject fails its checks nothing runs, and the
// subjects that passed answer `failed` saying so.
#[tokio::test]
async fn a_set_runs_once_with_every_subject_or_not_at_all() {
    let verbs = verbs(Arc::new(AllowAll));
    let invoked = call(&verbs, "convoy.group", &[RUNNING, OTHER], json!({})).await.unwrap();
    assert_eq!(statuses(&invoked), [Status::Done, Status::Done]);
    let ran = json!({"subjects": [RUNNING, OTHER], "params": {}});
    assert!(invoked.outcomes.iter().all(|outcome| outcome.result.as_ref() == Some(&ran)));
    let invoked = call(&verbs, "convoy.group", &[RUNNING, LANDED, OTHER], json!({})).await.unwrap();
    assert_eq!(statuses(&invoked), [Status::Failed, Status::NotApplicable, Status::Failed]);
    assert_eq!(invoked.outcomes[0].error.as_deref(), Some("not run: another subject of the set did not pass its checks"));
    assert!(invoked.outcomes.iter().all(|outcome| outcome.result.is_none()));
}

// Behaviour (#4967): a subject the caller may not reach refuses the whole call, naming the subject
// and why, before any subject runs; a call naming only subjects it reaches runs.
#[tokio::test]
async fn a_policy_refusal_refuses_the_call_naming_the_subject() {
    let verbs = verbs(Arc::new(NotOther));
    for verb in ["convoy.tag", "convoy.group"] {
        let params = if verb == "convoy.tag" { json!({"count": 1}) } else { json!({}) };
        let refused = call(&verbs, verb, &[RUNNING, OTHER], params.clone()).await.unwrap_err();
        assert!(matches!(&refused, Refusal::Unauthorized { subject, .. } if subject == OTHER), "{refused:?}");
        assert_eq!(refused.to_string(), format!("{OTHER}: not on other"));
        let invoked = call(&verbs, verb, &[RUNNING], params).await.unwrap();
        assert_eq!(statuses(&invoked), [Status::Done]);
    }
}

// Behaviour (#4197): a literal default fills an unset parameter, and a given value (or null,
// meaning unset) wins over it.
#[tokio::test]
async fn literal_defaults_fill_unset_parameters() {
    let verbs = verbs(Arc::new(AllowAll));
    let invoked = call(&verbs, "convoy.tag", &[RUNNING, LANDED], json!({"count": 2, "ratio": null, "mode": null})).await.unwrap();
    let params = |index: usize| invoked.outcomes[index].result.as_ref().expect("result")["params"].clone();
    assert_eq!(params(0), json!({"count": 2, "mode": "a", "retries": 3}));
    assert_eq!(params(1), json!({"count": 2, "mode": "a", "retries": 3}));
    let invoked = call(&verbs, "convoy.tag", &[RUNNING], json!({"count": 2, "mode": "b", "retries": 0, "other": OTHER})).await.unwrap();
    assert_eq!(
        invoked.outcomes[0].result.as_ref().expect("result")["params"],
        json!({"count": 2, "mode": "b", "retries": 0, "other": OTHER})
    );
}

// Behaviour (#4197, #4234): the parameters deserialize into the verb's own type, so a value of
// the wrong type or a missing required parameter is refused by deserialization: an integer takes
// no fraction, a number takes either. The route refuses an undeclared name, an enum value outside
// its options and a subject of another kind. Every refusal is the request's, as `Invalid`.
#[tokio::test]
async fn parameter_values_must_fit_their_declared_types() {
    let verbs = verbs(Arc::new(AllowAll));
    for (params, fits) in [
        (json!({"count": 1}), true),
        (json!({"count": -1}), true),
        (json!({"count": 1.5}), false),
        (json!({"count": "1"}), false),
        (json!({}), false),
        (json!({"count": null}), false),
        (json!({"count": 1, "ratio": 1}), true),
        (json!({"count": 1, "ratio": 0.5}), true),
        (json!({"count": 1, "ratio": "0.5"}), false),
        (json!({"count": 1, "mode": "c"}), false),
        (json!({"count": 1, "mode": 1}), false),
        (json!({"count": 1, "other": OTHER}), true),
        (json!({"count": 1, "other": "project:flotilla"}), false),
        (json!({"count": 1, "other": "not an address"}), false),
        (json!({"count": 1, "other": 1}), false),
        (json!({"count": 1, "unknown": 1}), false),
    ] {
        let answer = call(&verbs, "convoy.tag", &[RUNNING], params.clone()).await;
        assert_eq!(answer.is_ok(), fits, "{params}: {answer:?}");
        if !fits {
            assert!(matches!(answer, Err(Refusal::Invalid(_))), "{params}: {answer:?}");
        }
    }
    let refused = call(&verbs, "convoy.tag", &[RUNNING], json!({"count": "1"})).await;
    assert_eq!(refused.unwrap_err(), Refusal::Invalid("parameters: invalid type: string \"1\", expected i64".into()));
}

/// Convoy commands for a catalog that never runs them.
struct Unrouted;

#[async_trait]
impl flotilla_crew::verbs::ConvoyCommands for Unrouted {}
