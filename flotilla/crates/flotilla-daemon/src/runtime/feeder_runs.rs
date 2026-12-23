//! The runs this daemon gave its feeders and has not yet read the end of.
//!
//! The server's answer to a run says only that the feeder accepted it, perhaps queued behind the run
//! its agent is in. The thread says the rest: the run's prompt, under the id it was given with, once
//! the agent takes it up, then the run's end.
//!
//! Until that end is recorded the run is the runtime's own work: the feeder is a process of its own
//! and the watch of its thread runs on a thread of its own, so a paused clock would see nothing to
//! wait for and jump past every deadline set on the run. Each run holds the runtime busy (see
//! [`rigging_process::busy`]); a runtime whose time never pauses holds nothing. A thread whose stream
//! is refused or lost shows no end, and the timers that find out why must run: its runs hold nothing.

use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, PoisonError, Weak,
    },
};

use conversation_events::{Event, StateSnapshot, STATUS, STATUS_RUNNING};
use flotilla_resources::agent_activity::ProgressListener;
use rigging_process::busy::Busy;

use super::state::ControllerRuntimeState;

/// Lives as long as the task that reads the threads. With it gone no run's end will be read, so
/// none is held: a runtime would wait for the held ones to shut down.
pub(super) struct Reading(Arc<ControllerRuntimeState>);

impl Reading {
    pub(super) fn new(state: &Arc<ControllerRuntimeState>) -> Self {
        Self(Arc::clone(state))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.feeder_runs.unread.store(true, Ordering::SeqCst);
        self.0.feeder_runs.runs().clear();
    }
}

struct Run {
    thread: String,
    /// The id its prompt was given with.
    message: String,
    /// Its prompt was read on the thread.
    taken: Arc<AtomicBool>,
    /// Its end was read, and is being recorded.
    ended: bool,
    /// None once its thread cannot be read.
    busy: Option<Busy>,
}

#[derive(Default)]
pub(super) struct FeederRuns {
    runs: Mutex<Vec<Run>>,
    /// The threads whose stream is refused or lost.
    unheard: Mutex<BTreeSet<String>>,
    /// The threads are read no more.
    unread: AtomicBool,
    /// Called with the session of each run whose prompt was read.
    listener: Mutex<Option<Weak<ProgressListener>>>,
}

impl FeederRuns {
    /// `message` is about to be given to `thread`; `taken` is set once its agent takes it up.
    pub(super) fn give(&self, thread: &str, message: &str, taken: Arc<AtomicBool>) {
        let (thread, message) = (thread.to_owned(), message.to_owned());
        let unheard = self.unheard.lock().unwrap_or_else(PoisonError::into_inner);
        let mut runs = self.runs();
        if self.unread.load(Ordering::SeqCst) {
            return;
        }
        let busy = (!unheard.contains(&thread)).then(rigging_process::busy::busy);
        runs.push(Run { thread, message, taken, ended: false, busy });
    }

    /// The stream of `thread` opened, or, not `open`, was refused or lost.
    pub(super) fn heard(&self, thread: &str, open: bool) {
        let mut unheard = self.unheard.lock().unwrap_or_else(PoisonError::into_inner);
        if open {
            unheard.remove(thread);
            return;
        }
        unheard.insert(thread.to_owned());
        self.runs().iter_mut().filter(|run| run.thread == thread).for_each(|run| run.busy = None);
    }

    /// `message` was not given to `thread` after all, or its answer was lost.
    pub(super) fn refused(&self, thread: &str, message: &str) {
        self.runs().retain(|run| run.thread != thread || run.message != message);
    }

    /// `events` were read on `thread`, `session`'s: the runs taken up show from now, those that ended
    /// once [`Self::recorded`].
    pub(super) fn read(&self, session: &str, thread: &str, events: &[Event]) {
        let mut taken = false;
        for event in events {
            for run in self.runs().iter_mut().filter(|run| run.thread == thread) {
                match event {
                    Event::TextMessageStart(start) if start.message_id == run.message => {
                        run.taken.store(true, Ordering::SeqCst);
                        taken = true;
                    }
                    // Idle, or waiting for an answer: the feeder has nothing left to do for it.
                    Event::StateSnapshot(StateSnapshot { key: Some(key), snapshot, .. }) if key == STATUS => {
                        run.ended |= run.taken.load(Ordering::SeqCst) && snapshot.as_str() != Some(STATUS_RUNNING);
                    }
                    _ => {}
                }
            }
        }
        let listener = self.listener.lock().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(Weak::upgrade);
        if let Some(listener) = listener.filter(|_| taken) {
            listener(session);
        }
    }

    /// What was read on `thread` is recorded.
    pub(super) fn recorded(&self, thread: &str) {
        self.runs().retain(|run| run.thread != thread || !run.ended);
    }

    /// Nothing more of `thread` will be read.
    pub(super) fn gone(&self, thread: &str) {
        self.unheard.lock().unwrap_or_else(PoisonError::into_inner).remove(thread);
        self.runs().retain(|run| run.thread != thread);
    }

    /// Calls `listener`, while it lives, at each prompt taken up from here on.
    pub(super) fn on_taken(&self, listener: Weak<ProgressListener>) {
        *self.listener.lock().unwrap_or_else(PoisonError::into_inner) = Some(listener);
    }

    fn runs(&self) -> MutexGuard<'_, Vec<Run>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(id: &str) -> Event {
        serde_json::from_value(serde_json::json!({ "type": "TextMessageStart", "messageId": id, "role": "user" })).expect("an event")
    }

    fn status(status: &str) -> Event {
        serde_json::from_value(serde_json::json!({ "type": "StateSnapshot", "key": STATUS, "snapshot": status })).expect("an event")
    }

    // Behaviour (#5319): a run queued behind another is taken up when the thread shows its own prompt,
    // not when the run before it ends, however much of the thread is read at once; and it is under way
    // until its own end is recorded. Another thread's events, and a run refused, change nothing of it.
    #[test]
    fn a_queued_run_is_taken_up_by_its_own_prompt_and_lasts_until_its_own_end() {
        let runs = FeederRuns::default();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let listener: Arc<ProgressListener> = Arc::new({
            let heard = Arc::clone(&heard);
            move |session: &str| heard.lock().expect("heard").push(session.to_owned())
        });
        runs.on_taken(Arc::downgrade(&listener));
        let queued = Arc::<AtomicBool>::default();
        runs.give("t", "brief", Arc::default());
        runs.give("t", "queued", Arc::clone(&queued));
        runs.give("t", "refused", Arc::default());
        runs.refused("t", "refused");

        runs.read("other", "elsewhere", &[prompt("queued"), status("idle")]);
        runs.recorded("elsewhere");
        assert_eq!((queued.load(Ordering::SeqCst), runs.runs().len()), (false, 2));

        runs.read("session", "t", &[prompt("brief"), status(STATUS_RUNNING), status("idle")]);
        assert_eq!(runs.runs().len(), 2, "an end is read before it is recorded");
        runs.recorded("t");
        assert_eq!((queued.load(Ordering::SeqCst), runs.runs().len()), (false, 1), "the brief's end is not the queued run's");

        // A quick run, all of it read at once.
        runs.read("session", "t", &[status(STATUS_RUNNING), prompt("queued"), status("idle")]);
        assert!(queued.load(Ordering::SeqCst));
        runs.recorded("t");
        assert!(runs.runs().is_empty());
        assert_eq!(*heard.lock().expect("heard"), ["session", "session"], "each prompt taken up wakes who waits on it");
    }
}
