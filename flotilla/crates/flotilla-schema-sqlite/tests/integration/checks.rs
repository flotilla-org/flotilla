//! The database refuses rows that break a tag's or an optional value's column rule, whoever writes
//! them.

use flotilla_schema::{ColumnDef, ColumnType, Guard, Kind, Table, TableRole, When, RECORD_VERSION};
use flotilla_schema_sqlite::{quote_ident, Store, StoreError, Write};
use flotilla_state_machines::machines::convoy::ConvoySpec;
use hegel::TestCase;
use rusqlite::{params_from_iter, types::Value as SqlValue, Connection, ErrorCode};

use crate::fixtures::{
    convoy, kind_tables, origin, registry, store, AgentSession, AwaitingReply, Convoy, Dossier, Fixture, Message, Person, Pick, Promise,
    Referral, Resource, Service, TerminalSession, Ticket, Vessel,
};

/// A stored value of the column's type that satisfies its own column constraint and foreign key,
/// so a refusal can only come from a guard CHECK.
fn valid_value(conn: &Connection, column: &ColumnDef) -> SqlValue {
    let any = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, SqlValue>(0)).expect("a stored row");
    match &column.ty {
        ColumnType::Integer | ColumnType::Bool | ColumnType::Timestamp => SqlValue::Integer(1),
        ColumnType::Code(codes) => SqlValue::Text(codes[0].to_string()),
        ColumnType::Text => SqlValue::Text("x".into()),
        ColumnType::Number => SqlValue::Real(1.0),
        ColumnType::Blob | ColumnType::Cbor => SqlValue::Blob(vec![0]),
        ColumnType::Frozen => any("SELECT hash FROM objects LIMIT 1"),
        ColumnType::Interned(_) => any("SELECT min(id) FROM strings"),
        ColumnType::Ref => any("SELECT min(id) FROM resource_identity"),
    }
}

fn condition(guard: &Guard) -> String {
    match &guard.when {
        When::Is(code) => format!("{} = '{}'", quote_ident(&guard.column), code.replace('\'', "''")),
        When::Present => format!("{} IS NOT NULL", quote_ident(&guard.column)),
    }
}

/// A row's primary key columns: `id` on the root; the generated parent key and the logical key on
/// child tables.
fn primary_key(table: &Table) -> Vec<String> {
    match table.parent {
        None => vec![quote_ident("id")],
        Some(_) => {
            std::iter::once(quote_ident(&table.generated[0].name)).chain(table.key.iter().map(|column| quote_ident(&column.name))).collect()
        }
    }
}

/// The primary key of one row of `table` matching `predicate`.
fn row_where(conn: &Connection, table: &Table, predicate: &str) -> Option<Vec<SqlValue>> {
    let key = primary_key(table);
    let sql = format!("SELECT {} FROM {} WHERE {predicate} LIMIT 1", key.join(", "), quote_ident(&table.name));
    conn.query_row(&sql, [], |row| (0..key.len()).map(|n| row.get(n)).collect()).ok()
}

/// Sets one column of one row with raw SQL and returns whether SQLite refused it with a CHECK.
fn refused_by_check(conn: &Connection, table: &Table, key: &[SqlValue], column: &str, value: SqlValue) -> bool {
    let matches: Vec<String> = primary_key(table).iter().enumerate().map(|(n, name)| format!("{name} = ?{}", n + 2)).collect();
    let sql = format!("UPDATE {} SET {} = ?1 WHERE {}", quote_ident(&table.name), quote_ident(column), matches.join(" AND "));
    let params = std::iter::once(value).chain(key.iter().cloned());
    match conn.execute(&sql, params_from_iter(params)) {
        Ok(changed) => {
            assert_eq!(changed, 1, "{sql} matched no row");
            false
        }
        Err(rusqlite::Error::SqliteFailure(error, Some(message))) => {
            assert_eq!(error.code, ErrorCode::ConstraintViolation, "{sql}: {message}");
            message.starts_with("CHECK constraint failed")
        }
        Err(other) => panic!("{sql}: {other}"),
    }
}

fn insert_covering<K: Fixture>(write: &mut Write<'_>, tc: &TestCase) {
    for index in 0..K::COVERING {
        write.insert(&format!("r{index}"), &K::generate(tc, Pick::Cover(index)), &origin()).expect("insert");
    }
}

