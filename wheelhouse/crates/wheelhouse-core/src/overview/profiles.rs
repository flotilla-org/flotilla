//! Resolve field overrides for saved presentations. See docs/design/overview-acceptance.md.
use super::document::{Arrangement, Document};
use binnacle_core::{Condition, Key, SortColumn, SortDirection, Value as Fact};
use binnacle_group::items::{GroupBy, Missing, Several, Structure};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub defs: Value,
    pub defaults: Value,
    pub order: BTreeMap<String, Vec<String>>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub edits: BTreeMap<String, Value>,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolution {
    pub values: BTreeMap<String, Value>,
    pub from: BTreeMap<String, String>,
}
impl Resolution {
    pub fn text(&self, key: &str) -> Option<&str> {
        self.values.get(key)?.as_str()
    }
    fn apply(&mut self, fields: &Value, source: &str) {
        if let Some(fields) = fields.as_object() {
            for (k, v) in fields {
                self.values.insert(k.clone(), v.clone());
                self.from.insert(k.clone(), source.to_owned());
            }
        }
    }
}
impl Catalog {
    pub(super) fn group_by<F>(&self, level: &Level<F>, (name, field): (&str, Key)) -> GroupBy {
        GroupBy::OrderedField {
            field,
            order: self.order.get(name).into_iter().flatten().cloned().map(Fact::Text).collect(),
            several: match level.many {
                Multiplicity::Each => Several::Each,
                Multiplicity::First => Several::First,
                Multiplicity::Mixed => Several::Mixed,
            },
            missing: match level.none {
                Absence::Overflow => Missing::Overflow,
                Absence::Hide => Missing::Hide,
            },
        }
    }

