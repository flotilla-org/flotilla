//! Resolves which Profile applies and what it sets, for the overview's levels
//! and items and for cards. CONTEXT.md, "Profile"; docs/design/cards.md.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The Profile a definition falls back to, and is laid over.
const BASED_ON: &str = "based-on";

/// What is chosen on one rung: a Profile, and local edits over it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setting {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub edits: BTreeMap<String, Value>,
}

impl Setting {
    pub fn profile(name: impl Into<String>) -> Setting {
        Setting { profile: Some(name.into()), edits: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolution {
    /// The Profile of the highest rung whose choice is defined.
    pub profile: Option<String>,
    pub values: BTreeMap<String, Value>,
    pub from: BTreeMap<String, String>,
}

impl Resolution {
    pub fn text(&self, key: &str) -> Option<&str> {
        self.values.get(key)?.as_str()
    }

    fn apply(&mut self, fields: &Value, source: &str) {
        for (key, value) in fields.as_object().into_iter().flatten().filter(|(key, _)| *key != BASED_ON) {
            self.values.insert(key.clone(), value.clone());
            self.from.insert(key.clone(), source.to_owned());
        }
    }
}

/// The rungs a target's settings come from. A later one wins field by field
/// (wheelhouse#965, #270): built-in, source, shared, subject, kind, area,
/// instance.
#[derive(Clone, Copy, Default)]
pub struct Ladder<'a> {
    /// The tables Profiles are looked up in by scope and name, the most
    /// general first: each that has the name is applied, in this order.
    pub tables: &'a [&'a Value],
    /// What the built-in, source and shared rungs choose.
    pub defaults: Option<&'a Value>,
    /// What a program chooses for its own subject.
    pub subject: Option<&'a Setting>,
    /// What the person chooses for every thing of the kind.
    pub kind: Option<&'a Setting>,
    pub area: Option<&'a Setting>,
    pub instance: Option<&'a Setting>,
}

impl Ladder<'_> {
    /// Every Profile's name, the built-in ones first.
    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = vec![];
        for table in self.tables {
            for scope in ["built-in", "shared", "user"] {
                for name in table[scope].as_object().into_iter().flatten().map(|(name, _)| name) {
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
        names
    }

    pub fn resolve(&self) -> Resolution {
        let mut out = Resolution::default();
        for rung in ["built-in", "source", "shared"] {
            let defaults = self.defaults.map_or(&Value::Null, |defaults| &defaults[rung]);
            self.choose(&mut out, rung, defaults["profile"].as_str());
            out.apply(&defaults["edits"], &format!("{rung} setting"));
        }
        for (rung, setting) in [("subject", self.subject), ("kind", self.kind), ("area", self.area), ("instance", self.instance)] {
            let Some(setting) = setting else { continue };
            self.choose(&mut out, rung, setting.profile.as_deref());
            for (key, value) in &setting.edits {
                out.values.insert(key.clone(), value.clone());
                out.from.insert(key.clone(), format!("{rung} edit"));
            }
        }
        out
    }

    fn choose(&self, out: &mut Resolution, rung: &str, name: Option<&str>) {
        let Some(name) = name else { return };
        let mut names = vec![name];
        while let Some(base) = self.defined(names[names.len() - 1]).find_map(|(_, fields)| fields[BASED_ON].as_str()) {
            if names.contains(&base) {
                break;
            }
            names.push(base);
        }
        for &based in names.iter().rev() {
            for (scope, fields) in self.defined(based) {
                out.apply(fields, &format!("{rung} / {based} ({scope})"));
                out.profile = Some(name.to_owned());
            }
        }
    }

    /// `name`'s definition in each table, from the nearest scope that has it.
    fn defined<'s>(&'s self, name: &'s str) -> impl Iterator<Item = (&'static str, &'s Value)> {
        let defined =
            move |table: &'s &Value| ["user", "shared", "built-in"].into_iter().find_map(|scope| Some((scope, table[scope].get(name)?)));
        self.tables.iter().filter_map(defined)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn edit(key: &str, value: u64) -> Setting {
        Setting { profile: None, edits: BTreeMap::from([(key.to_owned(), json!(value))]) }
    }

    #[test]
    fn each_rung_wins_over_those_below_it_field_by_field() {
        let table = json!({"built-in": {"Standard": {"a": 0, "b": 0, "c": 0, "d": 0, "e": 0, "f": 0, "g": 0}}});
        let defaults = json!({
            "built-in": {"profile": "Standard"},
            "source": {"edits": {"b": 1, "c": 1, "d": 1, "e": 1, "f": 1, "g": 1}},
            "shared": {"edits": {"c": 2, "d": 2, "e": 2, "f": 2, "g": 2}},
        });
        let mut subject = edit("d", 3);
        subject.edits.extend(["e", "f", "g"].map(|key| (key.to_owned(), json!(3))));
        let mut kind = edit("e", 4);
        kind.edits.extend(["f", "g"].map(|key| (key.to_owned(), json!(4))));
        let mut area = edit("f", 5);
        area.edits.insert("g".into(), json!(5));
        let instance = edit("g", 6);
        let ladder = Ladder {
            tables: &[&table],
            defaults: Some(&defaults),
            subject: Some(&subject),
            kind: Some(&kind),
            area: Some(&area),
            instance: Some(&instance),
        };
        let resolved = ladder.resolve();
        assert_eq!(resolved.values.values().map(|v| v.as_u64().unwrap()).collect::<Vec<_>>(), [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(resolved.from["g"], "instance edit");
        assert_eq!(resolved.profile.as_deref(), Some("Standard"));
    }

    #[test]
    fn a_profile_is_laid_over_the_one_it_is_based_on_and_the_general_table() {
        let general = json!({"built-in": {"Compact": {"parts": "a", "rows": 1}}, "user": {"Review": {"based-on": "Compact", "rows": 9}}});
        let own = json!({"built-in": {"Compact": {"parts": "b"}}});
        let chosen = Setting::profile("Review");
        let resolved = Ladder { tables: &[&general, &own], area: Some(&chosen), ..Ladder::default() }.resolve();
        assert_eq!((resolved.text("parts"), &resolved.values["rows"]), (Some("b"), &json!(9)));
        assert_eq!(resolved.profile.as_deref(), Some("Review"));
        assert!(!resolved.values.contains_key(BASED_ON));
    }

    #[test]
    fn a_profile_nothing_defines_leaves_the_rung_below_and_a_circle_ends() {
        let table = json!({"built-in": {"Standard": {"rows": 1}, "A": {"based-on": "B", "rows": 2}, "B": {"based-on": "A"}}});
        let defaults = json!({"built-in": {"profile": "Standard"}});
        let resolve = |name: &str| {
            Ladder { tables: &[&table], defaults: Some(&defaults), area: Some(&Setting::profile(name)), ..Ladder::default() }.resolve()
        };
        assert_eq!(resolve("Gone").profile.as_deref(), Some("Standard"));
        assert_eq!(resolve("A").values["rows"], json!(2));
    }
}
