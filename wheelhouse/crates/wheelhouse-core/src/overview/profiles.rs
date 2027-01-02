//! What an overview document's levels and items take from their Profiles.
//! docs/design/overview-acceptance.md.
use super::document::{Arrangement, Document};
use crate::profiles::{Ladder, Resolution, Setting};
use binnacle_core::{Key, Value as Fact};
use binnacle_group::items::{GroupBy, Missing, Several};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    pub defs: Value,
    pub defaults: Value,
    pub order: BTreeMap<String, Vec<String>>,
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
        Ladder { tables: &[self.table(target, kind)], ..Ladder::default() }.names()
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
        let tables = &[self.table(target, kind)];
        let defaults = Some(&self.defaults[target]);
        Ladder { tables, defaults, area: Some(area), instance: Some(instance), ..Ladder::default() }.resolve()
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

impl Document {
    pub fn resolution(&self, i: usize, group: Option<u64>) -> Resolution {
        let name = self.levels.get(i).map_or(&self.members, |l| &l.profile);
        let catalog = &self.catalog;
        let area = Setting { profile: Some(name.clone()), edits: self.edits.get(&i).cloned().unwrap_or_default() };
        let instance = Setting { profile: group.and_then(|g| self.instances.get(&g)).cloned(), edits: Default::default() };
        catalog.resolve(if i == 0 { "groups" } else { "members" }, "", &area, &instance)
    }
    pub fn arrangement(&self, i: usize, group: Option<u64>) -> Option<Arrangement> {
        serde_json::from_value(self.resolution(i, group).values.remove("layout")?).ok()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::overview::document::Book;
    use serde_json::json;
    const SAVED: &str = include_str!("../../examples/fourth.json");

    #[test]
    fn instance_edits_keep_unrelated_area_fields_and_do_not_leak_to_siblings() {
        let saved = Book::read(SAVED).unwrap();
        let book = saved.draft();
        let area = Setting { profile: Some("Grid".into()), edits: BTreeMap::from([("bindings.x".into(), json!("time"))]) };
        let local = Setting { profile: Some("Globe".into()), edits: BTreeMap::from([("layout".into(), json!("scatter"))]) };
        let branch = book.catalog.resolve("members", "", &area, &local);
        assert_eq!(branch.text("layout"), Some("scatter"));
        assert_eq!(branch.from["layout"], "instance edit");
        assert_eq!(branch.text("bindings.x"), Some("time"));
        assert_eq!(book.catalog.resolve("members", "", &area, &Setting::default()).text("layout"), Some("grid"));
    }
}
