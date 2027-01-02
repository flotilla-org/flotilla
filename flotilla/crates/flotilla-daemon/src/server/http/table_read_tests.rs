//! The engine tables' reads, served from the views (#4662), checked against storage and against
//! `Address`: each enum column reads as its readable name (#4214), a convoy subject reads as its
//! forge reference (#4552), and a `where` on an address keeps exactly the rows `Address` keeps
//! (#4108).

use super::{
    table_tests::{call, condition, json, messages, paused_clock},
    HttpRouter, LoginStore,
};
use axum::{http::StatusCode, Router};
use flotilla_address::{Address, Forge, Kind as AddressKind};
use flotilla_engine_store::views::Views;
use flotilla_engine_store::{
    store::Store,
    stream::{Service, Watermark},
};
use flotilla_protocol::table::{Message, Row};
use flotilla_read_surface::ResourceReads;
use flotilla_schema::{Described, Edge, Filterable, Kind, KindRegistry, NewChange, Table, Timestamp};
use flotilla_schema_sqlite_testkit::{
    self as fixtures, convoy, later_build::spelled, message, origin, AgentSession, AwaitingReply, Convoy, Dossier, Fixture,
    Message as MessageKind, Person, Pick, Promise, Referral, Resource, Service as ServiceKind, TerminalSession, Ticket, Vessel, LOCAL,
};
use flotilla_state_machines::machines::{
    convoy::{SeatName, Submission},
    message::MessageReference,
};
use hegel::{generators as gs, TestCase};
use rigging_condition::{Checked, Condition, Field, Literal, Operand, Relop, Values};
use rusqlite::Connection;
use serde_json::Value;
use std::{collections::BTreeSet, future::Future, sync::Arc};

/// A decided store of `registry` at the fixtures' home, as `fill` wrote it, served as tables.
struct Served {
    service: Arc<Service>,
    /// What the store holds, as kind tables, which nothing under test reads.
    tables: std::path::PathBuf,
    _directory: tempfile::TempDir,
}

fn served(registry: KindRegistry, fill: impl FnOnce(&mut Store)) -> Served {
    let directory = tempfile::tempdir().expect("directory");
    let service = Arc::new(Service::open(&directory.path().join("tables.db"), LOCAL, registry).expect("open the store"));
    service
        .with_store(|store| {
            fill(store);
            Ok(())
        })
        .expect("fill");
    let tables = directory.path().join("kind-tables.db");
    service
        .with_reader(|store| {
            fixtures::write_kind_tables(store, || Connection::open(&tables).expect("SQLite"));
            Ok(())
        })
        .expect("the kind tables");
    Served { service, tables, _directory: directory }
}

impl Served {
    /// `test` over the router serving the store's tables, on a runtime of its own, the views open.
    fn run<F: Future>(&self, test: impl FnOnce(Router) -> F) -> F::Output {
        let service = Arc::clone(&self.service);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        runtime.block_on(async move {
            let opened = Arc::clone(&service);
            let _views = tokio::task::spawn_blocking(move || Views::of(&opened.store())).await.expect("open").expect("views");
            let router = HttpRouter::builder()
                .reads(ResourceReads::new())
                .table_store(service)
                .logins(Arc::new(LoginStore::new(paused_clock())))
                .build()
                .into_router();
            test(router).await
        })
    }

