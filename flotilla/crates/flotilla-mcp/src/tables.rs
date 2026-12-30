//! The one tool that reads the daemon's tables, over its `/tables` routes: which tables there
//! are, a table's columns, or a page of its rows. The routes' own language filters and sorts, and
//! no table is known here by name but in the tool's description.
//!
//! An answer holds at most [`ANSWER_LIMIT`] bytes of JSON. A page with more is read again with
//! the rows that fit, so its cursor is the daemon's and continues after the last row shown.
use flotilla_address::encode;
use flotilla_protocol::table::{Message, Row};
use serde_json::{json, Map, Value};

use crate::{server::Verbs, tools::CallError};

/// The tool's name: `tables` are no verb's subject, so no verb spells it.
pub const TOOL: &str = "table_read";
/// The rows a page holds when the call names no `limit`.
const DEFAULT_ROWS: u64 = 50;
/// The most rows a page holds.
const MOST_ROWS: u64 = 200;
/// The most bytes of rows one answer holds, as JSON text: harnesses cut or refuse a result of
/// about 25,000 tokens.
pub const ANSWER_LIMIT: usize = 48 * 1024;

const DESCRIPTION: &str = "\
Read flotilla's tables. With no arguments it lists the tables; with `table` and `describe`, that table's columns; with `table`, its rows. \
A row's `address`, where its table has one, is the subject the verb tools take, unchanged.
Open messages: table `message`, where `state == \"Pending\"`. Those waiting for the user are in a person's inbox, which names no convoy: \
add `inbox == \"project:<project>/role:operator\"` or `inbox == \"fleet:<fleet>/role:operator\"`. Answer one with `message_answer` on its `address`.
Convoys: table `convoys`, with columns `address`, `status.phase`; those still going, where `!(status.phase in [\"Landed\", \"Failed\", \"Abandoned\"])`.
An answer is one page: when `more` is true, `next` says how to read on. Rows can be wide, so name the `columns` you need.";

/// The tool as `tools/list` shows it.
pub fn tool() -> Value {
    json!({
        "name": TOOL,
        "title": "Read a table",
        "description": DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "table": {"type": "string", "description": "the table's name; without it, the tables are listed"},
                "describe": {"type": "boolean", "description": "answer with the table's columns, their types and the operators `where` takes on each, not its rows"},
                "where": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "conditions a row must all meet, in a subset of CEL over the table's columns, such as `state in [\"Pending\", \"Awaiting\"]`, `inbox.under(\"project:flotilla\")`, `has(reason)` or `admitted_seq > 10`; a column name's segment that is no identifier goes in backticks",
                },
                "columns": {"type": "array", "items": {"type": "string"}, "description": "the columns to answer with (default: all); the key and address columns always come"},
                "sort": {"type": "array", "items": {"type": "string"}, "description": "columns to sort by, `-` before one for descending"},
                "limit": {"type": "integer", "minimum": 1, "maximum": MOST_ROWS, "default": DEFAULT_ROWS, "description": "rows a page holds at most; wide rows make it shorter"},
                "cursor": {"type": "string", "description": "the `cursor` of the page before; repeat its `where` and `sort`"},
                "namespace": {"type": "string", "description": "only this namespace's rows, for a resource table"},
                "query": {"type": "string", "description": "for a named query's table, the query to read, as the JSON of its id"},
            },
            "additionalProperties": false,
        },
        "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true},
    })
}

/// What one call asks for.
struct Request {
    table: Option<String>,
    describe: bool,
    limit: u64,
    /// The rows route's other query parameters, each with its value.
    query: Vec<(&'static str, String)>,
}

impl Request {
    fn new(arguments: &Map<String, Value>) -> Result<Self, CallError> {
        let mut request = Self { table: None, describe: false, limit: DEFAULT_ROWS, query: Vec::new() };
        for (name, value) in arguments {
            match (name.as_str(), value) {
                ("table", Value::String(table)) => request.table = Some(table.clone()),
                ("describe", Value::Bool(describe)) => request.describe = *describe,
                ("limit", limit) => {
                    request.limit = limit
                        .as_u64()
                        .filter(|limit| (1..=MOST_ROWS).contains(limit))
                        .ok_or_else(|| CallError(format!("`limit` is a number from 1 to {MOST_ROWS}, not {limit}")))?;
                }
                ("where", conditions) => request.query.extend(texts("where", conditions)?.into_iter().map(|text| ("where", text))),
                ("columns", columns) => request.query.push(("columns", texts("columns", columns)?.join(","))),
                ("sort", columns) => request.query.push(("sort", texts("sort", columns)?.join(","))),
                ("cursor", Value::String(cursor)) => request.query.push(("cursor", cursor.clone())),
                ("namespace", Value::String(namespace)) => request.query.push(("namespace", namespace.clone())),
                ("query", Value::String(query)) => request.query.push(("query", query.clone())),
                ("table" | "describe" | "cursor" | "namespace" | "query", value) => {
                    return Err(CallError(format!("`{name}` does not take {value}")));
                }
                _ => return Err(CallError(format!("`{TOOL}` takes no `{name}`"))),
            }
        }
        Ok(request)
    }

