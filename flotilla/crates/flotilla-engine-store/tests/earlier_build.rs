//! A store an earlier build left, its kind tables lacking what this build declares or holding what it
//! no longer does, moved to the log (#5081): the engine's real tables, taken back to that build's.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::{convoy_registry, registry, StoreLog};
use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::{Address, Frozen, Kind, KindRegistry, NewChange, Ref, State, Timestamp};
use flotilla_schema_sqlite::{
    moving::{copy, MoveError},
    schema_ddl, DdlMode, Store, StoreError, StoreHandle,
};
use flotilla_schema_sqlite_testkit::write_kind_tables;
use flotilla_state_machines::{
    machines::{
        agent_session::{
            AgentSession, AgentSessionRequest, AgentSessionSpec, AgentSessionState, Channel, MemoryAgentSessionWorld, SessionRequest,
        },
        consumer::{ConsumerKind, Receiver},
        convoy::{
            AdmissionBytes, Convoy, ConvoyRequest, Duty, DutyId, DutyScope, MemoryConvoyWorld, Priority, PromiseKinds, Seat, SeatName,
            Terms,
        },
        message::{Message, MessageBody, MessageReference, MessageSpec, MessageState, Relation},
    },
    Home, Resource, Version,
};
use rusqlite::Connection;

const HOME: &str = "alpha";

/// `store` as an earlier build's kind tables held it, `predate` run on them, moved to a log this
/// build, declaring `kinds`, opens. The earlier store is left as it was.
fn moved(store: &Store, predate: &str, kinds: KindRegistry) -> Result<(tempfile::TempDir, Store), MoveError> {
    let dir = tempfile::tempdir().expect("directory");
    let (old, new) = (dir.path().join("decided.sqlite"), dir.path().join("engine.sqlite"));
    write_kind_tables(store, || Connection::open(&old).expect("SQLite"));
    Connection::open(&old).expect("SQLite").execute_batch(predate).expect("the earlier build's tables");
    let before = std::fs::read(&old).expect("the earlier store");
    let moved = copy(&old, &new, &kinds, &mut |_| {});
    assert_eq!(std::fs::read(&old).expect("the earlier store"), before);
    assert_eq!(moved?.differences, []);
    let store = Store::open(&new, HOME, kinds).expect("the log opens");
    Ok((dir, store))
}

/// The record of `K` called `name` that `store` holds, as it reads.
fn load<K: Kind>(store: &mut Store, name: &str) -> K {
    let mut read = store.read().expect("read");
    let id = read.resolve(K::CODE, name, HOME).expect("resolve").expect("stored");
    read.load::<K>(id).expect("load").expect("held").value
}

/// `kinds` with `table`'s `column` declaring a previous-generation default of 0, as a kind's
/// `STORED_DEFAULTS` would, so a stored table that lacks it reads it as that.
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

fn insert(store: &mut Store, value: &Resource<Message>) -> Result<(), StoreError> {
    let mut write = store.write()?;
    write.insert(value.name(), value, &NewChange::new("test", Timestamp(1)))?;
    write.commit()
}

/// A convoy as an admission would ask for it, made in a store of `kinds`.
fn convoy_store(kinds: KindRegistry) -> (Store, Resource<Convoy>) {
    let store = Arc::new(StoreHandle::new(Store::in_memory(HOME, kinds).expect("store")));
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
        wanted: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: Some("w".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze")),
        project: project.clone(),
        priority: Priority(0),
        kinds: Some(Frozen::new(PromiseKinds::default()).expect("kinds")),
        seats: vec![seat],
        promises: BTreeMap::new(),
        duties: BTreeMap::from([(DutyId(0), Duty { owner, scope: DutyScope::Lifetime, terms: Terms::default() })]),
        features: Default::default(),
    };
    let world = MemoryConvoyWorld::default().with_project(&project);
    let created = home.create("standing", request, &world, Timestamp(0)).expect("convoy").resource.clone();
    drop(home);
    (Arc::try_unwrap(store).unwrap_or_else(|_| panic!("store still held")).into_inner(), created)
}

