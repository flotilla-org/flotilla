//! The verb catalog: each registered verb's declaration and presentation, checked once, at load.
//! A verb whose declaration or entry fails the check is listed with the reason in `broken`, never
//! dropped, and does not run.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use rigging_verbs::When;
use serde_json::{Map, Value, json};

use crate::{
    Handler, Kind, ParamDeclaration, ParamType, Picks, Presentation, Refusal, Registered, Row, Service, VerbDeclaration, VerbEffect,
    VerbRegistry, Verbs,
};

/// The columns of the table holding a kind's rows.
#[derive(Debug, Clone, Default)]
pub struct Columns {
    /// The table's name.
    pub table: String,
    /// Its columns, key included: what `when` and `confirm` may name.
    pub columns: BTreeSet<String>,
    /// Columns of other tables listing subjects of the kind. Clients offer the kind's verbs on
    /// their rows too, so `confirm` may name them.
    pub listed: BTreeSet<String>,
}

/// What the load check asks of the tables a service serves.
pub trait SubjectTables {
    /// The columns of the table holding `kind`'s rows; none when no table serves the kind.
    fn columns(&self, kind: Kind<'static>) -> Option<Columns>;

    /// Checks a picker's `pick_where` clause over `kind`'s table; `Err` is why it does not read.
    fn check_pick(&self, kind: Kind<'static>, clause: &str) -> Result<(), String>;
}

/// One listed verb.
pub struct Entry<S: Service> {
    pub declaration: VerbDeclaration<S::Terms>,
    pub presentation: Presentation,
    /// The conditions of its `when` that parse.
    pub when: Vec<When>,
    /// The literal defaults, as their parameters' JSON values.
    pub defaults: Map<String, Value>,
    pub handler: Arc<dyn Handler<S>>,
    /// Why the verb failed its load check.
    pub broken: Option<String>,
}

impl<S: Service> Entry<S> {
    pub fn label(&self) -> String {
        self.presentation.label.clone().unwrap_or_else(|| generated_label(self.declaration.name))
    }

    pub fn picks(&self) -> Picks {
        self.presentation.picks
    }

    /// The columns `when` reads.
    pub fn reads(&self) -> BTreeSet<&str> {
        self.when.iter().filter_map(When::column).collect()
    }

    /// Its row of the `verbs` table, without what the service's own terms add.
    pub fn row(&self) -> Row {
        let VerbDeclaration { name, subject, effect, idempotent, result, .. } = &self.declaration;
        let presentation = &self.presentation;
        Row::from([
            ("name".into(), json!(name)),
            ("subject".into(), json!(subject.as_str())),
            ("label".into(), json!(self.label())),
            ("help".into(), json!(presentation.help)),
            ("key".into(), json!(presentation.key)),
            ("default".into(), json!(presentation.default)),
            ("effect".into(), json!(effect.as_str())),
            ("idempotent".into(), json!(idempotent)),
            ("picks".into(), json!(presentation.picks.as_str())),
            ("when".into(), json!(presentation.when)),
            ("confirm".into(), json!(presentation.confirm)),
            ("reads".into(), json!(self.reads())),
            ("result_subject".into(), json!(result.map(Kind::as_str))),
            ("person_when".into(), json!(presentation.person_when)),
            ("order".into(), json!(presentation.order)),
            ("unlisted".into(), json!(presentation.unlisted)),
            ("source".into(), json!("builtin")),
            ("broken".into(), json!(self.broken)),
        ])
    }

    /// Its parameters' rows of the `verbs_params` table.
    pub fn param_rows(&self) -> impl Iterator<Item = Row> {
        self.declaration.params.iter().map(|param| {
            let options = (param.ty == ParamType::Enum).then_some(&param.options);
            let pick = self.presentation.params.get(param.name);
            Row::from([
                ("verb".into(), json!(self.declaration.name)),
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
            ])
        })
    }
}

/// `<kind>.<verb_name>` → `Verb name`.
fn generated_label(name: &str) -> String {
    let verb = name.split_once('.').map_or(name, |(_, verb)| verb).replace('_', " ");
    let mut characters = verb.chars();
    characters.next().map(|first| first.to_uppercase().chain(characters).collect()).unwrap_or_default()
}

/// Every verb a service serves, by name.
pub struct Catalog<S: Service> {
    entries: BTreeMap<&'static str, Entry<S>>,
    /// The name each old name of a verb stands for.
    former: BTreeMap<&'static str, &'static str>,
}

impl<S: Service> Catalog<S> {
    /// Lists every registered verb, its meaning checked against `tables`, and the names of the
    /// presentation entries naming no registered verb.
    pub fn new(registry: VerbRegistry<S>, tables: &impl SubjectTables) -> (Self, Vec<String>) {
        let Verbs { verbs, unmatched } = registry.into_verbs();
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
                let parsed = texts.iter().filter_map(|text| S::condition(text).map_err(|error| problems.push(error)).ok());
                parsed.collect::<Vec<_>>()
            };
            let when = conditions(&presentation.when);
            conditions(&presentation.person_when);
            match tables.columns(declaration.subject) {
                Some(Columns { table, columns, listed }) => {
                    for column in when.iter().filter_map(When::column).filter(|column| !columns.contains(*column)) {
                        problems.push(format!("`{column}` is not a column of `{table}`"));
                    }
                    let unknown = |column: &&str| !columns.contains(*column) && !listed.contains(*column);
                    for column in presentation.confirm_columns().into_iter().filter(unknown) {
                        problems.push(format!("confirm names `{column}`, which is not a column of `{table}`"));
                    }
                }
                None => problems.push(format!("no table serves `{}` subjects", declaration.subject)),
            }
            // The subject's kind was checked by its table.
            let named = declaration.params.iter().filter_map(|param| match param.ty {
                ParamType::Subject(kind) => Some(kind),
                _ => None,
            });
            problems.extend(named.chain(declaration.result).filter_map(|kind| S::reads_kind(kind).err()));
            for (name, pick) in &presentation.params {
                let Some(param) = declaration.params.iter().find(|param| param.name == name) else {
                    problems.push(format!("presentation names parameter `{name}`, which the verb does not declare"));
                    continue;
                };
                let ParamType::Subject(kind) = param.ty else {
                    problems.push(format!("parameter `{name}` is not a subject, so it has no picker"));
                    continue;
                };
                let Some(clause) = &pick.pick_where else { continue };
                if tables.columns(kind).is_none() {
                    problems.push(format!("parameter `{name}`: no table serves `{kind}` subjects"));
                } else if let Err(error) = tables.check_pick(kind, clause) {
                    problems.push(format!("parameter `{name}`: pick_where `{clause}`: {error}"));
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
                match literal::<S>(param, default) {
                    Ok(value) => {
                        defaults.insert(param.name.into(), value);
                    }
                    Err(error) => problems.push(format!("parameter `{}`: {error}", param.name)),
                }
            }
            let broken = (!problems.is_empty()).then(|| problems.join("; "));
            entries.insert(declaration.name, Entry { declaration, presentation, when, defaults, handler, broken });
        }
        let former = |entry: &Entry<S>| {
            let now = entry.declaration.name;
            entry.declaration.was.iter().map(move |was| (was.name, now))
        };
        let former = entries.values().flat_map(former).collect();
        (Self { entries, former }, unmatched.into_iter().map(|entry| entry.verb).collect())
    }

    /// The verb `name`, or that was once called so.
    pub fn get(&self, name: &str) -> Option<&Entry<S>> {
        self.entries.get(name).or_else(|| self.entries.get(self.former.get(name)?))
    }

    /// The verb `name`, for a call of it: refused when there is none, or it is broken.
    pub fn callable(&self, name: &str) -> Result<&Entry<S>, Refusal> {
        let entry = self.get(name).ok_or_else(|| Refusal::UnknownVerb(name.to_owned()))?;
        match &entry.broken {
            Some(broken) => Err(Refusal::Conflict(format!("verb `{name}` is broken: {broken}"))),
            None => Ok(entry),
        }
    }

    pub fn entries(&self) -> impl Iterator<Item = &Entry<S>> {
        self.entries.values()
    }
}

/// A literal default as its parameter's JSON value, once it fits the parameter's type.
fn literal<S: Service>(param: &ParamDeclaration, default: &str) -> Result<Value, String> {
    let parsed = match param.ty {
        ParamType::Integer => default.parse::<i64>().ok().map(Value::from),
        ParamType::Number => default.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number),
        ParamType::Bool => default.parse::<bool>().ok().map(Value::from),
        ParamType::Enum if !param.options.contains(&default) => {
            return Err(format!("default `{default}` is not one of {}", param.options.join(", ")));
        }
        ParamType::Subject(kind) if S::address(default).map_or(true, |address| S::kind(&address) != kind) => {
            return Err(format!("default `{default}` is not a {kind} address"));
        }
        _ => Some(Value::from(default)),
    };
    parsed.ok_or_else(|| format!("default `{default}` does not parse as {}", param.ty.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: a verb with no presentation entry is listed with a label generated from its name.
    #[test]
    fn labels_are_generated_from_the_verb_name() {
        assert_eq!(generated_label("project.start_convoy"), "Start convoy");
        assert_eq!(generated_label("convoy.explain"), "Explain");
    }
}
