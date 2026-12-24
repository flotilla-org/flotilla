//! A conversation as text: each item whole, once it completes.
use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use conversation_events::{Custom, Event, Interrupt, OriginKind, Outcome, Page, Role, ToolCallResult, ToolStatus, COMPACTION};
use serde_json::Value;

use crate::commands::questions::describe;

/// A tool's output past this many lines shows its first and last ones.
const FIRST_LINES: usize = 4;
const LAST_LINES: usize = 8;
const LINE_CHARS: usize = 200;
const MESSAGE_CHARS: usize = 3000;

/// The items a server counts for a page's limit.
fn starts_item(event: &Event) -> bool {
    matches!(event, Event::ToolCallStart(_) | Event::TextMessageStart(_) | Event::ReasoningMessageStart(_) | Event::Custom(_))
}

/// Cuts `page` to its newest `items`, as a long turn comes whole: returns the
/// events cut off, which name the calls whose results are kept.
pub fn cut_to(page: &mut Page, items: u32) -> Vec<Event> {
    let shown = |event: &Event| starts_item(event) && !matches!(event, Event::ReasoningMessageStart(_));
    let first = page.events.iter().enumerate().rev().filter(|(_, event)| shown(event)).nth(items as usize - 1);
    let Some((at, _)) = first else { return vec![] };
    let more = page.events[..at].iter().any(shown);
    if !more {
        return vec![];
    }
    let cut: Vec<Event> = page.events.drain(..at).collect();
    page.earlier_items += cut.iter().filter(|event| starts_item(event)).count() as u64;
    page.oldest_seq = page.events[0].seq();
    cut
}

struct Call {
    name: String,
    title: Option<String>,
    args: String,
}

impl Call {
    /// With its arguments, for whoever approves it: a title is the agent's own
    /// account of the call, and may leave out what matters.
    fn whole(&self) -> String {
        match &self.title {
            Some(_) if !self.args.is_empty() => format!("{}\n{}", self.line(), self.args),
            _ => format!("[{}] {}", self.name, self.args),
        }
    }

    fn line(&self) -> String {
        let title = self.title.as_deref().unwrap_or(&self.args);
        clip(&format!("[{}] {}", self.name, title.split_whitespace().collect::<Vec<_>>().join(" "))).into_owned()
    }
}

/// Turns events, in order, into text.
#[derive(Default)]
pub struct Transcript {
    full: bool,
    messages: Vec<(String, String, String)>,
    calls: HashMap<String, Call>,
    /// The calls with no result yet, oldest first.
    running: Vec<String>,
}

impl Transcript {
    /// Cut to a length for a reader with little room, or `full`.
    pub fn new(full: bool) -> Transcript {
        Transcript { full, ..Transcript::default() }
    }

    pub fn push(&mut self, event: &Event) -> String {
        let mut out = String::new();
        match event {
            Event::RunStarted(run) => {
                let ago = run.timestamp.map(|at| format!(", {}", ago(at))).unwrap_or_default();
                let answered = run.input.iter().flat_map(|input| &input.resume);
                let answers: Vec<String> = answered
                    .map(|entry| match &entry.payload {
                        Some(Value::Object(given)) => given.values().map(plain).collect::<Vec<_>>().join(", "),
                        _ => "dismissed".to_owned(),
                    })
                    .collect();
                if answers.is_empty() {
                    let _ = writeln!(out, "-- run{ago} --");
                } else {
                    let _ = writeln!(out, "-- answered: {}{ago} --", clean(&answers.join("; ")));
                }
            }
            Event::RunFinished(run) => match &run.outcome {
                Some(Outcome::Interrupt { interrupts }) => out.push_str(&self.waiting(interrupts)),
                Some(Outcome::Cancelled) => out.push_str("-- stopped --\n"),
                _ => {}
            },
            Event::RunError(error) => {
                let _ = writeln!(out, "-- failed: {} --", clean(&error.message));
            }
            Event::TextMessageStart(message) => {
                let who = match (&message.origin, message.role) {
                    (Some(origin), _) if origin.kind != OriginKind::Human => String::from(origin.kind.clone()),
                    (_, Role::User) => "user".to_owned(),
                    (_, Role::Assistant) => "agent".to_owned(),
                    _ => "system".to_owned(),
                };
                self.messages.push((message.message_id.clone(), who, String::new()));
            }
            Event::TextMessageContent(content) => {
                if let Some((_, _, text)) = self.messages.iter_mut().find(|(id, _, _)| *id == content.message_id) {
                    text.push_str(&content.delta);
                }
            }
            Event::TextMessageEnd(end) => {
                if let Some(at) = self.messages.iter().position(|(id, _, _)| *id == end.message_id) {
                    let (_, who, text) = self.messages.remove(at);
                    self.message(&mut out, &who, &text);
                }
            }
            Event::ToolCallStart(start) => {
                let call = Call { name: start.tool_call_name.clone(), title: start.title.clone(), args: String::new() };
                self.calls.insert(start.tool_call_id.clone(), call);
                self.running.push(start.tool_call_id.clone());
            }
            Event::ToolCallArgs(args) => {
                if let Some(call) = self.calls.get_mut(&args.tool_call_id) {
                    call.args.push_str(&args.delta);
                }
            }
            Event::ToolCallEnd(end) => self.retitle(&end.tool_call_id, &end.title),
            Event::ToolCallResult(result) => {
                self.retitle(&result.tool_call_id, &result.title);
                self.running.retain(|id| *id != result.tool_call_id);
                self.result(&mut out, result);
            }
            Event::Custom(Custom { name, .. }) if name == COMPACTION => out.push_str("-- compacted --\n"),
            _ => {}
        }
        out
    }

