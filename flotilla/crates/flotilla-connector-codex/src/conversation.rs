//! A Codex rollout as conversation events, showing each item as `fearnought/feeders/codex` shows
//! the one Codex's app-server reports.
//!
//! A thread's rollout (`history_mode: "paginated"`) has a line for each item once it is finished,
//! and one for each end of a turn. Every line says all its events need, so a reading begun at any
//! of them gives the same ones.
//!
//! An event's `seq` is `offset * SLOTS + slot`: where its line starts, and a slot fixed by what the
//! event is.
//!
//! Left out are the plan and the subagents' states, which are documents rather than items.

use std::collections::BTreeMap;

use conversation_events::{
    Custom, Event, Origin, OriginKind, Outcome, ReasoningMessageContent, ReasoningMessageEnd, ReasoningMessageStart, Role, RunError,
    RunFinished, RunStarted, StateSnapshot, TextMessageContent, TextMessageEnd, TextMessageStart, ToolCallArgs, ToolCallEnd,
    ToolCallResult, ToolCallStart, ToolKind, ToolStatus, Truncated, ANSI, COMPACTION, DIFF, MARKDOWN, PLAIN, STATUS, STATUS_IDLE,
    STATUS_RUNNING,
};
use flotilla_agent_connector::{Conversation, Start, ThreadId, Translate};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
use serde_json::{json, value::RawValue, Value};

const SLOTS: u64 = 16;
const RUN_FINISHED: u64 = 1;
const RUN_STARTED: u64 = 2;
/// The first of an item's events: it has four at most.
const ITEM: u64 = 3;
const STATUS_CHANGED: u64 = 7;

const OUTPUT_CAP: usize = 64 * 1024;
const TITLE_CAP: usize = 120;

const PART_MISSING: &str = "This conversation began earlier, and what came before is not shown here.";
const NOT_ITEMIZED: &str = "Codex kept this conversation in an older form, which is not shown here.";

pub(crate) struct Rollout;

impl Conversation for Rollout {
    fn start(&self, line: &[u8]) -> Option<Start> {
        match Said::of(line)? {
            Said::Missing(_) => Some(Start::Message("history".to_owned())),
            Said::Started(_) => Some(Start::Turn),
            Said::Item(item) => item.shown().then(|| Start::Message(item.id().to_owned())),
            Said::Ended { .. } => None,
        }
    }

    fn translate(&self, thread: &ThreadId) -> Box<dyn Translate> {
        Box::new(Thread { id: thread.to_string(), line: 0, run: None, busy: None, events: Vec::new() })
    }

    fn byte_of(&self, seq: u64) -> u64 {
        seq / SLOTS
    }

    fn seq_at(&self, offset: u64) -> u64 {
        offset * SLOTS + 1
    }
}

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Completed<'a> {
    #[serde(borrow)]
    item: &'a RawValue,
}

/// What is passed on as Codex wrote it, its fields in their order.
#[derive(Deserialize, Default)]
struct Parts<'a> {
    #[serde(borrow, default)]
    arguments: Option<&'a RawValue>,
    #[serde(borrow, default)]
    result: Option<&'a RawValue>,
    #[serde(borrow, default)]
    error: Option<&'a RawValue>,
    #[serde(borrow, default)]
    content_items: Option<&'a RawValue>,
}

