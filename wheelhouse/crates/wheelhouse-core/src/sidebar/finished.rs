//! Finished crews whose workspaces are still open (sidebar-rules.md,
//! decision 15): when each closes by itself, Close all, and asking the fleet
//! how one ended when its rows went without saying. What finished, and where
//! its row goes, is state.rs's.
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use super::{HostEffect, Pending, Sidebar};
use crate::{
    lifecycle::{self, Outcome},
    presentation::FINISHED_KIND,
    state::KIND_CONVOY,
    EntityRef, PlacementKey, WorkspaceId,
};

/// A terminal a person opened, in which something runs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Running {
    pub workspace: WorkspaceId,
    /// Its tab's key among the workspace's slots.
    pub slot: String,
    /// What runs, or empty where that isn't known.
    pub name: String,
    /// It ends when its workspace is closed: its program is Wheelhouse's own,
    /// rather than a session somewhere else.
    pub stops: bool,
}

/// A [`Running`], as a host says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningIn<'a> {
    pub workspace: WorkspaceId,
    pub slot: &'a str,
    pub name: &'a str,
    pub stops: bool,
}

impl Running {
    pub(crate) fn called(&self) -> &str {
        if self.name.is_empty() {
            "a terminal"
        } else {
            &self.name
        }
    }

    fn is(&self, said: RunningIn<'_>) -> bool {
        said == RunningIn { workspace: self.workspace, slot: &self.slot, name: &self.name, stops: self.stops }
    }
}

impl RunningIn<'_> {
    fn to_owned(self) -> Running {
        Running { workspace: self.workspace, slot: self.slot.to_owned(), name: self.name.to_owned(), stops: self.stops }
    }
}

/// What keeps a finished crew's row: why one of its workspaces stays open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hold {
    pub workspace: WorkspaceId,
    pub name: String,
    pub by: Holder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Holder {
    Running(Vec<Running>),
    Pinned,
    /// What a person started in it didn't start.
    NotStarted,
    /// It is of something under the crew that hasn't finished.
    Open,
}

impl fmt::Display for Hold {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = &self.name;
        match &self.by {
            Holder::Running(terminals) => {
                let are = if terminals.len() == 1 { "is" } else { "are" };
                write!(f, "{} {are} running in “{name}”", listed(terminals, true))
            }
            Holder::Pinned => write!(f, "Pinned, which keeps “{name}” open"),
            Holder::NotStarted => write!(f, "“{name}” didn't start"),
            Holder::Open => write!(f, "“{name}” is still open"),
        }
    }
}

impl Hold {
    /// What is asked before its workspace is closed anyway: what that stops.
    pub fn question(&self) -> String {
        let does = match &self.by {
            Holder::Running(terminals) => {
                let (stop, go_on): (Vec<_>, Vec<_>) = terminals.iter().cloned().partition(|running| running.stops);
                let stops = (!stop.is_empty()).then(|| format!("This stops {}.", listed(&stop, false)));
                let goes = if go_on.len() == 1 { "goes" } else { "go" };
                let goes_on = (!go_on.is_empty()).then(|| format!("{} {goes} on running in Cleat.", listed(&go_on, true)));
                stops.into_iter().chain(goes_on).collect::<Vec<_>>().join(" ")
            }
            Holder::Pinned => "Nothing of yours runs in it. The pin stays.".into(),
            Holder::NotStarted => "Nothing of yours runs in it. What was to start is dropped.".into(),
            Holder::Open => "Nothing of yours runs in it.".into(),
        };
        format!("Close “{}”? {does}", self.name)
    }
}

/// Their names, as a sentence lists them, at its start or within it.
fn listed(terminals: &[Running], starts: bool) -> String {
    let first = |running: &Running| match running.name.as_str() {
        "" if starts => "A terminal".to_owned(),
        _ => running.called().to_owned(),
    };
    match terminals {
        [] => String::new(),
        [one] => first(one),
        [one, two] => format!("{} and {}", first(one), two.called()),
        [one, two, rest @ ..] => format!("{}, {} and {} more", first(one), two.called(), rest.len()),
    }
}

/// What following finished crews' workspaces keeps between calls.
#[derive(Default)]
pub(super) struct Finished {
    /// The terminals people opened in which something runs, in order.
    running: Vec<Running>,
    /// The workspace last known to be shown.
    shown: Option<WorkspaceId>,
    /// What was followed last: the sidebar's revision and its records'.
    pub(super) followed: Option<(u64, u64)>,
    closes_at: Option<u64>,
    /// The crews whose fleet was asked how they ended.
    asked: BTreeSet<EntityRef>,
    /// Those of them it couldn't be asked about: it is again once it is back.
    unasked: BTreeSet<EntityRef>,
    /// The starts to ask about, as their provider lists them nowhere.
    pub(super) unnamed: BTreeSet<EntityRef>,
}

