//! The declared definition kinds' stored shape (#3824 layer 2b): Forge, FleetDesignation,
//! CredentialSpec, CredentialGrant, CrewDefaults, ImageLayer and WorkflowTemplate. Deterministic
//! DDL and a readable view, checked in for the owner's schema look-over, and the plans of their
//! statements.

mod schema_support;

use flotilla_provisioning::stored;
use flotilla_schema::render_view;
use flotilla_schema_sqlite::{schema_ddl, DdlMode, Store};
use schema_support::{check, plan};

// Behaviour (CLAUDE.md schema review): the definition kinds render deterministic DDL, checked in
// so the owner's look-over and every later change show as a diff.
#[test]
fn definition_store_ddl_matches_the_snapshot() {
    check("definitions.sql", &schema_ddl(&stored::definition::registry().expect("registry"), DdlMode::Create));
}

// Behaviour (CLAUDE.md schema review): the readable view of the definition kind tables.
#[test]
fn definition_store_schema_view_matches_the_snapshot() {
    let view = format!(
        "# Definition store schema view\n\nKind tables only; the shared tables are in `definitions.sql`.\n\n{}",
        render_view(stored::definition::registry().expect("registry").iter())
    );
    check("definitions_schema_view.md", &view);
}

// Behaviour (#3320 production shape, #3392 A1): every statement over the definition tables
// searches a key or a declared index, never a scan.
#[test]
fn definition_statements_search_by_key() {
    let store =
        Store::open(rusqlite::Connection::open_in_memory().expect("memory"), "home", stored::definition::registry().expect("registry"))
            .expect("open");
    let statements = store.statements();
    let conn = store.into_connection();
    let failures: Vec<_> = statements
        .iter()
        .map(|(label, sql)| (label, plan(&conn, sql)))
        .filter(|(label, rows)| schema_support::unkeyed(label, rows))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

// Behaviour (#4981): a FleetDesignation's homes and people, each person with the Tender instances
// that act for them, read back through the generated tables' codec as they were written: the same
// homes, the same people with the same instances, in the tables' order. The generator spans no people and
// several, a person with no instance and with several, and one home or several.
#[hegel::test(test_cases = 20)]
fn a_designations_homes_and_people_read_back_as_applied(tc: hegel::TestCase) {
    use flotilla_provisioning::stored::definition::FleetDesignationDefinition;
    use flotilla_resources::{FleetDesignationSpec, FleetPerson};
    use flotilla_schema::{Decoder, Encoder};
    use hegel::generators as gs;
    let mut next = 0_u64;
    let mut fingerprint = || {
        next += 1 + tc.draw(gs::integers::<u64>().max_value(1 << 20));
        format!("{next:064x}")
    };
    let homes: Vec<String> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(3))).map(|_| fingerprint()).collect();
    let people: Vec<FleetPerson> = (0..tc.draw(gs::integers::<usize>().max_value(3)))
        .map(|person| FleetPerson {
            name: format!("person-{person}"),
            instances: (0..tc.draw(gs::integers::<usize>().max_value(2))).map(|_| fingerprint()).collect(),
        })
        .collect();
    let spec = FleetDesignationSpec { fleet: Some("lab".into()), project: "fleet".into(), image_cache: None, homes, people };
    let stored = FleetDesignationDefinition::new(&spec);
    let read = Decoder::decode::<FleetDesignationDefinition>(Encoder::encode(&stored).expect("encode")).expect("decode").spec();
    // The generated fingerprints and names ascend, as the tables hold them.
    assert_eq!(read, spec);
}
