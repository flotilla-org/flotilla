//! What a card is made from: a subject's own facts and those of the rows
//! linked to it, as their tables describe them. docs/design/cards.md, "Facts".
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::tool_strip::sentence;
use crate::{EntityRef, LOCAL_PROVIDER};

/// How a description ranks a value, for a theme to colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Critical,
    /// Over, or not begun.
    Neutral,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", content = "value", rename_all = "lowercase")]
pub enum Value {
    Text(String),
    Bool(bool),
    Integer(i64),
    Number(f64),
    /// Milliseconds since the Unix epoch.
    Time(i64),
    /// One of a closed set, by what compares and what shows.
    Category {
        value: String,
        label: Option<String>,
    },
    Nested(Json),
}

/// One column's value in one row, with what the column's description says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    pub name: String,
    pub title: String,
    /// The column's type, by the description's name for it.
    #[serde(rename = "type")]
    pub declared: String,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub unit: Option<String>,
    /// The most it can be, where the description says.
    #[serde(default)]
    pub total: Option<f64>,
    #[serde(default)]
    pub level: Option<Level>,
    /// Its column ranks its values, so one without a level is an ordinary one.
    #[serde(default)]
    pub ranked: bool,
    pub value: Value,
}

impl Fact {
    pub fn text(name: &str, title: &str, roles: &[&str], value: &str) -> Fact {
        Fact {
            name: name.to_owned(),
            title: title.to_owned(),
            declared: "string".to_owned(),
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            unit: None,
            total: None,
            level: None,
            ranked: false,
            value: Value::Text(value.to_owned()),
        }
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|own| own == role)
    }

    /// Its value in words, without its unit. A time is its milliseconds: a
    /// client writes it by its own clock.
    pub fn shown(&self) -> String {
        match &self.value {
            Value::Text(text) => text.clone(),
            Value::Bool(yes) => if *yes { "Yes" } else { "No" }.to_owned(),
            Value::Integer(n) | Value::Time(n) => n.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Category { label: Some(label), .. } => label.clone(),
            Value::Category { value, .. } => sentence(value),
            Value::Nested(Json::Array(items)) if items.iter().all(Json::is_string) => {
                items.iter().filter_map(Json::as_str).collect::<Vec<_>>().join(", ")
            }
            Value::Nested(json) => json.to_string(),
        }
    }

    pub(super) fn number(&self) -> Option<f64> {
        match self.value {
            Value::Integer(n) => Some(n as f64),
            Value::Number(n) => Some(n),
            _ => None,
        }
    }

    pub(super) fn says_yes(&self) -> bool {
        match &self.value {
            Value::Bool(yes) => *yes,
            Value::Text(text) => !text.is_empty(),
            Value::Category { .. } => self.level != Some(Level::Neutral),
            Value::Integer(n) => *n != 0,
            _ => true,
        }
    }

    /// `test` is one of these, with `=<value>` after it or not: `*`, a
    /// column's name, `role:`, `type:`, `measure` (a number with a unit),
    /// `level` (a number out of a total) or `ranked`.
    pub(super) fn meets(&self, test: &str) -> bool {
        let (what, value) = test.split_once('=').map_or((test, None), |(what, value)| (what, Some(value)));
        let named = match what.split_once(':') {
            Some(("role", role)) => self.has_role(role),
            Some(("type", declared)) => self.declared == declared,
            _ => match what {
                "*" => true,
                "measure" => self.number().is_some() && self.unit.is_some() && self.total.is_none(),
                "level" => self.number().is_some() && self.total.is_some(),
                "ranked" => self.ranked && !self.has_role("state") && !self.has_role("badge"),
                name => self.name == name,
            },
        };
        named
            && value.is_none_or(|value| match &self.value {
                Value::Text(text) | Value::Category { value: text, .. } => text == value,
                _ => self.shown() == value,
            })
    }
}

/// How linked rows are tied to the card's subject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Relation {
    Parent,
    Child,
    /// The subject's row names it.
    Names,
    /// It names the subject's row.
    NamedBy,
    /// A row linked to the subject names it.
    Through,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// None where its table says of no column that it is its address.
    pub subject: Option<EntityRef>,
    /// Its own, then those of the rows that open it.
    pub facts: Vec<Fact>,
}

/// The rows of one kind linked one way, in their table's order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Linked {
    pub relation: Relation,
    pub kind: String,
    pub table: String,
    /// What the table is called.
    pub title: String,
    /// How many there are; `rows` may hold fewer.
    pub count: usize,
    pub rows: Vec<Row>,
}

/// Everything a provider gives a card, once its subject's card is shown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Rows {
    pub own: Vec<Fact>,
    pub linked: Vec<Linked>,
    /// Some linked rows haven't come yet.
    pub reading: bool,
}

impl Rows {
    pub(super) fn stamp_provider(&mut self, provider: &str) {
        for subject in self.linked.iter_mut().flat_map(|linked| &mut linked.rows).filter_map(|row| row.subject.as_mut()) {
            if subject.provider != LOCAL_PROVIDER {
                subject.provider = provider.to_owned();
            }
        }
    }
}