impl Sidebar {
    /// The terminals people opened in which something runs, by workspace, then
    /// as each shows them: no workspace of a finished crew closes by itself or
    /// by Close all while one of these is in it. Told the same again, it
    /// allocates nothing.
    pub fn observe_running<'a>(&mut self, running: impl IntoIterator<Item = RunningIn<'a>, IntoIter: Clone>) {
        let running = running.into_iter();
        let known = &self.finished.running;
        if running.clone().count() == known.len() && running.clone().zip(known).all(|(now, before)| before.is(now)) {
            return;
        }
        let before = std::mem::replace(&mut self.finished.running, running.map(|running| running.to_owned()).collect());
        self.finished.followed = None;
        // Most terminals are in no finished crew's workspace, and a name can
        // change often.
        let kept = self.finished_workspaces();
        let of_finished = |running: &&Running| kept.iter().any(|(_, id)| *id == running.workspace);
        if before.iter().filter(of_finished).ne(self.finished.running.iter().filter(of_finished)) {
            self.invalidate();
        }
    }

    /// Follow finished crews' workspaces up to `unix_ms`, the wall clock's
    /// time, which their records keep: close those due, and ask how a crew
    /// ended where its rows didn't say. A host calls this after each change
    /// and at [`next_finished_close`](Self::next_finished_close); a call
    /// with nothing changed or due allocates nothing.
    pub fn follow_finished(&mut self, unix_ms: u64) -> Vec<HostEffect> {
        if self.finished.followed == Some((self.revision, self.records_changed)) && self.finished.closes_at.is_none_or(|at| unix_ms < at) {
            return vec![];
        }
        let subjects = self.state.workspace_subjects();
        let (order, shown) = self.observed_order();
        let before = std::mem::replace(&mut self.finished.shown, shown);
        let looked = |id| before != shown && (before == Some(id) || shown == Some(id));
        let pinned: BTreeSet<EntityRef> = self.ref_targets().collect();
        let (mut effects, mut due, mut closes_at) = (vec![], vec![], None::<u64>);
        for id in order {
            let subject = subjects.get(&id);
            let crew = subject.and_then(|subject| self.finished_crew(subject));
            let Some(entry) = self.workspaces.get_mut(&id) else { continue };
            let idle_since = crew.as_ref().map(|_| match entry.record.finished.get().idle_since_ms {
                Some(since) if !looked(id) => since.min(unix_ms),
                _ => unix_ms,
            });
            entry.record.finished.follow(&mut self.clock, |finished| finished.idle_since_ms = idle_since);
            let (Some(crew), Some(since)) = (crew, idle_since) else { continue };
            if self.state.outcome_unread(&crew) && self.finished.asked.insert(crew.clone()) {
                let request_id = self.request_id();
                self.pending.insert(request_id, Pending::Outcome(crew.clone()));
                effects.push(HostEffect::ReadOutcome { request_id, entity: crew.clone() });
            }
            let held = shown == Some(id) || self.kept_open(id, subject, &crew, &pinned).is_some();
            let at = match self.nothing_to_open(id, subject, &crew) {
                true => unix_ms,
                false => since.saturating_add(lifecycle::CLOSE_FINISHED_AFTER_MS),
            };
            if !held && at <= unix_ms {
                due.push(id);
            } else if !held {
                closes_at = Some(closes_at.map_or(at, |next| next.min(at)));
            }
        }
        effects.extend(self.close_finished(&due));
        self.ask_of_started(&mut effects);
        self.publish_workspaces();
        self.finished.closes_at = closes_at;
        self.finished.followed = Some((self.revision, self.records_changed));
        effects
    }

    /// When the next finished crew's workspace closes, by the wall clock, if nothing changes before.
    pub fn next_finished_close(&self) -> Option<u64> {
        self.finished.closes_at
    }

    /// Answer a [`HostEffect::ReadOutcome`]: the state the fleet keeps the
    /// crew in and why, or none where it has no row of it. One that couldn't
    /// be asked is [`outcome_unasked`](Self::outcome_unasked).
    pub fn complete_outcome(&mut self, request_id: u64, state: Option<&str>, why: Option<&str>) {
        let Some(crew) = self.take_outcome(request_id) else { return };
        // A start it says is under way is waited for again; one it says
        // nothing of has ended.
        let going = state.is_some_and(|state| Outcome::of(state).is_none());
        if !going {
            self.finished.asked.insert(crew.clone());
        }
        let awaited = self.state.awaits(&crew);
        if going && self.state.is_started(&crew) {
            self.state.await_start(&crew, true);
        } else if awaited {
            self.state.await_start(&crew, false);
        }
        let noted = state.is_some_and(|state| self.state.note_ended_state(&crew, state, why)) || self.state.note_unsaid(&crew);
        if noted || awaited != self.state.awaits(&crew) {
            self.invalidate();
            self.refresh_workspace_records();
            self.follow_started();
        }
    }

    /// The fleet couldn't be asked for a [`HostEffect::ReadOutcome`], which
    /// says nothing of the crew: it is asked again once it is back.
    pub fn outcome_unasked(&mut self, request_id: u64) {
        let Some(crew) = self.take_outcome(request_id) else { return };
        self.finished.unasked.insert(crew);
    }

    fn take_outcome(&mut self, request_id: u64) -> Option<EntityRef> {
        if !matches!(self.pending.get(&request_id), Some(Pending::Outcome(_))) {
            return None;
        }
        let Some(Pending::Outcome(crew)) = self.pending.remove(&request_id) else { return None };
        // Its workspace may have waited for this to close.
        self.finished.followed = None;
        Some(crew)
    }

    /// The fleet of `provider` is back: what it couldn't be asked, it can.
    pub(super) fn ask_again(&mut self, provider: &str) {
        let Finished { asked, unasked, .. } = &mut self.finished;
        asked.retain(|crew| crew.provider != provider || !unasked.contains(crew));
        unasked.retain(|crew| crew.provider != provider);
        self.finished.followed = None;
    }

    /// Follow which crew is shown, for the place of one that finishes
    /// meanwhile. Returns whether that changed what the sidebar shows.
    pub(super) fn follow_shown_crew(&mut self, subjects: &BTreeMap<WorkspaceId, EntityRef>) -> bool {
        let shown = self.state.workspaces().iter().find(|tab| tab.active).and_then(|tab| self.state.crew(subjects.get(&tab.tab_id)?));
        self.state.follow_shown_crew(shown)
    }

    /// Close all of the finished group `key`: the crews whose rows name
    /// nothing that keeps them open, each with every workspace of its.
    pub(super) fn close_finished_group(&mut self, key: &PlacementKey) -> Result<Vec<HostEffect>, String> {
        let crews: BTreeSet<EntityRef> = (self.snapshot_shared().surface.node(key))
            .filter(|node| node.entity.kind == FINISHED_KIND)
            .ok_or("no such group of finished crews")?
            .children
            .iter()
            .filter(|crew| crew.held.is_none())
            .map(|crew| crew.entity.clone())
            .collect();
        if crews.is_empty() {
            return Err("Each of these is kept open, as its row says".into());
        }
        let closing: BTreeSet<WorkspaceId> =
            self.finished_workspaces().into_iter().filter(|(crew, _)| crews.contains(crew)).map(|(_, id)| id).collect();
        let order: Vec<WorkspaceId> = self.observed_order().0.into_iter().filter(|id| closing.contains(id)).collect();
        Ok(self.close_finished(&order))
    }

    /// The open workspaces that keep each finished crew's row: its own, and
    /// those of what is under it.
    fn finished_workspaces(&self) -> Vec<(EntityRef, WorkspaceId)> {
        let open = self.state.workspaces().iter().map(|tab| tab.tab_id).filter(|id| self.workspaces.contains_key(id));
        let mut kept = vec![];
        for id in open {
            match self.retained_paths.get(&id) {
                Some(path) => {
                    let crews = path.iter().filter(|entity| entity.kind == KIND_CONVOY && self.state.crew_finished(entity));
                    kept.extend(crews.map(|crew| (crew.clone(), id)));
                }
                // Its row hasn't been placed yet.
                None => {
                    let subject = self.workspaces.get(&id).and_then(|entry| entry.record.subject());
                    kept.extend(subject.and_then(|subject| self.finished_crew(subject)).map(|crew| (crew, id)));
                }
            }
        }
        kept
    }

    /// What keeps finished crews' rows, each with its crew: the one answer to
    /// what their rows say, what Close all closes and what a row's menu offers.
    fn holds(&self) -> Vec<(EntityRef, Hold)> {
        let kept = self.finished_workspaces();
        if kept.is_empty() {
            return vec![];
        }
        let subjects = self.state.workspace_subjects();
        let pinned: BTreeSet<EntityRef> = self.ref_targets().collect();
        let held = kept.into_iter().filter_map(|(crew, id)| {
            let subject = subjects.get(&id);
            let of = subject.and_then(|subject| self.finished_crew(subject));
            let by = match &of {
                Some(of) => self.kept_open(id, subject, of, &pinned)?,
                // Nothing closes it for this crew's sake.
                None => self.running_in(id).unwrap_or(Holder::Open),
            };
            Some((crew, Hold { workspace: id, name: self.workspace_name(id), by }))
        });
        held.collect()
    }

    /// Why each finished crew that Close all can't close stays open.
    pub(super) fn held_crews(&self) -> BTreeMap<EntityRef, String> {
        let mut held = BTreeMap::<EntityRef, String>::new();
        for (crew, hold) in self.holds() {
            let said = held.entry(crew).or_default();
            if !said.is_empty() {
                said.push_str(". ");
            }
            said.push_str(&hold.to_string());
        }
        held
    }

    /// What keeps `entity` open: a finished crew, or what one of its
    /// workspaces is of.
    pub(crate) fn holds_on(&self, entity: &EntityRef) -> Vec<Hold> {
        let mut holds = self.holds();
        if entity.kind != KIND_CONVOY {
            let subjects = self.state.workspace_subjects();
            holds.retain(|(_, hold)| subjects.get(&hold.workspace) == Some(entity));
            holds.dedup_by_key(|(_, hold)| hold.workspace);
        } else {
            holds.retain(|(crew, _)| crew == entity);
        }
        holds.into_iter().map(|(_, hold)| hold).collect()
    }

    /// What a person calls the workspace.
    fn workspace_name(&self, id: WorkspaceId) -> String {
        self.overlay(id).ok().and_then(|overlay| overlay.name.or(overlay.subject_name)).unwrap_or_else(|| "Workspace".into())
    }

    fn running_in(&self, id: WorkspaceId) -> Option<Holder> {
        let terminals: Vec<Running> = self.finished.running.iter().filter(|running| running.workspace == id).cloned().collect();
        (!terminals.is_empty()).then_some(Holder::Running(terminals))
    }

    /// What keeps the workspace `id` of the finished `crew` open until the
    /// person changes something, if anything does.
    fn kept_open(&self, id: WorkspaceId, subject: Option<&EntityRef>, crew: &EntityRef, pinned: &BTreeSet<EntityRef>) -> Option<Holder> {
        if let Some(running) = self.running_in(id) {
            Some(running)
        } else if pinned.contains(crew) || subject.is_some_and(|subject| pinned.contains(subject)) {
            Some(Holder::Pinned)
        } else if self.has_start(id) {
            Some(Holder::NotStarted)
        } else {
            None
        }
    }

    /// Whether the workspace `id` is of a crew that failed for good and holds
    /// nothing, so that there is nothing to go back to: it closes at once
    /// (wheelhouse#997), or once its fleet has said how it ended, as it may
    /// have been run again unseen.
    fn nothing_to_open(&self, id: WorkspaceId, subject: Option<&EntityRef>, crew: &EntityRef) -> bool {
        subject == Some(crew)
            && !self.pending.values().any(|pending| matches!(pending, Pending::Outcome(asked) if asked == crew))
            && self.state.crew_failed_for_good(crew)
            && self.workspaces.get(&id).is_some_and(|entry| entry.record.holds_nothing())
    }

    /// The crew a workspace of `subject` is of, if it has finished.
    fn finished_crew(&self, subject: &EntityRef) -> Option<EntityRef> {
        self.state.crew(subject).filter(|crew| self.state.crew_finished(crew))
    }

    /// Close these open workspaces for good, and show another if the one
    /// shown was among them.
    fn close_finished(&mut self, closing: &[WorkspaceId]) -> Vec<HostEffect> {
        let (mut order, shown) = self.observed_order();
        let mut next = shown;
        let mut effects = vec![];
        for &id in closing {
            next = lifecycle::next_shown(&order, next, id);
            order.retain(|open| *open != id);
            self.forget_workspace(id);
            // The next observe would drop its path; the row goes now.
            self.retained_paths.remove(&id);
            effects.push(HostEffect::CloseWorkspace { workspace: id, kept: false });
        }
        if let Some(workspace) = next.filter(|_| next != shown) {
            effects.push(HostEffect::ShowWorkspace { workspace });
        }
        effects
    }
}
