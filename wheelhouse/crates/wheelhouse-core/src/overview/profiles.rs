//! Field-level profile resolution for the Presentations reference (#967).
use super::document::{Arrangement, Document};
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
