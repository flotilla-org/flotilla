//! What the observers do with the events a forge sends: the one place they come in, and the
//! schedule that turns them, and a crew's submissions, into reads.
//!
//! An event says that something changed and what kind of thing, never what it is now: that is
//! always read from the forge after the event arrived. Events come in through [`ForgeEvents`], and
//! each observer keeps a [`Schedule`] for every subject it follows and [`Announcing`] for the
//! repositories whose events are known to arrive.
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use flotilla_address::Address;
pub use flotilla_change_request::ChangedPart;
use tokio::{sync::Notify, time::Instant};

use crate::{change_request_observer::ChangeRequestRefresher, issue_observer::IssueRefresher};

/// How long an event waits for others about the same subject before it is read. GitHub sends the
/// events of one change within a second or two.
const SETTLE: Duration = Duration::from_secs(2);
/// The least time between two reads of one subject that events ask for.
const SPACING: Duration = Duration::from_secs(10);
/// How often a subject is read whose repository's events are known to arrive: how late a change is
/// noticed whose event never came.
const ANNOUNCED_CADENCE: Duration = Duration::from_secs(15 * 60);

/// One event a forge sent about one change request or issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeEvent {
    pub subject: Address,
    pub changed: ChangedPart,
    /// The branch the change request merges from, where the event names it.
    pub head_branch: Option<String>,
}

/// The way in for a forge's events: every subject this host follows that an event is about is read
/// again after it. None of these waits for a read.
#[derive(Clone)]
pub struct ForgeEvents {
    change_requests: ChangeRequestRefresher,
    issues: IssueRefresher,
}

impl ForgeEvents {
    pub fn new(change_requests: ChangeRequestRefresher, issues: IssueRefresher) -> Self {
        Self { change_requests, issues }
    }

    pub async fn arrived(&self, event: &ForgeEvent) {
        self.change_requests.event_arrived(event).await;
        self.issues.event_arrived(event).await;
    }

    /// Events were lost, and which is not known: everything followed is read once.
    pub async fn missed(&self) {
        self.change_requests.events_missed().await;
        self.issues.events_missed().await;
    }

    /// No event arrives from now on: everything followed is read once, and no repository's events
    /// are known to arrive until one does.
    pub async fn disconnected(&self) {
        self.change_requests.events_stopped().await;
        self.issues.events_stopped().await;
    }
}

/// The repositories whose events are known to arrive, because one has and none is known to have
/// been lost since.
#[derive(Default)]
pub(crate) struct Announcing(Mutex<HashSet<Address>>);

impl Announcing {
    fn repositories(&self) -> MutexGuard<'_, HashSet<Address>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// An event about `subject` arrived.
    pub(crate) fn heard(&self, subject: &Address) {
        self.repositories().extend(subject.parent());
    }

    pub(crate) fn contains(&self, repository: &Address) -> bool {
        self.repositories().contains(repository)
    }

    /// Something of `repository` changed and no event said so.
    pub(crate) fn lost(&self, repository: &Address) {
        self.repositories().remove(repository);
    }

    pub(crate) fn clear(&self) {
        self.repositories().clear();
    }

    /// How long until a subject of `repository` is read again, where it is every `cadence` without
    /// events.
    pub(crate) fn slowed(&self, repository: &Address, cadence: Duration) -> Duration {
        if self.contains(repository) {
            cadence.max(ANNOUNCED_CADENCE)
        } else {
            cadence
        }
    }
}

/// What asked for a read before the regular one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asker {
    Event,
    /// A crew submitted the subject against a promise.
    Submission,
}

/// Events about a subject, or submissions of it, that no read has answered.
#[derive(Debug, Clone, Copy)]
struct Unanswered {
    asker: Asker,
    changed: ChangedPart,
    since: Instant,
}

impl Unanswered {
    /// Both, to be answered by one read.
    fn and(self, later: Self) -> Self {
        let asker = if later.asker == Asker::Event { Asker::Event } else { self.asker };
        Self { asker, changed: self.changed.and(later.changed), since: self.since }
    }
}

/// A read to make now, taken from a [`Schedule`].
#[derive(Debug)]
pub(crate) struct Due {
    event: Option<Unanswered>,
    regular: bool,
    after: Option<Instant>,
}

