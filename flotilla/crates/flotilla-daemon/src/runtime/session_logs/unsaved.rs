//! The running crews whose conversations this host is not saving (#5632), and what a person is
//! told of them: one message a host, a line a cause, each naming its crews.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, PoisonError},
};

use flotilla_protocol::SessionLogUnsaved;

/// What does not save a crew's log: its launch, or one store's stream of one thread.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum By {
    Launch,
    Stream { store: String, thread: String },
}

/// Why a crew's log is not saved: `why` in words a person reads, the same for every crew the
/// cause hits, and what the store or the vessel said of this one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cause {
    pub(super) why: String,
    pub(super) detail: Option<String>,
}

impl Cause {
    pub(super) fn of(why: impl Into<String>) -> Self {
        Self { why: why.into(), detail: None }
    }

    /// `store` did not take the log, saying `error`.
    pub(super) fn store(store: &str, error: String) -> Self {
        Self { why: format!("the log could not be shipped to {store}"), detail: Some(error) }
    }

    /// The transcript could not be read where the vessel answers, which said `error`.
    pub(super) fn unread(error: String) -> Self {
        Self { why: "the transcript could not be read from the crew's vessel".to_owned(), detail: Some(error) }
    }

    fn said(&self) -> String {
        match &self.detail {
            Some(detail) => format!("{}: {detail}", self.why),
            None => self.why.clone(),
        }
    }
}

/// A running crew whose session names its thread, and why its log is not saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NotSaved {
    pub(super) convoy: String,
    pub(super) role: String,
    pub(super) harness: String,
    pub(super) thread: String,
    causes: BTreeMap<By, Cause>,
}

impl NotSaved {
    fn listed(&self) -> SessionLogUnsaved {
        SessionLogUnsaved {
            convoy: self.convoy.clone(),
            role: self.role.clone(),
            harness: self.harness.clone(),
            thread: self.thread.clone(),
            reason: self.causes.values().map(Cause::said).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>().join("; "),
        }
    }
}

/// The crews not being saved, by launch name: written by the shipping task, read by a listing.
#[derive(Default)]
pub(super) struct Unsaved(Mutex<BTreeMap<String, NotSaved>>);