    /// The cells of `column` in an independent reading: the readable view of the table SQLite keeps,
    /// which names codes through the `codes` table, or for the log, `log_view` with `cause` named
    /// by the log's declared vocabulary. `None` for an inherited key column, which the view leaves
    /// coded. A withdrawn row is no row of the read, and nor is a row of a record whose `root` row
    /// is retired.
    fn oracle(&self, root: &Table, stored: &Table, column: &str, log: Option<&[(String, String)]>) -> Option<Vec<Value>> {
        let sql = match log {
            Some(_) => format!("SELECT \"{column}\" FROM log_view WHERE kind = '{}'", store_kind(stored)),
            None if stored.parent_key().iter().any(|key| key.name == column) => return None,
            None => {
                let kept: String = stored
                    .described
                    .iter()
                    .filter_map(|mark| match *mark {
                        Described::Withdrawn { column } => Some(format!(" AND NOT \"{column}\"")),
                        _ => None,
                    })
                    .collect();
                let owner = if stored.parent.is_none() { "id" } else { &root.name };
                let live: String = root
                    .described
                    .iter()
                    .filter_map(|mark| match *mark {
                        Described::Retired { column, state } => {
                            Some(format!(" AND \"{owner}\" NOT IN (SELECT id FROM \"{}_view\" WHERE \"{column}\" = '{state}')", root.name))
                        }
                        _ => None,
                    })
                    .collect();
                format!("SELECT \"{column}\" FROM \"{}_view\" WHERE 1{kept}{live}", stored.name)
            }
        };
        let conn = Connection::open(&self.tables).expect("the kind tables");
        let mut statement = conn.prepare(&sql).expect("the oracle's read");
        let cells = statement.query_map([], |row| row.get::<_, Option<String>>(0)).expect("the oracle reads");
        let cells = cells.collect::<Result<Vec<_>, _>>().expect("the oracle's cells");
        let named = cells.into_iter().map(|cell| {
            let named = match (log, cell) {
                (Some(cause), Some(code)) if column == "cause" => {
                    cause.iter().find(|(value, _)| *value == code).map(|(_, name)| name.clone())
                }
                (_, cell) => cell,
            };
            named.map_or(Value::Null, Value::String)
        });
        Some(named.collect())
    }
}

/// The kind code a log projection's rows carry, from its `<root>.log` name.
fn store_kind(log: &Table) -> String {
    let root = log.name.strip_suffix(".log").expect("a log projection");
    fixtures::registry().iter().find(|set| set.tables[0].name == root).expect("a registered kind").code.to_string()
}

/// Every row of `table` the route serves, kept by `filter` when one is given.
async fn rows(router: &Router, table: &str, filter: Option<&str>) -> Vec<Row> {
    let mut path = format!("/tables/{table}/rows?limit=10000");
    if let Some(filter) = filter {
        path.push_str(&format!("&where={}", condition(filter)));
    }
    messages(router, &path, false)
        .await
        .into_iter()
        .flat_map(|message| match message {
            Message::Rows { rows, .. } => rows,
            _ => Vec::new(),
        })
        .collect()
}

/// The fields a `where` on `stored` reads: its columns, the fields its marks add and each
/// reference's natural key, by their readable names.
fn fields(stored: &Table, log: bool) -> Filterable {
    let table = if log { stored.clone() } else { stored.with_natural_references().with_read_fields() };
    table.readable().filterable()
}

/// `column == "value"` as `where` text.
fn equal(fields: &Filterable, column: &str, value: &str) -> String {
    let field = Field::new(fields.path(column).expect("a filterable column").clone());
    Condition::Compare { field, op: Relop::Eq, operand: Operand::Literal(Literal::String(value.into())) }.to_string()
}

fn sorted(mut cells: Vec<Value>) -> Vec<Value> {
    cells.sort_by_key(|cell| cell.to_string());
    cells
}

/// A generated value of `K`, and one edge on it where one applies.
type Moved<K> = (K, Option<Edge<K>>);

/// Ten generated cases of every covering value of `K`, each with an edge.
///
/// Only the drawing happens in Hegel's cases. It times a whole case as input generation and fails a
/// run whose first ten take 30 s, which a store written and read in each case did on a busy
/// machine (#5348, as #5073). The store is filled and read once, with every case's values.
fn moved<K: Fixture>() -> Vec<Moved<K>> {
    let mut values = Vec::new();
    hegel::Hegel::new(|tc| {
        let drawn = (0..K::COVERING).map(|index| {
            let value = K::generate(&tc, Pick::Cover(index));
            let edge = value.stored().edge(&tc, Pick::Cover(index)).map(|(edge, _)| edge);
            (value, edge)
        });
        values.extend(drawn.collect::<Vec<_>>());
    })
    .settings(hegel::Settings::new().test_cases(10))
    .run();
    values
}

/// Every one of `values` inserted, then moved by its edge: the tables hold every variant, and the
/// log holds creates and edges between labels.
fn fill<K: Fixture>(values: Vec<Moved<K>>, store: &mut Store) {
    let mut write = store.write().expect("write");
    for (index, (value, edge)) in values.into_iter().enumerate() {
        let stamp = write.insert(&format!("r{index}"), &value, &origin()).expect("insert");
        if let Some(edge) = edge {
            let change = NewChange::new("test", edge.at());
            write.apply_edge(stamp, edge, &change).expect("edge");
        }
    }
    write.commit().expect("commit");
}

