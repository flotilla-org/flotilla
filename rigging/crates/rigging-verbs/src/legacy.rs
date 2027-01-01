//! A verb's `when`, in today's comparison form (`.status.phase != Landed`),
//! read into `rigging-condition` and evaluated there.
//!
//! Remove this reader when flotilla#4215 moves `when` to the condition
//! language a table read's `where` speaks: `when` is then parsed as that
//! language against the subject table's schema, and the coercions below go.
use std::borrow::Cow;

use rigging_condition::{Checked, Condition, Field, Literal, Lookup, Operand, Path, Relop, Row, Schema, Truth, Type, Value};
use serde::{Deserialize, Deserializer};

use crate::{Fields, Verb};

/// Whether a verb applies to a subject's row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applicability {
    Applies,
    /// `condition` is the first of `when` that does not hold, as written.
    NotApplicable {
        condition: String,
    },
}

/// Whether every condition of `verb`'s `when` holds of `row`.
pub fn applies(verb: &Verb, row: &Fields) -> Applicability {
    match verb.conditions.iter().find(|when| !when.holds(row)) {
        Some(when) => Applicability::NotApplicable { condition: when.text.clone() },
        None => Applicability::Applies,
    }
}

/// Whether `verb` is one a person runs on the subject of `row`, whatever its `when` says. A
/// condition on a column `row` lacks says nothing of it.
pub fn for_person(verb: &Verb, row: &Fields) -> bool {
    !verb.crew_only && verb.person_when.iter().all(|when| when.unread(row) || when.holds(row))
}

/// One condition of a verb's `when`.
#[derive(Debug, Clone)]
pub struct When {
    text: String,
    /// A condition that does not parse never holds.
    comparison: Result<Comparison, String>,
}

impl When {
    pub fn parse(text: &str) -> Self {
        Self { text: text.to_owned(), comparison: Comparison::parse(text) }
    }

    /// [`When::parse`], refusing text that does not.
    pub fn read(text: &str) -> Result<Self, String> {
        let when = Self::parse(text);
        match when.error() {
            Some(error) => Err(error.to_owned()),
            None => Ok(when),
        }
    }

    /// As written.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Why the condition did not parse.
    pub fn error(&self) -> Option<&str> {
        self.comparison.as_ref().err().map(String::as_str)
    }

    /// The column it reads; none when it did not parse.
    pub fn column(&self) -> Option<&str> {
        self.comparison.as_ref().ok().map(|comparison| comparison.column.as_str())
    }

    fn unread(&self, row: &Fields) -> bool {
        self.comparison.as_ref().is_ok_and(|comparison| !row.contains_key(&comparison.column))
    }

    pub fn holds(&self, row: &Fields) -> bool {
        self.holds_of(|column| row.get(column))
    }

    /// [`When::holds`], of a row held as anything: `cell` gives a column's cell.
    pub fn holds_of<'a>(&self, cell: impl FnOnce(&str) -> Option<&'a serde_json::Value>) -> bool {
        self.comparison.as_ref().is_ok_and(|comparison| comparison.holds(cell(&comparison.column)))
    }
}

impl PartialEq for When {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl<'de> Deserialize<'de> for When {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::parse(&String::deserialize(deserializer)?))
    }
}

/// `.<column> <operator> <literal>`, as one condition over the column's cell.
/// The cell's JSON type picks how it compares, so the condition is held in
/// two forms: over text, and over numbers when the literal is one.
#[derive(Debug, Clone)]
struct Comparison {
    column: String,
    op: Relop,
    text: Checked<Condition>,
    number: Option<Checked<Condition>>,
}

impl Comparison {
    fn parse(text: &str) -> Result<Self, String> {
        let invalid = |expected: &str| format!("condition `{text}`: expected {expected}");
        let mut rest = text.strip_prefix('.').ok_or_else(|| invalid("a column path starting with `.`"))?;
        let mut segments = Vec::new();
        loop {
            let (segment, after) = segment(rest).ok_or_else(|| invalid("a bare or quoted column name"))?;
            segments.push(segment);
            match after.strip_prefix('.') {
                Some(after) => rest = after,
                None => {
                    rest = after;
                    break;
                }
            }
        }
        let (op, literal) =
            rest.strip_prefix(' ').and_then(|rest| rest.split_once(' ')).ok_or_else(|| invalid("` <operator> <literal>`"))?;
        let op = match op {
            "==" => Relop::Eq,
            "!=" => Relop::Ne,
            "<" => Relop::Lt,
            "<=" => Relop::Le,
            ">" => Relop::Gt,
            ">=" => Relop::Ge,
            _ => return Err(invalid("one of `==`, `!=`, `<`, `<=`, `>`, `>=`")),
        };
        let literal = self::literal(literal).ok_or_else(|| invalid("a bare or quoted literal through the end"))?;
        let number = literal.parse::<f64>().ok().filter(|number| number.is_finite());
        Ok(Self {
            column: segments.join("."),
            op,
            text: form(op, Literal::String(literal), Type::String),
            number: number.map(|number| form(op, Literal::Float(number), Type::Number)),
        })
    }

