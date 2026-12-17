mod schema_support;

use flotilla_provisioning::stored::forge_observation::{self as stored};
use flotilla_schema::render_view;
use flotilla_schema_sqlite::{schema_ddl, DdlMode, Store};
use schema_support::{check, plan};

// Behaviour (CLAUDE.md schema review): the forge observations render deterministic DDL, checked in
// so the owner's look-over and every later change show as a diff.
#[test]
fn forge_observation_ddl_matches_the_snapshot() {
    check("forge_observation.sql", &schema_ddl(&stored::registry().expect("registry"), DdlMode::Create));
}

// Behaviour (CLAUDE.md schema review): the readable view of the forge observations' tables.
#[test]
fn forge_observation_schema_view_matches_the_snapshot() {
    let view = format!(
        "# Forge observation store schema view\n\nKind tables only; the shared tables are in `forge_observation.sql`.\n\n{}",
        render_view(stored::registry().expect("registry").iter())
    );
    check("forge_observation_schema_view.md", &view);
}

// Behaviour (#3320 production shape): every statement over the forge observations' tables searches
// a key or a declared index, never a scan.
#[test]
fn forge_observation_statements_search_by_key() {
    let store =
        Store::open(rusqlite::Connection::open_in_memory().expect("memory"), "home", stored::registry().expect("registry")).expect("open");
    let statements = store.statements();
    let conn = store.into_connection();
    let failures: Vec<_> = statements
        .iter()
        .map(|(label, sql)| (label, plan(&conn, sql)))
        .filter(|(label, rows)| schema_support::unkeyed(label, rows))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

// Behaviour (ADR 0047 N→N+1): a store the previous generation wrote holds the retired
// `change_request.web_url` column (#4707). Opening it rebuilds the table without the column and
// keeps the rows. Its readable view is the previous generation's, naming the column, and is
// replaced with this build's. `issue` lacks a column opening adds, so it is rebuilt after
// `change_request`, and its rename checks every view in the schema, as on an r1022 store.
#[test]
fn a_store_holding_the_retired_web_url_column_opens_without_it() {
    let registry = stored::registry().expect("registry");
    let conn = rusqlite::Connection::open_in_memory().expect("memory");
    conn.execute_batch(&schema_ddl(&registry, DdlMode::Create)).expect("create");
    conn.execute_batch(
        "ALTER TABLE change_request ADD COLUMN web_url TEXT; \
         DROP VIEW issue_view; \
         ALTER TABLE issue DROP COLUMN failing_since; \
         DROP VIEW change_request_view; \
         CREATE VIEW \"change_request_view\" AS SELECT \"change_request\".\"id\", \"change_request\".\"web_url\" FROM \"change_request\";",
    )
    .expect("the previous generation's column and view");
    conn.execute_batch(
        "INSERT INTO strings (id, domain, s) VALUES (1, 'n', 'forge:lab/repo:team%2Frepo/cr:1'); \
         INSERT INTO resource_identity (id, kind, name, home) VALUES (1, 'cq', 1, 1);",
    )
    .expect("its identity");
    conn.execute(
        "INSERT INTO change_request (id, version, service, scope, number, web_url) VALUES (1, 1, 'lab', 'team/repo', 1, 'https://lab.example/team/repo/pulls/1')",
        [],
    )
    .expect("an old row");
    let columns = |conn: &rusqlite::Connection| -> Vec<String> {
        let mut statement = conn.prepare("SELECT name FROM pragma_table_info('change_request')").expect("columns");
        statement.query_map([], |row| row.get(0)).expect("query").collect::<Result<_, _>>().expect("names")
    };
    assert!(columns(&conn).contains(&"web_url".to_owned()));

    let store = Store::open(conn, "home", registry).expect("opens");
    let conn = store.connection();
    assert!(!columns(conn).contains(&"web_url".to_owned()));
    let rows: i64 = conn.query_row("SELECT count(*) FROM change_request", [], |row| row.get(0)).expect("count");
    assert_eq!(rows, 1);
    let view: String =
        conn.query_row("SELECT sql FROM sqlite_schema WHERE name = 'change_request_view'", [], |row| row.get(0)).expect("the view");
    assert!(!view.contains("web_url"), "{view}");
    let _: i64 = conn.query_row("SELECT count(*) FROM change_request_view", [], |row| row.get(0)).expect("the view reads");
}
