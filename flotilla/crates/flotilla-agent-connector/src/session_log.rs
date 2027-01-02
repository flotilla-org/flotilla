//! The session-log aspect: which files under a harness home hold a thread's log, how the harness
//! changes them, and which of them a resume needs; the launcher plans the resume itself.
//!
//! A log is shipped as one stream per thread, keyed by the harness and the thread's id alone, so a
//! later session resuming the thread keeps appending to the same stream.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use chrono::{DateTime, Utc};

use crate::{conversation::Conversation, memory::MemoryTree};

/// A harness's own id for a conversation thread. It becomes a segment of a store key and a
/// command-line argument, so it is ASCII letters, digits, `-` and `_`, and does not start with `-`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThreadId(String);

impl ThreadId {
    pub fn new(id: impl Into<String>) -> Result<Self, String> {
        let id = id.into();
        if !is_segment(&id) {
            return Err(format!("`{id}` is not a thread id: it needs ASCII letters, digits, `-` and `_`, not starting with `-`"));
        }
        Ok(Self(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ThreadId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn is_segment_char(c: char) -> bool {
    is_file_thread_char(c) || c == '_'
}

/// What `{thread}` matches in a file's name: not `_`, which ends the thread in the name of a
/// Codex rollout after a revert.
fn is_file_thread_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-'
}

pub(crate) fn is_segment(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('-') && s.chars().all(is_segment_char)
}

/// Where one thread's log stream lives in object storage, in chunks:
/// `sessions/<harness>/<thread>/<generation>/<seq>`. Generation and sequence are zero-padded to
/// the width of a `u64`, so a listing returns a stream's chunks in order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamKey {
    harness: String,
    thread: ThreadId,
}

pub(crate) const PADDED: usize = 20;

impl StreamKey {
    pub fn new(harness: &str, thread: ThreadId) -> Result<Self, String> {
        if !is_segment(harness) {
            return Err(format!("`{harness}` is not a harness name for a stream key"));
        }
        Ok(Self { harness: harness.to_owned(), thread })
    }

    pub fn harness(&self) -> &str {
        &self.harness
    }

    pub fn thread(&self) -> &ThreadId {
        &self.thread
    }

    /// Every key of this stream starts with this.
    pub fn prefix(&self) -> String {
        format!("sessions/{}/{}/", self.harness, self.thread)
    }

    /// Every key of one generation of this stream starts with this.
    pub fn generation(&self, generation: u64) -> String {
        format!("{}{generation:0PADDED$}/", self.prefix())
    }

    pub fn chunk(&self, generation: u64, seq: u64) -> String {
        format!("{}{seq:0PADDED$}", self.generation(generation))
    }

    /// The generation a key or generation prefix of this stream names.
    pub fn parse_generation(&self, key: &str) -> Option<u64> {
        let rest = key.strip_prefix(&self.prefix())?;
        padded(rest.split_once('/').map_or(rest, |(generation, _)| generation))
    }

    /// The generation and sequence of one of this stream's chunk keys.
    pub fn parse_chunk(&self, key: &str) -> Option<(u64, u64)> {
        let (generation, seq) = key.strip_prefix(&self.prefix())?.split_once('/')?;
        Some((padded(generation)?, padded(seq)?))
    }
}

pub(crate) fn padded(s: &str) -> Option<u64> {
    (s.len() == PADDED && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten()
}

/// What a file is to its thread's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LogRole {
    /// The thread's own history. Its bytes are the thread's stream.
    Transcript,
    /// A file kept beside the transcript, such as a sub-agent's transcript.
    Sidecar,
}

/// One kind of file in threads' logs: a path under the harness home whose `/`-separated
/// segments may use `*` for any run of characters within the segment, `?` for one character,
/// and once the thread's id: as `{thread}`, which holds no `_`, or as `{thread_id}`, which may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogFilePattern {
    pub role: LogRole,
    pub pattern: &'static str,
}

impl LogFilePattern {
    /// The thread a path belongs to, where it matches this pattern. Nothing but the thread returned is
    /// allocated: a listing matches every file it finds.
    pub fn thread(&self, path: &str) -> Option<ThreadId> {
        let (mut patterns, mut segments) = (self.pattern.split('/'), path.split('/'));
        let mut thread = None;
        loop {
            let (pattern, segment) = match (patterns.next(), segments.next()) {
                (Some(pattern), Some(segment)) => (pattern, segment),
                (None, None) => break,
                _ => return None,
            };
            match glob(pattern, segment)? {
                Some(found) if thread.is_some_and(|thread| thread != found) => return None,
                Some(found) => thread = Some(found),
                None => {}
            }
        }
        thread.filter(|thread| is_segment(thread)).map(|thread| ThreadId(thread.to_owned()))
    }
}

const THREAD: &str = "{thread}";
const THREAD_ID: &str = "{thread_id}";

/// Matches one segment, returning the thread's id as captured, if the segment has one: the longest
/// run of thread-id characters that lets the rest of the segment match.
fn glob<'a>(pattern: &str, segment: &'a str) -> Option<Option<&'a str>> {
    let whole = pattern.strip_prefix(THREAD_ID);
    if let Some(rest) = whole.or_else(|| pattern.strip_prefix(THREAD)) {
        let held = if whole.is_some() { is_segment_char } else { is_file_thread_char };
        // Thread-id characters are ASCII, so each is one byte.
        let run = segment.chars().take_while(|c| held(*c)).count();
        return (1..=run).rev().find_map(|take| glob(rest, &segment[take..])?.is_none().then(|| Some(&segment[..take])));
    }
    let mut left = pattern.chars();
    let Some(first) = left.next() else { return segment.is_empty().then_some(None) };
    let rest = left.as_str();
    if first == '*' {
        let mut ends = segment.char_indices().map(|(at, _)| at).chain([segment.len()]);
        return ends.find_map(|skip| glob(rest, &segment[skip..]));
    }
    let mut left = segment.chars();
    let next = left.next()?;
    (first == '?' || first == next).then(|| glob(rest, left.as_str())).flatten()
}