/// What a line of a rollout says of the conversation.
enum Said<'a> {
    /// The rollout does not hold all of the conversation, said for the person reading it.
    Missing(&'static str),
    Started(String),
    Ended {
        turn: String,
        end: TurnEnd,
    },
    Item(Item<'a>),
}

enum TurnEnd {
    Completed,
    Interrupted,
    Failed { message: String, code: Option<String> },
}

impl<'a> Said<'a> {
    fn of(line: &'a [u8]) -> Option<Self> {
        let line: Line = serde_json::from_slice(line).ok()?;
        let payload = || serde_json::from_str::<Value>(line.payload.get()).ok();
        if line.kind == "session_meta" {
            let meta = payload()?;
            if meta["history_mode"] != "paginated" {
                return Some(Self::Missing(NOT_ITEMIZED));
            }
            return (!meta["history_base"].is_null()).then_some(Self::Missing(PART_MISSING));
        }
        if line.kind != "event_msg" {
            return None;
        }
        let event = payload()?;
        let turn = || event["turn_id"].as_str().map(str::to_owned);
        match event["type"].as_str()? {
            "task_started" => Some(Self::Started(turn()?)),
            "task_complete" => {
                let error = &event["error"];
                let end = if error.is_null() {
                    TurnEnd::Completed
                } else {
                    let info = &error["codex_error_info"];
                    let code = info.as_str().or_else(|| info.as_object()?.keys().next().map(String::as_str));
                    // The app-server has no name of its own for it.
                    let code = code.map(|code| if code == "invalid_prompt" { "other".to_owned() } else { camel(code) });
                    let message = error["message"].as_str().filter(|message| !message.is_empty()).unwrap_or("the turn failed");
                    TurnEnd::Failed { message: message.to_owned(), code }
                };
                Some(Self::Ended { turn: turn()?, end })
            }
            "turn_aborted" => Some(Self::Ended { turn: turn()?, end: TurnEnd::Interrupted }),
            "item_completed" => {
                let item = serde_json::from_str::<Completed>(line.payload.get()).ok()?.item;
                let parts = serde_json::from_str(item.get()).unwrap_or_default();
                Some(Self::Item(Item { said: serde_json::from_str(item.get()).ok()?, parts }))
            }
            _ => None,
        }
    }
}

struct Item<'a> {
    said: Value,
    parts: Parts<'a>,
}

struct Call {
    /// The app-server's name for the item.
    name: &'static str,
    kind: ToolKind,
    title: String,
    input: String,
    status: ToolStatus,
    media_type: &'static str,
    output: String,
}

