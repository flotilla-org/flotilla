//! One workspace's logical state: its subject, its slots (the Workspace
//! Overlay over a cached baseline), its arrangement and its saved portable
//! Target Resolutions. It is also the `workspace/<id>` record: each part is
//! persisted without its generation.
//!
//! Each part is [`Versioned`] on the sidebar's one clock, so every change
//! moves a generation, and the record's generation is the latest of its
//! parts': it can't change without moving.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    lifecycle::Life,
    managed::{DesiredContent, ManagedContent, SlotSource},
    picker::{Choices, ConvoyStart},
    records,
    records::SubjectRecord,
    slots::{
        flag, Arrangement, ArrangementCommit, ArrangementDoc, ArrangementView, Baseline, OverlayView, Resolve, SlotInfo, StoredArrangement,
        WorkspaceSlots,
    },
    suggested_layout::{Content, RebindPolicy, ViewSpec, PRIMARY_SLOT},
    target_resolution::{PortableResolution, SavedResolution, SavedResolutions},
    variables::{self, Variable},
    versioned::{Clock, CommitError, Versioned},
    workspace_layout::{LayoutPlan, Planner},
    EntityRef, LOCAL_PROVIDER,
};

/// The entity a workspace was opened for, and the entities on its path as
/// last seen, so its row can be drawn where it was when no producer
/// publishes them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Subject {
    pub entity: Option<EntityRef>,
    #[serde(with = "crate::records::pairs")]
    pub retained: BTreeMap<EntityRef, SubjectRecord>,
}

/// Which Workspace Layout a workspace shows, and the arrangements of those
/// it isn't showing (docs/core/sidebar-design/workspace-layouts.md).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutChoice {
    /// The layout the user chose; `None` follows the default. It is kept
    /// while the configuration lacks the layout, so restoring the layout
    /// restores the choice.
    pub chosen: Option<String>,
    /// The arrangements of the layouts not shown that the user edited, by
    /// layout name; the provider hint's is under `""`. Each comes back when
    /// its layout is shown again.
    pub stashed: BTreeMap<String, Arrangement>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub subject: Versioned<Subject>,
    pub slots: Versioned<WorkspaceSlots>,
    pub arrangement: StoredArrangement,
    pub resolutions: Versioned<SavedResolutions>,
    #[serde(default)]
    pub layouts: Versioned<LayoutChoice>,
    /// Whether it is kept, and its Workspace Home (lifecycle.rs). A record
    /// written before this part existed reads with `kept: None`.
    #[serde(default)]
    pub life: Versioned<Life>,
    #[serde(default)]
    pub finished: Versioned<FinishedCrew>,
    /// What was started here, until an agent is up.
    #[serde(default, skip_serializing_if = "nothing_started")]
    pub started: Versioned<Option<Started>>,
}

fn nothing_started(started: &Versioned<Option<Started>>) -> bool {
    started.get().is_none()
}

/// What a person asked to be started, kept only so that a start that failed
/// can be made again or changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub start: ConvoyStart,
    /// The harnesses the start went with, which a [`ConvoyStart`] leaves out
    /// of a record.
    #[serde(default)]
    pub harnesses: Choices,
}

/// What a workspace keeps of its crew having finished.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedCrew {
    /// When it was last looked at, or the crew was first known to have
    /// finished if that is later, by the wall clock; none while the crew
    /// hasn't finished.
    pub idle_since_ms: Option<u64>,
    /// Its fleet gave it more than its own page to show, such as an agent's
    /// session: kept once that has gone, as there was something to go back to.
    #[serde(default)]
    pub had_views: bool,
}

impl WorkspaceRecord {
    /// The record's generation: it changes whenever any part does, and is
    /// never reused.
    pub fn generation(&self) -> u64 {
        let parts = [self.content_generation(), self.life.generation(), self.finished.generation(), self.started.generation()];
        parts.into_iter().fold(self.subject.generation(), u64::max)
    }

