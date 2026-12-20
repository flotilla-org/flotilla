//! Opening a store an earlier build created: the engine's real Message tables, rendered from a
//! registry with fewer codes, and so fewer row guards, or lacking a column.

use flotilla_engine_store::registry;
use flotilla_schema::{Address, ColumnType, Condition, KindRegistry, NewChange, State, Timestamp, When};
use flotilla_schema_sqlite::{schema_ddl, DdlMode, Store, StoreError, StoreHandle};
use flotilla_state_machines::{
    machines::{
        consumer::{ConsumerKind, Receiver},
        message::{DropReason, Message, MessageBody, MessageReference, MessageSpec, MessageState, Relation},
    },
    Resource, Version,
};
use rusqlite::Connection;

const HOME: &str = "alpha";

/// `kinds` as an older build rendered it: each `(table, column, code)` without that code, in the
/// column's codes and its categories and in the partial indexes that name it, and without the row
/// guard conditioned on it, which a new state brings with its code.
fn narrowed(kinds: KindRegistry, without: &[(&str, &str, &str)]) -> KindRegistry {
    let mut older = KindRegistry::new();
    for set in kinds.iter() {
        let mut set = set.clone();
        for table in &mut set.tables {
            for (_, column, code) in without.iter().filter(|(name, _, _)| *name == table.name) {
                let def = table.columns.iter_mut().find(|def| def.name == *column).expect("narrowed column");
                let ColumnType::Code(codes) = &mut def.ty else { panic!("{column} is coded") };
                codes.retain(|kept| kept != code);
                def.categories.retain(|(kept, _)| kept != code);
                table.guards.retain(|guard| !(guard.column == *column && guard.when == When::Is((*code).to_owned())));
            }
        }
        for index in &mut set.indexes {
            for (_, column, code) in without.iter().filter(|(name, _, _)| *name == index.table) {
                for condition in &mut index.predicate {
                    if let Condition::In { column: named, codes } = condition {
                        if named == column {
                            codes.retain(|kept| kept != code);
                        }
                    }
                }
            }
        }
        older.register_table_set(set).expect("narrowed registry");
    }
    older
}

/// `kinds` with `table`'s `column` declaring a previous-generation default of 0, as a kind's
/// `STORED_DEFAULTS` would, so opening may add it to a table that lacks it.
fn defaulted(kinds: KindRegistry, table: &str, column: &str) -> KindRegistry {
    let mut widened = KindRegistry::new();
    for set in kinds.iter() {
        let mut set = set.clone();
        for def in set.tables.iter_mut().filter(|def| def.name == table).flat_map(|def| def.columns.iter_mut()) {
            if def.name == column {
                def.properties.insert("default".into(), 0.into());
            }
        }
        widened.register_table_set(set).expect("defaulted registry");
    }
    widened
}

/// The engine registry before the Service consumer and the Dependency relation.
fn registry_without_services() -> KindRegistry {
    narrowed(registry().expect("registry"), &[("message", "receiver_kind", "sv"), ("message", "relation", "dy")])
}

fn message(id: &str, kind: ConsumerKind, relation: Relation) -> Resource<Message> {
    let inbox: Address = "project:fleet/convoy:demo/role:coder".parse().expect("inbox");
    let name = Address::message(&inbox, id).expect("message address").as_str().to_owned();
    let spec = MessageSpec {
        references: vec![MessageReference { address: inbox.clone(), revision: "r1".into(), subject: true }],
        ..MessageSpec::new(
            "project:fleet/role:turn-rules".parse().expect("sender"),
            inbox,
            relation,
            MessageBody::text("take a turn").expect("small body"),
        )
    };
    let receiver = Receiver { kind, id: format!("{id}-consumer").into(), host: HOME.into() };
    Resource::<Message>::stored(
        &name,
        spec,
        State::new(MessageState::Awaiting { receiver, delivered_at: Timestamp(1) }, Timestamp(1)),
        Version(0),
    )
}

fn insert(store: &mut Store, value: &Resource<Message>) -> Result<flotilla_schema_sqlite::ResourceId, StoreError> {
    let mut write = store.write()?;
    let stamp = write.insert(value.name(), value, &NewChange::new("test", Timestamp(1)))?;
    write.commit()?;
    Ok(stamp.id)
}