impl Due {
    /// What events say changed, where the read answers any.
    pub(crate) fn changed(&self) -> Option<ChangedPart> {
        // A subject whose regular read is due too is read once, whole.
        self.event.map(|event| if self.regular { ChangedPart::Anything } else { event.changed })
    }

    /// Whether the read is made for a submission alone: an event would have had it made anyway.
    pub(crate) fn submitted(&self) -> bool {
        self.event.is_some_and(|event| event.asker == Asker::Submission)
    }

    /// The instant the read must begin after, where an earlier answer will not do.
    pub(crate) fn after(&self) -> Option<Instant> {
        self.after
    }
}

/// When one followed subject is read next. Whatever asks for a read while one runs is answered by
/// the next, so a read never answers what came after it began.
pub(crate) struct Schedule {
    /// None while the regular read runs.
    regular_at: Option<Instant>,
    /// Set when the regular read must begin after this.
    after: Option<Instant>,
    unanswered: Option<Unanswered>,
    /// When events may be answered next: spaced from the last such read, or its failure.
    events_from: Instant,
    /// Wakes the subject's loop when the schedule is brought forward.
    pub(crate) wake: Arc<Notify>,
}

impl Schedule {
    /// A subject read for the first time now.
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self { regular_at: Some(now), after: None, unanswered: None, events_from: now, wake: Arc::default() }
    }

    pub(crate) fn event(&mut self, changed: ChangedPart) {
        self.ask(Unanswered { asker: Asker::Event, changed, since: Instant::now() });
    }

    /// The subject was submitted: it is read whole, as after an event.
    pub(crate) fn submission(&mut self) {
        self.ask(Unanswered { asker: Asker::Submission, changed: ChangedPart::Anything, since: Instant::now() });
    }

    fn ask(&mut self, asked: Unanswered) {
        self.unanswered = Some(self.unanswered.map_or(asked, |earlier| earlier.and(asked)));
        self.wake.notify_one();
    }

    /// Whether an event has arrived, or a submission was made, that no read taken so far answers.
    pub(crate) fn awaiting(&self) -> bool {
        self.unanswered.is_some()
    }

    /// Make the regular read now.
    pub(crate) fn read_now(&mut self) {
        self.regular_at = Some(Instant::now());
        self.wake.notify_one();
    }

    /// Make the regular read now, with an answer from no earlier.
    pub(crate) fn read_afresh(&mut self) {
        self.after = Some(Instant::now());
        self.read_now();
    }

    fn events_at(&self) -> Option<Instant> {
        self.unanswered.map(|event| (event.since + SETTLE).max(self.events_from))
    }

    /// When the next read falls due; None while none is scheduled.
    pub(crate) fn next(&self) -> Option<Instant> {
        self.regular_at.into_iter().chain(self.events_at()).min()
    }

    /// The read due now, which answers what has asked for one so far.
    pub(crate) fn take(&mut self) -> Option<Due> {
        let now = Instant::now();
        let event = self.events_at().filter(|at| *at <= now).and_then(|_| self.unanswered.take());
        let regular = self.regular_at.is_some_and(|at| at <= now);
        if event.is_none() && !regular {
            return None;
        }
        if regular {
            self.regular_at = None;
        }
        if event.is_some() {
            self.events_from = now + SPACING;
        }
        Some(Due { event, regular, after: if regular { self.after.take() } else { None } })
    }

    fn regular_within(&mut self, delay: Duration) {
        let at = Instant::now() + delay;
        self.regular_at = Some(self.regular_at.map_or(at, |scheduled| scheduled.min(at)));
    }

    /// The read taken was made, and the subject is to be read again within `delay`.
    pub(crate) fn answered(&mut self, delay: Duration) {
        self.regular_within(delay);
    }

    /// The read taken failed: what it was to answer is still to be, `delay` from now.
    pub(crate) fn failed(&mut self, due: &Due, delay: Duration) {
        if let Some(event) = due.event {
            self.unanswered = Some(self.unanswered.map_or(event, |later| event.and(later)));
            self.events_from = Instant::now() + delay;
        }
        if due.regular {
            self.after = self.after.max(due.after);
            self.regular_within(delay);
        }
    }
}
