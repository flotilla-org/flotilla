use serde_json::Value;

use crate::{Fields, Verb};

/// `verb`'s confirm template with each `{column}` filled from `row`: text as
/// it is, other values as JSON, and a null or missing cell as nothing. A `{`
/// with no closing `}` is kept as written. `None` when the verb asks for no
/// confirmation.
pub fn confirm_text(verb: &Verb, row: &Fields) -> Option<String> {
    confirm_text_with(verb, |column| {
        Some(match row.get(column) {
            Some(Value::String(cell)) => cell.clone(),
            Some(Value::Null) | None => String::new(),
            Some(cell) => cell.to_string(),
        })
    })
}

/// As [`confirm_text`], each `{column}` filled by `cell`, for a caller that
/// has no row of the verb's subject. `None` too where `cell` gives none for
/// one.
pub fn confirm_text_with(verb: &Verb, mut cell: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let template = verb.confirm.as_deref()?;
    let mut text = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        text.push_str(&rest[..open]);
        text.push_str(&cell(&rest[open + 1..open + close])?);
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    Some(text)
}