    /// The generation of what a host reads as workspace content: slots,
    /// arrangement, layout choice and resolutions.
    pub fn content_generation(&self) -> u64 {
        self.slots.generation().max(self.arrangement.generation()).max(self.resolutions.generation()).max(self.layouts.generation())
    }

    pub fn chosen_layout(&self) -> Option<&str> {
        self.layouts.get().chosen.as_deref()
    }

    /// Choose the layout to show, or follow the default with `None`. The
    /// caller then follows the layout it now shows
    /// ([`follow_baseline`](Self::follow_baseline)). Returns whether the
    /// choice changed.
    pub fn choose_layout(&mut self, clock: &mut Clock, chosen: Option<String>) -> bool {
        self.layouts.follow(clock, |layouts| layouts.chosen = chosen)
    }

    pub fn encode(&self) -> String {
        records::encode(self)
    }

    /// Read a record [`encode`](Self::encode) wrote, giving its parts
    /// generations no earlier state had (an arrangement only once stored).
    pub fn decode(text: &str, clock: &mut Clock) -> Result<Self, String> {
        let mut workspace: Self = records::decode(&variables::convert(text)?, "workspace")?;
        if let Some(arrangement) = workspace.arrangement.get() {
            arrangement.doc.check()?;
            if arrangement.owned && !arrangement.soft.is_empty() {
                return Err("an owned arrangement has no soft overrides".into());
            }
            workspace.arrangement.restamp(clock);
        }
        for arrangement in workspace.layouts.get().stashed.values() {
            arrangement.doc.check()?;
        }
        workspace.layouts.restamp(clock);
        for saved in workspace.resolutions.get().by_slot.values() {
            saved.resolution.check()?;
        }
        workspace.subject.restamp(clock);
        workspace.slots.restamp(clock);
        workspace.life.restamp(clock);
        workspace.finished.restamp(clock);
        workspace.started.restamp(clock);
        let stamp = clock.next();
        if !workspace.resolutions.follow(clock, |r| r.restamp(stamp)) {
            workspace.resolutions.restamp(clock);
        }
        Ok(workspace)
    }

    pub fn subject(&self) -> Option<&EntityRef> {
        self.subject.get().entity.as_ref()
    }

    /// Whether it never had anything but its subject's own primary, which no
    /// resolution is saved for, and has nothing of the user's.
    pub fn holds_nothing(&self) -> bool {
        let (slots, layouts) = (self.slots.get(), self.layouts.get());
        let added = !slots.user.is_empty() || !slots.edits.is_empty() || slots.name.is_some() || slots.mood.is_some();
        let arranged = layouts.chosen.is_some()
            || !layouts.stashed.is_empty()
            || self.arrangement.get().as_ref().is_some_and(|arrangement| arrangement.owned || !arrangement.soft.is_empty());
        !self.finished.get().had_views && !added && !arranged && self.resolutions.get().by_slot.is_empty()
    }

    /// An agent is up in what was started here: nothing of what was asked for
    /// is kept, and the picker's place goes to what it became.
    pub fn forget_start(&mut self, clock: &mut Clock) {
        self.started.follow(clock, |started| *started = None);
        self.slots.follow(clock, |slots| slots.user.retain(|slot| slot.spec.presentation.as_deref() != Some("picker")));
        if self.slots.get().user.is_empty() {
            self.arrangement.follow(clock, |arrangement| *arrangement = None);
        }
    }

    pub fn add_variable(&mut self, clock: &mut Clock, name: &str, variable: Variable) {
        self.slots.follow(clock, |slots| drop(slots.variables.insert(name.to_owned(), variable)));
    }

    /// Whether it has no subject a provider publishes: a workspace the person
    /// made, or one opened from a template by name. It has a home of its own.
    pub fn is_local(&self) -> bool {
        self.subject().is_none_or(|subject| subject.provider == LOCAL_PROVIDER)
    }

    /// Whether the user's own slots include `key` (`u:<id>`).
    pub fn has_user_slot(&self, key: &str) -> bool {
        self.slots.get().user.iter().any(|slot| slot.key == key)
    }

