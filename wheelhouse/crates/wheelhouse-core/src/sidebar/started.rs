//! What a `+` workspace was asked to start (docs/design/new-picker): the
//! workspace becomes the convoy's as it is started, and keeps what was asked
//! for until an agent is up, so a start that fails can be made again. How the
//! start is going is flotilla's to say; here it is only put in words.
use std::collections::{BTreeMap, BTreeSet};

use super::{Finished, HostEffect, Launching, Pending, Sidebar};
use crate::{
    lifecycle::Outcome,
    picker::ConvoyStart,
    records::SubjectRecord,
    state::{CrewStanding, KEY_SUBJECT_PARENT},
    workspace::{Started, Subject},
    EntityRef, MetadataValue, WorkspaceId,
};

/// How long flotilla has to list what it took before it is asked by address.
pub const ASK_STARTED_AFTER_MS: u64 = 5_000;
/// How long until it is asked again about a start it said nothing of.
const ASK_AGAIN_AFTER_MS: u64 = 60_000;

/// How much of a message its workspace shows while it starts.
const SHOWN_CHARS: usize = 1_500;

/// What a workspace shows of its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartShown {
    /// The convoy it became.
    pub convoy: EntityRef,
    /// What was asked for, as much as is shown of it.
    pub message: String,
    pub heading: String,
    pub detail: String,
    /// It is over without an agent: it can be made again, or changed first.
    pub over: bool,
}

impl Sidebar {
    /// The workspace of a `+` becomes the convoy it starts, in its place:
    /// flotilla will publish it at the address its name gives.
    pub(super) fn start_in_place(&mut self, id: WorkspaceId, start: ConvoyStart) -> Result<Vec<HostEffect>, String> {
        let record = self.workspace(id)?;
        let before = record.subject.get().clone();
        let started = record.started.get().clone();
        if before.entity.is_some() && started.is_none() {
            return Err(format!("workspace {id} has a subject, so a start leaves it as it is"));
        }
        if started.is_some() && !self.start_is_over(id) {
            return Err(format!("workspace {id} has started a convoy already"));
        }
        let daemon = self.picker_daemon(id)?;
        let provider = match &before.entity {
            Some(convoy) => convoy.provider.clone(),
            None => self.state.start_provider(self.picker_providers.get(&id).map(String::as_str), &start.project)?,
        };
        // Another try is another convoy, so it has another name.
        let mut salt = id.to_bytes().to_vec();
        salt.extend(before.entity.iter().flat_map(|convoy| convoy.id.bytes()));
        let name = start.name(&salt);
        let argv = start.argv(&daemon, &name);
        let convoy = EntityRef::new(provider, "convoy", start.address(&name));
        let user_name = self.workspace(id)?.overlay(None).name;
        self.launching.insert(id, Launching { before, started, user_name });
        let label = start.title().map_or_else(|| first_line(&start.brief), str::to_owned);
        let kept = Started { harnesses: start.harnesses.clone(), start };
        self.become_convoy(id, convoy, label, kept)?;
        self.start_refusals.remove(&id);
        self.changing.remove(&id);
        Ok(vec![HostEffect::RunCommand { argv }])
    }

    fn become_convoy(&mut self, id: WorkspaceId, convoy: EntityRef, label: String, kept: Started) -> Result<(), String> {
        let project = EntityRef::new(&convoy.provider, "project", format!("project:{}", kept.start.project));
        let parent = MetadataValue::EntityRefs([project.clone()].into());
        let seen = self.state.evaluation_time();
        let record = |label, facts| SubjectRecord { label, ended: false, last_seen_ms: Some(seen), facts };
        let retained = BTreeMap::from([
            (convoy.clone(), record(Some(label), [(KEY_SUBJECT_PARENT.to_owned(), parent)].into())),
            (project.clone(), record(self.state.subject_label(&project), BTreeMap::new())),
        ]);
        let entry = self.workspaces.get_mut(&id).ok_or("not registered")?;
        entry.record.life.follow(&mut self.clock, |life| life.kept = Some(false));
        entry.record.started.follow(&mut self.clock, |started| *started = Some(kept));
        entry.record.follow_subject(&mut self.clock, Subject { entity: Some(convoy.clone()), retained });
        entry.record.set_name(&mut self.clock, None);
        self.state.await_start(&convoy, true);
        self.rebound(id, Some(&convoy));
        Ok(())
    }

    /// The workspace `id` has another subject, or none.
    fn rebound(&mut self, id: WorkspaceId, subject: Option<&EntityRef>) {
        self.state.bind_workspace_subject(id, subject);
        self.retained_paths.remove(&id);
        self.retained_paths_revision = None;
        self.names_changed = self.clock.tick();
        self.snapshot.take();
        self.finished.followed = None;
        self.maintain(true);
        self.refresh_all_content(true, None);
    }

