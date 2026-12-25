//! The verbs as MCP tools (#4201, design #4182 rulings 6 and 7): one tool per verb the daemon
//! lists, generated from its `verbs` row and its parameters, and a tool call as the verb's
//! invocation, its outcomes read back as the tool's result.
//!
//! - `name`: the verb's name with each character outside `[A-Za-z0-9_-]` as `_`. MCP allows `.`,
//!   but the Claude API refuses a tool name holding one, so `convoy.abandon` is `convoy_abandon`.
//! - `title`: its label.
//! - `description`: its help, then its `when` conditions as text.
//! - `inputSchema`: `subject` (or `subjects`, for a verb that picks `each` or `set`; neither, for
//!   one that acts on the session calling it), its
//!   parameters, and an optional `invocation` id.
//! - `annotations`: `readOnlyHint` and `destructiveHint` from its effect, `idempotentHint` from
//!   its declaration.
//!
//! `confirm` never becomes an elicitation: the agent's harness asks its user as it does for any
//! tool. A broken verb, which the route refuses to run, lists no tool.
use std::collections::BTreeMap;

use flotilla_address::{complete, Address};
use flotilla_client::crew_verbs::read_outcome;
use flotilla_protocol::verbs::{Invocation, Invoked, Outcome};
use serde_json::{json, Map, Value};

/// The argument naming a verb's one subject.
const SUBJECT: &str = "subject";
/// The argument naming a verb's subjects, for one that picks `each` or `set`.
const SUBJECTS: &str = "subjects";
/// The argument carrying the caller's invocation id.
const INVOCATION: &str = "invocation";

/// Where the caller stands: an address the adapter resolved once, at startup, under which a
/// partial subject address completes (#4272), such as `project:flotilla/convoy:c/role:coder`
/// in a crew's vessel.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Context {
    pub address: Option<Address>,
}

impl Context {
    pub fn new(address: Option<Address>) -> Self {
        Self { address }
    }

    /// The context's own address of `kind`, such as a crew's convoy within its role.
    fn own(&self, kind: &str) -> Option<Address> {
        let mut address = self.address.clone();
        while let Some(current) = address {
            if current.kind().as_str() == kind {
                return Some(current);
            }
            address = current.parent();
        }
        None
    }

    /// `typed` completed under the context: an address placed under the deepest ancestor its
    /// first segment may follow; text that is no address goes as typed, for the verb to read.
    fn complete(&self, typed: &str) -> Result<String, String> {
        let Ok(partial) = typed.parse::<Address>() else { return Ok(typed.to_owned()) };
        complete(&partial, self.address.as_ref(), &[]).map(|address| address.to_string()).map_err(|error| error.to_string())
    }
}

/// One listed verb, as a tool calls it.
#[derive(Debug, Clone, PartialEq)]
struct Verb {
    name: String,
    /// Whether it takes `subjects` (`each`, `set`) rather than one `subject`.
    many: bool,
    /// Whether it acts on the session that calls it, which the daemon knows, so a call names none.
    own_session: bool,
    /// Whether a session flotilla did not start has another verb for it (#5459).
    outside: bool,
    /// Its subject-kind parameters, whose addresses complete under the context.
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
    /// The tools for `listing`, the daemon's `GET /verbs` answer (`{"verbs": [...]}`), under
    /// `context`. With `crew`, a verb no crew may call (its `crew` grants are empty) lists no
    /// tool: the route refuses it to any crew. Two verbs spelling one tool name keep the first
    /// by name, and the other is reported.
    pub fn new(listing: &Value, context: &Context, crew: bool) -> (Self, Vec<String>) {
        let mut verbs = BTreeMap::new();
        let mut skipped = Vec::new();
        let mut rows =
            listing["verbs"].as_array().into_iter().flatten().filter_map(|row| Some((row["name"].as_str()?, row))).collect::<Vec<_>>();
        rows.sort_by_key(|(name, _)| *name);
        for (name, row) in rows {
            if row.get("broken").is_some_and(|broken| !broken.is_null()) {
                continue;
            }
            if crew && row["crew"].as_array().is_none_or(Vec::is_empty) {
                continue;
            }
            let tool_name = tool_name(name);
            if let Some(first) = verbs.get(&tool_name) {
                let Verb { name: first, .. } = first;
                skipped.push(format!("verb `{name}` is tool `{tool_name}`, which `{first}` already is"));
                continue;
            }
            verbs.insert(tool_name.clone(), verb(&tool_name, name, row, context));
        }
        (Self { verbs }, skipped)
    }

    /// The `tools/list` entries, by name. With `session`, for an agent known to have a session of
    /// its own, without the verbs such a session has another for: a call to one is still sent, and
    /// the route's refusal names the other.
    pub fn list(&self, session: bool) -> Vec<Value> {
        self.verbs.values().filter(|verb| !(session && verb.outside)).map(|verb| verb.tool.clone()).collect()
    }

