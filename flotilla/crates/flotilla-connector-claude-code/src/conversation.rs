//! A Claude Code transcript as conversation events: what
//! `fearnought/feeders/claude-log/claude-to-events.py` makes of one, over the same recordings, read
//! from any turn or message rather than only from the start.
//!
//! An event's `seq` is `(offset + unit) * SLOTS + slot`: where its line starts, the content block
//! it is of within the line, and a slot fixed by what the event is. A block takes more than one
//! byte, so a line's never reach the next one's; one past 2^53 would need a 512 TiB transcript.
//!
//! What a reading that began partway cannot know is left out rather than guessed:
//! - the `checklist` and `tasks` documents, which add up every call since the start;
//! - the start and end of the run it began inside.

use std::collections::{BTreeMap, HashMap};

use conversation_events::{
    Custom, Event, Origin, ReasoningMessageContent, ReasoningMessageEnd, ReasoningMessageStart, Role, RunFinished, RunStarted,
    StateSnapshot, TextMessageContent, TextMessageEnd, TextMessageStart, ToolCallArgs, ToolCallEnd, ToolCallResult, ToolCallStart,
    ToolKind, ToolStatus, Truncated, ANSI, COMPACTION, DIFF, PLAIN, STATUS, STATUS_IDLE, STATUS_RUNNING,
};
use flotilla_agent_connector::{shorten, Conversation, Start, ThreadId, Translate, OUTPUT_CAP};
use rigging_alloc::held::HeapBytes;
use serde::{
    de::{MapAccess, Visitor},
    Deserialize, Deserializer,
};
use serde_json::{json, value::RawValue, Map, Value};

const SLOTS: u64 = 16;
const RUN_FINISHED: u64 = 1;
const RUN_STARTED: u64 = 2;
/// The first of an item's events: it has three at most.
const ITEM: u64 = 3;
const STATUS_CHANGED: u64 = 6;

/// Base64 cut short does not decode: an image is whole, or replaced by a marker.
const IMAGE_CAP: usize = 4 * 1024 * 1024;

/// The names of [`Custom`] events a view draws.
const COMMAND: &str = "command";
const IMAGE: &str = "image";

/// Written as a call's result, or as a line of its own, when the user interrupts.
const INTERRUPTED: [&str; 2] = ["[Request interrupted", "[Tool call interrupted"];
const SKILL_BASE: &str = "Base directory for this skill:";
const COMMAND_TAGS: [&str; 2] = ["command-name", "command-message"];
/// What a command Claude Code ran itself printed: no turn follows it.
const COMMAND_OUTPUT_TAGS: [&str; 2] = ["local-command-stdout", "local-command-stderr"];
const NOTICE_TAGS: [&str; 8] = [
    "system-reminder",
    "ci-monitor-event",
    "side-sessions-event",
    "local-command-caveat",
    COMMAND_OUTPUT_TAGS[0],
    COMMAND_OUTPUT_TAGS[1],
    "cross-session-message",
    "agent-message",
];

pub(crate) struct Transcript;

impl Conversation for Transcript {
    fn start(&self, line: &[u8]) -> Option<Start> {
        let record = serde_json::from_slice::<Value>(line).ok()?;
        match record["type"].as_str()? {
            "user" => opens_turn(&record, &UserContent::of(&record)).then_some(Start::Turn),
            "assistant" => message_id(&record).map(|id| Start::Message(id.to_owned())),
            _ => None,
        }
    }

    fn translate(&self, thread: &ThreadId) -> Box<dyn Translate> {
        Box::new(Thread {
            id: thread.to_string(),
            line: 0,
            unit: 0,
            began: false,
            run: Run::Unknown,
            cancelled: false,
            calls: Vec::new(),
            blocks: HashMap::new(),
            compaction: None,
            busy: None,
            events: Vec::new(),
        })
    }

    fn byte_of(&self, seq: u64) -> u64 {
        seq / SLOTS
    }

    fn seq_at(&self, offset: u64) -> u64 {
        offset * SLOTS + 1
    }
}

/// The run a line is in.
enum Run {
    /// The reading began inside it.
    Unknown,
    None,
    Open(String),
}

/// A compaction's boundary, held until the summary written right after it.
struct Compaction {
    offset: u64,
    run: String,
    value: Map<String, Value>,
}

