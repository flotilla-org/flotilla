//! An OpenCode session's log as conversation events, showing each message as `fearnought/feeders/acp`
//! shows what OpenCode tells of it.
//!
//! An event's `seq` is `(offset + unit) * SLOTS + slot`: where its line starts, the part of the
//! message it is of, and a slot fixed by what the event is. A part takes more than one byte, so a
//! line's never reach the next one's.
//!
//! A subagent's messages are in its parent's log, and not shown in its parent's conversation. Nor is
//! the start or end of a turn a reading began inside.

use std::collections::BTreeMap;

use conversation_events::{
    Custom, Event, Origin, OriginKind, Outcome, ReasoningMessageContent, ReasoningMessageEnd, ReasoningMessageStart, Role, RunError,
    RunFinished, RunStarted, StateSnapshot, TextMessageContent, TextMessageEnd, TextMessageStart, ToolCallArgs, ToolCallEnd,
    ToolCallResult, ToolCallStart, ToolKind, ToolStatus, Truncated, ANSI, COMPACTION, DIFF, PLAIN, STATUS, STATUS_IDLE, STATUS_RUNNING,
};
use flotilla_agent_connector::{Conversation, Start, ThreadId, Translate, OUTPUT_CAP};
use serde_json::{json, Value};

const SLOTS: u64 = 16;
const RUN_FINISHED: u64 = 1;
const RUN_STARTED: u64 = 2;
/// The first of an item's events: it has four at most.
const ITEM: u64 = 3;
const STATUS_CHANGED: u64 = 7;

pub(crate) struct Log;

impl Conversation for Log {
    fn start(&self, line: &[u8]) -> Option<Start> {
        let line = own(line)?;
        if line["turn"] == true {
            return Some(Start::Turn);
        }
        if line["missing"].is_string() {
            return Some(Start::Message("missing".to_owned()));
        }
        let message = &line["message"];
        let shown = matches!(message["type"].as_str()?, "user" | "assistant" | "synthetic" | "compaction");
        (shown || line["cutOff"].is_string()).then(|| Start::Message(text(&message["id"]).to_owned()))
    }

    fn translate(&self, thread: &ThreadId) -> Box<dyn Translate> {
        Box::new(Thread { id: thread.to_string(), line: 0, unit: 0, run: None, busy: None, events: Vec::new() })
    }

    fn byte_of(&self, seq: u64) -> u64 {
        seq / SLOTS
    }

    fn seq_at(&self, offset: u64) -> u64 {
        offset * SLOTS + 1
    }
}