// Behaviour (#4214): on every table of `K` and on its log, the served description declares each
// enum column's values as its readable names, in code order, and after them the one a read adds
// (`Described::Started`); every cell is null (only in a column
// that is not required) or one of them, and is the name storage's own readable view gives that
// row's code; a `where` on a name keeps exactly the rows carrying it, and a stored code that is no
// name is refused as a `where` value.
fn enums_read_as_names<K: Fixture>() {
    let values = moved::<K>();
    let served = served(fixtures::registry(), |store| fill(values, store));
    let set = K::table_set();
    let mut tables: Vec<(Table, bool)> = set.tables.iter().map(|table| (table.clone(), false)).collect();
    tables.push((set.log_projection(), true));
    let storage = &served;
    served.run(|router| async move {
        for (stored, log) in tables {
            let read = rows(&router, &stored.name, None).await;
            let schema = json(&router, &format!("/tables/{}", stored.name)).await;
            let natural = if log { stored.with_natural_references() } else { stored.with_natural_references().with_read_fields() };
            let fields = fields(&stored, log);
            for field in schema["fields"].as_array().expect("fields") {
                let Some(values) = field["constraints"]["enum"].as_array() else { continue };
                let column = field["name"].as_str().expect("a field name");
                let source = natural.key.iter().chain(&natural.columns).find(|source| source.name == column).expect("a stored column");
                let names: Vec<String> = source.categories.iter().map(|(_, name)| name.clone()).collect();
                let at = format!("{}.{column}", stored.name);
                assert_eq!(
                    values,
                    &names.iter().map(|name| Value::String(name.clone())).collect::<Vec<_>>(),
                    "{at}: the description declares the names"
                );
                let cells: Vec<Value> = read.iter().map(|row| row[column].clone()).collect();
                for cell in &cells {
                    match cell {
                        Value::Null => assert_eq!(field["constraints"]["required"], false, "{at}: null in a required column"),
                        Value::String(name) => assert!(names.contains(name), "{at}: {name:?} is not one of {names:?}"),
                        other => panic!("{at}: {other:?} is not text"),
                    }
                }
                let categories = log.then_some(&source.categories[..]);
                if let Some(expected) = storage.oracle(&set.tables[0], &stored, column, categories) {
                    assert_eq!(sorted(cells.clone()), sorted(expected), "{at}: the read names each row's code as storage does");
                }
                let Some(Value::String(name)) = cells.iter().find(|cell| **cell != Value::Null) else { continue };
                let selected = rows(&router, &stored.name, Some(&equal(&fields, column, name))).await;
                let carrying = cells.iter().filter(|cell| **cell == Value::String(name.clone())).count();
                assert_eq!(selected.len(), carrying, "{at} == {name:?}");
                assert!(selected.iter().all(|row| row[column] == Value::String(name.clone())));
                let code = &source.categories.iter().find(|(_, candidate)| candidate == name).expect("a declared name").0;
                if !names.contains(code) {
                    let path = format!("/tables/{}/rows?where={}", stored.name, condition(&equal(&fields, column, code)));
                    assert_eq!(
                        call(&router, &path, false).await.status(),
                        StatusCode::BAD_REQUEST,
                        "{at}: the code {code:?} is no wire value"
                    );
                }
            }
        }
    });
}

#[test]
fn message_tables_read_enum_names() {
    enums_read_as_names::<Resource<MessageKind>>();
}

#[test]
fn agent_session_person_and_service_tables_read_enum_names() {
    enums_read_as_names::<Resource<AgentSession>>();
    enums_read_as_names::<Resource<Person>>();
    enums_read_as_names::<Resource<ServiceKind>>();
}

#[test]
fn awaiting_reply_tables_read_enum_names() {
    enums_read_as_names::<Resource<AwaitingReply>>();
}

#[test]
fn promise_tables_read_enum_names() {
    enums_read_as_names::<Resource<Promise>>();
}

#[test]
fn convoy_tables_read_enum_names() {
    enums_read_as_names::<Resource<Convoy>>();
}

