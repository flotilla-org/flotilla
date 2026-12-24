use serde_json::Value;

use crate::{Fields, Verb};

/// `verb`'s confirm template with each `{column}` filled from `row`: text as
/// it is, other values as JSON, and a null or missing cell as nothing. A `{`
/// with no closing `}` is kept as written. `None` when the verb asks for no
/// confirmation.
pub fn confirm_text(verb: &Verb, row: &Fields) -> Option<String> {
    let template = verb.confirm.as_deref()?;
    let mut text = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let Some(close) = rest[open..].find('}') else { break };
        text.push_str(&rest[..open]);
        match row.get(&rest[open + 1..open + close]) {
            Some(Value::String(cell)) => text.push_str(cell),
            Some(Value::Null) | None => {}
            Some(cell) => text.push_str(&cell.to_string()),
        }
        rest = &rest[open + close + 1..];
    }
    text.push_str(rest);
    Some(text)
}
