//! The verbs as MCP tools: one tool per verb the service lists, generated from its `verbs` row and
//! its parameters, and a tool call as the verb's invocation, its outcomes read back as the tool's
//! result.
//!
//! - `name`: the verb's name with each character outside `[A-Za-z0-9_-]` as `_`. MCP allows `.`,
//!   but the Claude API refuses a tool name holding one, so `convoy.abandon` is `convoy_abandon`.
//! - `title`: its label.
//! - `description`: its help, then its `when` conditions as text.
//! - `inputSchema`: `subject` (or `subjects`, for a verb that picks `each` or `set`; neither, for
//!   one whose subject the service knows by its caller), its parameters, and an optional `invocation` id
//!   where the service keeps to it.
//! - `annotations`: `readOnlyHint` and `destructiveHint` from its effect, `idempotentHint` from
//!   its declaration.
//!
//! `confirm` never becomes an elicitation: the agent's harness asks its user as it does for any
//! tool. A broken verb, which the route refuses to run, lists no tool.
use std::collections::BTreeMap;

use rigging_verbs::wire::{Invocation, Invoked, Outcome, read_outcome};
use serde_json::{Map, Value, json};

use crate::Rules;

/// The argument naming a verb's one subject.
const SUBJECT: &str = "subject";
/// The argument naming a verb's subjects, for one that picks `each` or `set`.
const SUBJECTS: &str = "subjects";
/// The argument carrying the caller's invocation id.
const INVOCATION: &str = "invocation";

/// One listed verb, as a tool calls it.
#[derive(Debug, Clone, PartialEq)]
struct Verb {
    name: String,
    /// Whether it takes `subjects` (`each`, `set`) rather than one `subject`.
    many: bool,
    /// Whether the service knows its subject by who calls, so a call need name none.
    known: bool,
    /// Whether the listing shows it.
    shown: bool,
    /// Its subject-kind parameters, whose addresses are completed.
    subject_params: Vec<String>,
    tool: Value,
}

/// The tools generated from one verb listing, by tool name.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    verbs: BTreeMap<String, Verb>,
}

/// A tool call that did not reach the route, or a route that refused it: the text an
/// `isError` result carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError(pub String);

impl Tools {
    /// The tools for `listing`, a service's `GET /verbs` answer (`{"verbs": [...]}`), as its
    /// `rules` read it. Two verbs spelling one tool name keep the first by name, and the other is
    /// reported.
    pub fn new(listing: &Value, rules: &dyn Rules) -> (Self, Vec<String>) {
        let mut verbs = BTreeMap::new();
        let mut skipped = Vec::new();
        let mut rows =
            listing["verbs"].as_array().into_iter().flatten().filter_map(|row| Some((row["name"].as_str()?, row))).collect::<Vec<_>>();
        rows.sort_by_key(|(name, _)| *name);
        for (name, row) in rows {
            if row.get("broken").is_some_and(|broken| !broken.is_null()) {
                continue;
            }
            if !rules.offers(row) {
                continue;
            }
            let tool_name = tool_name(name);
            if let Some(first) = verbs.get(&tool_name) {
                let Verb { name: first, .. } = first;
                skipped.push(format!("verb `{name}` is tool `{tool_name}`, which `{first}` already is"));
                continue;
            }
            verbs.insert(tool_name.clone(), verb(&tool_name, name, row, rules));
        }
        (Self { verbs }, skipped)
    }

    /// The `tools/list` entries, by name.
    pub fn list(&self) -> Vec<Value> {
        self.verbs.values().filter(|verb| verb.shown).map(|verb| verb.tool.clone()).collect()
    }

    /// Whether `tool` is one of these.
    pub fn has(&self, tool: &str) -> bool {
        self.verbs.contains_key(tool)
    }