struct Thread {
    id: String,
    /// Where the line being read starts, and the block of it.
    line: u64,
    unit: u64,
    began: bool,
    run: Run,
    cancelled: bool,
    /// The calls with no result yet: id and tool.
    calls: Vec<(String, String)>,
    /// Text and reasoning blocks seen of each of the agent's messages, which is split over lines.
    blocks: HashMap<String, u64>,
    compaction: Option<Compaction>,
    /// Whether a turn is under way, once a line has said.
    busy: Option<bool>,
    events: Vec<Event>,
}

impl Translate for Thread {
    fn line(&mut self, offset: u64, line: &[u8]) -> Vec<Event> {
        (self.line, self.unit) = (offset, 0);
        if !std::mem::replace(&mut self.began, true) && offset == 0 {
            self.run = Run::None;
        }
        let Ok(record) = serde_json::from_slice::<Value>(line) else { return Vec::new() };
        if !record.is_object() {
            return Vec::new();
        }
        let kind = record["type"].as_str().unwrap_or_default();
        if !(kind == "user" && record["isCompactSummary"] == true) {
            self.compacted(None);
        }
        match kind {
            "user" => self.user(&record),
            "assistant" => self.assistant(&record, line),
            // Typed while a turn ran, and folded into it.
            "attachment" if record["attachment"]["type"] == "queued_command" => {
                let attachment = &record["attachment"];
                self.content(&record, &attachment["origin"], &classified(&record, &attachment["origin"], &attachment["prompt"]));
            }
            "system" if record["subtype"] == "compact_boundary" => {
                let told = |key: &str| Some((key.to_owned(), record["compactMetadata"].get(key)?.clone()));
                let value = ["trigger", "preTokens"].into_iter().filter_map(told).collect();
                self.compaction = Some(Compaction { offset, run: self.run_of(&record), value });
            }
            _ => {}
        }
        std::mem::take(&mut self.events)
    }

    fn flush(&mut self) -> Vec<Event> {
        self.compacted(None);
        std::mem::take(&mut self.events)
    }

    fn end(&mut self, len: u64) -> Vec<Event> {
        self.compacted(None);
        (self.line, self.unit) = (len, 0);
        for (id, _) in std::mem::take(&mut self.calls) {
            self.cancelled = true;
            self.push(ITEM, |thread_id, seq| {
                Event::ToolCallResult(ToolCallResult {
                    thread_id,
                    seq,
                    message_id: format!("{id}-result"),
                    tool_call_id: id,
                    status: Some(ToolStatus::Cancelled),
                    media_type: Some(PLAIN.to_owned()),
                    ..ToolCallResult::default()
                })
            });
            self.unit += 1;
        }
        self.finish_run();
        self.status(false);
        std::mem::take(&mut self.events)
    }

    /// But for a compaction's boundary, held for one line.
    fn held(&self) -> usize {
        let run = if let Run::Open(run) = &self.run { run.capacity() } else { 0 };
        let seen = self.calls.heap_bytes() + self.blocks.heap_bytes();
        size_of::<Self>() + self.id.capacity() + run + seen + self.events.capacity() * size_of::<Event>()
    }
}

impl Thread {
    fn push(&mut self, slot: u64, event: impl FnOnce(String, u64) -> Event) {
        self.events.push(event(self.id.clone(), (self.line + self.unit) * SLOTS + slot));
    }

    fn run_of(&self, record: &Value) -> String {
        record["uuid"].as_str().map_or_else(|| format!("{}-run{}", self.id, self.line), str::to_owned)
    }

    fn finish_run(&mut self) {
        let cancelled = std::mem::take(&mut self.cancelled);
        if let Run::Open(run_id) = std::mem::replace(&mut self.run, Run::None) {
            let outcome = cancelled.then_some(conversation_events::Outcome::Cancelled);
            self.push(RUN_FINISHED, |thread_id, seq| Event::RunFinished(RunFinished { thread_id, seq, run_id, result: None, outcome }));
        }
    }