    pub fn slot(&self, key: &str) -> Result<SlotInfo, String> {
        self.slots.get().slot(key).ok_or_else(|| format!("no slot {key:?}"))
    }

    /// The Facet the baseline's slot `key` shows, if it shows one.
    pub fn baseline_facet(&self, key: &str) -> Option<&str> {
        match &self.slots.get().baseline.as_ref()?.slot(key)?.spec.content {
            Content::ProviderFacet { facet, .. } => Some(facet),
            _ => None,
        }
    }

    /// Where a slot's resolution comes from: a baseline slot that follows
    /// its provider, showing the provider's Facet, resolves from the
    /// subject's layout; any other slot from its spec, as a local recipe or
    /// a provider facet (`facet` of the entity's own layout, `primary` for
    /// the `workspace.primary.*` facts).
    /// A baseline slot showing another entity's Facet that the subject
    /// doesn't resolve resolves from that entity, as opening it would: a
    /// convoy names its members, and each opens through its own Facets.
    /// A host-relative document resolves through its host's agent session
    /// now; it is held while the host has none, or is itself relative.
    pub fn slot_source(&self, slot: &SlotInfo, managed: &ManagedContent) -> SlotSource {
        let Content::HostDocument { relative_to, key } = &slot.spec.content else {
            let own = self.own_source(slot);
            return match &slot.spec.content {
                Content::ProviderFacet { entity, facet } if self.subject() != Some(entity) && managed.desired(&own).is_none() => {
                    SlotSource::Provider { entity: entity.clone(), slot: facet.clone() }
                }
                _ => own,
            };
        };
        let host = self.slot(relative_to).ok().filter(|host| !matches!(host.spec.content, Content::HostDocument { .. }));
        match host.and_then(|host| managed.agent_session(&self.slot_source(&host, managed))).and_then(|session| session.document(key)) {
            Some(document) => SlotSource::Local(document),
            None => SlotSource::Held,
        }
    }

    fn own_source(&self, slot: &SlotInfo) -> SlotSource {
        let follows = slot.in_baseline && !slot.detached && slot.flags & flag::FACET == 0;
        match (self.subject(), follows, &slot.spec.content) {
            (Some(subject), true, _) => SlotSource::Provider { entity: subject.clone(), slot: slot.key.clone() },
            (_, _, Content::ProviderFacet { entity, facet }) => SlotSource::Provider { entity: entity.clone(), slot: facet.clone() },
            (_, _, Content::Local(recipe)) => SlotSource::Local(recipe.clone()),
            (_, _, Content::HostDocument { .. } | Content::Variable { .. }) => SlotSource::Held,
        }
    }

    /// Record the subject and its path as retained now. Returns whether
    /// they changed.
    pub fn follow_subject(&mut self, clock: &mut Clock, subject: Subject) -> bool {
        self.subject.follow(clock, |current| *current = subject)
    }

    /// Adopt the subject's current Suggested Layout as the baseline, or
    /// none (a malformed or expired layout keeps the cached one), and bring
    /// the arrangement up to date with it and with the Workspace Layout the
    /// workspace shows now, which `planner` plans over the slots. Returns
    /// whether anything changed.
    pub fn follow_baseline(&mut self, clock: &mut Clock, baseline: Option<Baseline>, planner: &Planner<'_>) -> bool {
        let mut changed = false;
        let provides = |baseline: &Baseline| baseline.slots.iter().any(|slot| slot.key != PRIMARY_SLOT);
        if self.slots.get().baseline.iter().chain(&baseline).any(provides) {
            self.finished.follow(clock, |finished| finished.had_views = true);
        }
        if let Some(baseline) = baseline {
            let hint_changed = self.slots.get().baseline.as_ref().is_some_and(|old| old.hint != baseline.hint);
            changed = self.slots.follow(clock, |slots| {
                slots.set_baseline(baseline);
            });
            if hint_changed {
                changed |= self.arrangement.follow(clock, Arrangement::note_hint_change);
            }
        }
        let slots = self.slots.get().slots();
        let plan = planner(&slots);
        changed |= self.switch_layout(clock, plan.as_ref());
        // A layout follows the facts its matchers read, which change without
        // the slots changing.
        if changed || plan.is_some() || (self.arrangement.get().is_none() && !self.slots.get().is_empty()) {
            let baseline = self.slots.get().baseline.as_ref();
            changed |= self.arrangement.follow(clock, |stored| Arrangement::follow(stored, baseline, &slots, plan.as_ref()));
        }
        changed
    }

