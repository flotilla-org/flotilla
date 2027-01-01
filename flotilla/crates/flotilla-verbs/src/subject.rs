//! A subject kind's table and each row's canonical address (#4355), declared by the crate that
//! owns the kind and registered beside the verbs, so the daemon serves subjects without naming
//! any kind.
use flotilla_address::Address;
use flotilla_schema::Described;
use rigging_verbs_serve::Kind;

/// What a row is read from: the text it holds under a name, if any.
pub type Fields<'a> = dyn Fn(&str) -> Option<String> + 'a;

/// The table holding `kind`'s rows, and how a row finds its subject's canonical address: the one
/// that kind's lookup selects, so a row's address resolves to that row.
#[derive(Debug, Clone, Copy)]
pub struct SubjectTable {
    pub kind: Kind<'static>,
    /// The table's name: a resource kind's plural, or an engine kind's table.
    pub table: &'static str,
    /// The canonical address of the subject a row is about, from the text of what the row is read
    /// from: the resource document's, by dotted path, for a resource table, and the row's own fields'
    /// for an engine table.
    pub address: fn(&Fields<'_>) -> Option<Address>,
    /// What a resource table's rows say beyond the columns every resource table has: each
    /// column a mark names is read from the resource document at its dotted path. An engine
    /// table's machine declares its own marks, so its registration names none.
    pub described: &'static [Described],
    /// The address column holding the address of the subject's parent, the subject's address
    /// without its last segment, so a `where` can select one parent's subjects
    /// (`convoy == row.subject`); none when the table names no parent column. Resource tables
    /// serve it; no engine table declares one yet.
    pub parent: Option<&'static str>,
}