impl Item<'_> {
    fn field(&self, name: &str) -> &str {
        self.said[name].as_str().unwrap_or_default()
    }

    fn id(&self) -> &str {
        self.field("id")
    }

    fn shown(&self) -> bool {
        match self.field("type") {
            "UserMessage" | "AgentMessage" | "ContextCompaction" => true,
            "Reasoning" => !self.reasoning().is_empty(),
            _ => self.call().is_some(),
        }
    }

    fn texts(&self, separator: &str) -> String {
        let texts = self.said["content"].as_array().into_iter().flatten().filter_map(|part| part["text"].as_str());
        texts.collect::<Vec<_>>().join(separator)
    }

    fn reasoning(&self) -> String {
        let texts = |name: &str| self.said[name].as_array().filter(|texts| !texts.is_empty());
        let texts = texts("summary_text").or_else(|| texts("raw_content")).into_iter().flatten();
        texts.filter_map(Value::as_str).collect::<Vec<_>>().join("\n\n")
    }

    /// The tool call the item is, if it is one that is shown.
    fn call(&self) -> Option<Call> {
        let item = &self.said;
        let input = || self.parts.arguments.map_or("{}", RawValue::get).to_owned();
        let status = match self.field("status") {
            "failed" | "declined" => ToolStatus::Failed,
            _ if item["success"] == false || item["exit_code"].as_i64().is_some_and(|code| code != 0) => ToolStatus::Failed,
            "interrupted" => ToolStatus::Cancelled,
            _ => ToolStatus::Ok,
        };
        let call = |name, kind, title, input, media_type, output| Call { name, kind, title, input, status, media_type, output };
        Some(match self.field("type") {
            "CommandExecution" => {
                let words = item["command"].as_array().into_iter().flatten().filter_map(Value::as_str);
                let command = shlex::try_join(words).unwrap_or_else(|_| "<command included NUL byte>".to_owned());
                let input = json!({"command": command, "cwd": path_of(self.field("cwd"))}).to_string();
                call("commandExecution", ToolKind::Shell, command, input, ANSI, self.field("aggregated_output").to_owned())
            }
            "FileChange" => {
                // Sorted by path, as the app-server does.
                let changes = || item["changes"].as_object().into_iter().flatten();
                let paths: Vec<&str> = changes().map(|(path, _)| path.as_str()).collect();
                let diffs: Vec<String> = changes().map(|(path, change)| diff_of(path, change)).collect();
                call("fileChange", ToolKind::Edit, paths.join(", "), input(), DIFF, diffs.join("\n"))
            }
            "McpToolCall" => {
                let title = format!("{}.{}", self.field("server"), self.field("tool"));
                let output = self.parts.error.or(self.parts.result).map_or_else(|| "null".to_owned(), pretty);
                call("mcpToolCall", ToolKind::Mcp, title, input(), PLAIN, output)
            }
            "DynamicToolCall" => {
                let output = self.parts.content_items.map_or_else(|| "\"\"".to_owned(), pretty);
                call("dynamicToolCall", ToolKind::Other, self.field("tool").to_owned(), input(), PLAIN, output)
            }
            "WebSearch" => self.search(status),
            "Extension" if item["kind"] == "web.search" => self.search(status),
            "ImageView" => call("imageView", ToolKind::Read, path_of(self.field("path")), input(), PLAIN, "\"\"".to_owned()),
            "CollabAgentToolCall" => {
                let (tool, prompt) = (camel(self.field("tool")), item["prompt"].as_str().filter(|prompt| !prompt.is_empty()));
                let title = prompt.map_or_else(|| tool.clone(), |prompt| format!("{tool}: {}", shorten(prompt)));
                let states = item["agents_states"].as_object().into_iter().flatten().map(|(id, state)| agent_state(id, state));
                let output = states.collect::<Vec<_>>().join("\n\n");
                let input = json!({"tool": tool, "prompt": item["prompt"]}).to_string();
                call("collabAgentToolCall", ToolKind::Agent, title, input, PLAIN, output)
            }
            "SubAgentActivity" => {
                let title = format!("{}: {}", self.field("kind"), self.field("agent_path"));
                call("subAgentActivity", ToolKind::Agent, title, input(), PLAIN, self.field("agent_thread_id").to_owned())
            }
            _ => return None,
        })
    }

    fn search(&self, status: ToolStatus) -> Call {
        let (action, query) = (&self.said["action"], self.field("query"));
        let field = |name: &str| action[name].as_str().unwrap_or_default();
        let title = match action["type"].as_str() {
            Some("search") => {
                let queries: Vec<&str> = match action["queries"].as_array() {
                    Some(queries) => queries.iter().filter_map(Value::as_str).collect(),
                    None => vec![field("query")],
                };
                let queries = queries.into_iter().filter(|query| !query.is_empty()).collect::<Vec<_>>().join(" · ");
                if queries.is_empty() {
                    query.to_owned()
                } else {
                    queries
                }
            }
            Some("open_page" | "openPage") => field("url").to_owned(),
            Some("find_in_page" | "findInPage") => format!("“{}” in {}", field("pattern"), field("url")),
            _ => query.to_owned(),
        };
        let found = self.said["results"].as_array().into_iter().flatten().map(|result| {
            let field = |name: &str| result[name].as_str().unwrap_or_default();
            let url = field("url");
            let title = if field("title").is_empty() { url } else { field("title") }.replace(['[', ']'], "");
            let snippet = match field("snippet") {
                "" => String::new(),
                snippet => format!("\n  {}", snippet.split_whitespace().collect::<Vec<_>>().join(" ")),
            };
            format!("- [{title}]({url}) · {}{snippet}", field("domain"))
        });
        let output = found.collect::<Vec<_>>().join("\n");
        Call { name: "webSearch", kind: ToolKind::Web, title, input: "{}".to_owned(), status, media_type: MARKDOWN, output }
    }
}

struct Thread {
    id: String,
    /// Where the line being read starts.
    line: u64,
    /// The turn under way that the reading saw start.
    run: Option<String>,
    /// Whether a turn is under way, once a line has said.
    busy: Option<bool>,
    events: Vec<Event>,
}

impl Translate for Thread {
    fn line(&mut self, offset: u64, line: &[u8]) -> Vec<Event> {
        self.line = offset;
        match Said::of(line) {
            Some(Said::Missing(why)) => {
                let origin = Origin { kind: OriginKind::Other("harness".to_owned()), fields: BTreeMap::new() };
                self.message(Role::System, "history", why, Some(origin));
            }
            Some(Said::Started(run_id)) => {
                self.cut_off();
                self.run = Some(run_id.clone());
                self.push(RUN_STARTED, |thread_id, seq| Event::RunStarted(RunStarted { thread_id, seq, run_id, ..RunStarted::default() }));
                self.status(true);
            }
            Some(Said::Ended { turn, end }) => {
                self.run = None;
                self.finished(turn, end);
                self.status(false);
            }
            Some(Said::Item(item)) if item.shown() => {
                self.item(&item);
                // One may be written after its turn's end.
                if self.busy.is_none() {
                    self.status(true);
                }
            }
            _ => {}
        }
        std::mem::take(&mut self.events)
    }