    /// Put the arrangement of the layout shown until now aside, if the user
    /// edited it, and bring back `plan`'s, when `plan` is another layout.
    /// Returns whether it was.
    fn switch_layout(&mut self, clock: &mut Clock, plan: Option<&LayoutPlan>) -> bool {
        let Some(current) = self.arrangement.get().clone() else {
            return false;
        };
        let shown = current.layout.as_ref().map(|layout| layout.name.clone()).unwrap_or_default();
        let next = plan.map(|plan| plan.name().to_owned()).unwrap_or_default();
        if shown == next {
            return false;
        }
        let mut restored = None;
        self.layouts.follow(clock, |layouts| {
            if current.owned || !current.soft.is_empty() {
                layouts.stashed.insert(shown, current);
            } else {
                layouts.stashed.remove(&shown);
            }
            restored = layouts.stashed.remove(&next);
        });
        self.arrangement.follow(clock, |stored| *stored = restored);
        true
    }

    /// Add the user's own slot, or edit a baseline slot (see
    /// [`WorkspaceSlots::set`]). The arrangement is unchanged, except that an
    /// unowned one shows a tombstoned slot this restores. A slot whose
    /// content changed loses its saved resolution. Returns whether anything
    /// changed.
    pub fn set_slot(
        &mut self,
        clock: &mut Clock,
        key: &str,
        spec: ViewSpec,
        rebind: RebindPolicy,
        planner: &Planner<'_>,
    ) -> Result<bool, String> {
        if let Content::ProviderFacet { entity, .. } = &spec.content {
            entity.check_provider()?;
        }
        let before = self.slots.get().clone();
        let changed = self.slots.edit(clock, |slots| slots.set(key, spec, rebind))?;
        if self.slots.get().hidden() != before.hidden() {
            self.follow_unowned(clock, planner);
        }
        self.forget_resolution_if_edited(clock, key, &before);
        Ok(changed)
    }

    /// Show another Facet of a slot's entity (see
    /// [`WorkspaceSlots::set_facet`]). The slot loses its saved resolution,
    /// which was another Facet's. Returns whether anything changed.
    pub fn set_slot_facet(&mut self, clock: &mut Clock, key: &str, facet: &str) -> Result<bool, String> {
        let before = self.slots.get().clone();
        let changed = self.slots.edit(clock, |slots| slots.set_facet(key, facet))?;
        self.forget_resolution_if_edited(clock, key, &before);
        Ok(changed)
    }

    /// Remove a slot (see [`WorkspaceSlots::remove`]). An owned arrangement
    /// keeps its tab, reported gone; one derived from the provider's hint
    /// loses it. Returns whether anything changed.
    pub fn remove_slot(&mut self, clock: &mut Clock, key: &str, planner: &Planner<'_>) -> Result<bool, String> {
        let removed = self.slots.edit(clock, |slots| slots.remove(key))?;
        if removed {
            self.follow_unowned(clock, planner);
            if self.slots.get().slot(key).is_none() {
                self.resolutions.follow(clock, |r| r.forget(key));
            }
        }
        Ok(removed)
    }

    /// Drop a baseline slot's override or tombstone. Returns whether there
    /// was one.
    pub fn reattach_slot(&mut self, clock: &mut Clock, key: &str, planner: &Planner<'_>) -> bool {
        let before = self.slots.get().clone();
        let reattached = self.slots.follow(clock, |slots| {
            slots.reattach(key);
        });
        if reattached {
            self.follow_unowned(clock, planner);
            self.forget_resolution_if_edited(clock, key, &before);
        }
        reattached
    }

