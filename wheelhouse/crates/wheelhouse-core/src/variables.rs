//! A workspace's variables as it saves them
//! (docs/core/sidebar-design/following-panels.md). What one holds is the
//! device's and is never here.
use std::{borrow::Cow, collections::BTreeMap, ops::Range};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::{records, suggested_layout::CONVERSATION_FACET};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VariableType {
    /// One thing: its address, its title, what it is about and its text.
    Item,
    Items,
    /// A filter in the condition language tables use.
    Condition,
    TimeRange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variable {
    #[serde(rename = "type")]
    pub holds: VariableType,
    /// The Slots whose Views set it, and which of its outputs each View sets
    /// it from. One that has gone stays, so bringing the Slot back brings the
    /// relation back.
    pub set_by: BTreeMap<String, String>,
}

impl VariableType {
    pub fn parse(name: &str) -> Option<VariableType> {
        serde_json::from_value(name.into()).ok()
    }
}

/// Every `bind.<name>` in `clause`, a condition as tables take one, that is
/// not within a text or a quoted field.
fn bindings(clause: &str) -> Vec<(Range<usize>, &str)> {
    const PREFIX: &str = "bind.";
    let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-';
    let mut found = Vec::new();
    let mut quote = None;
    let mut before = ' ';
    let mut chars = clause.char_indices();
    while let Some((at, c)) = chars.next() {
        match quote {
            Some(_) if c == '\\' => drop(chars.next()),
            Some(open) if c == open => quote = None,
            Some(_) => {}
            None if matches!(c, '"' | '\'' | '`') => quote = Some(c),
            None if clause[at..].starts_with(PREFIX) && !named(before) && before != '.' && !before.is_ascii_uppercase() => {
                let name = &clause[at + PREFIX.len()..];
                let name = &name[..name.find(|c| !named(c)).unwrap_or(name.len())];
                found.push((at..at + PREFIX.len() + name.len(), name));
            }
            None => {}
        }
        before = c;
    }
    found
}

/// The variables `clause` names as `bind.<name>`.
pub fn bound(clause: &str) -> impl Iterator<Item = &str> {
    bindings(clause).into_iter().map(|(_, name)| name)
}

/// `clause` with the text `value` gives for each variable it names, or `None`
/// while one holds nothing.
pub fn bind<'a>(clause: &str, value: impl Fn(&str) -> Option<&'a str>) -> Option<String> {
    let mut out = String::new();
    let mut from = 0;
    for (at, name) in bindings(clause) {
        out.push_str(&clause[from..at.start]);
        out.push_str(&json!(value(name)?).to_string());
        from = at.end;
    }
    out.push_str(&clause[from..]);
    Some(out)
}

/// The name of the variable `variables` sets from output `from` of slot `of`.
pub(crate) fn set_from<'a>(variables: &'a BTreeMap<String, Variable>, of: &str, from: &str) -> Option<&'a str> {
    variables.iter().find(|(_, variable)| variable.set_by.get(of).is_some_and(|output| output == from)).map(|(name, _)| name.as_str())
}

/// The first of `selection`, `selection-2`, … that `taken` doesn't hold.
pub(crate) fn unused_name(taken: impl Fn(&str) -> bool) -> String {
    (0..).map(name_at).find(|name| !taken(name)).expect("endless names")
}

/// A workspace record in which a Slot followed another by its key
/// (`Selection {of}`, saved before variables), as one in which the followed
/// Slot sets a variable that the follower shows. Only tables could be
/// followed, and every follower showed a conversation first.
pub(crate) fn convert(text: &str) -> Result<Cow<'_, str>, String> {
    if !text.contains(r#""Selection""#) {
        return Ok(Cow::Borrowed(text));
    }
    let mut record: Value = records::decode(text, "workspace")?;
    let Some(slots) = record.pointer_mut("/slots").and_then(Value::as_object_mut) else {
        return Ok(Cow::Borrowed(text));
    };
    let mut followed = Vec::new();
    for slot in slots.get_mut("user").and_then(Value::as_array_mut).into_iter().flatten() {
        convert_spec(slot.get_mut("spec"), &mut followed);
    }
    for edit in slots.get_mut("edits").and_then(Value::as_object_mut).into_iter().flat_map(Map::values_mut) {
        convert_spec(edit.pointer_mut("/content/change/Override"), &mut followed);
    }
    if !followed.is_empty() {
        let variables: Map<String, Value> =
            followed.into_iter().enumerate().map(|(at, of)| (name_at(at), json!({"type": "item", "set_by": {of: "row"}}))).collect();
        slots.insert("variables".to_owned(), variables.into());
    }
    Ok(Cow::Owned(record.to_string()))
}

fn name_at(at: usize) -> String {
    if at == 0 {
        "selection".to_owned()
    } else {
        format!("selection-{}", at + 1)
    }
}

fn convert_spec(spec: Option<&mut Value>, followed: &mut Vec<String>) {
    let Some(content) = spec.and_then(|spec| spec.get_mut("content")) else { return };
    let Some(of) = content.pointer("/Selection/of").and_then(Value::as_str).map(str::to_owned) else { return };
    let at = followed.iter().position(|slot| *slot == of).unwrap_or_else(|| {
        followed.push(of);
        followed.len() - 1
    });
    *content = json!({"Variable": {"name": name_at(at), "prefer": CONVERSATION_FACET}});
}