    fn table(&self, target: &str, kind: &str) -> &Value {
        let table = &self.defs[target];
        if target != "item" {
            return table;
        }
        match kind {
            "vessel" | "agent" => &table["vessel"],
            "convoy" => &table["convoy"],
            _ => &table["generic"],
        }
    }
    pub fn names(&self, target: &str, kind: &str) -> Vec<String> {
        let table = self.table(target, kind);
        let mut names = vec![];
        for scope in ["built-in", "shared", "user"] {
            if let Some(map) = table[scope].as_object() {
                for name in map.keys() {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        names
    }
    /// Preserve other renderers' definitions on disk. Offer only layouts this
    /// editor can reopen, using the same scope precedence as the document.
    pub fn layout_names(&self, target: &str) -> Vec<String> {
        let mut names = self.names(target, "");
        names.retain(|name| {
            let area = Setting { profile: Some(name.clone()), ..Default::default() };
            let mut resolved = self.resolve(target, "", &area, &Setting::default());
            resolved.values.remove("layout").is_some_and(|value| serde_json::from_value::<Arrangement>(value).is_ok())
        });
        names
    }

    pub fn resolve(&self, target: &str, kind: &str, area: &Setting, instance: &Setting) -> Resolution {
        let table = self.table(target, kind);
        let mut out = Resolution::default();
        for rung in ["built-in", "source", "shared", "area", "instance"] {
            let defaults = &self.defaults[target][rung];
            let explicit = match rung {
                "area" => Some(area),
                "instance" => Some(instance),
                _ => None,
            };
            let name = explicit.and_then(|s| s.profile.as_deref()).or_else(|| defaults["profile"].as_str());
            if let Some(name) = name {
                for scope in ["user", "shared", "built-in"] {
                    if let Some(fields) = table[scope].get(name) {
                        out.apply(fields, &format!("{rung} / {name} ({scope})"));
                        break;
                    }
                }
            }
            if let Some(s) = explicit {
                for (key, value) in &s.edits {
                    out.values.insert(key.clone(), value.clone());
                    out.from.insert(key.clone(), format!("{rung} edit"));
                }
            } else {
                out.apply(&defaults["edits"], &format!("{rung} setting"))
            }
        }
        out
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Multiplicity {
    #[default]
    Each,
    First,
    Mixed,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Absence {
    #[default]
    Overflow,
    Hide,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Level<F = String> {
    pub by: F,
    pub profile: String,
    #[serde(default)]
    pub many: Multiplicity,
    #[serde(default)]
    pub none: Absence,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presentation {
    pub name: String,
    pub levels: Vec<Level>,
    pub members: String,
    #[serde(default)]
    pub kinds: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Book<P = Presentation> {
    pub selected: usize,
    pub presentations: Vec<P>,
    pub catalog: Catalog,
}

#[derive(Debug)]
pub struct Resolved {
    pub structure: Structure,
    pub levels: Vec<Resolution>,
    pub members: Resolution,
}

impl Book {
    /// Compile once on document or source schema changes. Hosts supply stable field IDs.
    pub fn resolve(&self, index: usize, fields: &BTreeMap<String, Key>, order: Key) -> Result<Resolved, String> {
        let doc = self.presentations.get(index).ok_or("Missing presentation")?;
        if doc.name.trim().is_empty() || doc.levels.is_empty() {
            return Err("Expected a name and grouping levels".into());
        }
        let field = |name: &str| fields.get(name).copied().ok_or_else(|| format!("Unknown grouping field {name}"));
        let style = |target: &str, name: &str| {
            if !self.catalog.names(target, "").iter().any(|n| n == name) {
                return Err(format!("Unknown {target} profile {name}"));
            }
            let area = Setting { profile: Some(name.to_owned()), ..Default::default() };
            let resolved = self.catalog.resolve(target, "", &area, &Setting::default());
            if resolved.text("layout").is_none() {
                return Err(format!("Missing layout for {name}"));
            }
            Ok(resolved)
        };
        let mut structure = Structure::default();
        if !doc.kinds.is_empty() {
            structure.slicers.push(Condition::one_of(field("kind")?, doc.kinds.iter().cloned().map(Fact::Text).collect()));
        }
        let mut levels = Vec::new();
        for (i, level) in doc.levels.iter().enumerate() {
            levels.push(style(if i == 0 { "groups" } else { "members" }, &level.profile)?);
            structure.levels.push(self.catalog.group_by(level, (&level.by, field(&level.by)?)));
        }
        structure.sort.push(SortColumn { key: order, direction: SortDirection::Ascending });
        Ok(Resolved { structure, levels, members: style("members", &doc.members)? })
    }
}

impl Document {
    pub fn resolution(&self, i: usize, group: Option<u64>) -> Resolution {
        let name = self.levels.get(i).map_or(&self.members, |l| &l.profile);
        let Some(catalog) = &self.catalog else { return Resolution::default() };
        let area = Setting { profile: Some(name.clone()), edits: self.edits.get(&i).cloned().unwrap_or_default() };
        let instance = Setting { profile: group.and_then(|g| self.instances.get(&g)).cloned(), edits: Default::default() };
        catalog.resolve(if i == 0 { "groups" } else { "members" }, "", &area, &instance)
    }
    pub fn arrangement(&self, i: usize, group: Option<u64>) -> Option<Arrangement> {
        if self.catalog.is_some() {
            return serde_json::from_value(self.resolution(i, group).values.remove("layout")?).ok();
        }
        let name = group.and_then(|g| self.instances.get(&g)).unwrap_or_else(|| self.levels.get(i).map_or(&self.members, |l| &l.profile));
        self.profiles.get(name).copied()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_str, json, to_string};

    const SAVED: &str = include_str!("../../examples/fourth.json");

    #[test]
    fn saved_presentations_resolve_independently_of_their_names() {
        let mut book: Book = from_str(SAVED).unwrap();
        let fields = book.catalog.order.keys().enumerate().map(|(i, name)| (name.clone(), Key(i as u64))).collect();
        for (i, layout) in ["rows", "grid", "rows", "scatter", "table", "grid"].into_iter().enumerate() {
            book.presentations[i].name = format!("Custom {i}");
            let resolved = book.resolve(i, &fields, Key(100)).unwrap();
            assert_eq!(resolved.levels[0].text("layout"), Some(layout));
        }
        let mut third = book.presentations[0].levels[1].clone();
        third.by = "status".into();
        third.profile = "Globe".into();
        book.presentations[0].levels.push(third);
        let saved = to_string(&book).unwrap();
        let mut draft: Book = from_str(&saved).unwrap();
        let resolved = draft.resolve(draft.selected, &fields, Key(100)).unwrap();
        assert_eq!(resolved.structure.levels.len(), 3);
        assert_eq!(resolved.levels[2].text("layout"), Some("globe"));
        assert_eq!(resolved.members.text("layout"), Some("strip"));
        draft.presentations[0].levels[2].by = "missing".into();
        assert!(draft.resolve(0, &fields, Key(100)).is_err());
        assert_eq!(book, from_str(&saved).unwrap());
    }

    #[test]
    fn instance_edits_keep_unrelated_area_fields_and_do_not_leak_to_siblings() {
        let book: Book = from_str(SAVED).unwrap();
        let area = Setting { profile: Some("Grid".into()), edits: BTreeMap::from([("bindings.x".into(), json!("time"))]) };
        let local = Setting { profile: Some("Globe".into()), edits: BTreeMap::from([("layout".into(), json!("scatter"))]) };
        let branch = book.catalog.resolve("members", "", &area, &local);
        assert_eq!(branch.text("layout"), Some("scatter"));
        assert_eq!(branch.from["layout"], "instance edit");
        assert_eq!(branch.text("bindings.x"), Some("time"));
        assert_eq!(book.catalog.resolve("members", "", &area, &Setting::default()).text("layout"), Some("grid"));
    }
}
