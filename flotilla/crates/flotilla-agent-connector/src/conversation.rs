//! The conversation aspect: a thread's transcript as the events a Fearnought view reads.

use conversation_events::Event;

use crate::ThreadId;

/// Reads a harness's transcript as conversation events. The events of a line, and their `seq`,
/// are the same wherever the reading began, so long as it began at a [`Start`].
pub trait Conversation: Send + Sync {
    /// Whether a reading can begin at `line`; none where it cannot.
    fn start(&self, line: &[u8]) -> Option<Start>;
    fn translate(&self, thread: &ThreadId) -> Box<dyn Translate>;
    /// The byte of the transcript an event with `seq` is from: one within its line.
    fn byte_of(&self, seq: u64) -> u64;
    /// The least `seq` an event of the line that starts at `offset` can have, after every one of the
    /// lines before it: a turn's line's is the end of the run before. The transcript's first line's is 1.
    fn seq_at(&self, offset: u64) -> u64;
}

/// A line a reading can begin at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// It opens a turn.
    Turn,
    /// It is part of this message of the agent's: a reading can begin at the message's first line.
    Message(String),
}

/// One reading of a transcript, a line at a time, in order.
pub trait Translate: Send {
    /// The events of `line`, which starts at byte `offset`, without its newline.
    fn line(&mut self, offset: u64, line: &[u8]) -> Vec<Event>;
    /// What was held back for a line that is not to come.
    fn flush(&mut self) -> Vec<Event>;
    /// The end of the conversation, whose transcript is `len` bytes: what it left open is closed.
    fn end(&mut self, len: u64) -> Vec<Event>;
    /// How many bytes the reading holds between lines, itself included.
    fn held(&self) -> usize;
}

/// The most of a call's output that is shown, in bytes.
pub const OUTPUT_CAP: usize = 64 * 1024;

const TITLE_CAP: usize = 120;

/// `text` as a call's title: on one line, and cut short.
pub fn shorten(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= TITLE_CAP {
        return text;
    }
    text.chars().take(TITLE_CAP - 1).chain(['…']).collect()
}