fn count(conn: &Connection, table: &str) -> i64 {
    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get(0)).expect("count")
}

// Behaviour: a store created before a state that carries data, here a message's Dropped, opens
// under the build that adds it: the state's code comes with a row guard the stored table lacks,
// which none of this store's own rows can fail. Its messages are kept, and a dropped message is written.
#[test]
fn a_store_from_before_a_guarded_state_opens_with_it() {
    let older = narrowed(registry().expect("registry"), &[("message", "state", "dr")]);
    let mut old = Store::open(Connection::open_in_memory().expect("SQLite"), HOME, older).expect("old store");
    let kept = insert(&mut old, &message("kept", ConsumerKind::AgentSession, Relation::System)).expect("message");
    let kept_value = old.read().expect("read").load::<Resource<Message>>(kept).expect("load").expect("stored").value;
    let dropped = message("dropped", ConsumerKind::AgentSession, Relation::System).with_state(State::new(
        MessageState::Dropped { reason: DropReason::Undeliverable, receiver: None, delivered_at: None, watermark: None },
        Timestamp(2),
    ));

    let mut store = Store::open(old.into_connection(), HOME, registry().expect("registry")).expect("opens with the guarded state");
    assert_eq!(store.read().expect("read").load::<Resource<Message>>(kept).expect("load").expect("kept").value, kept_value);
    let id = insert(&mut store, &dropped).expect("a dropped message is written");
    assert_eq!(store.read().expect("read").load::<Resource<Message>>(id).expect("load").expect("written").value.state(), dropped.state());
    let stored: String =
        store.connection().query_row("SELECT sql FROM sqlite_schema WHERE name = 'message'", [], |row| row.get(0)).expect("message table");
    assert!(schema_ddl(&registry().expect("registry"), DdlMode::Create).contains(&format!("{stored};\n")), "{stored}");
}

// Behaviour: widening checks the rebuilt table's foreign keys; a row whose identity is gone
// (written while foreign keys were off) fails the open, which rolls the rebuild back.
#[test]
fn widening_a_table_with_a_dangling_row_is_refused() {
    let older = narrowed(registry().expect("registry"), &[("message", "state", "dr")]);
    let mut old = Store::open(Connection::open_in_memory().expect("SQLite"), HOME, older).expect("old store");
    insert(&mut old, &message("first", ConsumerKind::AgentSession, Relation::System)).expect("session message");
    let conn = old.into_connection();
    conn.execute_batch("PRAGMA foreign_keys = OFF; UPDATE message SET id = id + 1000;").expect("dangle the row");
    let refused = Store::open(conn, HOME, registry().expect("registry"));
    assert!(matches!(&refused, Err(StoreError::KindTableWidening { table, violations: 1 }) if table == "message"), "{:?}", refused.err());
}

