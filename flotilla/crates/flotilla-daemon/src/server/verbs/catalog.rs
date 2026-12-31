//! The verb catalog: each registered verb's declaration and presentation, checked once, at load.
//! The declaring crates register them and the entries their build scripts baked from
//! `verbs/<kind>.yaml`. A verb whose declaration or entry fails the check is listed with the
//! reason in `broken`, never dropped, and the route refuses to run it. An entry naming no
//! registered verb is logged and set aside.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_protocol::table::Row;
use flotilla_schema::{ColumnType, Described, Layout, Table, TableRole, TableSet};
use flotilla_verbs::{
    Handler, Kind, ParamDeclaration, ParamType, Picks, Presentation, Registered, VerbDeclaration, VerbEffect, VerbRegistry, Verbs,
};
use serde_json::{json, Map, Value};

use super::when::Condition;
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

/// One listed verb.
pub(crate) struct Entry {
    pub declaration: VerbDeclaration,
    pub presentation: Presentation,
    pub when: Vec<Condition>,
    /// The literal defaults, as their parameters' JSON values.
    pub defaults: Map<String, Value>,
    pub handler: Arc<dyn Handler>,
    /// Why the verb failed its load check.
    pub broken: Option<String>,
}

impl Entry {
    pub(crate) fn label(&self) -> String {
        self.presentation.label.clone().unwrap_or_else(|| generated_label(self.declaration.name))
    }

    pub(crate) fn picks(&self) -> Picks {
        self.presentation.picks
    }

    /// The columns `when` reads.
    pub(crate) fn reads(&self) -> Vec<String> {
        let reads: BTreeSet<String> = self.when.iter().map(|condition| condition.column.clone()).collect();
        reads.into_iter().collect()
    }
}

/// `<kind>.<verb_name>` → `Verb name`.
fn generated_label(name: &str) -> String {
    let verb = name.split_once('.').map_or(name, |(_, verb)| verb).replace('_', " ");
    let mut characters = verb.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}

/// Every native verb, by name.
pub(crate) struct Catalog {
    entries: BTreeMap<&'static str, Entry>,
}

impl Catalog {
    /// Lists every registered verb and checks its meaning against `subjects`' tables.
    pub(crate) fn new(registry: VerbRegistry, subjects: &dyn Subjects) -> Self {
        Self::checked(registry, subjects).0
    }

    /// [`Catalog::new`], and the presentation entries naming no registered verb, which are
    /// logged and otherwise set aside.
    pub(crate) fn checked(registry: VerbRegistry, subjects: &dyn Subjects) -> (Self, Vec<String>) {
        let Verbs { verbs, unmatched, listings } = registry.into_verbs();
        let mut entries = BTreeMap::new();
        // Each kind's default is the first of its defaults by name; any other is broken.
        let mut first_defaults: BTreeMap<Kind<'static>, &'static str> = BTreeMap::new();
        for registered in verbs.iter().filter(|registered| registered.presentation.default) {
            let declaration = registered.handler.declaration();
            let first = first_defaults.entry(declaration.subject).or_insert(declaration.name);
            *first = (*first).min(declaration.name);
        }
        for Registered { handler, presentation } in verbs {
            let declaration = handler.declaration();
            let mut problems = Vec::new();
            let mut conditions = |texts: &[String]| {
                let parsed = texts.iter().filter_map(|text| Condition::parse(text).map_err(|error| problems.push(error)).ok());
                parsed.collect::<Vec<_>>()
            };
            let when = conditions(&presentation.when);
            conditions(&presentation.person_when);
            match subjects.table(declaration.subject) {
                Some(table) => {
                    let columns: BTreeSet<&str> = table.key.iter().chain(&table.columns).map(|column| column.name.as_str()).collect();
                    for condition in when.iter().filter(|condition| !columns.contains(condition.column.as_str())) {
                        problems.push(format!("`{}` is not a column of `{}`", condition.column, table.name));
                    }
                    let of_kind =
                        |listing: &&Table| listing.subject.as_ref().is_some_and(|subject| subject.kind == Some(declaration.subject));
                    let listed =
                        |name: &str| listings.iter().filter(of_kind).flat_map(|listing| &listing.columns).any(|column| column.name == name);
                    let unknown = |column: &&str| !columns.contains(column) && !listed(column);
                    for column in presentation.confirm_columns().into_iter().filter(unknown) {
                        problems.push(format!("confirm names `{column}`, which is not a column of `{}`", table.name));
                    }
                }
                None => problems.push(format!("no table serves `{}` subjects", declaration.subject)),
            }
            // A declaration takes any publisher's kind, but this daemon reads addresses of flotilla's
            // alone. The subject's was checked by its table.
            let named = declaration.params.iter().filter_map(|param| match param.ty {
                ParamType::Subject(kind) => Some(kind),
                _ => None,
            });
            for kind in named.chain(declaration.result).filter(|kind| flotilla_address::Kind::try_from(*kind).is_err()) {
                problems.push(format!("`{kind}` is no kind of flotilla's"));
            }
            for (name, pick) in &presentation.params {
                let Some(param) = declaration.params.iter().find(|param| param.name == name) else {
                    problems.push(format!("presentation names parameter `{name}`, which the verb does not declare"));
                    continue;
                };
                let ParamType::Subject(kind) = param.ty else {
                    problems.push(format!("parameter `{name}` is not a subject, so it has no picker"));
                    continue;
                };
                let Some(text) = &pick.pick_where else { continue };
                match subjects.table(kind) {
                    Some(table) => {
                        if let Err(error) = filter::check_pick(text, &table) {
                            problems.push(format!("parameter `{name}`: pick_where `{text}`: {error}"));
                        }
                    }
                    None => problems.push(format!("parameter `{name}`: no table serves `{kind}` subjects")),
                }
            }
            if declaration.effect == VerbEffect::Destructive && presentation.confirm.is_none() {
                problems.push("a destructive verb needs a confirm".into());
            }
            if presentation.picks == Picks::Set && !declaration.set {
                problems.push("the verb takes one subject at a time, so it cannot pick a set".into());
            }
            if let Some(first) =
                first_defaults.get(&declaration.subject).filter(|first| presentation.default && **first != declaration.name)
            {
                problems.push(format!("`{first}` is already the `{}` default", declaration.subject));
            }
            let mut defaults = Map::new();
            for param in &declaration.params {
                let Some(default) = param.default else { continue };
                match literal(param, default) {
                    Ok(value) => {
                        defaults.insert(param.name.into(), value);
                    }
                    Err(error) => problems.push(format!("parameter `{}`: {error}", param.name)),
                }
            }
            let entry = Entry { declaration, presentation, when, defaults, handler, broken: None };
            let broken = (!problems.is_empty()).then(|| problems.join("; "));
            entries.insert(entry.declaration.name, Entry { broken, ..entry });
        }
        let unmatched = unmatched.into_iter().map(|entry| entry.verb).collect::<Vec<_>>();
        for verb in &unmatched {
            tracing::warn!(%verb, "a verb presentation entry names no registered verb");
        }
        (Self { entries }, unmatched)
    }