/// How a harness writes its logs, as recorded against the real harness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatTraits {
    /// Resuming a thread appends to its transcript.
    pub resume_appends: bool,
    pub fork: Fork,
    /// Compaction appends its summary to the transcript and keeps the bytes before it.
    pub compaction_appends: bool,
    /// The ways the harness stops appending to a transcript and writes another for the same
    /// thread. Each starts a new generation of the thread's stream.
    pub replacements: Vec<Replacement>,
}

/// What a fork writes. Either way the fork is a new thread with a transcript of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fork {
    /// The fork's transcript repeats the parent's history.
    Copies,
    /// The fork's transcript names the parent's for its earlier history, so restoring the fork
    /// needs the parent's transcript too.
    References,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replacement {
    /// A new transcript under a new name, naming the old one for the history it keeps. The old
    /// one is left as it was.
    NewFile,
}

/// A harness home as the restore set reads it: the paths of its files, relative to the home and
/// `/`-separated, and a file's first line without its newline.
pub trait HomeFiles {
    fn paths(&self) -> Vec<String>;
    fn first_line(&self, path: &str) -> Option<Vec<u8>>;
    /// How many bytes the file holds; none where the home cannot say.
    fn len(&self, _path: &str) -> Option<u64> {
        None
    }
}

/// Who spoke a turn of a conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Speaker {
    /// What the harness was given: a person's prompt, a brief, a delivered message.
    User,
    /// What the model said back.
    Assistant,
}

impl Speaker {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// One turn of a conversation as its transcript holds it: a run of one speaker's text, with tool
/// calls, tool results and the harness's own bookkeeping left out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub speaker: Speaker,
    pub text: String,
    /// When the turn's first line was written, as the harness wrote it (RFC 3339), where it did.
    pub at: Option<String>,
}

/// Appends one speaker's `text` to `turns`, joining it to the last turn when that is the same
/// speaker's: what a harness writes as several lines is one turn to a reader.
pub fn push_turn(turns: &mut Vec<Turn>, speaker: Speaker, text: &str, at: Option<&str>) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    match turns.last_mut() {
        Some(last) if last.speaker == speaker => {
            last.text.push_str("\n\n");
            last.text.push_str(text);
        }
        _ => turns.push(Turn { speaker, text: text.to_owned(), at: at.map(str::to_owned) }),
    }
}