/// The covering values of every fixture kind.
fn insert_all(write: &mut Write<'_>, tc: &TestCase) {
    insert_covering::<Resource<Message>>(write, tc);
    insert_covering::<Resource<AgentSession>>(write, tc);
    insert_covering::<Resource<Person>>(write, tc);
    insert_covering::<Resource<Service>>(write, tc);
    insert_covering::<Resource<Promise>>(write, tc);
    insert_covering::<Resource<AwaitingReply>>(write, tc);
    insert_covering::<Resource<Convoy>>(write, tc);
    insert_covering::<TerminalSession>(write, tc);
    insert_covering::<Resource<Vessel>>(write, tc);
    insert_covering::<Ticket>(write, tc);
    insert_covering::<Referral>(write, tc);
    insert_covering::<Dossier>(write, tc);
}

// Behaviour (#3320 CHECK constraints, #3373 ruling 1, #3392 G5 and G6): for every guard every
// fixture kind declares, in every table (every data enum variant and every label of a state, by
// mapping B, and every optional value of several columns, nested, flattened and in child tables),
// a raw SQL write that nulls a required column while the guard holds, sets a datum column the
// holding code lacks, or sets a column of an absent optional value, is refused by a CHECK; so is
// an unknown code in any code column. Cases come from the descriptors, not a hand list, so a new
// variant or table is covered automatically; the covering generators must reach a holding row for
// every guard, and an absent one for every optional value, or the test fails naming the guard.
// One test per kind, so they run in parallel; `every_registered_kind_is_checked` keeps the list
// complete.
fn raw_writes_are_refused<K: Fixture>(tc: &TestCase) {
    let mut store = store();
    let mut write = store.write().expect("write");
    insert_covering::<K>(&mut write, tc);
    write.commit().expect("commit");
    let conn = kind_tables(&store);
    for table in &K::table_set().tables {
        check_table(&conn, table);
    }
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_message(tc: TestCase) {
    raw_writes_are_refused::<Resource<Message>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_agent_session(tc: TestCase) {
    raw_writes_are_refused::<Resource<AgentSession>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_person(tc: TestCase) {
    raw_writes_are_refused::<Resource<Person>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_service(tc: TestCase) {
    raw_writes_are_refused::<Resource<Service>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_promise(tc: TestCase) {
    raw_writes_are_refused::<Resource<Promise>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_awaiting_reply(tc: TestCase) {
    raw_writes_are_refused::<Resource<AwaitingReply>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_convoy(tc: TestCase) {
    raw_writes_are_refused::<Resource<Convoy>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_terminal_session(tc: TestCase) {
    raw_writes_are_refused::<TerminalSession>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_vessel(tc: TestCase) {
    raw_writes_are_refused::<Resource<Vessel>>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_ticket(tc: TestCase) {
    raw_writes_are_refused::<Ticket>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_referral(tc: TestCase) {
    raw_writes_are_refused::<Referral>(&tc);
}

#[hegel::test]
fn raw_writes_breaking_a_variant_rule_are_refused_dossier(tc: TestCase) {
    raw_writes_are_refused::<Dossier>(&tc);
}

/// A convoy [`convoy::sample`] is not: its spec changed by `edit`, so its rows may break a rule.
fn convoy_with(edit: impl FnOnce(&mut ConvoySpec)) -> Resource<Convoy> {
    let sample = convoy::sample();
    let mut spec = sample.spec().clone();
    edit(&mut spec);
    sample.with_spec(spec)
}

// Behaviour (#5633): a rule over several of a convoy's columns is kept by the engine, which refuses
// the record, and by its table's CHECK, which refuses the raw write: its workflow and
// admission come together, it was admitted or wants something, and counted failures say when the last was.
#[test]
fn a_rule_over_several_columns_is_kept() {
    let mut engine = Store::in_memory("here", registry()).expect("store");
    let mut write = engine.write().expect("write");
    let edits: [fn(&mut ConvoySpec); 3] = [
        |spec| spec.workflow_ref = None,
        |spec| (spec.workflow_ref, spec.admission, spec.kinds) = (None, None, None),
        |spec| spec.failures = 1,
    ];
    for (at, edit) in edits.into_iter().enumerate() {
        let refused = write.insert(&format!("c{at}"), &convoy_with(edit), &origin());
        assert!(matches!(&refused, Err(StoreError::Row { table, .. }) if table == "convoy"), "{at}: {refused:?}");
    }

    let mut tables = store();
    let mut write = tables.write().expect("write");
    write.insert("c", &convoy::sample(), &origin()).expect("insert");
    write.commit().expect("commit");
    let conn = kind_tables(&tables);
    for set in ["workflow_ref = NULL", "workflow_ref = NULL, admission = NULL", "failures = 1"] {
        let refused = conn.execute(&format!("UPDATE convoy SET {set}"), []).expect_err(set).to_string();
        assert!(refused.starts_with("CHECK constraint failed"), "{set}: {refused}");
    }
    conn.execute("UPDATE convoy SET failures = 1, last_failure_at = 5", []).expect("a counted failure and its time");
}

// The per-kind tests above check every registered kind, which declare guards in many tables.
#[test]
fn every_registered_kind_is_checked() {
    let checked = [
        Resource::<Message>::CODE,
        Resource::<AgentSession>::CODE,
        Resource::<Person>::CODE,
        Resource::<Service>::CODE,
        Resource::<Promise>::CODE,
        Resource::<AwaitingReply>::CODE,
        Resource::<Convoy>::CODE,
        TerminalSession::CODE,
        Resource::<Vessel>::CODE,
        Ticket::CODE,
        Referral::CODE,
        Dossier::CODE,
    ];
    let registered: Vec<_> = registry().iter().map(|set| set.code).collect();
    for code in &registered {
        assert!(checked.contains(code), "{code:?} has no raw-write test");
    }
    assert_eq!(registered.len(), checked.len());
    let guards: usize = registry().iter().flat_map(|set| &set.tables).map(|table| table.guards.len()).sum();
    assert!(guards > 40, "the fixtures declare guards in many tables: {guards}");
}

fn check_table(conn: &Connection, table: &Table) {
    let name = &table.name;
    for guard in &table.guards {
        let active = condition(guard);
        // An optional value: while absent (its first required column null), its other columns are.
        if !guard.otherwise.is_empty() {
            let absent = row_where(conn, table, &format!("{} IS NULL", quote_ident(&guard.column)))
                .unwrap_or_else(|| panic!("{name}: no row leaves `{active}` absent"));
            for column in &guard.otherwise {
                let def = table.columns.iter().find(|def| &def.name == column).expect("guarded columns are declared");
                assert!(
                    refused_by_check(conn, table, &absent, column, valid_value(conn, def)),
                    "{name}: setting {column} while `{active}` does not hold was accepted"
                );
            }
        }
        let holding = row_where(conn, table, &active).unwrap_or_else(|| panic!("{name}: the covering values never make `{active}` hold"));
        for column in &guard.required {
            assert!(
                refused_by_check(conn, table, &holding, column, SqlValue::Null),
                "{name}: nulling required {column} while `{active}` holds was accepted"
            );
        }
        // A tag guard: the data its code lacks stays null while it holds.
        for column in &guard.absent {
            let def = table.columns.iter().find(|def| &def.name == column).expect("absent columns are declared");
            assert!(
                refused_by_check(conn, table, &holding, column, valid_value(conn, def)),
                "{name}: setting {column}, which the label of `{active}` lacks, was accepted"
            );
        }
        // Control: rewriting the active row's own values is accepted, so the refusals above are
        // the rule and not the statement.
        for column in guard.otherwise.iter().chain(&guard.absent) {
            let sql = format!("UPDATE {} SET {1} = {1} WHERE {active}", quote_ident(name), quote_ident(column));
            assert!(conn.execute(&sql, []).expect("unchanged rows satisfy every CHECK") >= 1, "{sql}");
        }
    }
}

// Behaviour (#3320 ruling 3): every `records` and `history` table holds its rows' version stamp
// as a `NOT NULL` integer, so a raw write cannot leave a row unstamped.
#[hegel::test(test_cases = 5)]
fn record_stamps_are_never_null(tc: TestCase) {
    let mut store = store();
    let mut write = store.write().expect("write");
    insert_all(&mut write, &tc);
    write.commit().expect("commit");
    let conn = kind_tables(&store);
    let mut checked = 0;
    for set in registry().iter() {
        for table in set.tables.iter().filter(|table| matches!(table.role, TableRole::Records | TableRole::History)) {
            let sql = format!("UPDATE {} SET {} = NULL", quote_ident(&table.name), quote_ident(RECORD_VERSION));
            match conn.execute(&sql, []) {
                Err(rusqlite::Error::SqliteFailure(error, Some(message))) => {
                    assert_eq!(error.code, ErrorCode::ConstraintViolation, "{sql}: {message}");
                    assert!(message.starts_with("NOT NULL constraint failed"), "{sql}: {message}");
                }
                other => panic!("{sql} was not refused: {other:?}"),
            }
            checked += 1;
        }
    }
    // Every engine kind's history is its log entries; the records are the dossier's deliverables
    // and evidence, the convoy's subject links, branches, seats, promises and submissions, and a
    // promise's tries and answers.
    assert_eq!(checked, 9);
}