    /// Flotilla took the start of `workspace`: its command is done.
    pub fn convoy_start_accepted(&mut self, workspace: WorkspaceId) {
        if self.launching.remove(&workspace).is_none() {
            return;
        }
        let start = self.workspaces.get(&workspace).and_then(|entry| entry.record.started.get().clone());
        if let Some(started) = start {
            self.picker.started(&started.start);
        }
        self.finished.followed = None;
        self.invalidate();
    }

    /// Flotilla refused the start made in `workspace`, which goes back to
    /// what it was, with the choices to change and the reason.
    pub fn convoy_start_refused(&mut self, workspace: WorkspaceId, reason: String) {
        if self.starting.remove(&workspace).is_some() {
            self.start_refusals.insert(workspace, reason);
            self.invalidate();
            return;
        }
        let Some(Launching { before, started, user_name }) = self.launching.remove(&workspace) else { return };
        // A workspace closed meanwhile has nothing to take back.
        let Some(entry) = self.workspaces.get_mut(&workspace) else { return };
        if started.is_some() {
            self.changing.insert(workspace);
        }
        let subject = before.entity.clone();
        entry.record.started.follow(&mut self.clock, |kept| *kept = started);
        entry.record.follow_subject(&mut self.clock, before);
        entry.record.set_name(&mut self.clock, user_name);
        self.start_refusals.insert(workspace, reason);
        self.rebound(workspace, subject.as_ref());
    }

    /// Start again what `workspace` was asked to start and didn't.
    pub(super) fn retry_start(&mut self, id: WorkspaceId) -> Result<Vec<HostEffect>, String> {
        let kept = self.workspace(id)?.started.get().clone().ok_or_else(|| format!("workspace {id} has no start to make again"))?;
        self.start_in_place(id, ConvoyStart { harnesses: kept.harnesses, ..kept.start })
    }

    /// Go back to choosing what `workspace` starts, from what was asked for,
    /// which its picker is filled with.
    pub fn change_start(&mut self, id: WorkspaceId) -> Result<ConvoyStart, String> {
        let started = self.workspace(id)?.started.get().clone().ok_or_else(|| format!("workspace {id} has no start to change"))?;
        if !self.start_is_over(id) {
            return Err(format!("workspace {id} is still starting"));
        }
        self.changing.insert(id);
        self.invalidate();
        Ok(started.start)
    }

    /// Whether `workspace` is one its `+` started something in, until an
    /// agent is up. It allocates nothing.
    pub fn has_start(&self, workspace: WorkspaceId) -> bool {
        self.workspaces.get(&workspace).is_some_and(|entry| entry.record.started.get().is_some())
    }

    fn start_is_over(&self, id: WorkspaceId) -> bool {
        let subject = self.workspaces.get(&id).and_then(|entry| entry.record.subject());
        !self.launching.contains_key(&id) && subject.is_some_and(|convoy| self.state.crew_standing(convoy).outcome.is_some())
    }

    /// What `workspace` shows of its start: none once an agent is up, or
    /// while what to start is being changed.
    pub fn start_shown(&self, workspace: WorkspaceId) -> Option<StartShown> {
        let record = &self.workspaces.get(&workspace)?.record;
        let started = record.started.get().as_ref().filter(|_| !self.changing.contains(&workspace))?;
        let convoy = record.subject()?;
        let standing = self.state.crew_standing(convoy);
        let asking = self.launching.contains_key(&workspace);
        let (heading, detail) = match (asking, standing.outcome) {
            (false, Some(Outcome::Failed)) => {
                // Only who watched it start knows that no agent ever ran.
                let watched = self.watched.contains(&workspace);
                let heading = if watched { "This didn't start" } else { "This failed" };
                (heading, standing.why.unwrap_or_else(|| "flotilla gives no reason.".into()))
            }
            (false, Some(_)) => ("This has ended", "flotilla didn't say how it ended.".into()),
            _ => ("Starting", progress(asking, &standing)),
        };
        let over = !asking && standing.outcome.is_some();
        let message = match started.start.brief.char_indices().nth(SHOWN_CHARS) {
            Some((end, _)) => format!("{}…", started.start.brief[..end].trim_end()),
            None => started.start.brief.clone(),
        };
        Some(StartShown { convoy: convoy.clone(), message, heading: heading.into(), detail, over })
    }