// Behaviour (ADR 0047 N→N+1): a message table without a column this build may leave null, here
// `delivery_condition`: the earlier build's message moves reading it as absent, and this build
// writes one that has it.
#[test]
fn a_nullable_column_the_earlier_build_lacked_reads_as_absent() {
    let mut store = Store::in_memory(HOME, registry().expect("registry")).expect("store");
    let written = message("earlier", ConsumerKind::AgentSession, Relation::System);
    insert(&mut store, &written).expect("written");
    let earlier = load::<Resource<Message>>(&mut store, written.name());
    let (_dir, mut store) =
        moved(&store, "DROP VIEW message_view; ALTER TABLE message DROP COLUMN delivery_condition;", registry().expect("registry"))
            .expect("moves");
    let read = load::<Resource<Message>>(&mut store, written.name());
    assert_eq!((&read, &read.spec().delivery_condition), (&earlier, &None));
    let later = message("later", ConsumerKind::AgentSession, Relation::System);
    let condition = "project:fleet/convoy:demo/role:coder .phase == Done".parse().expect("a condition");
    let later = later.clone().with_spec(MessageSpec { delivery_condition: Some(condition), ..later.spec().clone() });
    insert(&mut store, &later).expect("written with the column");
    assert_eq!(load::<Resource<Message>>(&mut store, later.name()).spec(), later.spec());
}

// Behaviour (#3972 review): a convoy table without a required column that declares what earlier rows
// hold for it reads as that. Convoy declares none today, so `priority` is given one here.
#[tokio::test]
async fn a_required_column_with_a_default_reads_as_it() {
    let kinds = defaulted(convoy_registry().expect("registry"), "convoy", "priority");
    let (store, created) = convoy_store(kinds.clone());
    let (_dir, mut store) = moved(&store, "DROP VIEW convoy_view; ALTER TABLE convoy DROP COLUMN priority;", kinds).expect("moves");
    let read = load::<Resource<Convoy>>(&mut store, created.name());
    assert_eq!((read.spec(), read.spec().priority), (created.spec(), Priority(0)));
}

// Behaviour (ADR 0047 N→N+1): a table without a required column that declares no such value, here a
// message's `unbound_after`, refuses the move: the earlier build's rows have nothing to give it.
#[test]
fn a_required_column_without_a_default_refuses_the_move() {
    let mut store = Store::in_memory(HOME, registry().expect("registry")).expect("store");
    insert(&mut store, &message("earlier", ConsumerKind::AgentSession, Relation::System)).expect("written");
    let predate = "DROP VIEW message_view; ALTER TABLE message DROP COLUMN unbound_after;";
    let refused = moved(&store, predate, registry().expect("registry")).map(drop);
    assert!(
        matches!(&refused, Err(MoveError::Store(StoreError::KindTableDrift { table, found, .. }))
            if table == "message" && !found.iter().any(|column| column == "unbound_after")),
        "{refused:?}"
    );
}

// Behaviour (#3108): tables no kind declares any longer, here the quotas a build once kept with each
// convoy, stay behind in the earlier store: the convoy moves as it reads without them.
#[tokio::test]
async fn a_retired_table_stays_behind() {
    let (store, created) = convoy_store(registry().expect("registry"));
    let quota = r#"CREATE TABLE "convoy_quota" (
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
INSERT INTO "convoy_quota" SELECT "convoy"."id", "strings"."id", 2 FROM "convoy", "strings" WHERE "strings"."s" = 'standard';"#;
    let (_dir, mut store) = moved(&store, quota, registry().expect("registry")).expect("moves");
    let read = load::<Resource<Convoy>>(&mut store, created.name());
    assert_eq!((read.spec(), read.state()), (created.spec(), created.state()));
}

/// `table`'s `CREATE TABLE` text as `kinds` renders it.
fn rendered(kinds: &KindRegistry, table: &str) -> String {
    let ddl = schema_ddl(kinds, DdlMode::Create);
    let start = ddl.find(&format!("CREATE TABLE \"{table}\" (")).expect("rendered table");
    let end = start + ddl[start..].find(";\n").expect("end of table");
    ddl[start..end].to_owned()
}

