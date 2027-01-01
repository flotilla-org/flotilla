//! Finished crews whose workspaces are still open (sidebar-rules.md,
//! decision 15): when each closes by itself, Close all, and asking the fleet
//! how one ended when its rows went without saying. What finished, and where
//! its row goes, is state.rs's.
use std::collections::{BTreeMap, BTreeSet};

use super::{HostEffect, Pending, Sidebar};
use crate::{
    lifecycle::{self, Outcome},
    presentation::FINISHED_KIND,
    EntityRef, PlacementKey, WorkspaceId,
};

/// What following finished crews' workspaces keeps between calls.
#[derive(Default)]
pub(super) struct Finished {
    /// The workspaces something a person started still runs in.
    running: BTreeSet<WorkspaceId>,
    /// The workspace last known to be shown.
    shown: Option<WorkspaceId>,
    /// What was followed last: the sidebar's revision and its records'.
    pub(super) followed: Option<(u64, u64)>,
    closes_at: Option<u64>,
    /// The crews whose fleet was asked how they ended, since it was last
    /// connected.
    asked: BTreeSet<EntityRef>,
    /// When each start flotilla says nothing of is asked about next.
    pub(super) ask_at: BTreeMap<EntityRef, u64>,
}

impl Sidebar {
    /// The open workspaces in which something a person started is still
    /// running, such as a terminal of their own: none of a finished crew's
    /// closes by itself or by Close all while it is one of these.
    /// Told the same again, it allocates nothing.
    pub fn observe_running(&mut self, workspaces: impl IntoIterator<Item = WorkspaceId, IntoIter: Clone>) {
        let workspaces = workspaces.into_iter();
        let running = &mut self.finished.running;
        if workspaces.clone().count() != running.len() || !workspaces.clone().all(|id| running.contains(&id)) {
            *running = workspaces.collect();
            self.finished.followed = None;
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
        let asks_at = self.ask_of_started(unix_ms, &mut effects);
        let closes_at = closes_at.into_iter().chain(asks_at).min();
        self.publish_workspaces();
        self.finished.closes_at = closes_at;
        self.finished.followed = Some((self.revision, self.records_changed));
        effects
    }

    /// When the next finished crew's workspace closes, or a start is asked
    /// about, by the wall clock, if nothing changes before.
    pub fn next_finished_close(&self) -> Option<u64> {
        self.finished.closes_at
    }

    /// Answer a [`HostEffect::ReadOutcome`]: the state the fleet keeps the
    /// crew in and why, or none where it has no row of it or couldn't be
    /// asked.
    pub fn complete_outcome(&mut self, request_id: u64, state: Option<&str>, why: Option<&str>) {
        if !matches!(self.pending.get(&request_id), Some(Pending::Outcome(_))) {
            return;
        }
        let Some(Pending::Outcome(crew)) = self.pending.remove(&request_id) else { return };
        // Its workspace may have waited for this to close.
        self.finished.followed = None;
        // A start it says is under way is waited for again; one it says
        // nothing of has ended.
        let going = state.is_some_and(|state| Outcome::of(state).is_none());
        let awaited = self.state.awaits(&crew);
        if going && self.state.is_started(&crew) {
            self.state.await_start(&crew, true);
        } else if awaited {
            self.state.await_start(&crew, false);
        }
        let noted = state.is_some_and(|state| self.state.note_ended_state(&crew, state, why));
        if noted || awaited != self.state.awaits(&crew) {
            self.invalidate();
            self.refresh_workspace_records();
            self.follow_started();
        }
    }

    /// Follow which crew is shown, for the place of one that finishes
    /// meanwhile. Returns whether that changed what the sidebar shows.
    pub(super) fn follow_shown_crew(&mut self, subjects: &BTreeMap<WorkspaceId, EntityRef>) -> bool {
        let shown = self.state.workspaces().iter().find(|tab| tab.active).and_then(|tab| self.state.crew(subjects.get(&tab.tab_id)?));
        self.state.follow_shown_crew(shown)
    }

    /// Close All of the finished group `key`: every workspace of its crews
    /// but those kept open, which it names.
    pub(super) fn close_finished_group(&mut self, key: &PlacementKey) -> Result<Vec<HostEffect>, String> {
        let crews: Vec<(EntityRef, String)> = (self.snapshot_shared().surface.node(key))
            .filter(|node| node.entity.kind == FINISHED_KIND)
            .ok_or("no such group of finished crews")?
            .children
            .iter()
            .map(|node| (node.entity.clone(), node.label.clone()))
            .collect();
        let subjects = self.state.workspace_subjects();
        let pinned: BTreeSet<EntityRef> = self.ref_targets().collect();
        let (mut closing, mut left) = (vec![], vec![]);
        for id in self.observed_order().0.into_iter().filter(|id| self.workspaces.contains_key(id)) {
            let subject = subjects.get(&id);
            let crew = subject.and_then(|subject| self.state.crew(subject));
            let Some((crew, label)) = crews.iter().find(|(entity, _)| Some(entity) == crew.as_ref()) else { continue };
            let Some(reason) = self.kept_open(id, subject, crew, &pinned) else {
                closing.push(id);
                continue;
            };
            let named = format!("{label} ({reason})");
            if !left.contains(&named) {
                left.push(named);
            }
        }
        let mut effects = self.close_finished(&closing);
        if !left.is_empty() {
            let text = format!("Left open: {}", left.join(", "));
            effects.push(HostEffect::Say { text });
        }
        Ok(effects)
    }

    /// Why the workspace `id` of the finished `crew` stays open until the
    /// person changes something, if it does.
    fn kept_open(
        &self,
        id: WorkspaceId,
        subject: Option<&EntityRef>,
        crew: &EntityRef,
        pinned: &BTreeSet<EntityRef>,
    ) -> Option<&'static str> {
        if self.finished.running.contains(&id) {
            Some("terminal running")
        } else if pinned.contains(crew) || subject.is_some_and(|subject| pinned.contains(subject)) {
            Some("pinned")
        } else if self.has_start(id) {
            Some("it didn't start")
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