    /// The path of `route` with `query`'s parameters.
    fn path(route: &str, query: impl IntoIterator<Item = (&'static str, String)>) -> String {
        let query = query.into_iter().map(|(name, value)| format!("{name}={}", encode(&value))).collect::<Vec<_>>();
        if query.is_empty() {
            route.to_owned()
        } else {
            format!("{route}?{}", query.join("&"))
        }
    }
}

/// `value`, a nonempty array of strings.
fn texts(name: &str, value: &Value) -> Result<Vec<String>, CallError> {
    value
        .as_array()
        .filter(|items| !items.is_empty())
        .and_then(|items| items.iter().map(|item| item.as_str().map(str::to_owned)).collect())
        .ok_or_else(|| CallError(format!("`{name}` is a nonempty array of strings, not {value}")))
}

/// Answers one call: the tables, a table's description, or a page of its rows.
pub async fn read(tables: &impl Verbs, arguments: &Map<String, Value>) -> Result<Value, CallError> {
    let request = Request::new(arguments)?;
    let Some(table) = &request.table else {
        if arguments.is_empty() {
            return document(tables, "/tables").await.map(named);
        }
        return Err(CallError("`table` is required with any other argument: the table to read".into()));
    };
    let route = format!("/tables/{}", encode(table));
    if request.describe {
        let query = request.query.iter().filter(|(name, _)| *name == "query").cloned();
        return document(tables, &Request::path(&route, query)).await;
    }
    let mut limit = request.limit;
    loop {
        let query = request.query.iter().cloned().chain([("limit", limit.to_string())]);
        let page = Page::new(tables.read(&Request::path(&format!("{route}/rows"), query)).await.map_err(CallError)?)?;
        let fitting = page.fitting()?;
        if fitting == page.rows.len() {
            return Ok(page.answer(table));
        }
        limit = fitting as u64;
    }
}

async fn document(tables: &impl Verbs, path: &str) -> Result<Value, CallError> {
    tables.read(path).await.map_err(CallError)?.pop().ok_or_else(|| CallError(format!("the daemon answered {path} with nothing")))
}

/// The listing `listed` with what each table is called and holds, and no more: with their links it
/// is longer than an answer may be, and a table's description gives those.
fn named(mut listed: Value) -> Value {
    for table in listed["tables"].as_array_mut().into_iter().flatten().filter_map(Value::as_object_mut) {
        table.retain(|field, _| matches!(field.as_str(), "name" | "title" | "description"));
    }
    listed
}

/// One page of rows, as the rows route streamed it.
struct Page {
    rows: Vec<Row>,
    cursor: Option<String>,
}

impl Page {
    fn new(messages: Vec<Value>) -> Result<Self, CallError> {
        let mut page = Self { rows: Vec::new(), cursor: None };
        for message in messages {
            match serde_json::from_value(message).map_err(|error| CallError(format!("a table message does not read: {error}")))? {
                Message::Rows { rows, cursor, .. } => {
                    page.rows.extend(rows);
                    page.cursor = cursor;
                }
                Message::Resync { reason } => {
                    return Err(CallError(format!("the rows did not read: {reason}; read again, without `cursor` if the call gave one")));
                }
                _ => {}
            }
        }
        Ok(page)
    }

    /// How many rows, from the first, one answer holds. A first row that alone is too long is an
    /// error naming its widest columns.
    fn fitting(&self) -> Result<usize, CallError> {
        let size = |value: &Value| value.to_string().len();
        let mut total = 0;
        for (index, row) in self.rows.iter().enumerate() {
            let bytes = json!(row).to_string().len();
            total += bytes + 1;
            if total <= ANSWER_LIMIT {
                continue;
            }
            if index > 0 {
                return Ok(index);
            }
            let mut widest = row.iter().map(|(column, cell)| (size(cell), column)).collect::<Vec<_>>();
            widest.sort_by(|a, b| b.cmp(a));
            let widest = widest.iter().take(3).map(|(bytes, column)| format!("`{column}` ({bytes} bytes)")).collect::<Vec<_>>();
            return Err(CallError(format!(
                "the next row is {bytes} bytes, more than the {ANSWER_LIMIT} an answer holds; name the `columns` to read, without its widest: {}",
                widest.join(", ")
            )));
        }
        Ok(self.rows.len())
    }

    fn answer(self, table: &str) -> Value {
        let mut answer = json!({"table": table, "rows": self.rows, "more": false});
        if let Some(cursor) = self.cursor {
            answer["more"] = json!(true);
            answer["next"] = json!("call again with this `cursor` and the same `where` and `sort`");
            answer["cursor"] = json!(cursor);
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::named;

    // Behaviour (#577): the listing an agent reads says what each table is called and holds, and
    // leaves out the links, which would take it past [`super::ANSWER_LIMIT`].
    #[test]
    fn a_listing_names_each_table_without_its_links() {
        let table = json!({"name": "host", "title": "Hosts", "description": "The machines.", "kind": "Host", "link": "/tables/host", "foreignKeys": []});
        let kinds = json!([{"kind": "Host", "root": "host", "tables": ["host"]}]);
        assert_eq!(
            named(json!({"kinds": kinds, "tables": [table]})),
            json!({"kinds": kinds, "tables": [{"name": "host", "title": "Hosts", "description": "The machines."}]})
        );
    }
}