    /// Bring started workspaces up to date: what was asked for goes once an
    /// agent is up, or once it ended other than by failing.
    pub(super) fn follow_started(&mut self) {
        if self.workspaces.values().all(|entry| entry.record.started.get().is_none()) {
            if self.state.set_started(BTreeSet::new()) {
                self.invalidate();
            }
            return;
        }
        let mut done = vec![];
        for (&id, entry) in &self.workspaces {
            let Some(convoy) = entry.record.subject().filter(|_| entry.record.started.get().is_some()) else { continue };
            let standing = self.state.crew_standing(convoy);
            if standing.named && standing.outcome.is_none() {
                self.watched.insert(id);
            }
            let over = matches!(standing.outcome, Some(Outcome::Landed | Outcome::Abandoned | Outcome::Finished));
            if !self.launching.contains_key(&id) && (standing.running || over) {
                done.push(id);
            }
        }
        for id in &done {
            let Some(entry) = self.workspaces.get_mut(id) else { continue };
            entry.record.forget_start(&mut self.clock);
            self.changing.remove(id);
            self.watched.remove(id);
        }
        let started = self.workspaces.values().filter(|entry| entry.record.started.get().is_some());
        let started = started.filter_map(|entry| entry.record.subject().cloned()).collect();
        if self.state.set_started(started) || !done.is_empty() {
            self.invalidate();
        }
        if !done.is_empty() {
            self.refresh_all_content(true, None);
        }
    }

    /// Ask by its address about each start flotilla took and doesn't list:
    /// one that failed at once was never listed. Returns when to ask next.
    pub(super) fn ask_of_started(&mut self, unix_ms: u64, effects: &mut Vec<HostEffect>) -> Option<u64> {
        let mut next = None::<u64>;
        let mut asked_of = BTreeMap::new();
        for (id, entry) in &self.workspaces {
            let Some(convoy) = entry.record.subject().filter(|_| entry.record.started.get().is_some()) else { continue };
            if self.launching.contains_key(id) || self.state.provider_is_stale(&convoy.provider) {
                continue;
            }
            let after = match (self.state.awaits(convoy), self.state.crew_standing(convoy).outcome) {
                (true, _) => ASK_STARTED_AFTER_MS,
                (_, Some(Outcome::Unsaid)) => ASK_AGAIN_AFTER_MS,
                _ => continue,
            };
            asked_of.insert(convoy.clone(), after);
        }
        let Finished { ask_at, .. } = &mut self.finished;
        ask_at.retain(|convoy, _| asked_of.contains_key(convoy));
        let mut due = vec![];
        for (convoy, after) in asked_of {
            let at = ask_at.entry(convoy.clone()).or_insert(unix_ms + after);
            if *at <= unix_ms {
                *at = unix_ms + after;
                due.push(convoy);
            }
            next = Some(next.map_or(*at, |next| next.min(*at)));
        }
        for entity in due {
            if self.pending.values().any(|pending| matches!(pending, Pending::Outcome(asked) if *asked == entity)) {
                continue;
            }
            let request_id = self.request_id();
            self.pending.insert(request_id, Pending::Outcome(entity.clone()));
            effects.push(HostEffect::ReadOutcome { request_id, entity });
        }
        next
    }

    /// What the picker of `workspace` is to be filled with, where it is being
    /// changed.
    pub fn changing_start(&self, workspace: WorkspaceId) -> Option<&ConvoyStart> {
        let started = self.workspaces.get(&workspace)?.record.started.get().as_ref()?;
        self.changing.contains(&workspace).then_some(&started.start)
    }
}

/// What is happening to a start, and where.
fn progress(asking: bool, standing: &CrewStanding) -> String {
    let on = standing.host.as_deref().map(|host| format!(" on {host}")).unwrap_or_default();
    match standing.readiness.as_deref() {
        _ if asking => "Asking flotilla to start it…".into(),
        _ if !standing.named => "flotilla has taken it, and is finding a machine for it…".into(),
        Some("ready") => format!("Its sandbox{on} is ready. Starting its agent…"),
        Some("blocked") => format!("Something is holding up its sandbox{on}. flotilla hasn't given up on it."),
        Some("failed") => format!("Its sandbox{on} couldn't be made ready…"),
        _ => format!("Making its sandbox ready{on}…"),
    }
}

/// A title for what has none yet: the message's first words.
fn first_line(brief: &str) -> String {
    const LONGEST: usize = 60;
    let line = brief.trim().lines().next().unwrap_or_default().trim();
    if line.chars().count() <= LONGEST {
        return line.to_owned();
    }
    let cut: String = line.chars().take(LONGEST).collect();
    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(words, _)| words))
}
