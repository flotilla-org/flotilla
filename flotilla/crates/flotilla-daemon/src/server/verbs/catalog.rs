//! The verb catalog: the verbs the declaring crates registered, checked at load against the tables
//! this daemon serves (`rigging-verbs-serve`), and the `verbs` table that lists them.
use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_protocol::table::Row;
use flotilla_schema::{ColumnType, Described, Layout, Table, TableRole, TableSet};
use flotilla_verbs::{
    serve::{self, Columns, SubjectTables},
    Flotilla, Kind, Picks, Terms, VerbEffect, VerbRegistry,
};
use serde_json::json;

use crate::server::tables::filter;
use crate::server::tables::Held;

/// Where subjects' rows come from: the table holding a kind's rows, for the load check, and a
/// subject's current row, for the route's re-check.
#[async_trait]
pub(crate) trait Subjects: Send + Sync {
    /// The table holding `kind`'s rows; none when no table serves the kind.
    fn table(&self, kind: Kind<'static>) -> Option<Table>;

    /// Where the subject at `address` in `namespace` is held: its current row when it is this
    /// host's own, or the home holding it.
    async fn held(&self, namespace: &str, address: &Address) -> Result<Held, String>;
}

/// The tables the load check reads: each kind's own, and the others that list its subjects.
struct Checked<'a> {
    subjects: &'a dyn Subjects,
    listings: Vec<Table>,
}

impl SubjectTables for Checked<'_> {
    fn columns(&self, kind: Kind<'static>) -> Option<Columns> {
        let table = self.subjects.table(kind)?;
        let of_kind = |listing: &&Table| listing.subject.as_ref().is_some_and(|subject| subject.kind == Some(kind));
        let listed = self.listings.iter().filter(of_kind).flat_map(|listing| &listing.columns);
        Some(Columns {
            columns: table.key.iter().chain(&table.columns).map(|column| column.name.clone()).collect(),
            listed: listed.map(|column| column.name.clone()).collect(),
            table: table.name,
        })
    }

    fn check_pick(&self, kind: Kind<'static>, clause: &str) -> Result<(), String> {
        let table = self.subjects.table(kind).ok_or_else(|| format!("no table serves `{kind}` subjects"))?;
        filter::check_pick(clause, &table).map_err(|error| error.to_string())
    }
}

/// One listed verb.
pub(crate) type Entry = serve::Entry<Flotilla>;

/// Every native verb, by name.
pub(crate) struct Catalog(serve::Catalog<Flotilla>);

impl Catalog {
    /// Lists every registered verb and checks its meaning against `subjects`' tables.
    pub(crate) fn new(registry: VerbRegistry, subjects: &dyn Subjects) -> Self {
        Self::checked(registry, subjects).0
    }