/// A line of the session's own, not of a subagent's.
fn own(line: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Value>(line).ok().filter(|line| line["parent"].is_null())
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

struct Thread {
    id: String,
    /// Where the line being read starts, and the part of it.
    line: u64,
    unit: u64,
    /// The turn under way that the reading saw start.
    run: Option<String>,
    /// Whether a turn is under way, once a line has said.
    busy: Option<bool>,
    events: Vec<Event>,
}

impl Translate for Thread {
    fn line(&mut self, offset: u64, line: &[u8]) -> Vec<Event> {
        (self.line, self.unit) = (offset, 0);
        let Some(line) = own(line) else { return Vec::new() };
        if let Some(why) = line["missing"].as_str() {
            self.notice(&format!("missing-{offset}"), why);
            self.cut_off();
        }
        let message = &line["message"];
        let id = text(&message["id"]);
        if line["turn"] == true {
            self.finish(Ended::Interrupted);
            self.run = Some(id.to_owned());
            self.push(RUN_STARTED, |thread_id, seq| {
                Event::RunStarted(RunStarted { thread_id, seq, run_id: id.to_owned(), ..RunStarted::default() })
            });
        }
        match text(&message["type"]) {
            "user" => self.message(Role::User, id, text(&message["text"]), None),
            "synthetic" => self.notice(id, text(&message["text"])),
            "assistant" => self.assistant(id, message),
            "compaction" if message["status"] == "completed" => self.push(ITEM, |thread_id, seq| {
                Event::Custom(Custom { thread_id, seq, name: COMPACTION.to_owned(), value: json!({"summary": message["summary"]}) })
            }),
            "idle" => {
                self.finish(match text(&message["outcome"]) {
                    "interrupted" => Ended::Interrupted,
                    "failed" => Ended::Failed(&message["error"]),
                    _ => Ended::Completed,
                });
                self.status(false);
                return std::mem::take(&mut self.events);
            }
            _ if line["cutOff"].is_null() => return std::mem::take(&mut self.events),
            _ => {}
        }
        // One found late says nothing of now.
        let late = line.get("after").is_some();
        if let Some(why) = line["cutOff"].as_str() {
            self.unit += 1;
            self.notice(&format!("{id}-cut-off"), why);
            if !late {
                self.cut_off();
            }
        } else if !late {
            self.status(true);
        }
        std::mem::take(&mut self.events)
    }

    fn flush(&mut self) -> Vec<Event> {
        Vec::new()
    }

    fn end(&mut self, len: u64) -> Vec<Event> {
        (self.line, self.unit) = (len, 0);
        self.finish(Ended::Interrupted);
        self.status(false);
        std::mem::take(&mut self.events)
    }

    fn held(&self) -> usize {
        let run = self.run.as_ref().map_or(0, String::capacity);
        size_of::<Self>() + self.id.capacity() + run + self.events.capacity() * size_of::<Event>()
    }
}

enum Ended<'a> {
    Completed,
    Interrupted,
    Failed(&'a Value),
}

impl Thread {
    fn push(&mut self, slot: u64, event: impl FnOnce(String, u64) -> Event) {
        self.events.push(event(self.id.clone(), (self.line + self.unit) * SLOTS + slot));
    }

    fn finish(&mut self, end: Ended) {
        let Some(run_id) = self.run.take() else { return };
        self.push(RUN_FINISHED, |thread_id, seq| match end {
            Ended::Failed(error) => {
                let message = error["message"].as_str().unwrap_or("the turn failed").to_owned();
                Event::RunError(RunError { thread_id, seq, message, code: error["type"].as_str().map(str::to_owned), resets_at: None })
            }
            _ => {
                let outcome = matches!(end, Ended::Interrupted).then_some(Outcome::Cancelled);
                Event::RunFinished(RunFinished { thread_id, seq, run_id, result: None, outcome })
            }
        });
    }

    /// The turn under way, which has no more to it than the notice just shown.
    fn cut_off(&mut self) {
        self.unit += 1;
        self.finish(Ended::Interrupted);
        self.status(false);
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

    fn notice(&mut self, id: &str, text: &str) {
        let origin = Origin { kind: OriginKind::Other("harness".to_owned()), fields: BTreeMap::new() };
        self.message(Role::System, id, text, Some(origin));
    }

    fn assistant(&mut self, message_id: &str, message: &Value) {
        for part in message["content"].as_array().into_iter().flatten() {
            let id = if self.unit == 0 { message_id.to_owned() } else { format!("{message_id}/{}", self.unit) };
            match text(&part["type"]) {
                "text" if !text(&part["text"]).is_empty() => self.message(Role::Assistant, &id, text(&part["text"]), None),
                "reasoning" if !text(&part["text"]).is_empty() => self.reasoning(&id, text(&part["text"])),
                "tool" => self.call(part),
                _ => {}
            }
            self.unit += 1;
        }
    }

    fn reasoning(&mut self, message_id: &str, text: &str) {
        let id = || message_id.to_owned();
        self.push(ITEM, |thread_id, seq| {
            Event::ReasoningMessageStart(ReasoningMessageStart { thread_id, seq, message_id: id(), role: None })
        });
        self.push(ITEM + 1, |thread_id, seq| {
            Event::ReasoningMessageContent(ReasoningMessageContent { thread_id, seq, message_id: id(), delta: text.to_owned() })
        });
        self.push(ITEM + 2, |thread_id, seq| Event::ReasoningMessageEnd(ReasoningMessageEnd { thread_id, seq, message_id: id() }));
    }

    fn call(&mut self, part: &Value) {
        let (name, state) = (text(&part["name"]), &part["state"]);
        let kind = match name {
            "shell" => ToolKind::Shell,
            "edit" | "patch" | "write" => ToolKind::Edit,
            "read" => ToolKind::Read,
            "grep" | "glob" => ToolKind::Search,
            "webfetch" => ToolKind::Web,
            "subagent" => ToolKind::Agent,
            _ => ToolKind::Other,
        };
        let title = Some(state["input"]["command"].as_str().filter(|_| kind == ToolKind::Shell).unwrap_or(name).to_owned());
        let status = match text(&state["status"]) {
            "completed" => ToolStatus::Ok,
            _ if state["error"]["type"] == "aborted" => ToolStatus::Cancelled,
            _ => ToolStatus::Failed,
        };
        let joined = |values: &Value, field: &str| {
            let texts = values.as_array().into_iter().flatten().filter_map(|value| value[field].as_str());
            texts.collect::<Vec<_>>().join("\n")
        };
        let patches = joined(&state["metadata"]["files"], "patch");
        let (media_type, mut content) = if status == ToolStatus::Ok && !patches.is_empty() {
            (DIFF, patches)
        } else {
            let told = [joined(&state["content"], "text"), text(&state["error"]["message"]).to_owned()];
            let told = told.into_iter().filter(|told| !told.is_empty()).collect::<Vec<_>>().join("\n");
            (if kind == ToolKind::Shell { ANSI } else { PLAIN }, told)
        };
        let id = || text(&part["id"]).to_owned();
        self.push(ITEM, |thread_id, seq| {
            Event::ToolCallStart(ToolCallStart {
                thread_id,
                seq,
                tool_call_id: id(),
                tool_call_name: name.to_owned(),
                parent_message_id: None,
                title,
                kind: Some(kind),
                timestamp: part["time"]["created"].as_u64(),
            })
        });
        let input = if state["input"].is_object() { state["input"].to_string() } else { "{}".to_owned() };
        self.push(ITEM + 1, |thread_id, seq| Event::ToolCallArgs(ToolCallArgs { thread_id, seq, tool_call_id: id(), delta: input }));
        self.push(ITEM + 2, |thread_id, seq| {
            Event::ToolCallEnd(ToolCallEnd { thread_id, seq, tool_call_id: id(), title: None, kind: None })
        });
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
                status: Some(status),
                media_type: Some(media_type.to_owned()),
                truncated,
                ..ToolCallResult::default()
            })
        });
    }
}