// Behaviour (#3972 review): a table that both lacks a column opening adds with its default and
// lacks a code is widened, not refused: the rebuild adds the column with its default. Here the
// Convoy table predates the `ab` code (its guard is kept, see [`narrowed`]) and a root column
// given a previous-generation default, since Convoy no longer declares a defaulted root column.
#[tokio::test]
async fn a_table_missing_a_defaulted_column_and_a_code_is_widened() {
    use flotilla_engine_store::{convoy_registry, StoreLog};
    use flotilla_schema::Frozen;
    use flotilla_state_machines::{machines::convoy::*, Home};
    use std::{collections::BTreeMap, sync::Arc};

    let current = defaulted(convoy_registry().expect("registry"), "convoy", "priority");
    let older = narrowed(current.clone(), &[("convoy", "state", "ab")]);
    let store = Arc::new(StoreHandle::new(Store::open(Connection::open_in_memory().expect("SQLite"), HOME, older).expect("old store")));
    let home = Home::<Convoy, _>::with_log(HOME, StoreLog::new(Arc::clone(&store))).expect("convoy home");
    let project: Address = "project:fleet".parse().expect("project");
    let owner = SeatName::new("governor", "");
    let seat = Seat {
        role: owner.role.clone(),
        seat: owner.seat.clone(),
        parent: None,
        supervised_by: project.clone(),
        failed: None,
        retired: false,
        replacements: 0,
    };
    let request = ConvoyRequest {
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: "w".into(),
        admission: Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze"),
        project: project.clone(),
        priority: Priority(0),
        kinds: Frozen::new(PromiseKinds::default()).expect("kinds"),
        seats: vec![seat],
        promises: BTreeMap::new(),
        duties: BTreeMap::from([(DutyId(0), Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() })]),
        features: Default::default(),
    };
    home.create("standing", request, &MemoryConvoyWorld::default().with_project(&project), Timestamp(0)).expect("convoy");
    drop(home);
    let conn = Arc::try_unwrap(store).unwrap_or_else(|_| panic!("store still held")).into_inner().into_connection();
    let (id, before): (i64, i64) =
        conn.query_row("SELECT id, version FROM convoy", [], |row| Ok((row.get(0)?, row.get(1)?))).expect("convoy row");
    let duties = count(&conn, "convoy_duties");
    conn.execute_batch("DROP VIEW convoy_view; ALTER TABLE convoy DROP COLUMN priority;").expect("predate priority");

    let store = Store::open(conn, HOME, current.clone()).expect("widened with the default");
    let conn = store.into_connection();
    let row: (i64, i64, i64) = conn
        .query_row("SELECT id, version, priority FROM convoy", [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("convoy row");
    assert_eq!(row, (id, before, 0));
    assert_eq!(count(&conn, "convoy_duties"), duties);
    let stored: String = conn.query_row("SELECT sql FROM sqlite_schema WHERE name = 'convoy'", [], |row| row.get(0)).expect("table");
    assert!(schema_ddl(&current, DdlMode::Create).contains(&format!("{stored};\n")), "{stored}");
}

// Behaviour (ADR 0047 N→N+1, #3108): the previous generation stored each convoy's quota in
// `convoy_quota` (with its view and the Readmit edge's code row). A store holding one, with a
// quota row, opens under this build, which reads the convoy without it; dropping the retired
// tables discards the rows, and the store reopens to this build's schema. Remove this test with
// `drop_retired_tables`, one fleet roll after the quota's removal ships.
#[tokio::test]
async fn a_store_holding_convoy_quotas_opens_and_drops_them() {
    use flotilla_engine_store::{drop_retired_tables, StoreLog};
    use flotilla_schema::{Frozen, Kind};
    use flotilla_state_machines::{machines::convoy::*, Home};
    use std::{collections::BTreeMap, sync::Arc};

    let store = Arc::new(StoreHandle::new(
        Store::open(Connection::open_in_memory().expect("SQLite"), HOME, registry().expect("registry")).expect("store"),
    ));
    let home = Home::<Convoy, _>::with_log(HOME, StoreLog::new(Arc::clone(&store))).expect("convoy home");
    let project: Address = "project:fleet".parse().expect("project");
    let owner = SeatName::new("governor", "");
    let seat = Seat {
        role: owner.role.clone(),
        seat: owner.seat.clone(),
        parent: None,
        supervised_by: project.clone(),
        failed: None,
        retired: false,
        replacements: 0,
    };
    let request = ConvoyRequest {
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: "w".into(),
        admission: Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze"),
        project: project.clone(),
        priority: Priority(0),
        kinds: Frozen::new(PromiseKinds::default()).expect("kinds"),
        seats: vec![seat],
        promises: BTreeMap::new(),
        duties: BTreeMap::from([(DutyId(0), Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() })]),
        features: Default::default(),
    };
    let created = home
        .create("standing", request, &MemoryConvoyWorld::default().with_project(&project), Timestamp(0))
        .expect("convoy")
        .resource
        .clone();
    drop(home);
    let conn = Arc::try_unwrap(store).unwrap_or_else(|_| panic!("store still held")).into_inner().into_connection();
    // The previous generation's quota table, view and code row, as it rendered them, and a quota.
    conn.execute_batch(
        r#"CREATE TABLE "convoy_quota" (
  "convoy" INTEGER NOT NULL,
  "key" INTEGER NOT NULL REFERENCES "strings" ("id"),
  "value" INTEGER NOT NULL,
  PRIMARY KEY ("convoy", "key"),
  FOREIGN KEY ("convoy") REFERENCES "convoy" ("id") ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
CREATE VIEW "convoy_quota_view" AS SELECT
  "convoy_quota"."convoy",
  (SELECT "s" FROM "strings" WHERE "id" = "convoy_quota"."key") AS "key",
  "convoy_quota"."value"
FROM "convoy_quota";
INSERT INTO "codes" ("kind", "field", "code", "name") VALUES ('cv', 'log:edge', 'ra', 'Readmit');
INSERT INTO "strings" ("domain", "s") VALUES ('vc', 'standard');
INSERT INTO "convoy_quota" SELECT "convoy"."id", "strings"."id", 2 FROM "convoy", "strings" WHERE "strings"."s" = 'standard';"#,
    )
    .expect("the previous generation's quota");
    assert_eq!(count(&conn, "convoy_quota"), 1);
    let schema = |conn: &Connection| -> i64 {
        conn.query_row("SELECT count(*) FROM sqlite_schema WHERE name IN ('convoy_quota', 'convoy_quota_view')", [], |row| row.get(0))
            .expect("schema")
    };
    let load = |store: &mut Store| {
        let mut read = store.read().expect("read");
        let id = read.resolve(Resource::<Convoy>::CODE, created.name(), HOME).expect("resolve").expect("stored");
        let loaded = read.load::<Resource<Convoy>>(id).expect("load").expect("kept");
        loaded.value.with_identity(&loaded.name, loaded.version)
    };

    let mut accepted = Store::open(conn, HOME, registry().expect("registry")).expect("opens with the quota table present");
    assert_eq!(load(&mut accepted), created, "read without the quota");
    let conn = accepted.into_connection();
    assert_eq!(schema(&conn), 2, "opening leaves a table no kind declares");

    drop_retired_tables(&conn).expect("dropped");
    assert_eq!(schema(&conn), 0);
    let mut store = Store::open(conn, HOME, registry().expect("registry")).expect("reopens");
    assert_eq!(load(&mut store), created);
}