    /// Set the user's name over the provider's, or drop it with `None`.
    /// Returns whether it changed. A change moves the slots' generation,
    /// which `Sidebar::name_generation` hosts copy names by.
    pub fn set_name(&mut self, clock: &mut Clock, name: Option<String>) -> bool {
        self.slots.follow(clock, |slots| slots.name = name)
    }

    /// Set the user's mood over the provider's, or drop it with `None`.
    /// Like the name, a change moves the slots' generation.
    pub fn set_mood(&mut self, clock: &mut Clock, mood: Option<String>) -> bool {
        self.slots.follow(clock, |slots| slots.mood = mood)
    }

    /// Forget a departed slot once the host has dealt with its instance.
    pub fn release_departed(&mut self, clock: &mut Clock, key: &str) -> bool {
        self.slots.follow(clock, |slots| {
            slots.release_departed(key);
        })
    }

    /// Commit the host's whole arrangement at `expected`, validated against
    /// the slot set and reconciled (see [`Arrangement::commit`]).
    pub fn commit_arrangement(
        &mut self,
        clock: &mut Clock,
        doc: ArrangementDoc,
        expected: u64,
        planner: &Planner<'_>,
    ) -> Result<ArrangementCommit, CommitError> {
        let slots = self.slots.get().slots();
        let plan = planner(&slots);
        let baseline = self.slots.get().baseline.as_ref();
        let (generation, placed) = self
            .arrangement
            .update(Some(expected), clock, |stored| Ok(Arrangement::commit(stored, doc, baseline, &slots, plan.as_ref())?))?;
        let stored = self.arrangement.get().as_ref().expect("committed");
        Ok(ArrangementCommit { generation, placed, gone: stored.gone(&slots).into_iter().collect(), owned: stored.owned })
    }

    /// Settle a provider change to an owned arrangement at `expected`.
    /// Returns the generation after.
    pub fn resolve_arrangement(
        &mut self,
        clock: &mut Clock,
        choice: Resolve,
        expected: u64,
        planner: &Planner<'_>,
    ) -> Result<u64, CommitError> {
        let slots = self.slots.get().slots();
        let plan = planner(&slots);
        let baseline = self.slots.get().baseline.as_ref();
        let (generation, ()) = self.arrangement.update(Some(expected), clock, |stored| {
            Arrangement::resolve(stored, choice, baseline, &slots, plan.as_ref());
            Ok(())
        })?;
        Ok(generation)
    }

    /// The arrangement, with where `planner`'s layout would show each
    /// unplaced Slot.
    pub fn arrangement_view(&self, planner: &crate::workspace_layout::Planner<'_>) -> ArrangementView {
        let slots = self.slots.get().slots();
        let plan = planner(&slots);
        Arrangement::view(&self.arrangement, &slots, plan.as_ref())
    }

    /// The overlay, with the subject's name the caller resolved.
    pub fn overlay(&self, subject_name: Option<String>) -> OverlayView {
        OverlayView::new(self.slots.get(), self.arrangement.get().as_ref(), subject_name)
    }

    /// The saved resolution for a slot, if any.
    pub fn resolution(&self, key: &str) -> Result<Option<SavedResolution>, String> {
        self.slot(key)?;
        Ok(self.resolutions.get().get(key).cloned())
    }

    /// Save a slot's portable resolution at the slot's `expected` generation
    /// (0 for none). `applied` is the identity of the slot resolution it
    /// resolves: when the slot is known to resolve to another, it is
    /// invalid. Returns the slot's generation after.
    pub fn set_resolution(
        &mut self,
        clock: &mut Clock,
        managed: &ManagedContent,
        key: &str,
        resolution: PortableResolution,
        applied: &str,
        expected: u64,
    ) -> Result<u64, CommitError> {
        let slot = self.slot(key)?;
        if let Some(DesiredContent::Ready(desired)) = managed.desired(&self.slot_source(&slot, managed)) {
            if desired.id() != applied {
                return Err(format!("slot {key:?} no longer resolves to what was applied: plan it again").into());
            }
        }
        let stamp = clock.next();
        let (_, generation) = self.resolutions.update(None, clock, |saved| saved.set(key, resolution, applied, expected, stamp))?;
        Ok(generation)
    }

