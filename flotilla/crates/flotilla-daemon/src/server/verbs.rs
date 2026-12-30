//! Serving native verbs (#4182, #4197, #4267): typed operations on a subject kind, declared by
//! the crates that perform their effects, listed in the `verbs` table and invoked through
//! `POST /verbs/{name}`. The daemon declares no verbs; the composition root collects them into a
//! `flotilla_verbs::VerbRegistry` (`runtime::verb_registry`).
//!
//! - [`catalog`]: the registered verbs, checked at load.
//! - [`invoke`]: one invocation: request checks, per-subject checks and runs, and the
//!   `verb.invocation` span that records the intent.
//! - [`when`]: applicability conditions over a subject's row.
//! - [`subjects`]: subjects' rows, from the table describing each kind's rows.
//! - [`commands`]: a verb's command, run here at its subject's home, and the way to other homes.
//! - [`crew`]: which subjects a crew caller reaches (#4967).
pub(crate) mod catalog;
pub(crate) mod commands;
pub(crate) mod crew;
pub(crate) mod invoke;
pub(crate) mod subjects;
pub(crate) mod when;

use std::sync::Arc;

use flotilla_verbs::VerbRegistry;
use rigging_alloc::held;

use crate::server::tables::DerivedSet;
use catalog::{Catalog, Subjects};
pub(crate) use invoke::{AllowAll, Arrival, Homes, Policy, Refusal, Verbs};

/// The verb route over `registry`'s verbs and `subjects`' rows, letting callers reach subjects as
/// `policy` allows and reaching other homes through `homes`.
pub(crate) fn serve(registry: VerbRegistry, subjects: Arc<dyn Subjects>, policy: Arc<dyn Policy>, homes: Arc<dyn Homes>) -> Verbs {
    Verbs { catalog: Catalog::new(registry, subjects.as_ref()), subjects, policy, homes }
}

impl Verbs {
    /// The catalog as `GET /verbs` lists it (#4967): each verb's `verbs` row without its
    /// presentation-only columns (`key`, `default`, `confirm`, `reads`, `source`), with its
    /// parameters. `idempotent`, `picks` and `when` say what an MCP tool needs (#4201): its
    /// hint, whether it takes one subject or several, and when it applies; `own_session` and
    /// `outside`, which callers it is offered to and without a subject (#5459).
    pub(crate) fn listing(&self) -> serde_json::Value {
        const LISTED: [&str; 13] = [
            "name",
            "subject",
            "label",
            "help",
            "effect",
            "idempotent",
            "picks",
            "when",
            "crew",
            "own_session",
            "outside",
            "result_subject",
            "broken",
        ];
        const PARAM: [&str; 6] = ["name", "help", "type", "required", "default", "options"];
        let (verbs, params) = self.catalog.rows();
        let pick = |row: &flotilla_protocol::table::Row, keys: &[&str]| -> serde_json::Map<String, serde_json::Value> {
            keys.iter()
                .filter_map(|key| row.get(*key).filter(|value| !value.is_null()).map(|value| ((*key).to_owned(), value.clone())))
                .collect()
        };
        let verbs = verbs
            .iter()
            .map(|verb| {
                let mut listed = pick(verb, &LISTED);
                let of_verb = params.iter().filter(|param| param.get("verb") == verb.get("name")).map(|param| pick(param, &PARAM));
                listed.insert("params".into(), serde_json::Value::Array(of_verb.map(serde_json::Value::Object).collect()));
                serde_json::Value::Object(listed)
            })
            .collect();
        serde_json::json!({ "verbs": serde_json::Value::Array(verbs) })
    }

    /// The `verbs` and `verbs_params` tables, derived from the catalog.
    pub(crate) fn tables(&self) -> DerivedSet {
        let ((set, rows), held) = held::made("verb catalogue", || {
            let (verbs, params) = self.catalog.rows();
            (Catalog::description(), vec![verbs, params])
        });
        DerivedSet { set, rows, _held: held }
    }
}

#[cfg(test)]
mod tests;