/// The store an older build left: one `message` written by this build, then `column` dropped
/// from its table, so the row reads as a build before the column stored it.
fn predating(kinds: KindRegistry, column: &str) -> (Connection, Resource<Message>, flotilla_schema_sqlite::ResourceId) {
    let mut store = Store::open(Connection::open_in_memory().expect("SQLite"), HOME, kinds).expect("store");
    let id = insert(&mut store, &message("earlier", ConsumerKind::AgentSession, Relation::System)).expect("written");
    let earlier = store.read().expect("read").load::<Resource<Message>>(id).expect("load").expect("written").value;
    let conn = store.into_connection();
    conn.execute_batch(&format!("DROP VIEW message_view; ALTER TABLE message DROP COLUMN {column};")).expect("predate the column");
    (conn, earlier, id)
}

// Behaviour (ADR 0047 N→N+1): a store whose message table predates a nullable column, here
// `delivery_condition`, opens under this build, which adds it as NULL: the message the older
// build wrote reads it as absent, and this build writes it.
#[test]
fn a_store_missing_a_nullable_column_gains_it_at_open() {
    let (conn, earlier, earlier_id) = predating(registry().expect("registry"), "delivery_condition");
    let mut store = Store::open(conn, HOME, registry().expect("registry")).expect("opens, adding the column");
    let loaded = store.read().expect("read").load::<Resource<Message>>(earlier_id).expect("load").expect("kept").value;
    assert_eq!(loaded, earlier);
    assert_eq!(loaded.spec().delivery_condition, None);
    let later = message("later", ConsumerKind::AgentSession, Relation::System);
    let condition = "project:fleet/convoy:demo/role:coder .phase == Done".parse().expect("a condition");
    let later = later.clone().with_spec(MessageSpec { delivery_condition: Some(condition), ..later.spec().clone() });
    let later_id = insert(&mut store, &later).expect("written with the column");
    let loaded = store.read().expect("read").load::<Resource<Message>>(later_id).expect("load").expect("written").value;
    assert!(loaded.spec().delivery_condition.is_some());
    assert_eq!(loaded.spec(), later.spec());

    let conn = store.into_connection();
    let held: Vec<bool> = conn
        .prepare("SELECT delivery_condition IS NOT NULL FROM message ORDER BY id")
        .expect("statement")
        .query_map([], |row| row.get(0))
        .expect("rows")
        .collect::<Result<_, _>>()
        .expect("conditions");
    assert_eq!(held, [false, true]);
    assert_eq!(table_sql(&conn, "message"), rendered(&registry().expect("registry"), "message"), "rebuilt, not altered");
    Store::open(conn, HOME, registry().expect("registry")).expect("reopens unchanged");
}