/// What became of a prompt typed into the harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptFate {
    /// It waits behind the turn under way.
    Queued,
    /// It is in the conversation: a turn of its own, or part of the one under way.
    TakenUp {
        /// It waited in the queue first.
        queued: bool,
    },
    /// It left the queue without being taken up.
    Withdrawn,
}

/// One prompt's fate, as one line of a transcript records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptRecord {
    pub fate: PromptFate,
    /// The prompt; none where the line does not say which prompt it is of. One withdrawn without it is
    /// each that was queued without it.
    pub text: Option<String>,
    /// When the line says the prompt was sent: a prompt queued by a line without its text is taken up
    /// by one with the same time. Else when the harness wrote the line, where that says.
    pub at: Option<DateTime<Utc>>,
    /// The harness's own id of a prompt that is in a turn as one of its prompts, which its hooks name that
    /// turn by; none for one put into the turn of another, or where the harness names none.
    pub id: Option<String>,
}

impl PromptRecord {
    /// Whether this is the prompt `typed`: the same text but for what a composer rewrites
    /// ([`kept`]).
    pub fn is(&self, typed: &str) -> bool {
        self.joins(&[typed]).is_some()
    }

    /// Whether the prompt has the whole of `text` in it, but for what a composer rewrites ([`kept`]).
    pub fn holds(&self, text: &str) -> bool {
        let text = kept(text);
        !text.is_empty() && self.text.as_deref().is_some_and(|prompt| kept(prompt).contains(&text))
    }

    /// The indexes of those of `texts` that, joined in order, are this prompt; none where no
    /// joining of them is.
    pub fn joins(&self, texts: &[impl AsRef<str>]) -> Option<Vec<usize>> {
        let prompt = kept(self.text.as_deref()?);
        let texts: Vec<String> = texts.iter().map(|text| kept(text.as_ref())).collect();
        // Where a joining may have reached: how much of the prompt, by which text.
        let mut reached = BTreeMap::from([(0, Vec::new())]);
        for (index, text) in texts.iter().enumerate().filter(|(_, text)| !text.is_empty()) {
            let joined: Vec<_> = reached
                .iter()
                .filter(|(at, _)| prompt[**at..].starts_with(text.as_str()))
                .map(|(at, by): (&usize, &Vec<usize>)| (at + text.len(), by.iter().copied().chain([index]).collect()))
                .collect();
            for (at, by) in joined {
                reached.entry(at).or_insert(by);
            }
        }
        reached.remove(&prompt.len()).filter(|by| !by.is_empty())
    }
}

/// What of `text` a composer leaves as it was: all but whitespace and control characters, which each
/// harness rewrites, and the characters that show nothing, which Claude Code takes out of a prompt
/// (from 2.1.277).
pub fn kept(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace() && !c.is_control() && !unseen(*c)).collect()
}

/// Whether `c` shows nothing: a format character, or one Unicode has a reader ignore.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{600}'..='\u{605}' | '\u{61c}' | '\u{6dd}' | '\u{70f}' | '\u{890}'..='\u{891}' | '\u{8e2}'
        | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff0}'..='\u{fffb}' | '\u{110bd}' | '\u{110cd}' | '\u{13430}'..='\u{1343f}' | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// One harness version's session log.