    /// The items still open: a message so far, and the calls with no result.
    pub fn open(&self) -> String {
        let mut out = String::new();
        for (_, who, text) in &self.messages {
            self.message(&mut out, &format!("{who} (so far)"), text);
        }
        for call in self.running.iter().filter_map(|id| self.calls.get(id)) {
            let _ = writeln!(out, "{}: no result here yet", clean(&call.line()));
        }
        out
    }

    /// What it waits on and how to answer, a line each.
    pub fn waiting(&self, interrupts: &[Interrupt]) -> String {
        let mut out = String::new();
        for interrupt in interrupts {
            let call = interrupt.tool_call_id.as_ref().and_then(|id| self.calls.get(id)).map(Call::whole);
            let _ = writeln!(out, "waits on {}:", clean(&interrupt.id));
            indent(&mut out, &clean(&describe(interrupt, call.as_deref()).join("\n")));
        }
        out
    }

    fn retitle(&mut self, call: &str, title: &Option<String>) {
        if let (Some(call), Some(title)) = (self.calls.get_mut(call), title) {
            call.title = Some(title.clone());
        }
    }

    fn message(&self, out: &mut String, who: &str, text: &str) {
        let text = clean(text);
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let _ = writeln!(out, "{who}:");
        let total = text.chars().count();
        if self.full || total <= MESSAGE_CHARS {
            return indent(out, text);
        }
        let shown: String = text.chars().take(MESSAGE_CHARS).collect();
        indent(out, &shown);
        let _ = writeln!(out, "  ... {} more characters", total - MESSAGE_CHARS);
    }

    fn result(&self, out: &mut String, result: &ToolCallResult) {
        let line = self.calls.get(&result.tool_call_id).map_or_else(|| "[an earlier call]".to_owned(), Call::line);
        let status = match result.status {
            Some(ToolStatus::Failed) => ": failed",
            Some(ToolStatus::Cancelled) => ": cancelled",
            _ => "",
        };
        let _ = writeln!(out, "{}{status}", clean(&line));
        let content = clean(&result.content);
        let lines: Vec<&str> = content.trim_end().lines().collect();
        let whole = self.full || lines.len() <= FIRST_LINES + LAST_LINES;
        let line = |out: &mut String, line: &str| {
            let _ = writeln!(out, "  | {}", if self.full { line.into() } else { clip(line) });
        };
        if whole {
            lines.iter().for_each(|text| line(out, text));
        } else {
            let (first, rest) = lines.split_at(FIRST_LINES);
            let (cut, last) = rest.split_at(rest.len() - LAST_LINES);
            first.iter().for_each(|text| line(out, text));
            let _ = writeln!(out, "  ... {} lines cut, {}", cut.len(), size(cut.iter().map(|line| line.len() as u64 + 1).sum()));
            last.iter().for_each(|text| line(out, text));
        }
        if let Some(truncated) = &result.truncated {
            let _ = writeln!(out, "  ... the server has only the start of {}", size(truncated.total_bytes));
        }
    }
}

fn indent(out: &mut String, text: &str) {
    for line in text.lines() {
        let _ = writeln!(out, "{}", format!("  {line}").trim_end());
    }
}

/// A line cut to [`LINE_CHARS`], saying by how much.
fn clip(line: &str) -> Cow<'_, str> {
    let total = line.chars().count();
    if total <= LINE_CHARS {
        return line.into();
    }
    let shown: String = line.chars().take(LINE_CHARS).collect();
    format!("{shown}... {} more characters", total - LINE_CHARS).into()
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(values) => values.iter().map(plain).collect::<Vec<_>>().join(", "),
        value => value.to_string(),
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
    }
}