    /// Clear a slot's saved resolution at its `expected` generation.
    /// Returns whether there was one.
    pub fn clear_resolution(&mut self, clock: &mut Clock, key: &str, expected: u64) -> Result<bool, CommitError> {
        let (_, cleared) = self.resolutions.update(None, clock, |saved| saved.clear(key, expected))?;
        Ok(cleared)
    }

    /// Clear saved resolutions the slot no longer resolves to: the slot has
    /// gone, or its resolution is known (Ready) and is not the one the
    /// resolution was saved against. Unavailable and Held keep them: expiry
    /// is silence, not a new target. Returns whether any were cleared.
    pub fn invalidate_resolutions(&mut self, clock: &mut Clock, managed: &ManagedContent) -> bool {
        if self.resolutions.get().by_slot.is_empty() {
            return false;
        }
        let sources: BTreeMap<String, SlotSource> =
            self.slots.get().slots().iter().map(|slot| (slot.key.clone(), self.slot_source(slot, managed))).collect();
        self.resolutions.follow(clock, |saved| {
            saved.retain(|key, saved| {
                let Some(source) = sources.get(key) else {
                    return false;
                };
                match managed.desired(source) {
                    Some(DesiredContent::Ready(desired)) => desired.id() == saved.against,
                    _ => true,
                }
            })
        })
    }

    /// Slot keys, for checking what a commit or a pin names.
    pub fn slot_keys(&self) -> BTreeSet<String> {
        self.slots.get().keys()
    }

    /// A slot whose content the user edited, or which went, loses its saved
    /// portable resolution: it was made for other content.
    fn forget_resolution_if_edited(&mut self, clock: &mut Clock, key: &str, before: &WorkspaceSlots) {
        let spec = |slots: &WorkspaceSlots| slots.slot(key).map(|slot| slot.spec);
        if spec(self.slots.get()) != spec(before) {
            self.resolutions.follow(clock, |r| r.forget(key));
        }
    }

    /// Re-derive an arrangement the user doesn't own after a slot edit that
    /// hides or shows a baseline slot. An owned one is left to the host.
    fn follow_unowned(&mut self, clock: &mut Clock, planner: &Planner<'_>) {
        if self.arrangement.get().as_ref().is_some_and(|a| !a.owned) {
            self.follow_slots(clock, planner);
        }
    }

    /// Bring the arrangement up to date with the slots, storing one if none
    /// is stored yet. Returns whether it changed.
    fn follow_slots(&mut self, clock: &mut Clock, planner: &Planner<'_>) -> bool {
        let slots = self.slots.get().slots();
        let plan = planner(&slots);
        let baseline = self.slots.get().baseline.as_ref();
        self.arrangement.follow(clock, |stored| Arrangement::follow(stored, baseline, &slots, plan.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MetadataValue;

    #[test]
    fn records_round_trip_at_generations_no_earlier_state_had() {
        let mut clock = Clock::default();
        let mut record = WorkspaceRecord::default();
        let vessel = EntityRef::new("sub-1", "vessel", "v");
        record.follow_subject(
            &mut clock,
            Subject {
                entity: Some(vessel.clone()),
                retained: BTreeMap::from([(
                    vessel,
                    SubjectRecord {
                        label: Some("Worker".into()),
                        ended: true,
                        last_seen_ms: Some(102),
                        facts: BTreeMap::from([("flotilla.project".into(), MetadataValue::Text("p".into()))]),
                    },
                )]),
            },
        );
        let read = WorkspaceRecord::decode(&record.encode(), &mut clock).unwrap();
        assert_eq!(read.subject.get(), record.subject.get());
        assert_eq!(read.encode(), record.encode());
        assert!(read.generation() > record.generation());
        let error = WorkspaceRecord::decode("[]", &mut clock).unwrap_err();
        assert!(error.contains("not a workspace record"), "{error}");
    }
}