/// `table`'s stored `CREATE TABLE` text.
fn table_sql(conn: &Connection, table: &str) -> String {
    conn.query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = ?1", [table], |row| row.get(0)).expect("table")
}

/// `table`'s `CREATE TABLE` text as `kinds` renders it.
fn rendered(kinds: &KindRegistry, table: &str) -> String {
    let ddl = schema_ddl(kinds, DdlMode::Create);
    let start = ddl.find(&format!("CREATE TABLE \"{table}\" (")).expect("rendered table");
    let end = start + ddl[start..].find(";\n").expect("end of table");
    ddl[start..end].to_owned()
}

/// `table`'s rendered text as a build before #4959 stored it: without the `started_by` columns
/// (and `title`, which only Convoy has) and the guard that holds them together.
fn predating_started_by(kinds: &KindRegistry, table: &str) -> String {
    let rendered = rendered(kinds, table);
    let guard = rendered.find("  CHECK (CASE WHEN \"started_by_harness\"").expect("the started_by guard");
    let guard = guard..guard + rendered[guard..].find("END),\n").expect("its end") + "END),\n".len();
    let mut earlier = rendered.clone();
    earlier.replace_range(guard, "");
    earlier.lines().filter(|line| !line.starts_with("  \"started_by_") && !line.starts_with("  \"title\"")).collect::<Vec<_>>().join("\n")
}