    fn ensure_run(&mut self, run_id: impl FnOnce(&Self) -> String) {
        if let Run::None = self.run {
            let run_id = run_id(self);
            self.run = Run::Open(run_id.clone());
            self.push(RUN_STARTED, |thread_id, seq| Event::RunStarted(RunStarted { thread_id, seq, run_id, ..RunStarted::default() }));
        }
    }

    /// Says when a turn starts and ends: a run is open until the next one starts, however long the
    /// agent has been idle.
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

    fn custom(&mut self, name: &str, value: Value) {
        self.push(ITEM, |thread_id, seq| Event::Custom(Custom { thread_id, seq, name: name.to_owned(), value }));
    }

    /// Emits a compaction held back, at its boundary's line.
    fn compacted(&mut self, summary: Option<&str>) {
        let Some(Compaction { offset, run, mut value }) = self.compaction.take() else { return };
        value.extend(summary.map(|summary| ("summary".to_owned(), Value::from(summary))));
        let here = (std::mem::replace(&mut self.line, offset), std::mem::take(&mut self.unit));
        self.ensure_run(|_| run);
        self.custom(COMPACTION, Value::Object(value));
        (self.line, self.unit) = here;
    }

    fn user(&mut self, record: &Value) {
        let content = UserContent::of(record);
        for block in &content.results {
            self.result(record, block);
        }
        if opens_turn(record, &content) {
            self.finish_run();
        }
        self.content(record, &record["origin"], &content.blocks);
    }

    fn content(&mut self, record: &Value, origin: &Value, blocks: &[(Class, &Value)]) {
        let message_id = record["uuid"].as_str().map_or_else(|| format!("{}-m{}", self.id, self.line), str::to_owned);
        for (class, block) in blocks {
            let text = block.as_str().or_else(|| block["text"].as_str()).unwrap_or_default();
            if *class == Class::Compaction && self.compaction.is_some() {
                self.compacted(Some(text));
                self.unit += 1;
                continue;
            }
            self.ensure_run(|thread| thread.run_of(record));
            if *class == Class::Image {
                if let Some((media_type, data)) = image_of(block) {
                    self.image("messageId", &message_id, media_type, data);
                }
                self.status(true);
                self.unit += 1;
                continue;
            }
            // A record's blocks share its id: later ones are numbered.
            let id = self.block_id(&message_id);
            let tag = leading_tag(text);
            match class {
                Class::Prompt => {
                    let inner = crate::unpasted(text);
                    let inner = if inner.len() < text.len() { inner.trim_matches('\n') } else { text };
                    self.message(Role::User, &id, inner, None);
                }
                Class::Sdk => {
                    let origin = attribution(&json!({"kind": "sdk", "name": "Flotilla"}), []);
                    self.message(Role::System, &id, text, Some(origin));
                }
                Class::Notification => {
                    let bare = json!({"kind": "task-notification"});
                    let from = if origin["kind"] == "task-notification" { origin } else { &bare };
                    let origin = attribution(from, [("toolCallId", tag_value(text, "tool-use-id"))]);
                    self.message(Role::System, &id, text, Some(origin));
                }
                Class::Peer => self.message(Role::System, &id, text, Some(attribution(origin, []))),
                Class::Notice | Class::Interrupt => {
                    let interrupt = *class == Class::Interrupt;
                    let tag = if interrupt { Some("interrupt") } else { tag };
                    self.message(Role::System, &id, text, Some(attribution(&json!({"kind": "harness"}), [("tag", tag)])));
                    self.cancelled |= interrupt;
                }
                Class::Command => {
                    let name =
                        tag_value(text, "command-name").filter(|name| !name.is_empty()).or_else(|| tag_value(text, "command-message"));
                    let name = name.unwrap_or_default().trim_start_matches('/');
                    self.custom(COMMAND, json!({"name": name, "args": tag_value(text, "command-args"), "body": text}));
                }
                Class::Expansion => {
                    let path = text[SKILL_BASE.len()..].lines().next().unwrap_or_default().trim();
                    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
                    let mut value = json!({"name": name, "body": text});
                    if let Some(call) = record["sourceToolUseID"].as_str() {
                        value["toolCallId"] = call.into();
                    }
                    self.custom(COMMAND, value);
                }
                Class::Compaction => self.custom(COMPACTION, json!({"summary": text})),
                Class::Image => {}
            }
            match class {
                Class::Interrupt => self.status(false),
                Class::Notice if tag.is_some_and(|tag| COMMAND_OUTPUT_TAGS.contains(&tag)) => self.status(false),
                Class::Notice | Class::Expansion | Class::Compaction => {}
                _ => self.status(true),
            }
            self.unit += 1;
        }
    }