fn ago(at: u64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64);
    match now.saturating_sub(at) / 1000 {
        seconds @ 0..60 => format!("{seconds}s ago"),
        seconds @ 60..3600 => format!("{}m ago", seconds / 60),
        seconds @ 3600..86400 => format!("{}h ago", seconds / 3600),
        seconds => format!("{}d ago", seconds / 86400),
    }
}

/// Without the control characters and escape sequences an agent or its tools
/// wrote, which would act on the reader's terminal.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // A control sequence ends at its first byte from @ to ~.
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                // A string, such as a title or a link, ends at BEL or ESC \.
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\n' | '\t' => out.push(c),
            // A progress line's rewrites read as lines of their own.
            '\r' if chars.peek() != Some(&'\n') => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use conversation_events::{TextMessageStart, ToolCallStart};
    use hegel::generators as gs;
    use hegel::TestCase;

    use super::*;

    // However an agent's text mixes escapes, controls and words, none of it
    // reaches the terminal as a control, and text without any is unchanged.
    #[hegel::test]
    fn cleaned_text_has_nothing_a_terminal_acts_on(tc: TestCase) {
        let pieces = ["\u{1b}", "[31m", "]0;title", "\u{7}", "\u{1b}\\", "\u{9b}1m", "\r", "\r\n", "\n", "\t", "\u{0}", "word", "é", "["];
        let drawn = tc.draw(gs::vecs(gs::integers::<usize>().min_value(0).max_value(pieces.len() - 1)).max_size(12));
        let text: String = drawn.iter().map(|&at| pieces[at]).collect();
        let cleaned = clean(&text);
        assert!(!cleaned.chars().any(|c| c.is_control() && c != '\n' && c != '\t'), "{text:?} -> {cleaned:?}");
        assert_eq!(clean(&cleaned), cleaned);
        assert_eq!(clean("a \u{1b}[1;31mred\u{1b}[0m \u{1b}]8;;http://x\u{1b}\\link\u{7}"), "a red link");
    }

    // A tool's output shows its ends, and the note counts exactly the lines
    // between them; output that fits, by one line or none, is shown whole.
    #[hegel::test]
    fn long_output_is_cut_in_the_middle_and_says_by_how_much(tc: TestCase) {
        let total = tc.draw(gs::integers::<usize>().min_value(0).max_value(40));
        let content: String = (0..total).map(|n| format!("line {n}\n")).collect();
        let result = Event::ToolCallResult(ToolCallResult { tool_call_id: "c".into(), content, ..ToolCallResult::default() });
        let mut transcript = Transcript::default();
        let text = transcript.push(&result);
        let shown = text.lines().filter(|line| line.starts_with("  | line")).count();
        let cut = text.lines().find_map(|line| line.strip_prefix("  ... ")?.split(' ').next()?.parse::<usize>().ok());
        assert_eq!(shown + cut.unwrap_or(0), total);
        assert!(shown <= FIRST_LINES + LAST_LINES && (total == 0 || text.contains(&format!("line {}\n", total - 1))), "{text}");
        assert_eq!(cut.is_some(), total > FIRST_LINES + LAST_LINES);
        transcript.full = true;
        assert_eq!(transcript.push(&result).lines().count(), total + 1);
    }

    // A page cut to its newest items keeps that many, starts on one, pages
    // back from it, and counts as earlier exactly the items it dropped.
    #[hegel::test]
    fn a_page_cut_to_its_newest_items_pages_back_to_the_rest(tc: TestCase) {
        let kinds = tc.draw(gs::vecs(gs::integers::<u8>().min_value(0).max_value(2)).max_size(20));
        let items = tc.draw(gs::integers::<u32>().min_value(1).max_value(8));
        let event = |(at, kind): (usize, &u8)| {
            let (seq, id) = (at as u64 + 1, at.to_string());
            match kind {
                0 => Event::TextMessageStart(TextMessageStart { seq, message_id: id, ..TextMessageStart::default() }),
                1 => Event::ToolCallStart(ToolCallStart { seq, tool_call_id: id, ..ToolCallStart::default() }),
                _ => Event::ToolCallResult(ToolCallResult { seq, tool_call_id: id, ..ToolCallResult::default() }),
            }
        };
        let events: Vec<Event> = kinds.iter().enumerate().map(event).collect();
        let total = events.iter().filter(|event| starts_item(event)).count();
        let mut page = Page { events: events.clone(), earlier_items: 5, oldest_seq: 1 };
        let cut = cut_to(&mut page, items);
        let kept = page.events.iter().filter(|event| starts_item(event)).count();
        assert_eq!(kept, total.min(items as usize));
        assert_eq!(page.earlier_items, 5 + (total - kept) as u64);
        assert_eq!([cut.clone(), page.events.clone()].concat(), events);
        if !cut.is_empty() {
            assert_eq!(page.oldest_seq, page.events[0].seq());
            assert!(starts_item(&page.events[0]));
        }
    }
}