    /// The verb `tool` calls and its invocation from the call's `arguments`, its subject
    /// addresses completed by `rules`; a fresh invocation id unless the call names one.
    pub fn invocation(&self, tool: &str, arguments: &Map<String, Value>, rules: &dyn Rules) -> Result<(String, Invocation), CallError> {
        let verb = self.verbs.get(tool).ok_or_else(|| CallError(format!("no tool `{tool}`")))?;
        let mut params = arguments.clone();
        let invocation = match params.remove(INVOCATION) {
            None | Some(Value::Null) => uuid::Uuid::new_v4().to_string(),
            Some(Value::String(id)) if !id.is_empty() => id,
            Some(other) => return Err(CallError(format!("`{INVOCATION}` is a nonempty string, not {other}"))),
        };
        let typed = match (verb.many, params.remove(SUBJECTS), params.remove(SUBJECT)) {
            (_, None, None) if verb.known => Vec::new(),
            (_, _, Some(subject)) if verb.known => vec![subject],
            (many, subjects, subject) => self::subjects(many, subjects, subject)?,
        };
        let subjects = typed
            .iter()
            .map(|subject| match subject.as_str() {
                Some(text) => rules.complete(text).map_err(|error| CallError(format!("subject `{text}`: {error}"))),
                None => Err(CallError(format!("a subject is an address string, not {subject}"))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        for name in &verb.subject_params {
            if let Some(Value::String(text)) = params.get(name.as_str()) {
                let completed = rules.complete(text).map_err(|error| CallError(format!("parameter `{name}`: {error}")))?;
                params.insert(name.clone(), Value::String(completed));
            }
        }
        Ok((verb.name.clone(), Invocation { invocation, subjects, params }))
    }
}

/// The subjects a call gives, as `subjects` for a verb that takes several and `subject` for one.
fn subjects(many: bool, subjects: Option<Value>, subject: Option<Value>) -> Result<Vec<Value>, CallError> {
    match (many, subjects, subject) {
        (true, Some(Value::Array(subjects)), None) if subjects.is_empty() => Err(CallError(format!("`{SUBJECTS}` names no subject"))),
        (true, Some(Value::Array(subjects)), None) => Ok(subjects),
        (false, None, Some(subject)) => Ok(vec![subject]),
        (true, _, _) => Err(CallError(format!("`{SUBJECTS}` is required: a nonempty array of subject addresses"))),
        (false, _, _) => Err(CallError(format!("`{SUBJECT}` is required: one subject address"))),
    }
}

/// The MCP name of verb `name`.
pub fn tool_name(name: &str) -> String {
    name.chars().map(|character| if character.is_ascii_alphanumeric() || character == '-' { character } else { '_' }).collect()
}

/// Verb `name`'s tool, from its listed `row`.
fn verb(tool_name: &str, name: &str, row: &Value, rules: &dyn Rules) -> Verb {
    let text = |key: &str| row[key].as_str().filter(|text| !text.is_empty());
    let subject_kind = text("subject").unwrap_or("subject");
    let many = matches!(text("picks"), Some("each" | "set"));
    let mut properties = Map::new();
    let mut required = Vec::new();
    let address = json!({"type": "string", "description": rules.address(subject_kind)});
    let known = rules.knows_subject(row);
    if known {
        // The call says who makes it.
    } else if many {
        properties.insert(SUBJECTS.into(), json!({"type": "array", "minItems": 1, "items": address}));
        required.push(json!(SUBJECTS));
    } else {
        properties.insert(SUBJECT.into(), address);
        required.push(json!(SUBJECT));
    }
    let mut subject_params = Vec::new();
    for param in row["params"].as_array().into_iter().flatten() {
        let Some(param_name) = param["name"].as_str() else { continue };
        let (schema, subject) = param_schema(param, rules);
        if subject {
            subject_params.push(param_name.to_owned());
        }
        properties.insert(param_name.into(), schema);
        if param["required"].as_bool().unwrap_or(false) && param["default"].is_null() {
            required.push(json!(param_name));
        }
    }
    if rules.repeats() {
        properties.insert(
            INVOCATION.into(),
            json!({"type": "string", "description": "client id; a repeat with the same id changes nothing new"}),
        );
    }
    let mut description = text("help").or(text("label")).unwrap_or(name).to_owned();
    if !description.ends_with('.') {
        description.push('.');
    }
    let when = row["when"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    if !when.is_empty() {
        description.push_str(&format!("\nApplies when: {}", when.join(" and ")));
    }
    let effect = text("effect");
    let tool = json!({
        "name": tool_name,
        "title": text("label").unwrap_or(name),
        "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required},
        "annotations": {
            "readOnlyHint": effect == Some("read"),
            "destructiveHint": effect == Some("destructive"),
            "idempotentHint": row["idempotent"].as_bool().unwrap_or(false),
        },
    });
    Verb { name: name.to_owned(), many, known, shown: rules.shows(row), subject_params, tool }
}

/// A parameter's JSON Schema from its `verbs_params` row, and whether it names a subject.
fn param_schema(param: &Value, rules: &dyn Rules) -> (Value, bool) {
    let ty = param["type"].as_str().unwrap_or("string");
    let (mut schema, subject) = match ty {
        "string" => (json!({"type": "string"}), false),
        "text" => (json!({"type": "string", "description": "text; may span lines"}), false),
        "integer" => (json!({"type": "integer"}), false),
        "number" => (json!({"type": "number"}), false),
        "bool" => (json!({"type": "boolean"}), false),
        "enum" => (json!({"type": "string", "enum": param["options"].as_array().cloned().unwrap_or_default()}), false),
        "json" => (json!({"description": "any JSON value"}), false),
        kind => (json!({"type": "string", "description": rules.address(kind)}), true),
    };
    // What the verb says of the parameter, before what its type says of any value.
    if let Some(help) = param["help"].as_str() {
        let described = match schema["description"].as_str() {
            Some(of_type) => format!("{help}\n{of_type}"),
            None => help.to_owned(),
        };
        schema["description"] = Value::from(described);
    }
    if let Some(default) = param["default"].as_str() {
        let typed = match ty {
            "integer" => default.parse::<i64>().map(Value::from).ok(),
            "number" => default.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number),
            "bool" => default.parse::<bool>().map(Value::from).ok(),
            _ => Some(Value::from(default)),
        };
        if let Some(typed) = typed {
            schema["default"] = typed;
        }
    }
    (schema, subject)
}

/// The `tools/call` result for `invoked`: each subject's outcome as text, the whole answer as
/// structured content, and `isError` when any subject was not done, naming why.
pub fn result(invoked: &Invoked) -> Value {
    let one = invoked.outcomes.len() == 1;
    let mut error = false;
    let line = |outcome: &Outcome| {
        let subject = &outcome.subject;
        match read_outcome(outcome) {
            Ok(Some(Value::String(text))) if one => text.clone(),
            Ok(Some(Value::String(text))) => format!("{subject}: {text}"),
            Ok(Some(result)) if one => serde_json::to_string(result).unwrap_or_default(),
            Ok(Some(result)) => format!("{subject}: {}", serde_json::to_string(result).unwrap_or_default()),
            Ok(None) => format!("{subject}: done"),
            Err(not_done) => {
                error = true;
                let detail = outcome.detail.as_ref().map(|detail| format!(" {detail}")).unwrap_or_default();
                format!("{subject}: {not_done}{detail}")
            }
        }
    };
    let renamed = invoked.renamed.iter().map(ToString::to_string);
    let lines = invoked.outcomes.iter().map(line).chain(renamed).collect::<Vec<_>>();
    json!({
        "content": [{"type": "text", "text": lines.join("\n")}],
        "structuredContent": serde_json::to_value(invoked).unwrap_or_default(),
        "isError": error,
    })
}

/// The `tools/call` result for a call that did not run: `isError`, saying why.
pub fn error_result(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

#[cfg(test)]
mod tests;