    fn assistant(&mut self, record: &Value, line: &[u8]) {
        let message_id = message_id(record).map_or_else(|| format!("{}-m{}", self.id, self.line), str::to_owned);
        // A turn goes on after a call; any other reason a message stopped for ended it.
        let going = matches!(record["message"]["stop_reason"].as_str(), None | Some("tool_use" | "pause_turn"));
        let content = &record["message"]["content"];
        if let Some(text) = content.as_str() {
            self.said(record, &message_id, text);
            return self.status(going);
        }
        let mut inputs = None;
        for (index, block) in content.as_array().into_iter().flatten().enumerate() {
            self.unit = index as u64;
            match block["type"].as_str() {
                Some("text") => self.said(record, &message_id, block["text"].as_str().unwrap_or_default()),
                Some("thinking") => {
                    let Some(thinking) = block["thinking"].as_str().filter(|thinking| !thinking.trim().is_empty()) else { continue };
                    self.ensure_run(|thread| thread.run_of(record));
                    let id = self.block_id(&format!("{message_id}.reasoning"));
                    let id = || id.clone();
                    self.push(ITEM, |thread_id, seq| {
                        Event::ReasoningMessageStart(ReasoningMessageStart { thread_id, seq, message_id: id(), role: None })
                    });
                    self.push(ITEM + 1, |thread_id, seq| {
                        Event::ReasoningMessageContent(ReasoningMessageContent {
                            thread_id,
                            seq,
                            message_id: id(),
                            delta: thinking.to_owned(),
                        })
                    });
                    self.push(ITEM + 2, |thread_id, seq| {
                        Event::ReasoningMessageEnd(ReasoningMessageEnd { thread_id, seq, message_id: id() })
                    });
                }
                Some("tool_use") => {
                    let Some(id) = block["id"].as_str() else { continue };
                    self.ensure_run(|thread| thread.run_of(record));
                    let inputs = inputs.get_or_insert_with(|| inputs_of(line));
                    let input = inputs.get(index).copied().flatten().filter(|_| block["input"].is_object());
                    self.call(&message_id, id, block["name"].as_str().unwrap_or_default(), input.map_or("{}", RawValue::get));
                }
                _ => continue,
            }
            self.status(going);
        }
    }

    fn said(&mut self, record: &Value, message_id: &str, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        self.ensure_run(|thread| thread.run_of(record));
        let id = self.block_id(message_id);
        self.message(Role::Assistant, &id, text, None);
    }

    fn block_id(&mut self, base: &str) -> String {
        let seen = self.blocks.entry(base.to_owned()).or_default();
        let nth = std::mem::replace(seen, *seen + 1);
        if nth == 0 {
            base.to_owned()
        } else {
            format!("{base}.{nth}")
        }
    }

    fn call(&mut self, message_id: &str, call: &str, tool: &str, input: &str) {
        self.calls.push((call.to_owned(), tool.to_owned()));
        let id = || call.to_owned();
        let title = title_of(tool, &serde_json::from_str::<Fields>(input).unwrap_or_default().0);
        self.push(ITEM, |thread_id, seq| {
            Event::ToolCallStart(ToolCallStart {
                thread_id,
                seq,
                tool_call_id: id(),
                tool_call_name: tool.to_owned(),
                parent_message_id: Some(message_id.to_owned()),
                title: Some(title),
                kind: Some(kind_of(tool)),
                timestamp: None,
            })
        });
        self.push(ITEM + 1, |thread_id, seq| {
            Event::ToolCallArgs(ToolCallArgs { thread_id, seq, tool_call_id: id(), delta: input.to_owned() })
        });
        self.push(ITEM + 2, |thread_id, seq| {
            Event::ToolCallEnd(ToolCallEnd { thread_id, seq, tool_call_id: id(), title: None, kind: None })
        });
    }