    pub(crate) fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.get(name)
    }

    #[cfg(test)]
    pub(crate) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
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
        let mut verbs = Vec::new();
        let mut params = Vec::new();
        for entry in self.entries.values() {
            let VerbDeclaration { name, subject, effect, idempotent, result, crew, crew_only, own_session, outside, .. } =
                &entry.declaration;
            let presentation = &entry.presentation;
            verbs.push(Row::from([
                ("name".into(), json!(name)),
                ("subject".into(), json!(subject.as_str())),
                ("label".into(), json!(entry.label())),
                ("help".into(), json!(presentation.help)),
                ("key".into(), json!(presentation.key)),
                ("default".into(), json!(presentation.default)),
                ("effect".into(), json!(effect.as_str())),
                ("idempotent".into(), json!(idempotent)),
                ("picks".into(), json!(presentation.picks.as_str())),
                ("when".into(), json!(presentation.when)),
                ("confirm".into(), json!(presentation.confirm)),
                ("reads".into(), json!(entry.reads())),
                ("result_subject".into(), json!(result.map(Kind::as_str))),
                ("crew".into(), json!(crew.iter().map(|grant| grant.as_str()).collect::<Vec<_>>())),
                ("crew_only".into(), json!(*crew_only || *own_session)),
                ("own_session".into(), json!(own_session)),
                ("outside".into(), json!(outside)),
                ("person_when".into(), json!(presentation.person_when)),
                ("order".into(), json!(presentation.order)),
                ("unlisted".into(), json!(presentation.unlisted)),
                ("source".into(), json!("builtin")),
                ("broken".into(), json!(entry.broken)),
            ]));
            for param in &entry.declaration.params {
                let options = (param.ty == ParamType::Enum).then_some(&param.options);
                let pick = presentation.params.get(param.name);
                params.push(Row::from([
                    ("verb".into(), json!(name)),
                    ("name".into(), json!(param.name)),
                    ("label".into(), json!(generated_label(param.name))),
                    ("help".into(), json!(param.help)),
                    ("type".into(), json!(param.ty.as_str())),
                    ("required".into(), json!(param.required)),
                    ("default".into(), json!(param.default)),
                    ("options".into(), json!(options)),
                    // A subject parameter picks from its kind's root table unless presentation
                    // names a view, narrowed by its filter.
                    ("pick_view".into(), json!(pick.and_then(|pick| pick.pick_view.as_ref()))),
                    ("pick_where".into(), json!(pick.and_then(|pick| pick.pick_where.as_ref()))),
                ]));
            }
        }
        (verbs, params)
    }
}

/// A literal default as its parameter's JSON value, once it fits the parameter's type.
fn literal(param: &ParamDeclaration, default: &str) -> Result<Value, String> {
    let parsed = match param.ty {
        ParamType::Integer => default.parse::<i64>().ok().map(Value::from),
        ParamType::Number => default.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number),
        ParamType::Bool => default.parse::<bool>().ok().map(Value::from),
        ParamType::Enum if !param.options.contains(&default) => {
            return Err(format!("default `{default}` is not one of {}", param.options.join(", ")))
        }
        ParamType::Subject(kind) if default.parse::<Address>().map_or(true, |address| address.kind().token() != kind) => {
            return Err(format!("default `{default}` is not a {kind} address"))
        }
        _ => Some(Value::from(default)),
    };
    parsed.ok_or_else(|| format!("default `{default}` does not parse as {}", param.ty.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#4182 ruling 10): a native verb with no presentation entry is listed with a
    // label generated from its name and no `when`.
    #[test]
    fn labels_are_generated_from_the_verb_name() {
        assert_eq!(generated_label("project.start_convoy"), "Start convoy");
        assert_eq!(generated_label("convoy.explain"), "Explain");
    }
}
