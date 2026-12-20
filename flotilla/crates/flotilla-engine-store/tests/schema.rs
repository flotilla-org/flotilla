use std::{env, fs, path::Path};

use flotilla_engine_store::{convoy_registry, registry};
use flotilla_schema::render_view;
use flotilla_schema_sqlite::schema_ddl;
use flotilla_schema_sqlite::DdlMode;

fn check(file: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots").join(file);
    if env::var_os("UPDATE_DDL_SNAPSHOT").is_some_and(|value| value == "1") {
        fs::write(&path, actual).expect("write snapshot");
        return;
    }
    let snapshot = fs::read_to_string(&path).expect("read snapshot; run with UPDATE_DDL_SNAPSHOT=1 to create it");
    assert_eq!(actual, snapshot, "{file} changed; review and rerun with UPDATE_DDL_SNAPSHOT=1");
}

// Behaviour (CLAUDE.md schema review): the Message store's DDL is deterministic and
// checked in, so any shape change shows in review as a diff.
#[test]
fn message_store_ddl_matches_the_snapshot() {
    check("message.sql", &schema_ddl(&registry().expect("registry"), DdlMode::Create));
}

// Behaviour (CLAUDE.md schema review): the readable view of each kind table (widths, enum
// expansion, child tables, indexes) is checked in beside the DDL.
#[test]
fn message_store_schema_view_matches_the_snapshot() {
    let view = format!(
        "# Message store schema view\n\nKind tables only; the shared tables are in `message.sql`.\n\n{}",
        render_view(registry().expect("registry").iter())
    );
    check("schema_view.md", &view);
}

// Behaviour (CLAUDE.md schema review, #3587 layer 3): the Convoy stack's kinds (Convoy with its
// seats, promises, submissions and duties, and AwaitingReply) render deterministic DDL, checked in
// so the owner's look-over and every later change show as a diff.
#[test]
fn convoy_store_ddl_matches_the_snapshot() {
    check("convoy.sql", &schema_ddl(&convoy_registry().expect("registry"), DdlMode::Create));
}

// Behaviour (CLAUDE.md schema review, #3587 layer 3): the readable view of the Convoy stack's
// kind tables (widths, enum expansion, child tables, indexes) is checked in beside the DDL.
#[test]
fn convoy_store_schema_view_matches_the_snapshot() {
    let view = format!(
        "# Convoy store schema view\n\nKind tables only; the shared tables are in `convoy.sql`.\n\n{}",
        render_view(convoy_registry().expect("registry").iter())
    );
    check("convoy_schema_view.md", &view);
}

// Behaviour (#3373 ruling 6): the Convoy stack's codes are the production registry's: Convoy
// holds `cv` there and AwaitingReply `ar`, each under the same kind.
#[test]
fn convoy_store_codes_are_the_production_codes() {
    let production = flotilla_state_machines::kinds().expect("production registry");
    for kind in convoy_registry().expect("registry").iter() {
        let held = production.iter().find(|set| set.code == kind.code);
        assert_eq!(held.map(|set| set.kind.as_str()), Some(kind.kind.as_str()), "{} has no production code", kind.kind);
    }
}