    fn flush(&mut self) -> Vec<Event> {
        Vec::new()
    }

    fn end(&mut self, len: u64) -> Vec<Event> {
        self.line = len;
        self.cut_off();
        self.status(false);
        std::mem::take(&mut self.events)
    }
}

impl Thread {
    fn push(&mut self, slot: u64, event: impl FnOnce(String, u64) -> Event) {
        self.events.push(event(self.id.clone(), self.line * SLOTS + slot));
    }

    /// Ends a turn that Codex wrote no end of.
    fn cut_off(&mut self) {
        if let Some(turn) = self.run.take() {
            self.finished(turn, TurnEnd::Interrupted);
        }
    }

    fn finished(&mut self, run_id: String, end: TurnEnd) {
        let outcome = matches!(end, TurnEnd::Interrupted).then_some(Outcome::Cancelled);
        self.push(RUN_FINISHED, |thread_id, seq| match end {
            TurnEnd::Failed { message, code } => Event::RunError(RunError { thread_id, seq, message, code, resets_at: None }),
            _ => Event::RunFinished(RunFinished { thread_id, seq, run_id, result: None, outcome }),
        });
    }

    fn status(&mut self, busy: bool) {
        if self.busy.replace(busy) == Some(busy) {
            return;
        }
        let snapshot = Value::from(if busy { STATUS_RUNNING } else { STATUS_IDLE });
        self.push(STATUS_CHANGED, |thread_id, seq| {
            Event::StateSnapshot(StateSnapshot { thread_id, seq, key: Some(STATUS.to_owned()), media_type: None, snapshot })
        });
    }

    fn message(&mut self, role: Role, message_id: &str, text: &str, origin: Option<Origin>) {
        let id = || message_id.to_owned();
        self.push(ITEM, |thread_id, seq| Event::TextMessageStart(TextMessageStart { thread_id, seq, message_id: id(), role, origin }));
        self.push(ITEM + 1, |thread_id, seq| {
            Event::TextMessageContent(TextMessageContent { thread_id, seq, message_id: id(), delta: text.to_owned() })
        });
        self.push(ITEM + 2, |thread_id, seq| Event::TextMessageEnd(TextMessageEnd { thread_id, seq, message_id: id() }));
    }

    fn item(&mut self, item: &Item) {
        let id = || item.id().to_owned();
        match item.field("type") {
            "UserMessage" => {
                // A prompt keeps the id its sender gave it.
                let id = item.said["client_id"].as_str().unwrap_or(item.id());
                self.message(Role::User, id, &item.texts("\n"), None);
            }
            "AgentMessage" => self.message(Role::Assistant, item.id(), &item.texts(""), None),
            "ContextCompaction" => {
                self.push(ITEM, |thread_id, seq| Event::Custom(Custom { thread_id, seq, name: COMPACTION.to_owned(), value: json!({}) }))
            }
            "Reasoning" => {
                self.push(ITEM, |thread_id, seq| {
                    Event::ReasoningMessageStart(ReasoningMessageStart { thread_id, seq, message_id: id(), role: None })
                });
                self.push(ITEM + 1, |thread_id, seq| {
                    Event::ReasoningMessageContent(ReasoningMessageContent { thread_id, seq, message_id: id(), delta: item.reasoning() })
                });
                self.push(ITEM + 2, |thread_id, seq| Event::ReasoningMessageEnd(ReasoningMessageEnd { thread_id, seq, message_id: id() }));
            }
            _ => {
                if let Some(call) = item.call() {
                    self.call(id, call);
                }
            }
        }
    }

