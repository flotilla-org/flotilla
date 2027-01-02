//! Whether a session is only a shell waiting at its prompt, for the session
//! directory (`DirectoryEntry::at_prompt`). Nothing tells when that changes,
//! so the session's thread looks once its output has settled.
use std::time::{Duration, Instant};

/// How long after output the shell is looked at, and how often while output
/// goes on.
const SETTLE: Duration = Duration::from_millis(250);

/// What the shell of a session is doing. What runs goes by its process's name,
/// where that is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ShellState {
    AtPrompt,
    /// Running something, in the background too, no shell, or not known.
    Busy(Option<String>),
}

impl Default for ShellState {
    fn default() -> Self {
        Self::Busy(None)
    }
}

impl ShellState {
    pub(crate) fn running(&self) -> Option<&str> {
        match self {
            Self::AtPrompt => None,
            Self::Busy(name) => name.as_deref(),
        }
    }
}

pub(crate) struct PromptWatch {
    last_output: Instant,
    look_at: Option<Instant>,
}

impl PromptWatch {
    pub(crate) fn new(now: Instant) -> Self {
        Self { last_output: now, look_at: Some(now + SETTLE) }
    }

    pub(crate) fn output(&mut self, now: Instant) {
        self.last_output = now;
        let settled = now + SETTLE;
        self.look_at = Some(self.look_at.map_or(settled, |at| at.min(settled)));
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.look_at
    }

    /// What `look` finds, if it is time to look.
    pub(crate) fn look(&mut self, now: Instant, look: impl FnOnce() -> ShellState) -> Option<ShellState> {
        self.look_at.filter(|at| *at <= now)?;
        let state = look();
        // What came since the look was set may have been the prompt.
        self.look_at = Some(self.last_output + SETTLE).filter(|settled| *settled > now);
        Some(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_looks_while_output_goes_on_and_once_it_has_settled() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut watch = PromptWatch::new(start);
        assert_eq!(watch.look(at(249), || unreachable!()), None);
        watch.output(at(100));
        watch.output(at(240));
        assert_eq!(watch.look(at(250), ShellState::default), Some(ShellState::Busy(None)));
        assert_eq!(watch.deadline(), Some(at(490)));
        assert_eq!(watch.look(at(490), || ShellState::AtPrompt), Some(ShellState::AtPrompt));
        assert_eq!(watch.deadline(), None, "nothing to look for until there is output");
    }
}