// Behaviour: a store created before DropReason::Failed has no `reason_detail` column and no guard
// for `fa`. Opening widens the table to this build's, so a service's failed request drops with its
// reason rather than failing when it is first written.
#[test]
fn a_store_whose_drop_reasons_predate_failed_is_widened_at_open() {
    use flotilla_schema_sqlite::Store;
    let current = schema_ddl(&registry().expect("registry"), DdlMode::IfNotExists);
    let message =
        current.split("CREATE TABLE IF NOT EXISTS \"message\" (").nth(1).expect("message table").split("\n);").next().expect("end");
    let failed_check = message.find("  CHECK (CASE WHEN \"reason\" = 'fa'").expect("the Failed CHECK");
    let failed_check = &message[failed_check..failed_check + message[failed_check..].find("END),\n").expect("its end") + "END),\n".len()];
    let previous_message =
        message.replace(failed_check, "").replace("  \"reason_detail\" TEXT,\n", "").replace("\n      AND \"reason_detail\" IS NULL", "");
    let previous = current.replace(message, &previous_message).replace("  ('ms', 'reason', 'fa', 'Failed'),\n", "");
    assert!(!previous.contains("reason_detail") && !previous.contains("= 'fa'"), "the previous generation's table is reconstructed");
    let connection = rusqlite::Connection::open_in_memory().expect("connection");
    connection.execute_batch(&previous).expect("previous schema");
    let store = Store::open(connection, "home", registry().expect("registry")).expect("the previous generation opens");
    let sql: String = store
        .into_connection()
        .query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'message'", [], |row| row.get(0))
        .expect("message table");
    assert!(sql.contains("CHECK (CASE WHEN \"reason\" = 'fa'"), "widened to Failed: {sql}");
    assert!(sql.contains(r#""reason_detail" TEXT"#), "gains the failure's reason: {sql}");
}

// Behaviour: a decided store an earlier build created holds a CHECK listing the codes of
// `convoy_subjects.source`, without `br`. Opening rebuilds the table without it, as code columns
// hold any code, and a Branch link is then written.
#[tokio::test]
async fn an_earlier_stores_code_checks_are_dropped_at_open() {
    use flotilla_engine_store::StoreLog;
    use flotilla_schema::{Frozen, Timestamp};
    use flotilla_schema_sqlite::{Store, StoreHandle};
    use flotilla_state_machines::{machines::convoy::*, Home, Ref};
    use std::{collections::BTreeMap, sync::Arc};
    let current = schema_ddl(&convoy_registry().expect("registry"), DdlMode::IfNotExists);
    let subjects =
        current.split("CREATE TABLE IF NOT EXISTS \"convoy_subjects\" (").nth(1).expect("subjects table").split("\n)").next().expect("end");
    let previous_subjects =
        subjects.replace(r#""source" TEXT NOT NULL,"#, r#""source" TEXT NOT NULL CHECK ("source" IN ('cl', 'op', 'rl')),"#);
    let previous = current.replace(subjects, &previous_subjects);
    assert_ne!(previous, current, "the previous generation's CHECK is reconstructed");
    let connection = rusqlite::Connection::open_in_memory().expect("connection");
    connection.execute_batch(&previous).expect("previous schema");
    let store = Store::open(connection, "home", convoy_registry().expect("registry")).expect("the previous generation opens");
    let store = Arc::new(StoreHandle::new(store));
    let sql: String = store
        .lock()
        .expect("store")
        .connection()
        .query_row("SELECT sql FROM sqlite_schema WHERE type = 'table' AND name = 'convoy_subjects'", [], |row| row.get(0))
        .expect("subjects table");
    assert!(!sql.contains("CHECK (\"source\""), "the code CHECK is dropped: {sql}");

    let home = Home::<Convoy, _>::with_log("home", StoreLog::new(Arc::clone(&store))).expect("home");
    let project: flotilla_schema::Address = "project:flotilla".parse().expect("project");
    let authority = Ref::new("ensure");
    let mut world = MemoryConvoyWorld::default().with_project(&project).with_limits(3, 1);
    world.authority.put(&authority, true);
    let name = "project:flotilla/convoy:fix";
    let by = SeatName::new("coder", "");
    let launch = home
        .create(
            name,
            ConvoyRequest {
                started_by: None,
                title: None,
                branches: Vec::new(),
                role: String::new(),
                launch_of: name.into(),
                workflow_ref: "w".into(),
                admission: Frozen::new(AdmissionBytes::new(Vec::new())).expect("freeze"),
                project,
                priority: Priority(0),
                kinds: Frozen::new(PromiseKinds::default()).expect("kinds"),
                seats: vec![Seat {
                    role: by.role.clone(),
                    seat: by.seat.clone(),
                    parent: None,
                    supervised_by: name.parse().expect("address"),
                    failed: None,
                    retired: false,
                    replacements: 0,
                }],
                promises: BTreeMap::new(),
                duties: BTreeMap::from([(DutyId(0), Duty { owner: by.clone(), scope: DutyScope::Lifetime, terms: Terms::default() })]),
                features: Default::default(),
            },
            &world,
            Timestamp(0),
        )
        .expect("launch")
        .resource
        .name()
        .to_owned();
    let link = Link { subject: "project:change".parse().expect("subject"), source: LinkSource::Branch, by, authority };
    home.apply(&launch, link, &world, Timestamp(1)).expect("a branch link is written");
    let held = home.get(&launch).expect("the log reads").expect("held");
    assert_eq!(held.spec().subjects.iter().map(|row| row.record.source).collect::<Vec<_>>(), [LinkSource::Branch]);
}