    fn call(&mut self, id: impl Fn() -> String, call: Call) {
        let title = Some(call.title).filter(|title| !title.is_empty());
        self.push(ITEM, |thread_id, seq| {
            Event::ToolCallStart(ToolCallStart {
                thread_id,
                seq,
                tool_call_id: id(),
                tool_call_name: call.name.to_owned(),
                parent_message_id: None,
                title: title.clone(),
                kind: Some(call.kind),
                timestamp: None,
            })
        });
        self.push(ITEM + 1, |thread_id, seq| Event::ToolCallArgs(ToolCallArgs { thread_id, seq, tool_call_id: id(), delta: call.input }));
        self.push(ITEM + 2, |thread_id, seq| {
            Event::ToolCallEnd(ToolCallEnd { thread_id, seq, tool_call_id: id(), title: None, kind: None })
        });
        let mut content = call.output;
        // Where in the rollout what was cut can be read whole.
        let truncated = (content.len() > OUTPUT_CAP)
            .then(|| Truncated { total_bytes: content.len() as u64, reference: format!("{}.jsonl@{}", self.id, self.line) });
        content.truncate(content.floor_char_boundary(OUTPUT_CAP));
        self.push(ITEM + 3, |thread_id, seq| {
            Event::ToolCallResult(ToolCallResult {
                thread_id,
                seq,
                message_id: format!("{}-result", id()),
                tool_call_id: id(),
                content,
                status: Some(call.status),
                media_type: Some(call.media_type.to_owned()),
                title: title.filter(|_| call.kind == ToolKind::Web),
                truncated,
                ..ToolCallResult::default()
            })
        });
    }
}

fn diff_of(path: &str, change: &Value) -> String {
    let field = |name: &str| change[name].as_str().unwrap_or_default();
    let diff = match change["type"].as_str() {
        Some("update") => match change["move_path"].as_str() {
            Some(moved) => format!("{}\n\nMoved to: {moved}", field("unified_diff")),
            None => field("unified_diff").to_owned(),
        },
        _ => field("content").to_owned(),
    };
    if diff.starts_with("---") || diff.starts_with("diff ") {
        return diff;
    }
    format!("--- a/{path}\n+++ b/{path}\n{diff}")
}

/// A state is a bare name, or one holding what the agent said last.
fn agent_state(id: &str, state: &Value) -> String {
    let named = state.as_object().and_then(|state| state.iter().next());
    let (status, message) = match named {
        Some((status, message)) => (status.as_str(), message.as_str().filter(|message| !message.is_empty())),
        None => (state.as_str().unwrap_or_default(), None),
    };
    let message = message.map(|message| format!("\n{message}")).unwrap_or_default();
    format!("{id}: {}{message}", camel(status))
}

/// A rollout names a path by its `file:` URI.
fn path_of(uri: &str) -> String {
    match uri.strip_prefix("file://") {
        Some(path) => percent_decode_str(path).decode_utf8_lossy().into_owned(),
        None => uri.to_owned(),
    }
}

/// The app-server's spelling of a name in a rollout.
fn camel(name: &str) -> String {
    let mut words = name.split('_');
    let first = words.next().unwrap_or_default().to_owned();
    words.fold(first, |name, word| {
        let mut letters = word.chars();
        name + &letters.next().map(|first| first.to_ascii_uppercase()).into_iter().chain(letters).collect::<String>()
    })
}

fn shorten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= TITLE_CAP {
        return text;
    }
    text.chars().take(TITLE_CAP - 1).chain(['…']).collect()
}

/// `raw` JSON over lines, its fields in the order they came.
fn pretty(raw: &RawValue) -> String {
    let raw = raw.get();
    let (mut shown, mut depth, mut quoted, mut escaped) = (String::with_capacity(raw.len()), 0, false, false);
    let mut rest = raw.chars().peekable();
    let line = |shown: &mut String, depth: usize| {
        shown.push('\n');
        shown.extend(std::iter::repeat_n("  ", depth));
    };
    while let Some(next) = rest.next() {
        if quoted {
            shown.push(next);
            quoted = escaped || next != '"';
            escaped = !escaped && next == '\\';
            continue;
        }
        match next {
            '{' | '[' => {
                shown.push(next);
                while rest.next_if(|next| next.is_ascii_whitespace()).is_some() {}
                if let Some(close) = rest.next_if(|next| matches!(next, '}' | ']')) {
                    shown.push(close);
                } else {
                    depth += 1;
                    line(&mut shown, depth);
                }
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                line(&mut shown, depth);
                shown.push(next);
            }
            ',' => {
                shown.push(next);
                line(&mut shown, depth);
            }
            ':' => shown.push_str(": "),
            next if next.is_ascii_whitespace() => {}
            next => {
                quoted = next == '"';
                shown.push(next);
            }
        }
    }
    shown
}