    /// A call's result, sent though its call is further back than the reading began: a reader keeps
    /// it for the page that has the call.
    fn result(&mut self, record: &Value, block: &Value) {
        let content = &block["content"];
        let images = images_of(content);
        let unit = self.unit;
        // Counted whatever is sent, so what follows is numbered the same.
        self.unit += 1 + images.len() as u64;
        let Some(id) = block["tool_use_id"].as_str() else { return };
        let after = std::mem::replace(&mut self.unit, unit);
        let tool = self.calls.iter().position(|(call, _)| call == id).map(|at| self.calls.remove(at).1);
        let side = &record["toolUseResult"];
        let mut text = result_text(content);
        let failed = !matches!(block["is_error"], Value::Null | Value::Bool(false));
        let cancelled = side["interrupted"] == true || (failed && INTERRUPTED.iter().any(|marker| text.starts_with(marker)));
        self.cancelled |= cancelled;
        let status = match (cancelled, failed) {
            (true, _) => ToolStatus::Cancelled,
            (_, true) => ToolStatus::Failed,
            _ => ToolStatus::Ok,
        };
        let shown = match images.as_slice() {
            [image] if text.is_empty() => Some(*image),
            _ => None,
        };
        let (mut media_type, mut structured) = (PLAIN, None);
        // Only a shell's result has an output, where the call that would say so is further back.
        if tool.as_deref() == Some("Bash") || (tool.is_none() && side["stdout"].is_string()) {
            media_type = ANSI;
        } else if let Some(hunks) = side["structuredPatch"].as_array().filter(|hunks| !hunks.is_empty() && shown.is_none()) {
            let path = side["filePath"].as_str().unwrap_or_default();
            (media_type, text) = (DIFF, unified_diff(path, hunks));
            // They repeat the diff, so they go only with a whole one.
            structured = (text.len() <= OUTPUT_CAP).then(|| json!({"filePath": path, "hunks": hunks}));
        }
        let (media_type, (content, truncated)) = match shown {
            Some((media_type, data)) => (media_type, self.capped_image(data)),
            None => (media_type, spilled(&text).unwrap_or_else(|| self.capped(&text))),
        };
        self.push(ITEM, |thread_id, seq| {
            Event::ToolCallResult(ToolCallResult {
                thread_id,
                seq,
                message_id: format!("{id}-result"),
                tool_call_id: id.to_owned(),
                content,
                status: Some(status),
                media_type: Some(media_type.to_owned()),
                structured,
                truncated,
                ..ToolCallResult::default()
            })
        });
        self.status(true);
        for (media_type, data) in images.into_iter().filter(|_| shown.is_none()) {
            self.unit += 1;
            self.image("toolCallId", id, media_type, data);
        }
        self.unit = after;
    }

    fn image(&mut self, of: &str, id: &str, media_type: &str, data: &str) {
        let (data, truncated) = self.capped_image(data);
        self.custom(IMAGE, json!({of: id, "mediaType": media_type, "data": data, "truncated": truncated}));
    }

    /// Where in the transcript what was cut can be read whole.
    fn truncated(&self, total: usize) -> Option<Truncated> {
        Some(Truncated { total_bytes: total as u64, reference: format!("{}.jsonl@{}", self.id, self.line) })
    }

    fn capped_image(&self, data: &str) -> (String, Option<Truncated>) {
        if data.len() <= IMAGE_CAP {
            return (data.to_owned(), None);
        }
        (String::new(), self.truncated(data.len()))
    }