#[test]
fn vessel_and_terminal_session_tables_read_enum_names() {
    enums_read_as_names::<Resource<Vessel>>();
    enums_read_as_names::<TerminalSession>();
}

#[test]
fn synthetic_tables_read_enum_names() {
    enums_read_as_names::<Ticket>();
    enums_read_as_names::<Referral>();
    enums_read_as_names::<Dossier>();
}

/// A subject's forge reference as a forge writes it, from its parsed address: `owner/repo!N` for
/// a change request, `owner/repo#N` for an issue, else the address.
fn forge_reference(address: &Address) -> String {
    match address.segments().as_slice() {
        [forge, repo, last] if forge.kind() == AddressKind::Forge && repo.kind() == AddressKind::Repo => match last.kind() {
            AddressKind::ChangeRequest => format!("{}!{}", repo.value(), last.value()),
            AddressKind::Issue => format!("{}#{}", repo.value(), last.value()),
            _ => address.to_string(),
        },
        _ => address.to_string(),
    }
}

// Behaviour (#4552): a convoy subject's computed `reference`, its caption, is the subject as its
// forge writes it: `owner/repo!N` for a change request, `owner/repo#N` for an issue, on any forge;
// any other address reads as itself.
#[hegel::test(test_cases = 50)]
fn a_convoy_subject_is_captioned_by_its_forge_reference(tc: TestCase) {
    use flotilla_address::ForgeKind;
    let part = || gs::text().alphabet("abcXYZ019-._").min_size(1).max_size(6);
    let forge = if tc.draw(gs::booleans()) { Forge::github() } else { Forge::new("lab", ForgeKind::Forgejo).expect("forge") };
    let repository = format!("{}/{}", tc.draw(part()), tc.draw(part()));
    let number = tc.draw(gs::integers::<u64>().min_value(1));
    let subjects = vec![
        Address::change_request(&forge, &repository, number).expect("change request"),
        Address::issue(&forge, &repository, number).expect("issue"),
        Address::repository(&forge, &repository).expect("repository"),
        fixtures::address(&tc),
    ];
    let served = served(fixtures::registry(), |store| {
        let mut write = store.write().expect("write");
        write.insert("c", &convoy::linking(subjects.clone()), &origin()).expect("insert");
        write.commit().expect("commit");
    });
    let read: Vec<(String, String)> = served.run(|router| async move {
        rows(&router, "convoy_subjects", None)
            .await
            .iter()
            .map(|row| match (&row["subject"], &row["reference"]) {
                (Value::String(subject), Value::String(reference)) => (subject.clone(), reference.clone()),
                other => panic!("{other:?}"),
            })
            .collect()
    });
    let expected: Vec<(String, String)> = subjects.iter().map(|subject| (subject.to_string(), forge_reference(subject))).collect();
    assert_eq!(sorted_pairs(read), sorted_pairs(expected));
    let normalised = forge.kind().normalise_repository(&repository);
    assert_eq!(forge_reference(&subjects[0]), format!("{normalised}!{number}"));
    assert_eq!(forge_reference(&subjects[1]), format!("{normalised}#{number}"));
}

fn sorted_pairs(mut pairs: Vec<(String, String)>) -> Vec<(String, String)> {
    pairs.sort();
    pairs
}

#[derive(flotilla_schema::Stored)]
#[store(kind = "Mailbox", code = "mb")]
struct Mailbox {
    inbox: Address,
    cc: Option<Address>,
}

/// Whether a row with this `inbox` and `cc` is kept, by `Address::is_under`.
type Oracle<'a> = dyn Fn(&Address, Option<&Address>) -> bool + 'a;

/// Addresses on and around segment boundaries: `demo` beside `demo2`, `demo-x` and `demo.x`
/// (bytes just below `/`), values holding an encoded `/` (`demo%2Fx`, `org%2Frepo`), and
/// descendants several segments down.
fn pool() -> Vec<Address> {
    let project = Address::project("flotilla").expect("project");
    let convoy = |name: &str| project.child(AddressKind::Convoy, name).expect("convoy");
    let github = Forge::github();
    let repository = |name: &str| Address::repository(&github, name).expect("repository");
    let coder = convoy("demo").child(AddressKind::Role, "coder").expect("role");
    vec![
        project.clone(),
        Address::project("flotilla2").expect("project"),
        convoy("demo"),
        convoy("demo2"),
        convoy("demo-x"),
        convoy("demo.x"),
        convoy("demo/x"),
        coder.clone(),
        Address::message(&coder, "m1").expect("message"),
        convoy("demo2").child(AddressKind::Role, "coder").expect("role"),
        Address::forge(&github),
        repository("org/repo"),
        repository("org/repo2"),
        repository("org/re"),
        Address::change_request(&github, "org/repo", 7).expect("change request"),
    ]
}