    /// [`Catalog::new`], and the presentation entries naming no registered verb, which are
    /// logged and otherwise set aside.
    pub(crate) fn checked(registry: VerbRegistry, subjects: &dyn Subjects) -> (Self, Vec<String>) {
        let (verbs, listings) = registry.into_verbs();
        let (catalog, unmatched) = serve::Catalog::new(verbs, &Checked { subjects, listings });
        for verb in &unmatched {
            tracing::warn!(%verb, "a verb presentation entry names no registered verb");
        }
        (Self(catalog), unmatched)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Entry> {
        self.0.get(name)
    }

    pub(crate) fn callable(&self, name: &str) -> Result<&Entry, serve::Refusal> {
        self.0.callable(name)
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.0.entries()
    }

    /// The `verbs` table and its `verbs_params` child.
    pub(crate) fn description() -> TableSet {
        let array = || json!({"type": "array", "items": {"type": "string"}});
        let mut layout = Layout::description("verbs");
        layout.key(|layout| layout.column("name", ColumnType::Text, true));
        layout.column("subject", ColumnType::Text, true);
        layout.property("description", json!("ADR 0066 address kind the verb acts on"));
        layout.column("label", ColumnType::Text, true);
        layout.column("help", ColumnType::Text, false);
        layout.column("key", ColumnType::Text, false);
        layout.column("default", ColumnType::Bool, true);
        layout.categories("effect", VerbEffect::ALL.iter().map(|effect| (effect.as_str().into(), effect.as_str().into())).collect(), true);
        layout.column("idempotent", ColumnType::Bool, true);
        layout.categories("picks", Picks::ALL.iter().map(|picks| (picks.as_str().into(), picks.as_str().into())).collect(), true);
        layout.column("when", ColumnType::Cbor, true);
        layout.property("type", array());
        layout.column("confirm", ColumnType::Text, false);
        layout.column("reads", ColumnType::Cbor, true);
        layout.property("type", array());
        layout.column("result_subject", ColumnType::Text, false);
        layout.column("crew", ColumnType::Cbor, true);
        layout.property("type", array());
        layout.property(
            "description",
            json!("how a crew caller may reach the verb's subjects: own, started, project, supervised, inbox, any (#4967); none: the user's alone"),
        );
        layout.column("crew_only", ColumnType::Bool, true);
        layout.property("description", json!("whether no person can run the verb: it acts as the crew, or the session, that calls it"));
        layout.column("own_session", ColumnType::Bool, true);
        layout.property("description", json!("whether the verb acts on the session that calls it, so a call names no subject (#5459)"));
        layout.column("outside", ColumnType::Text, false);
        layout.property("description", json!("the verb a session flotilla did not start runs instead; this one is refused it (#5459)"));
        layout.column("person_when", ColumnType::Cbor, true);
        layout.property("type", array());
        layout.property(
            "description",
            json!("conditions as `when`'s that must also hold for a person to run the verb, of a row that has the column"),
        );
        layout.column("order", ColumnType::Integer, true);
        layout.property("description", json!("where the verb comes among its subject's, lowest first; those of one place go by name"));
        layout.column("unlisted", ColumnType::Bool, true);
        layout.property("description", json!("whether a surface offers the verb to no person, who can still call it by name"));
        layout.column("source", ColumnType::Text, true);
        layout.column("broken", ColumnType::Text, false);
        layout.table("params", TableRole::Child, |layout| {
            layout.key(|layout| layout.column("name", ColumnType::Text, true));
            layout.column("label", ColumnType::Text, true);
            layout.column("help", ColumnType::Text, false);
            layout.column("type", ColumnType::Text, true);
            layout.property("description", json!("string, text, integer, number, bool, enum, json, or a subject's address kind"));
            layout.column("required", ColumnType::Bool, true);
            layout.column("default", ColumnType::Text, false);
            layout.column("options", ColumnType::Cbor, false);
            layout.property("type", array());
            layout.column("pick_view", ColumnType::Text, false);
            layout.column("pick_where", ColumnType::Text, false);
        });
        let mut set = layout.finish();
        // The child's inherited key reads as the verb it belongs to: `(verb, name)`.
        for column in &mut set.tables[1].key {
            if column.name == "verbs_name" {
                column.name = "verb".into();
            }
        }
        set.kind = "Verb".into();
        set.tables[0].described.push(Described::Titled {
            title: "Actions",
            holds: "What can be done to each kind of thing, such as ending a convoy or sending a message.",
        });
        set
    }

    /// The `verbs` rows and the `verbs_params` rows.
    pub(crate) fn rows(&self) -> (Vec<Row>, Vec<Row>) {
        let verbs = self.0.entries().map(|entry| {
            let Terms { crew, crew_only, own_session, outside, .. } = &entry.declaration.terms;
            let mut row = entry.row();
            row.extend([
                ("crew".into(), json!(crew.iter().map(|grant| grant.as_str()).collect::<Vec<_>>())),
                ("crew_only".into(), json!(*crew_only || *own_session)),
                ("own_session".into(), json!(own_session)),
                ("outside".into(), json!(outside)),
            ]);
            row
        });
        (verbs.collect(), self.0.entries().flat_map(Entry::param_rows).collect())
    }
}