// Behaviour (ADR 0047 N→N+1): an earlier build's opening added a missing column with `ALTER TABLE
// … ADD COLUMN`, which left text it does not render and dropped the table's CHECKs. Opening
// rebuilds that table once to the text it renders, keeping every row and its children, and a
// later build's new codes then widen it instead of being refused as drift.
#[test]
fn a_table_an_earlier_open_altered_is_rebuilt_and_later_widens() {
    let (conn, earlier, earlier_id) = predating(registry_without_services(), "delivery_condition");
    // The statement an earlier opening ran for the missing column.
    conn.execute_batch(r#"ALTER TABLE "message" ADD COLUMN "delivery_condition" INTEGER REFERENCES "strings" ("id");"#)
        .expect("the earlier opening's ADD COLUMN");
    assert_ne!(table_sql(&conn, "message"), rendered(&registry_without_services(), "message"));
    let references = count(&conn, "message_references");

    let store = Store::open(conn, HOME, registry_without_services()).expect("rebuilt to its text");
    let conn = store.into_connection();
    assert_eq!(table_sql(&conn, "message"), rendered(&registry_without_services(), "message"));
    assert_eq!((count(&conn, "message"), count(&conn, "message_references")), (1, references));

    let mut store = Store::open(conn, HOME, registry().expect("registry")).expect("a later build's codes widen it");
    let loaded = store.read().expect("read").load::<Resource<Message>>(earlier_id).expect("load").expect("kept").value;
    assert_eq!(loaded, earlier);
    insert(&mut store, &message("service", ConsumerKind::Service, Relation::Dependency)).expect("a Service's message is written");
    assert_eq!(table_sql(&store.into_connection(), "message"), rendered(&registry().expect("registry"), "message"));
}

// Behaviour (ADR 0047 N→N+1): a table that both lacks a nullable column and lacks codes is
// widened, not refused: the rebuild adds the column as NULL and the codes, and keeps the row.
#[test]
fn a_table_missing_a_nullable_column_and_a_code_is_widened() {
    let (conn, earlier, earlier_id) = predating(registry_without_services(), "delivery_condition");
    let mut store = Store::open(conn, HOME, registry().expect("registry")).expect("widened, adding the column");
    let loaded = store.read().expect("read").load::<Resource<Message>>(earlier_id).expect("load").expect("kept").value;
    assert_eq!(loaded, earlier);
    insert(&mut store, &message("service", ConsumerKind::Service, Relation::Dependency)).expect("a Service's message is written");
    let conn = store.into_connection();
    let stored: String = conn.query_row("SELECT sql FROM sqlite_schema WHERE name = 'message'", [], |row| row.get(0)).expect("table");
    assert!(schema_ddl(&registry().expect("registry"), DdlMode::Create).contains(&format!("{stored};\n")), "{stored}");
}

// Behaviour (ADR 0047 N→N+1): a store whose message table predates a NOT NULL column with no
// previous-generation default, here `unbound_after`, is refused at open: the older build's rows
// have no value for it.
#[test]
fn a_store_missing_a_required_column_is_refused() {
    let (conn, _, _) = predating(registry().expect("registry"), "unbound_after");
    let refused = Store::open(conn, HOME, registry().expect("registry"));
    assert!(
        matches!(&refused, Err(StoreError::KindTableDrift { table, found, .. })
            if table == "message" && !found.iter().any(|column| column == "unbound_after")),
        "{:?}",
        refused.err()
    );
}

// Behaviour (ADR 0047 N→N+1): a store whose `agent_session` table predates a session's convoy,
// vessel and role, its observed harness and thread id, the harness's stop notice (#4906) and what
// started it (#4959), opens under this build, which adds them: the session the earlier build wrote reads back with
// none of them, and a new session is written with its convoy, vessel and role.
#[tokio::test]
async fn a_session_table_predating_its_convoy_and_harness_gains_them_at_open() {
    use std::sync::Arc;

    use flotilla_engine_store::StoreLog;
    use flotilla_quint_testkit::agent_session::agent_session_request;
    use flotilla_schema::Ref;
    use flotilla_state_machines::{
        machines::agent_session::{
            AgentSession, AgentSessionRequest, AgentSessionSpec, AgentSessionState, Channel, MemoryAgentSessionWorld,
        },
        Home, Log,
    };

    let open = |conn: Connection| Arc::new(StoreHandle::new(Store::open(conn, HOME, registry().expect("registry")).expect("store")));
    let store = open(Connection::open_in_memory().expect("SQLite"));
    // Written through the log alone: a home reads the store's views, which would hold the store open.
    let earlier = Home::<AgentSession>::new(HOME).expect("scratch home");
    let earlier = earlier.create("earlier", agent_session_request(), &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("session");
    Log::<AgentSession>::create_resource(&StoreLog::new(Arc::clone(&store)), HOME, Timestamp(1), earlier.resource, &[]).expect("stored");
    let conn = Arc::try_unwrap(store).unwrap_or_else(|_| panic!("store still held")).into_inner().into_connection();
    // SQLite drops no referencing column, so the earlier table is rebuilt without them.
    let before: String = predating_started_by(&registry().expect("registry"), "agent_session")
        .replace("\"agent_session\" (", "\"agent_session_before\" (")
        .lines()
        .filter(|line| {
            !["  \"convoy\"", "  \"vessel\"", "  \"role\"", "  \"harness\"", "  \"thread_id\"", "  \"stop_notice\"", "  \"stop_resets_at\""]
                .iter()
                .any(|column| line.starts_with(column))
        })
        .collect::<Vec<_>>()
        .join("\n");
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;
         DROP VIEW agent_session_view; DROP INDEX agent_session_by_convoy; DROP INDEX agent_session_by_vessel;
         {before};
         INSERT INTO agent_session_before SELECT id, version, state, state_since, channel, activity, activity_since, activity_cause, reason
           FROM agent_session;
         DROP TABLE agent_session; ALTER TABLE agent_session_before RENAME TO agent_session;
         PRAGMA foreign_keys = ON;"
    ))
    .expect("the earlier build's table");

    let sessions = Home::<AgentSession, _>::with_log(HOME, StoreLog::new(open(conn))).expect("session home");
    let earlier = sessions.get("earlier").expect("the log reads").expect("kept");
    assert_eq!(earlier.spec(), &AgentSessionSpec::default(), "an earlier session names no convoy");
    assert_eq!(earlier.state(), &AgentSessionState::live(Channel::Detached), "an earlier session observed no harness");
    let request = AgentSessionRequest { vessel: Some(Ref::new("convoy-work#2", HOME)), ..agent_session_request() };
    sessions.create("later", request.clone(), &MemoryAgentSessionWorld::default(), Timestamp(2)).expect("a session with its convoy");
    let spec = sessions.get("later").expect("the log reads").expect("written").spec().clone();
    assert_eq!((spec.convoy, spec.vessel, spec.role), (Some(request.convoy), request.vessel, Some(request.role.into())));
}