/// The names of the rows `table` serves under `filter`.
async fn names(router: &Router, table: &str, filter: &str) -> BTreeSet<String> {
    rows(router, table, Some(filter))
        .await
        .iter()
        .map(|row| match &row["resource.name"] {
            Value::String(name) => name.clone(),
            other => panic!("resource.name {other:?}"),
        })
        .collect()
}

// Behaviour (#4108, §4.6 and §4.9 of the condition design note): over rows whose `inbox` and
// nullable `cc` are drawn from addresses on segment boundaries, a `where` of `under` (alone,
// negated, or in a disjunction) keeps exactly the rows the language's evaluator gives T, and
// exactly those `Address::is_under` says, with an absent `cc` never kept.
#[hegel::test(test_cases = 200)]
fn under_agrees_with_the_evaluator_and_is_under(tc: TestCase) {
    let pool = pool();
    let pick = |tc: &TestCase| pool[tc.draw(gs::integers::<usize>().min_value(0).max_value(pool.len() - 1))].clone();
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(10));
    let rows: Vec<(String, Address, Option<Address>)> =
        (0..count).map(|index| (format!("r{index}"), pick(&tc), tc.draw(gs::booleans()).then(|| pick(&tc)))).collect();
    let mut registry = KindRegistry::new();
    registry.register::<Mailbox>().expect("register");
    let served = served(registry, |store| {
        let mut write = store.write().expect("write");
        for (name, inbox, cc) in &rows {
            write.insert(name, &Mailbox { inbox: inbox.clone(), cc: cc.clone() }, &origin()).expect("insert");
        }
        write.commit().expect("commit");
    });
    let prefix = pick(&tc);
    let p = serde_json::to_string(prefix.as_str()).expect("json string");
    let under = |address: &Address| address.is_under(&prefix);
    let shapes: [(String, &Oracle); 4] = [
        (format!("inbox.under({p})"), &|inbox, _| under(inbox)),
        (format!("cc.under({p})"), &|_, cc| cc.is_some_and(under)),
        (format!("!cc.under({p})"), &|_, cc| cc.is_some_and(|cc| !under(cc))),
        (format!("inbox.under({p}) || cc.under({p})"), &|inbox, cc| under(inbox) || cc.is_some_and(under)),
    ];
    let shape = tc.draw(gs::integers::<usize>().min_value(0).max_value(shapes.len() - 1));
    let (text, oracle) = &shapes[shape];
    let table = <Mailbox as Kind>::table_set().tables.remove(0);
    let filter = Checked::new(Condition::parse_strict(text).expect("canonical text"), fields(&table, false).schema()).expect("checks");
    let evaluated: BTreeSet<String> = rows
        .iter()
        .filter(|(_, inbox, cc)| {
            let mut row = Values::default();
            row.present.insert("inbox".parse().expect("path"), rigging_condition::Value::String(inbox.as_str().into()));
            if let Some(cc) = cc {
                row.present.insert("cc".parse().expect("path"), rigging_condition::Value::String(cc.as_str().into()));
            }
            filter.evaluate(&row).is_true()
        })
        .map(|(name, ..)| name.clone())
        .collect();
    let expected: BTreeSet<String> =
        rows.iter().filter(|(_, inbox, cc)| oracle(inbox, cc.as_ref())).map(|(name, ..)| name.clone()).collect();
    assert_eq!(evaluated, expected, "{text}: the evaluator and is_under");
    let served_names = served.run(|router| async move { names(&router, "mailbox", text).await });
    assert_eq!(served_names, expected, "{text}: the table read and is_under");
}

/// Whether a record named by this address is kept.
type Kept<'a> = dyn Fn(&Address) -> bool + 'a;