    /// Numbers compare numerically against a number literal and as text
    /// otherwise; text as text; booleans as text, by `==` and `!=` only. A
    /// null cell, or one with no order for the operator, reads as absent.
    fn holds(&self, cell: Option<&serde_json::Value>) -> bool {
        use serde_json::Value as Json;
        let (form, cell) = match cell {
            Some(Json::Number(number)) => match (&self.number, number.as_f64()) {
                (Some(form), Some(number)) => (form, Some(Value::Number(number))),
                _ => (&self.text, Some(Value::String(number.to_string()))),
            },
            Some(Json::String(text)) => (&self.text, Some(Value::String(text.clone()))),
            Some(Json::Bool(flag)) if matches!(self.op, Relop::Eq | Relop::Ne) => (&self.text, Some(Value::String(flag.to_string()))),
            _ => (&self.text, None),
        };
        form.evaluate(&Cell(cell)) == Truth::T
    }
}

/// `cell op literal`; for `!=`, `!has(cell) || cell != literal`, since an
/// absent cell satisfies only `!=` where the condition language gives U. The
/// field is named `cell` rather than after the column, since a quoted column
/// name may hold characters a condition-language path cannot.
fn form(op: Relop, literal: Literal, ty: Type) -> Checked<Condition> {
    let path = Path::new(["cell"]).expect("`cell` is a path");
    let compare = Condition::Compare { field: Field::new(path.clone()), op, operand: Operand::Literal(literal) };
    let condition = match op {
        Relop::Ne => Condition::or([Condition::Not(Box::new(Condition::Has(path.clone()))), compare]),
        _ => compare,
    };
    let mut schema = Schema::new();
    schema.insert_field(path.clone(), ty, true).expect("a schema of one field has no conflict");
    Checked::new(condition, &schema).expect("the literal has its field's type")
}

/// The one cell a comparison reads.
struct Cell(Option<Value>);

impl Row for Cell {
    fn get(&self, _path: &Path) -> Lookup<'_> {
        self.0.as_ref().map_or(Lookup::Absent, |value| Lookup::Present(Cow::Borrowed(value)))
    }
}

fn is_bare_segment(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn is_bare_literal(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-.:/+@".contains(&byte))
}

/// A column name: bare, or quoted when it could not be bare; and what follows.
fn segment(text: &str) -> Option<(String, &str)> {
    if text.starts_with('"') {
        return quoted(text, is_bare_segment);
    }
    let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).unwrap_or(text.len());
    let (segment, after) = text.split_at(end);
    is_bare_segment(segment).then(|| (segment.to_owned(), after))
}

/// The literal, which runs to the end: bare, or quoted when it could not be.
fn literal(text: &str) -> Option<String> {
    if text.starts_with('"') {
        return quoted(text, is_bare_literal).and_then(|(literal, after)| after.is_empty().then_some(literal));
    }
    is_bare_literal(text).then(|| text.to_owned())
}

/// A JSON string at the start of `text`, spelled as `serde_json` prints it and
/// holding a word that could not be bare; and what follows it.
fn quoted(text: &str, bare: fn(&str) -> bool) -> Option<(String, &str)> {
    let mut escaped = false;
    let end = text.char_indices().skip(1).find_map(|(index, c)| match (escaped, c) {
        (true, _) => {
            escaped = false;
            None
        }
        (false, '\\') => {
            escaped = true;
            None
        }
        (false, '"') => Some(index + 1),
        _ => None,
    })?;
    let (spelling, after) = text.split_at(end);
    let value: String = serde_json::from_str(spelling).ok()?;
    (!bare(&value) && serde_json::to_string(&value).ok()? == spelling).then_some((value, after))
}
