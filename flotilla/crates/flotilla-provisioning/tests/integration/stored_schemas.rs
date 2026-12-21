//! Every stored kind set this crate declares, against its checked-in schema: the deterministic DDL
//! and the readable view, for the owner's schema look-over, and the plans of its statements.

use flotilla_provisioning::stored;
use flotilla_resources::access_delivery;
use flotilla_schema::{render_view, KindRegistry};
use flotilla_schema_sqlite::{schema_ddl, DdlMode, Store};

use crate::schema_support::{check, plan, unkeyed};

/// One kind set's stored shape.
struct Schema {
    /// Its snapshots, `<file>.sql` and `<file>_schema_view.md`, under `tests/snapshots`.
    file: &'static str,
    /// The heading of its readable view.
    title: &'static str,
    registry: fn() -> KindRegistry,
    /// The indexes removing an identity searches, one per root reference to it.
    identity_indexes: &'static [&'static str],
}

const SCHEMAS: &[Schema] = &[
    // The provisioning lifecycle kinds (#3629 Track A layer 1): an Environment's ImageBuild, a
    // Clone's or Checkout's Environment, a Checkout's Clone and owner (#3392 A1).
    Schema {
        file: "provisioning",
        title: "Provisioning",
        registry: || stored::registry().expect("registry"),
        identity_indexes: &["environment_by_image_build", "clone_by_environment", "checkout_by_environment", "checkout_by_clone"],
    },
    // Vessel, TerminalSession and Process (#3629 Track B layer 5): a vessel's convoy leads its
    // `by_launch` index; a session's holder is no reference.
    Schema {
        file: "crew",
        title: "Crew",
        registry: || stored::crew_registry().expect("registry"),
        identity_indexes: &["vessel_by_launch", "terminal_session_by_environment"],
    },
    // AccountBinding and AccountProvision (#3907): a binding's provision records.
    Schema {
        file: "account_access",
        title: "Account access",
        registry: || stored::account::registry().expect("registry"),
        identity_indexes: &["account_provision_by_binding"],
    },
    // The access layer's per-access status (#3964).
    Schema {
        file: "access_delivery",
        title: "Access delivery",
        registry: || access_delivery::registry().expect("registry"),
        identity_indexes: &[],
    },
    // The declared definition kinds (#3824 layer 2b).
    Schema {
        file: "definitions",
        title: "Definition",
        registry: || stored::definition::registry().expect("registry"),
        identity_indexes: &[],
    },
    // ManifestRoot (#3824 layer 2c).
    Schema {
        file: "manifest_root",
        title: "ManifestRoot",
        registry: || stored::manifest_root::registry().expect("registry"),
        identity_indexes: &[],
    },
    // Project and ProjectOps (#3824 layer 3b).
    Schema { file: "project", title: "Project", registry: || stored::project::registry().expect("registry"), identity_indexes: &[] },
    Schema {
        file: "repository",
        title: "Repository",
        registry: || stored::repository::registry().expect("registry"),
        identity_indexes: &[],
    },
    Schema { file: "artifact", title: "Artifact", registry: || stored::artifact::registry().expect("registry"), identity_indexes: &[] },
    Schema {
        file: "forge_observation",
        title: "Forge observation",
        registry: || stored::forge_observation::registry().expect("registry"),
        identity_indexes: &[],
    },
    Schema { file: "host", title: "Host", registry: || stored::host::registry().expect("registry"), identity_indexes: &[] },
    Schema {
        file: "placement",
        title: "Placement",
        registry: || stored::placement::registry().expect("registry"),
        identity_indexes: &[],
    },
    Schema {
        file: "standing_role",
        title: "StandingRole",
        registry: || stored::standing_role::registry().expect("registry"),
        identity_indexes: &[],
    },
];

// Behaviour (CLAUDE.md schema review): each kind set renders deterministic DDL and a readable view
// of its tables (widths, enum expansion, child tables, indexes), checked in so the owner's
// look-over and every later change show as a diff.
#[test]
fn each_kind_sets_ddl_and_view_match_the_snapshots() {
    for schema in SCHEMAS {
        let registry = (schema.registry)();
        check(&format!("{}.sql", schema.file), &schema_ddl(&registry, DdlMode::Create));
        let view = format!(
            "# {} store schema view\n\nKind tables only; the shared tables are in `{}.sql`.\n\n{}",
            schema.title,
            schema.file,
            render_view(registry.iter())
        );
        check(&format!("{}_schema_view.md", schema.file), &view);
    }
}

// Behaviour (#3320 production shape, #3392 A1): every statement the store prepares for each kind
// set searches a key or a declared index, never a scan nor a sort through a temporary b-tree; and
// removing an identity checks every reference to it through its index. Only plans are read: no
// row is written or queried.
#[test]
fn each_kind_sets_statements_search_by_key() {
    let mut failures = Vec::new();
    for schema in SCHEMAS {
        let store = Store::open(rusqlite::Connection::open_in_memory().expect("memory"), "home", (schema.registry)()).expect("open");
        let statements = store.statements();
        let conn = store.into_connection();
        for (label, sql) in &statements {
            let rows = plan(&conn, sql);
            if unkeyed(label, &rows) {
                failures.push(format!("{}: {label}: {rows:?}", schema.file));
            }
        }
        let sql = &statements.iter().find(|(label, _)| label == "identity_delete").expect("shared statement").1;
        let rows = plan(&conn, sql);
        for index in schema.identity_indexes {
            if !rows.iter().any(|row| row.contains(index)) {
                failures.push(format!("{}: identity_delete does not search {index}: {rows:?}", schema.file));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