    /// Whether `tool` is one of these.
    pub fn has(&self, tool: &str) -> bool {
        self.verbs.contains_key(tool)
    }

    /// The verb `tool` calls and its invocation from the call's `arguments`, its subject
    /// addresses completed under `context`; a fresh invocation id unless the call names one.
    pub fn invocation(&self, tool: &str, arguments: &Map<String, Value>, context: &Context) -> Result<(String, Invocation), CallError> {
        let verb = self.verbs.get(tool).ok_or_else(|| CallError(format!("no tool `{tool}`")))?;
        let mut params = arguments.clone();
        let invocation = match params.remove(INVOCATION) {
            None | Some(Value::Null) => uuid::Uuid::new_v4().to_string(),
            Some(Value::String(id)) if !id.is_empty() => id,
            Some(other) => return Err(CallError(format!("`{INVOCATION}` is a nonempty string, not {other}"))),
        };
        let typed = match (verb.many, params.remove(SUBJECTS), params.remove(SUBJECT)) {
            (_, None, None) if verb.own_session => Vec::new(),
            (_, _, Some(subject)) if verb.own_session => vec![subject],
            (many, subjects, subject) => self::subjects(many, subjects, subject)?,
        };
        let subjects = typed
            .iter()
            .map(|subject| match subject.as_str() {
                Some(text) => context.complete(text).map_err(|error| CallError(format!("subject `{text}`: {error}"))),
                None => Err(CallError(format!("a subject is an address string, not {subject}"))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        for name in &verb.subject_params {
            if let Some(Value::String(text)) = params.get(name.as_str()) {
                let completed = context.complete(text).map_err(|error| CallError(format!("parameter `{name}`: {error}")))?;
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
fn tool_name(name: &str) -> String {
    name.chars().map(|character| if character.is_ascii_alphanumeric() || character == '-' { character } else { '_' }).collect()
}

/// Verb `name`'s tool, from its listed `row`.
fn verb(tool_name: &str, name: &str, row: &Value, context: &Context) -> Verb {
    let text = |key: &str| row[key].as_str().filter(|text| !text.is_empty());
    let subject_kind = text("subject").unwrap_or("subject");
    let many = matches!(text("picks"), Some("each" | "set"));
    let mut properties = Map::new();
    let mut required = Vec::new();
    let address = json!({"type": "string", "description": address_description(subject_kind, context)});
    let own_session = row["own_session"].as_bool().unwrap_or(false);
    if own_session {
        // The daemon knows the calling session by its connection.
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
        let (schema, subject) = param_schema(param, context);
        if subject {
            subject_params.push(param_name.to_owned());
        }
        properties.insert(param_name.into(), schema);
        if param["required"].as_bool().unwrap_or(false) && param["default"].is_null() {
            required.push(json!(param_name));
        }
    }
    properties
        .insert(INVOCATION.into(), json!({"type": "string", "description": "client id; a repeat with the same id changes nothing new"}));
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
    Verb { name: name.to_owned(), many, own_session, outside: row["outside"].is_string(), subject_params, tool }
}

/// How an address of `kind` is described: an example (the caller's own, where its context has
/// one) and, under a context, that a partial address completes there.
fn address_description(kind: &str, context: &Context) -> String {
    let example = match context.own(kind) {
        Some(own) => format!("{own} (yours)"),
        None => format!("{kind}:<name>"),
    };
    match &context.address {
        Some(address) => format!("{kind} address, e.g. {example}; a partial one completes under {address}"),
        None => format!("{kind} address, e.g. {example}"),
    }
}

/// A parameter's JSON Schema from its `verbs_params` row, and whether it names a subject.
fn param_schema(param: &Value, context: &Context) -> (Value, bool) {
    let ty = param["type"].as_str().unwrap_or("string");
    let (mut schema, subject) = match ty {
        "string" => (json!({"type": "string"}), false),
        "text" => (json!({"type": "string", "description": "text; may span lines"}), false),
        "integer" => (json!({"type": "integer"}), false),
        "number" => (json!({"type": "number"}), false),
        "bool" => (json!({"type": "boolean"}), false),
        "enum" => (json!({"type": "string", "enum": param["options"].as_array().cloned().unwrap_or_default()}), false),
        "json" => (json!({"description": "any JSON value"}), false),
        kind => (json!({"type": "string", "description": address_description(kind, context)}), true),
    };
    // What the verb says of the parameter, before what its type says of any value (#5152).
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
            Ok(Some(result)) if one => serde_json::to_string_pretty(result).unwrap_or_default(),
            Ok(Some(result)) => format!("{subject}: {}", serde_json::to_string(result).unwrap_or_default()),
            Ok(None) => format!("{subject}: done"),
            Err(not_done) => {
                error = true;
                format!("{subject}: {not_done}")
            }
        }
    };
    let lines = invoked.outcomes.iter().map(line).collect::<Vec<_>>();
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