pub trait SessionLog: Send + Sync {
    fn files(&self) -> &'static [LogFilePattern];
    fn traits(&self) -> FormatTraits;
    /// The conversation's turns in `transcript`, the bytes of the thread's transcript (all of it,
    /// or its finished lines from any line start), in order. A line this version's format does not
    /// read as a turn is passed over.
    fn turns(&self, transcript: &[u8]) -> Vec<Turn>;
    /// What reads the transcript as conversation events, for a harness whose connector does.
    fn conversation(&self) -> Option<&'static dyn Conversation> {
        None
    }
    /// What one finished `line` of the transcript says became of a prompt, for a harness that
    /// [records them](SessionLogs::records_taken_up).
    fn prompt(&self, _line: &[u8]) -> Option<PromptRecord> {
        None
    }
    /// Whether a turn is under way after one finished `line` of the transcript, where that says, and
    /// when it was written: what tells whether a prompt may still wait, for a harness that records only those
    /// [taken up](SessionLogs::records_taken_up).
    fn turn_under_way(&self, _line: &[u8]) -> Option<(bool, Option<DateTime<Utc>>)> {
        None
    }
    /// The files a resume of `thread` needs back under the harness home, by their names there.
    fn restore_set(&self, thread: &ThreadId, home: &dyn HomeFiles) -> BTreeSet<String> {
        log_set(self.files(), thread, &home.paths())
            .into_iter()
            .filter(|(_, role)| *role == LogRole::Transcript)
            .map(|(path, _)| path)
            .collect()
    }
    /// The ids of the logs holding history that `thread`'s restore set names and `home` lacks, or
    /// holds less of than is named: a resume without it would lose part of the conversation. None
    /// for a harness whose transcript holds its thread's whole history.
    fn missing_history(&self, _thread: &ThreadId, _home: &dyn HomeFiles) -> BTreeSet<String> {
        BTreeSet::new()
    }
    /// The file under the harness home that the harness keeps its sessions in, where the log is one
    /// its feeder writes beside that: a resume writes what the log lacks of them.
    fn sessions(&self) -> Option<&'static str> {
        None
    }
    /// Where this version keeps its memory files under the harness home.
    fn memory(&self) -> &'static [MemoryTree] {
        &[]
    }
    /// The project directory the file at `path` under the harness home is in, for a harness that
    /// keeps its threads and memory per project: a session of another project reads neither.
    fn project<'a>(&self, _path: &'a str) -> Option<&'a str> {
        None
    }
}

/// The thread a file under the harness home belongs to and its role there, read from its path
/// alone, so a stream is keyed as soon as its file appears.
pub fn identify(files: &[LogFilePattern], path: &str) -> Option<(ThreadId, LogRole)> {
    files.iter().find_map(|file| Some((file.thread(path)?, file.role)))
}

/// The files of `thread`'s log among `paths`.
pub fn log_set(files: &[LogFilePattern], thread: &ThreadId, paths: &[String]) -> Vec<(String, LogRole)> {
    paths
        .iter()
        .filter_map(|path| identify(files, path).filter(|(owner, _)| owner == thread).map(|(_, role)| (path.clone(), role)))
        .collect()
}

/// A connector's session logs, declared per harness version.
pub trait SessionLogs: Send + Sync {
    /// The harness home a process of this harness keeps its logs under, as the variables of the
    /// environment it runs in (`environment`) point it there; none where they name no home.
    fn home(&self, environment: &dyn Fn(&str) -> Option<String>) -> Option<String>;
    /// The log of a harness version recorded against the real harness. Another version has
    /// none: its files are not assumed to keep a recorded shape.
    fn session_log(&self, version: &str) -> Option<&'static dyn SessionLog>;
    /// The log of the newest version recorded: what a log whose version is no longer known, such
    /// as a shipped one whose launch is gone, is read as.
    fn latest(&self) -> &'static dyn SessionLog;
    /// Whether the transcript is what tells that this harness took up a prompt typed into its
    /// terminal, rather than its hooks and screen.
    fn records_prompts(&self) -> bool {
        false
    }
    /// Whether the transcript has each prompt this harness took up. One that has only those, and
    /// nothing of a prompt that waits or was dropped, is evidence beside its hooks and screen.
    fn records_taken_up(&self) -> bool {
        self.records_prompts()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#5923): a prompt holds a text it has the whole of, however a composer respaced it, and
    // no text it has only part of; an empty text, or a prompt whose text is not known, says nothing.
    #[test]
    fn a_prompt_holds_only_a_text_it_has_whole() {
        let prompt = |text: Option<&str>| PromptRecord {
            fate: PromptFate::TakenUp { queued: false },
            text: text.map(str::to_owned),
            at: None,
            id: None,
        };
        let given = prompt(Some("# Brief\r\n\r\nFix the issue.\n\n## Your capabilities\n"));
        assert!(given.holds("# Brief\n\nFix the issue.\n"));
        assert!(!given.holds("# Brief\n\nFix the issue.\nAnd the next one.\n"));
        assert!(!given.holds(" \n"));
        assert!(!prompt(None).holds("# Brief"));
    }
}