/// A kind whose records are named by their address.
#[derive(flotilla_schema::Stored)]
#[store(kind = "Pull", code = "pu", named_by_address = ChangeRequest)]
struct Pull {
    title: Option<String>,
}

/// Change requests beside the boundaries of `repo:org%2Frepo`: a sibling repository whose name it
/// prefixes, one whose name prefixes it, and another forge's.
fn pulls() -> Vec<Address> {
    let github = Forge::github();
    let lab = Forge::new("lab", flotilla_address::ForgeKind::Forgejo).expect("forge");
    vec![
        Address::change_request(&github, "org/repo", 5).expect("change request"),
        Address::change_request(&github, "org/repo", 50).expect("change request"),
        Address::change_request(&github, "org/repo2", 5).expect("change request"),
        Address::change_request(&github, "org/re", 5).expect("change request"),
        Address::change_request(&lab, "org/repo", 5).expect("change request"),
    ]
}

// Behaviour: a kind named by address reads each record's name as its `address`, declared the
// table's subject; `==`, `in` and `under` on it keep exactly the records `Address` equality and
// `Address::is_under` keep, so `under` a repository leaves out a sibling whose name it prefixes.
#[test]
fn a_kind_named_by_address_filters_its_address() {
    let mut registry = KindRegistry::new();
    registry.register::<Pull>().expect("register");
    let served = served(registry, |store| {
        let mut write = store.write().expect("write");
        for pull in pulls() {
            write.insert(pull.as_str(), &Pull { title: None }, &origin()).expect("insert");
        }
        write.commit().expect("commit");
    });
    let repository = Address::repository(&Forge::github(), "org/repo").expect("repository");
    let linked = &pulls()[0];
    let cases: [(String, Box<Kept>); 3] = [
        (format!("address.under({:?})", repository.as_str()), Box::new(|pull| pull.is_under(&repository))),
        (format!("address == {:?}", linked.as_str()), Box::new(|pull| pull == linked)),
        (format!("address in [{:?}, {:?}]", linked.as_str(), pulls()[2].as_str()), Box::new(|pull| pull == linked || pull == &pulls()[2])),
    ];
    served.run(|router| async move {
        let schema = json(&router, "/tables/pull").await;
        assert_eq!(schema["subject"], serde_json::json!({"field": "address", "kind": AddressKind::ChangeRequest.as_str()}));
        for (text, kept) in &cases {
            let addresses: BTreeSet<String> = rows(&router, "pull", Some(text))
                .await
                .iter()
                .map(|row| match (&row["address"], &row["resource.name"]) {
                    (Value::String(address), Value::String(name)) if address == name => address.clone(),
                    other => panic!("{text}: address and name {other:?}"),
                })
                .collect();
            let expected: BTreeSet<String> = pulls().iter().filter(|pull| kept(pull)).map(|pull| pull.as_str().to_owned()).collect();
            assert_eq!(addresses, expected, "{text}");
        }
    });
}