// Behaviour (ADR 0047 N→N+1, #4959): a store whose `convoy` table predates a convoy's title and
// what started it opens under this build, which rebuilds the table with both, as NULL, and their
// guard: the convoy the earlier build wrote reads back with neither, and a convoy holding both is
// stored and read back whole.
#[tokio::test]
async fn a_convoy_table_predating_its_title_and_starter_gains_them_at_open() {
    use flotilla_engine_store::StoreLog;
    use flotilla_schema::{Frozen, Kind, Text};
    use flotilla_state_machines::{
        machines::{agent_session::StartedBy, convoy::*},
        Home,
    };
    use std::{collections::BTreeMap, sync::Arc};

    let store = Arc::new(StoreHandle::new(
        Store::open(Connection::open_in_memory().expect("SQLite"), HOME, registry().expect("registry")).expect("store"),
    ));
    let home = Home::<Convoy, _>::with_log(HOME, StoreLog::new(Arc::clone(&store))).expect("convoy home");
    let project: Address = "project:fleet".parse().expect("project");
    let owner = SeatName::new("coder", "");
    let seat = Seat {
        role: owner.role.clone(),
        seat: owner.seat.clone(),
        parent: None,
        supervised_by: project.clone(),
        failed: None,
        retired: false,
        replacements: 0,
    };
    let request = ConvoyRequest {
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: "w".into(),
        admission: Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze"),
        project: project.clone(),
        priority: Priority(0),
        kinds: Frozen::new(PromiseKinds::default()).expect("kinds"),
        seats: vec![seat],
        promises: BTreeMap::new(),
        duties: BTreeMap::from([(DutyId(0), Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() })]),
        features: Default::default(),
    };
    let earlier = home
        .create("earlier", request, &MemoryConvoyWorld::default().with_project(&project), Timestamp(0))
        .expect("convoy")
        .resource
        .clone();
    drop(home);
    let conn = Arc::try_unwrap(store).unwrap_or_else(|_| panic!("store still held")).into_inner().into_connection();
    let before = predating_started_by(&registry().expect("registry"), "convoy").replace("\"convoy\" (", "\"convoy_before\" (");
    let kept = "id, version, launch_of, launch, role, workflow_ref, admission, project, priority, kinds, state, state_since, \
                disposition, cause, reason";
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys = OFF;
         DROP VIEW convoy_view;
         {before};
         INSERT INTO convoy_before ({kept}) SELECT {kept} FROM convoy;
         DROP TABLE convoy; ALTER TABLE convoy_before RENAME TO convoy;
         PRAGMA foreign_keys = ON;"
    ))
    .expect("the earlier build's table");
    assert!(!table_sql(&conn, "convoy").contains("started_by"), "the earlier table lacks the columns");

    let mut store = Store::open(conn, HOME, registry().expect("registry")).expect("opens, adding the columns");
    let load = |store: &mut Store, name: &str| {
        let mut read = store.read().expect("read");
        let id = read.resolve(Resource::<Convoy>::CODE, name, HOME).expect("resolve").expect("stored");
        let loaded = read.load::<Resource<Convoy>>(id).expect("load").expect("kept");
        loaded.value.with_identity(&loaded.name, loaded.version)
    };
    let loaded = load(&mut store, earlier.name());
    assert_eq!(loaded, earlier);
    assert_eq!((&loaded.spec().title, &loaded.spec().started_by), (&None, &None));

    let started_by =
        StartedBy { harness: "claude-code".into(), thread: "t1".into(), call: Some("toolu_1".into()), session: project.clone() };
    let spec = ConvoySpec { title: Some(Text::from("CI watcher")), started_by: Some(started_by), ..earlier.spec().clone() };
    let later = earlier.clone().with_spec(spec);
    let mut write = store.write().expect("write");
    write.insert("later", &later, &NewChange::new("test", Timestamp(1))).expect("written with both");
    write.commit().expect("commit");
    let read = load(&mut store, "later");
    assert_eq!((&read.spec().title, &read.spec().started_by), (&later.spec().title, &later.spec().started_by));
    let conn = store.into_connection();
    assert_eq!(table_sql(&conn, "convoy"), rendered(&registry().expect("registry"), "convoy"), "rebuilt to this build's text");
    Store::open(conn, HOME, registry().expect("registry")).expect("reopens unchanged");
}
