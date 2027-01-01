//! What a terminal is told the program does, as OSC 7501.
use base64::engine::general_purpose::STANDARD;
use base64::Engine;

/// The most bytes of a title the sequence carries.
const TITLE_BYTES: usize = 192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Working,
    /// Blocked on an approval.
    Permission,
    /// Blocked on a question.
    Question,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub state: State,
    pub title: String,
}

pub const CLEAR: &str = "\x1b]7501;state=clear\x1b\\";

impl Report {
    pub fn sequence(&self) -> String {
        let state = match self.state {
            State::Idle => "idle",
            State::Working => "working",
            State::Permission => "blocked:kind=permission",
            State::Question => "blocked:kind=question",
            State::Error => "error",
        };
        let title: String = self.title.chars().filter(|c| !c.is_control()).collect();
        let title = &title[..title.floor_char_boundary(TITLE_BYTES)];
        let title = if title.is_empty() { String::new() } else { format!(":title={}", STANDARD.encode(title)) };
        format!("\x1b]7501;state={state}:app=fearnought{title}\x1b\\")
    }
}