// Behaviour (rigging#93; shim `address-of-qualifier`): a submission and a turn about an
// artifact, with a delivery condition on it, that an earlier build wrote ending `of:` are shown
// ending `about:`, and a `where` naming the artifact or the condition either way keeps them.
#[test]
fn an_artifacts_of_is_shown_and_filtered_as_its_about() {
    let report = "convoy:c/role:coder/artifact:report/about:project%3Ap";
    let address: Address = report.parse().expect("the report");
    let condition = format!("{report} .phase == Done");
    let served = served(fixtures::registry(), |store| {
        let sample = convoy::sample();
        let mut spec = sample.spec().clone();
        let mut promise = spec.promises.iter().next().expect("a promise").record.clone();
        let submission = Submission { address: address.clone(), revision: "abc".into(), by: SeatName::new("coder", "") };
        promise.submissions.append(0, submission).expect("room");
        spec.promises = Default::default();
        spec.promises.append(0, promise).expect("room");
        let mut turn = message::sample_spec();
        turn.references = vec![MessageReference { address: address.clone(), revision: "abc".into(), subject: true }];
        turn.delivery_condition = Some(condition.parse().expect("a condition"));
        let mut far = Store::in_memory("far", fixtures::registry()).expect("the earlier home");
        let mut write = far.write().expect("write");
        write.insert("submitted", &sample.with_spec(spec), &origin()).expect("convoy");
        write.insert("turn", &message::sample().with_spec(turn), &origin()).expect("message");
        write.commit().expect("commit");
        let written = far.read().expect("read").changes_since("far", 0, 10).expect("log");
        let sent: Vec<_> = written.iter().map(|event| spelled(event, |text| text.replace("/about:", "/of:"))).collect();
        let mut write = store.write().expect("write");
        for event in &sent {
            fixtures::carry(&mut far, &mut write, event).expect("applied");
        }
        for home_seq in 1..=sent.last().expect("entries").home_seq {
            write.advance_watermark("far", Watermark { home_seq, applied_through: Timestamp(1) }).expect("watermark");
        }
        write.commit().expect("commit");
    });
    served.run(|router| async move {
        for table in ["convoy_promises_submissions", "message_references"] {
            for named in [report.to_owned(), report.replace("/about:", "/of:")] {
                let read = rows(&router, table, Some(&format!("address == {named:?}"))).await;
                assert_eq!(read.iter().map(|row| &row["address"]).collect::<Vec<_>>(), [report], "{table}, {named}");
            }
        }
        let turns = rows(&router, "message", None).await;
        assert_eq!(turns.iter().map(|row| &row["delivery_condition"]).collect::<Vec<_>>(), [&condition]);
        for named in [condition.clone(), condition.replace("/about:", "/of:")] {
            let named = Literal::String(named);
            for kept in [format!("delivery_condition == {named}"), format!("delivery_condition in [{named}]")] {
                assert_eq!(rows(&router, "message", Some(&kept)).await.len(), 1, "{kept}");
            }
            assert_eq!(rows(&router, "message", Some(&format!("delivery_condition != {named}"))).await.len(), 0, "{named}");
        }
    });
}

// Behaviour (rigging#93; shim `address-of-qualifier`): a view's next page is asked for with a cursor
// and a `where` an earlier build gave it, naming artifacts by `of:`. It continues after the row the
// cursor names, in the order the rows are in now.
#[test]
fn a_cursor_from_before_about_continues_its_page() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let address = |kind: &str| -> Address { format!("convoy:c/role:coder/artifact:{kind}/about:x").parse().expect("an artifact") };
    let served = served(fixtures::registry(), |store| {
        let mut write = store.write().expect("write");
        for kind in ["a", "b", "c"] {
            let mut turn = message::sample_spec();
            turn.references = vec![MessageReference { address: address(kind), revision: "abc".into(), subject: true }];
            write.insert(kind, &message::sample().with_spec(turn), &origin()).expect("message");
        }
        write.commit().expect("commit");
    });
    served.run(|router| async move {
        let kept = |qualifier: &str| condition(&format!("address != \"convoy:c/role:coder/artifact:c/{qualifier}:x\""));
        let page = |filter: String, cursor: String| format!("/tables/message_references/rows?sort=address&limit=1&where={filter}{cursor}");
        let read = |path: String| {
            let router = router.clone();
            async move {
                let read = messages(&router, &path, false).await;
                assert!(!matches!(read[0], Message::Resync { .. }), "{read:?}");
                let page = read.into_iter().find_map(|message| match message {
                    Message::Rows { rows, cursor, .. } => Some((rows.iter().map(|row| row["address"].clone()).collect::<Vec<_>>(), cursor)),
                    _ => None,
                });
                page.expect("a page")
            }
        };
        let (first, cursor) = read(page(kept("about"), String::new())).await;
        assert_eq!(first, [address("a").as_str()]);
        let cursor = URL_SAFE_NO_PAD.decode(cursor.expect("a second page")).expect("a cursor");
        let mut cursor: Value = flotilla_cbor::from_slice(&cursor, &Default::default()).expect("a cursor");
        let current = cursor.to_string();
        cursor = serde_json::from_str(&current.replace("/about:", "/of:")).expect("the cursor as it was");
        assert_eq!(current.matches("/about:").count(), 2, "its filter and its row: {current}");
        let cursor = URL_SAFE_NO_PAD.encode(flotilla_cbor::to_vec(&cursor, &Default::default()).expect("encoded"));
        let (second, _) = read(page(kept("of"), format!("&cursor={cursor}"))).await;
        assert_eq!(second, [address("b").as_str()]);
    });
}