impl Unsaved {
    fn crews(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, NotSaved>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Launch `launch`'s crew, named as `crew` is, is not saved by `by`, for `cause`.
    pub(super) fn not_saved(&self, launch: &str, crew: NotSaved, by: By, cause: Cause) {
        let mut crews = self.crews();
        let held = crews.entry(launch.to_owned()).or_insert_with(|| crew.clone());
        (held.convoy, held.role, held.harness, held.thread) = (crew.convoy, crew.role, crew.harness, crew.thread);
        held.causes.insert(by, cause);
    }

    /// `by` saves launch `launch`'s log, or no longer has it to save.
    pub(super) fn saved(&self, launch: &str, by: &By) {
        let mut crews = self.crews();
        if crews.get_mut(launch).is_some_and(|crew| crew.causes.remove(by).is_some() && crew.causes.is_empty()) {
            crews.remove(launch);
        }
    }

    /// Launch `launch` has no conversation to save: it stopped, or names none.
    pub(super) fn forget(&self, launch: &str) {
        self.crews().remove(launch);
    }

    /// Keeps the launches `live` accepts.
    pub(super) fn retain(&self, live: impl Fn(&str) -> bool) {
        self.crews().retain(|launch, _| live(launch));
    }

    /// Launch `launch` now runs `thread`: what did not save another thread of it is past.
    pub(super) fn runs(&self, launch: &str, thread: &str) {
        let mut crews = self.crews();
        let Some(crew) = crews.get_mut(launch) else { return };
        crew.causes.retain(|by, _| match by {
            By::Launch => true,
            By::Stream { thread: of, .. } => of == thread,
        });
        if crew.causes.is_empty() {
            crews.remove(launch);
        }
    }

    /// The crews not saved, those of `convoy` alone when given, as a listing shows them.
    pub(super) fn shown(&self, convoy: Option<&str>) -> Vec<SessionLogUnsaved> {
        let crews = self.crews();
        let mut listed: Vec<_> =
            crews.values().filter(|crew| convoy.is_none_or(|convoy| crew.convoy == convoy)).map(NotSaved::listed).collect();
        listed.sort_by(|a, b| (&a.convoy, &a.role, &a.thread).cmp(&(&b.convoy, &b.role, &b.thread)));
        listed
    }

    /// Each cause that hits a crew here, with the crews it hits and what the first of them was told.
    pub(super) fn causes(&self) -> BTreeMap<String, Hit> {
        let mut causes: BTreeMap<String, Hit> = BTreeMap::new();
        for crew in self.crews().values() {
            for cause in crew.causes.values() {
                let hit = causes.entry(cause.why.clone()).or_default();
                hit.crews.insert(format!("{}/{}", crew.convoy, crew.role));
                if hit.detail.is_none() {
                    hit.detail.clone_from(&cause.detail);
                }
            }
        }
        causes
    }
}

impl NotSaved {
    pub(super) fn crew(convoy: &str, role: &str, harness: &str, thread: &str) -> Self {
        Self {
            convoy: convoy.to_owned(),
            role: role.to_owned(),
            harness: harness.to_owned(),
            thread: thread.to_owned(),
            causes: BTreeMap::new(),
        }
    }
}

/// The crews one cause hits, as `convoy/role`, and what one of them was told.
#[derive(Default)]
pub(super) struct Hit {
    crews: BTreeSet<String>,
    detail: Option<String>,
}

/// What the stores hold of a conversation cut short.
#[derive(Clone, Copy, Debug)]
pub(super) enum Saved {
    Nothing,
    /// Its start, last shipped at the time given where this daemon shipped it.
    Start(Option<chrono::DateTime<chrono::Utc>>),
}

/// Where the unsaved end of a conversation is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Left {
    /// It went with its vessel.
    Lost,
    /// In its vessel, which is stopped and kept.
    InStopped,
}

/// What a person reads once a crew's vessel was lost, or stopped, with the end of its conversation, of which
/// `saved` is held.
pub(super) fn end_lost(saved: Saved, left: Left, why: &str) -> String {
    let kept = match saved {
        Saved::Start(Some(at)) => {
            format!("What it said and did up to {} is saved; what came after is not.", at.format("%Y-%m-%d %H:%M:%S UTC"))
        }
        Saved::Start(None) => "What it said and did before that is saved.".to_owned(),
        Saved::Nothing => "None of it was saved.".to_owned(),
    };
    match left {
        Left::Lost => format!("The end of this crew's conversation was lost with its vessel: {why}.\n{kept}"),
        Left::InStopped => format!(
            "The end of this crew's conversation was not saved before its vessel stopped: {why}.\n{kept} The rest is in the stopped vessel, and goes when that is removed."
        ),
    }
}

/// What a person reads: the host, then a line a cause with how many crews it hits and which.
pub(super) fn reason(host: &str, causes: &BTreeMap<String, Hit>) -> String {
    let mut lines = vec![format!("Conversations aren't being saved on {host}:")];
    for (why, hit) in causes {
        let count = hit.crews.len();
        let named: Vec<&str> = hit.crews.iter().map(String::as_str).collect();
        let crews = if count == 1 { "1 crew".to_owned() } else { format!("{count} crews") };
        let said = hit.detail.as_ref().map(|detail| format!(". It said: {detail}")).unwrap_or_default();
        lines.push(format!("- {why} ({crews}): {}{said}", named.join(", ")));
    }
    lines.push(
        "What these crews say and do is lost with their vessels until this is fixed. This message is withdrawn once they are saved."
            .to_owned(),
    );
    lines.push("`flotilla session-log list --convoy <convoy>` says why for one convoy's crews.".to_owned());
    lines.join("\n")
}