    fn capped(&self, text: &str) -> (String, Option<Truncated>) {
        if text.len() <= OUTPUT_CAP {
            return (text.to_owned(), None);
        }
        (text[..text.floor_char_boundary(OUTPUT_CAP)].to_owned(), self.truncated(text.len()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Prompt,
    /// One of Flotilla's own probes, which runs through the SDK.
    Sdk,
    Notification,
    Peer,
    Command,
    Expansion,
    Notice,
    Interrupt,
    Compaction,
    Image,
}

/// What a `user` line carries: results of calls, and the blocks written to the agent.
struct UserContent<'a> {
    results: Vec<&'a Value>,
    blocks: Vec<(Class, &'a Value)>,
}

impl<'a> UserContent<'a> {
    fn of(record: &'a Value) -> Self {
        let content = &record["message"]["content"];
        let results = content.as_array().into_iter().flatten().filter(|block| block["type"] == "tool_result").collect();
        Self { results, blocks: classified(record, &record["origin"], content) }
    }
}

/// Whether a line starts a turn: something for the agent to answer came on its own.
fn opens_turn(record: &Value, content: &UserContent) -> bool {
    let opener =
        |class: Class| matches!(class, Class::Prompt | Class::Sdk | Class::Notification | Class::Peer | Class::Command | Class::Image);
    content.results.is_empty() && record["isMeta"] != true && content.blocks.iter().any(|(class, _)| opener(*class))
}

fn classified<'a>(record: &Value, origin: &Value, content: &'a Value) -> Vec<(Class, &'a Value)> {
    if let Some(text) = content.as_str() {
        return if text.trim().is_empty() { Vec::new() } else { vec![(class_of(text, record, origin), content)] };
    }
    let class = |block: &'a Value| match block["type"].as_str() {
        Some("text") => {
            let text = block["text"].as_str().filter(|text| !text.trim().is_empty())?;
            Some((class_of(text, record, origin), block))
        }
        _ => image_of(block).map(|_| (Class::Image, block)),
    };
    content.as_array().into_iter().flatten().filter_map(class).collect()
}

/// What a block of text is: by who sent it, then whether the harness wrote it, then its tag. One
/// line can hold a prompt and a reminder.
fn class_of(text: &str, record: &Value, origin: &Value) -> Class {
    let from = origin["kind"].as_str().filter(|kind| !kind.is_empty());
    let tag = leading_tag(text).unwrap_or_default();
    if record["isCompactSummary"] == true {
        Class::Compaction
    } else if INTERRUPTED.iter().any(|marker| text.trim_start().starts_with(marker)) {
        Class::Interrupt
    } else if from == Some("task-notification") || tag == "task-notification" {
        Class::Notification
    } else if from.is_some_and(|from| from != "human") {
        // Attributed to its sender whatever it holds.
        Class::Peer
    } else if COMMAND_TAGS.contains(&tag) {
        Class::Command
    } else if record["isMeta"] == true {
        if text.starts_with(SKILL_BASE) {
            Class::Expansion
        } else {
            Class::Notice
        }
    } else if NOTICE_TAGS.contains(&tag) {
        Class::Notice
    } else if from.is_none() && record["entrypoint"] == "sdk-cli" {
        Class::Sdk
    } else {
        Class::Prompt
    }
}

fn message_id(record: &Value) -> Option<&str> {
    record["message"]["id"].as_str().or_else(|| record["uuid"].as_str())
}

fn kind_of(tool: &str) -> ToolKind {
    match tool {
        "Bash" => ToolKind::Shell,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ToolKind::Edit,
        "Read" => ToolKind::Read,
        "Grep" | "Glob" => ToolKind::Search,
        "Agent" | "Task" => ToolKind::Agent,
        "WebFetch" | "WebSearch" => ToolKind::Web,
        _ if tool.starts_with("mcp__") => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

fn title_of(tool: &str, input: &[(String, Value)]) -> String {
    let field = |name: &str| input.iter().find(|(key, _)| key == name).and_then(|(_, value)| value.as_str());
    let written = |text: &&str| !text.trim().is_empty();
    let told = match tool {
        "Bash" => field("description").filter(written).or_else(|| field("command").filter(written)),
        "Read" | "Write" | "Edit" | "MultiEdit" => field("file_path"),
        "NotebookEdit" => field("notebook_path"),
        "Grep" | "Glob" => field("pattern"),
        "Agent" | "Task" => field("description"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Skill" => field("skill"),
        _ => None,
    };
    if let Some(title) = told {
        return shorten(title);
    }
    if let Some(name) = tool.strip_prefix("mcp__") {
        return match name.split_once("__") {
            Some((server, tool)) if !tool.is_empty() => format!("{server}: {tool}"),
            Some((server, _)) => server.to_owned(),
            None => name.to_owned(),
        };
    }
    input.iter().find_map(|(_, value)| value.as_str().filter(written)).map_or_else(|| tool.to_owned(), shorten)
}

fn unified_diff(path: &str, hunks: &[Value]) -> String {
    let mut diff = format!("--- {path}\n+++ {path}\n");
    for hunk in hunks {
        let at = |key: &str| hunk[key].as_u64().unwrap_or_default();
        diff += &format!("@@ -{},{} +{},{} @@\n", at("oldStart"), at("oldLines"), at("newStart"), at("newLines"));
        for line in hunk["lines"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            diff += line;
            diff.push('\n');
        }
    }
    diff
}

fn result_text(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.to_owned();
    }
    let texts = content.as_array().into_iter().flatten().filter(|block| block["type"] == "text");
    texts.map(|block| block["text"].as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n")
}

fn image_of(block: &Value) -> Option<(&str, &str)> {
    let source = &block["source"];
    let image = block["type"] == "image" && source["type"] == "base64";
    image.then(|| Some((source["media_type"].as_str().unwrap_or("image/png"), source["data"].as_str()?))).flatten()
}

fn images_of(content: &Value) -> Vec<(&str, &str)> {
    content.as_array().into_iter().flatten().filter_map(image_of).collect()
}

/// A result Claude Code kept in a file beside the transcript, of which the transcript has the
/// start. The file is not shipped, so it is not read where it could be either.
fn spilled(text: &str) -> Option<(String, Option<Truncated>)> {
    let (_, told) = text.split_once("<persisted-output>")?;
    let (size, told) = told.trim_start().strip_prefix("Output too large (")?.split_once("). Full output saved to: ")?;
    let digits = size.trim_end_matches(|c: char| c.is_ascii_alphabetic()).trim_end();
    let unit = match size[digits.len()..].trim() {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        _ => return None,
    };
    let total_bytes = (digits.parse::<f64>().ok()? * unit) as u64;
    let path = told.split_whitespace().next()?;
    // `<session>/tool-results/<name>`, as it is under the project's directory.
    let kept: Vec<&str> = path.rsplitn(4, '/').take(3).collect();
    let reference = kept.into_iter().rev().collect::<Vec<_>>().join("/");
    Some((text.to_owned(), Some(Truncated { total_bytes, reference })))
}

/// The tag `text` opens with.
fn leading_tag(text: &str) -> Option<&str> {
    let (tag, _) = text.trim_start().strip_prefix('<')?.split_once('>')?;
    let named = tag.starts_with(|c: char| c.is_ascii_lowercase()) && tag.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'));
    named.then_some(tag)
}

fn tag_value<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    rest.split_once(&format!("</{tag}>")).map(|(value, _)| value.trim())
}

/// Who a message came from: the scalars its origin names, without the `body` the message repeats.
fn attribution<'a>(origin: &Value, extra: impl IntoIterator<Item = (&'a str, Option<&'a str>)>) -> Origin {
    let mut fields: BTreeMap<String, Value> = BTreeMap::new();
    for (key, value) in origin.as_object().into_iter().flatten() {
        if key != "body" && key != "kind" && matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
            fields.insert(key.clone(), value.clone());
        }
    }
    fields.extend(extra.into_iter().filter_map(|(key, value)| Some((key.to_owned(), value?.into()))));
    Origin { kind: origin["kind"].as_str().unwrap_or_default().to_owned().into(), fields }
}

/// Each content block's `input` as the line writes it, its fields in their order.
fn inputs_of(line: &[u8]) -> Vec<Option<&RawValue>> {
    #[derive(Deserialize)]
    struct Line<'a> {
        #[serde(borrow)]
        message: Message<'a>,
    }
    #[derive(Deserialize)]
    struct Message<'a> {
        #[serde(borrow)]
        content: Vec<Block<'a>>,
    }
    #[derive(Deserialize)]
    struct Block<'a> {
        #[serde(borrow, default)]
        input: Option<&'a RawValue>,
    }
    serde_json::from_slice::<Line>(line).map(|line| line.message.content.into_iter().map(|block| block.input).collect()).unwrap_or_default()
}

/// An object's fields in the order they are written.
#[derive(Default)]
struct Fields(Vec<(String, Value)>);

impl<'de> Deserialize<'de> for Fields {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> Visitor<'de> for Object {
            type Value = Fields;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Fields, M::Error> {
                let mut fields = Vec::new();
                while let Some(field) = map.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }
        deserializer.deserialize_map(Object)
    }
}