// Behaviour (#5696): a build before it kept the session that started a convoy or a session in
// columns of its own, which no build reads now: the tables move without them.
#[tokio::test]
async fn columns_that_said_what_started_a_record_stay_behind() {
    let (store, created) = convoy_store(registry().expect("registry"));
    let columns = ["started_by_harness", "started_by_thread", "started_by_call", "started_by_session"];
    let held: String = ["convoy", "agent_session"]
        .iter()
        .flat_map(|table| columns.map(|column| format!("ALTER TABLE {table} ADD COLUMN {column} INTEGER;")))
        .chain(["INSERT INTO strings (domain, s) VALUES ('hn', 'claude-code');".to_owned()])
        .chain(["UPDATE convoy SET started_by_harness = (SELECT id FROM strings WHERE s = 'claude-code');".to_owned()])
        .collect();
    let (_dir, mut store) = moved(&store, &held, registry().expect("registry")).expect("moves");
    let read = load::<Resource<Convoy>>(&mut store, created.name());
    assert_eq!((read.spec(), read.state()), (created.spec(), created.state()));
}

// Behaviour (ADR 0047 N→N+1, #4906, #4959, #5323): an `agent_session` table from before a session's
// convoy, vessel and role, its observed harness and thread id, the harness's stop notice
// and whom it works for: the session moves with none of them, and this build writes a
// session that has them.
#[tokio::test]
async fn a_session_from_before_its_convoy_and_harness_moves_without_them() {
    let world = MemoryAgentSessionWorld::default();
    let store = Arc::new(StoreHandle::new(Store::in_memory(HOME, registry().expect("registry")).expect("store")));
    let sessions = Home::<AgentSession, _>::with_log(HOME, StoreLog::new(Arc::clone(&store))).expect("session home");
    sessions.create("earlier", agent_session_request().into(), &world, Timestamp(1)).expect("session");
    drop(sessions);
    let store = Arc::try_unwrap(store).unwrap_or_else(|_| panic!("store still held")).into_inner();
    // SQLite drops no referencing column, so the earlier table is rebuilt without them.
    let before: String = rendered(&registry().expect("registry"), "agent_session")
        .replace("\"agent_session\" (", "\"agent_session_before\" (")
        .lines()
        .filter(|line| {
            ![
                "  \"convoy\"",
                "  \"vessel\"",
                "  \"role\"",
                "  \"harness\"",
                "  \"thread_id\"",
                "  \"stop_notice\"",
                "  \"stop_resets_at\"",
                "  \"on_behalf_of\"",
            ]
            .iter()
            .any(|column| line.starts_with(column))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let predate = format!(
        "PRAGMA foreign_keys = OFF;
         DROP VIEW agent_session_view; DROP INDEX agent_session_by_convoy; DROP INDEX agent_session_by_vessel;
         {before};
         INSERT INTO agent_session_before SELECT id, version, state, state_since, channel, activity, activity_since, activity_cause, reason
           FROM agent_session;
         DROP TABLE agent_session; ALTER TABLE agent_session_before RENAME TO agent_session;
         PRAGMA foreign_keys = ON;"
    );

    let (_dir, store) = moved(&store, &predate, registry().expect("registry")).expect("moves");

    let sessions = Home::<AgentSession, _>::with_log(HOME, StoreLog::new(Arc::new(StoreHandle::new(store)))).expect("session home");
    let earlier = sessions.get("earlier").expect("the log reads").expect("kept");
    assert_eq!(earlier.spec(), &AgentSessionSpec::default(), "an earlier session names no convoy");
    assert_eq!(earlier.state(), &AgentSessionState::live(Channel::Detached), "an earlier session observed no harness");
    let request = AgentSessionRequest { vessel: Some(Ref::new("convoy-work#2", HOME)), ..agent_session_request() };
    sessions.create("later", request.clone().into(), &world, Timestamp(2)).expect("a session with its convoy");
    let spec = sessions.get("later").expect("the log reads").expect("written").spec().clone();
    assert_eq!((spec.convoy, spec.vessel, spec.role), (Some(request.convoy), request.vessel, Some(request.role.into())));
    let person: Address = "person:robert".parse().expect("person");
    sessions.create("outside-1", SessionRequest::Outside { on_behalf_of: Some(person.clone()) }, &world, Timestamp(9)).expect("written");
    assert_eq!(sessions.get("outside-1").expect("reads").expect("written").spec().on_behalf_of, Some(person));
}
