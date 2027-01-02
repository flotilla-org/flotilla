//! Whether a session is only a shell waiting at its prompt, for the session
//! directory (`DirectoryEntry::at_prompt`). Nothing tells when that changes,
//! so the session's thread looks once its output has settled.
use std::time::{Duration, Instant};

/// How long after output the shell is looked at, and how often while output
/// goes on.
const SETTLE: Duration = Duration::from_millis(250);
/// How often a shell held back only by its background jobs is looked at: one
/// ends without output.
const JOBS: Duration = Duration::from_secs(2);

/// What the shell of a session is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellState {
    AtPrompt,
    /// At its prompt, with something it started still running.
    HasJobs,
    /// Running something, no shell, or not known.
    Busy,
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

    /// Whether the session is at its prompt, as `look` finds it, if it is time
    /// to look.
    pub(crate) fn look(&mut self, now: Instant, look: impl FnOnce() -> ShellState) -> Option<bool> {
        self.look_at.filter(|at| *at <= now)?;
        let state = look();
        let settled = self.last_output + SETTLE;
        self.look_at = match state {
            // What came since the look was set may have been the prompt.
            _ if settled > now => Some(settled),
            ShellState::HasJobs => Some(now + JOBS),
            ShellState::AtPrompt | ShellState::Busy => None,
        };
        Some(state == ShellState::AtPrompt)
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
        assert_eq!(watch.look(at(250), || ShellState::Busy), Some(false));
        assert_eq!(watch.deadline(), Some(at(490)));
        assert_eq!(watch.look(at(490), || ShellState::AtPrompt), Some(true));
        assert_eq!(watch.deadline(), None, "nothing to look for until there is output");
    }

    #[test]
    fn a_shell_with_jobs_is_looked_at_until_they_end() {
        let start = Instant::now();
        let mut watch = PromptWatch::new(start);
        let first = start + SETTLE;
        assert_eq!(watch.look(first, || ShellState::HasJobs), Some(false));
        assert_eq!(watch.deadline(), Some(first + JOBS));
        assert_eq!(watch.look(first + JOBS, || ShellState::AtPrompt), Some(true));
        assert_eq!(watch.deadline(), None);
    }
}
