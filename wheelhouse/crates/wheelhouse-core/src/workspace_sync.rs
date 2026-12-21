//! A workspace's arrangement and its Views' specs, committed in one call:
//! the store's sync of a changed workspace (flotilla#5058, A2). See
//! docs/core/sidebar-design/host-interface.md#store-sync.

use std::collections::BTreeSet;

use crate::slots::{ArrangementCommit, ArrangementDoc, ArrangementView, Panel, SlotInfo};
use crate::suggested_layout::{CleatTransport, CommandLine, Content, LocalRecipe, RebindPolicy, ViewSpec};
use crate::versioned::CommitError;
use crate::workspace_id::WorkspaceId;
use crate::Sidebar;

#[cfg(test)]
mod reference;
#[cfg(test)]
mod tests;

/// One of the workspace's tabs as the host shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct SyncTab {
    pub key: String,
    /// What the View shows, as the host read it from the View: `None` when
    /// it shows nothing a slot can, `Some(Err(..))` when what it shows is
    /// not a spec the core takes.
    pub spec: Option<Result<ViewSpec, String>>,
    /// Its panel is a View Dock's.
    pub docked: bool,
    /// The user changed what the View shows since it applied the
    /// provider's: an override, which detaches the slot.
    pub overridden: bool,
}

/// A workspace's tabs and arrangement, to commit.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceSync {
    pub tabs: Vec<SyncTab>,
    /// Slot keys this host has seen tabbed: of the stored document's tabs,
    /// only these are the user's to close.
    pub seen: BTreeSet<String>,
    pub doc: ArrangementDoc,
    /// The generation this host last saw; `None` for the stored one.
    pub expected: Option<u64>,
}

/// What a tab's View now does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follows {
    /// Unchanged: the View shows no slot's spec, or pinning it failed.
    Unchanged,
    /// It shows its own spec.
    No,
    /// It shows its provider's, or what its plan resolves.
    Yes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Synced {
    /// By tab.
    pub follows: Vec<Follows>,
    /// Errors to show, in order; a slot edit that failed stops the sync
    /// before the commit, and is the last.
    pub errors: Vec<String>,
    /// `None` when a slot edit failed and nothing was committed.
    pub commit: Option<Result<ArrangementCommit, CommitError>>,
    /// The arrangement after: the host follows it when `follow`.
    pub arrangement: ArrangementView,
    /// The core changed what was committed: it placed slots, or shows a
    /// panel with other space than the host gave it.
    pub follow: bool,
}

impl Sidebar {
    /// Commit `sync` for `workspace`: each tab's spec to its slot, the slots
    /// of tabs the user closed removed, then the document over a stale
    /// generation. Fails only for a workspace the core doesn't know.
    /// `binding_socket` is the Local Endpoint of a Tender publication, a
    /// scope and name, on this machine: a View shows a binding's slot as a
    /// session there.
    pub fn sync_workspace(
        &mut self,
        workspace: WorkspaceId,
        sync: &WorkspaceSync,
        binding_socket: BindingSocket<'_>,
    ) -> Result<Synced, String> {
        let slots = self.slots(workspace)?;
        let stored = self.arrangement(workspace)?;
        let mut follows = vec![Follows::Unchanged; sync.tabs.len()];
        let mut errors = Vec::new();
        let mut ok = true;
        for (tab, follows) in sync.tabs.iter().zip(&mut follows) {
            let Some(spec) = &tab.spec else { continue };
            let slot = slots.iter().find(|slot| slot.key == tab.key);
            match edit(slot, tab, spec, binding_socket) {
                Edit::Pin => match self.pin_slot(workspace, &tab.key) {
                    Ok(_) => *follows = Follows::No,
                    Err(error) => errors.push(error),
                },
                Edit::Follow => *follows = Follows::Yes,
                Edit::Keep => *follows = Follows::No,
                Edit::Set(spec, rebind) => {
                    *follows = Follows::No;
                    if let Err(error) = spec.and_then(|spec| self.set_slot(workspace, &tab.key, spec, rebind)) {
                        errors.push(error);
                        ok = false;
                        break;
                    }
                }
            }
        }
        if !ok {
            return Ok(Synced { follows, errors, commit: None, arrangement: self.arrangement(workspace)?, follow: false });
        }
        // Slots whose tabs the user closed go before the commit, or its
        // reconcile would place them again. In a Workspace Layout closing a
        // tab only unplaces its slot: the commit without it says so.
        if stored.layout.is_none() {
            let shown: BTreeSet<&str> = sync.tabs.iter().map(|tab| tab.key.as_str()).collect();
            for key in stored.doc.tabs() {
                if !sync.seen.contains(key) || shown.contains(key) || !slots.iter().any(|slot| slot.key == key) {
                    continue;
                }
                if let Err(error) = self.remove_slot(workspace, key) {
                    errors.push(error);
                }
            }
        }
        let expected = sync.expected.unwrap_or(stored.generation);
        let commit = self.set_arrangement_over_stale(workspace, sync.doc.clone(), expected);
        let arrangement = self.arrangement(workspace)?;
        let follow = commit.is_ok() && (!arrangement.placed.is_empty() || spaced_otherwise(&sync.doc, &arrangement.doc));
        Ok(Synced { follows, errors, commit: Some(commit), arrangement, follow })
    }
}

enum Edit {
    /// A host's document dragged out of its dock is pinned (D2): it keeps
    /// the thread it shows now and stops following the host.
    Pin,
    Follow,
    /// The slot already has the View's spec.
    Keep,
    Set(Result<ViewSpec, String>, RebindPolicy),
}

pub type BindingSocket<'a> = &'a dyn Fn(&str, &str) -> Option<String>;

fn edit(slot: Option<&SlotInfo>, tab: &SyncTab, spec: &Result<ViewSpec, String>, binding_socket: BindingSocket<'_>) -> Edit {
    if let Some(slot) = slot {
        if matches!(slot.spec.content, Content::HostDocument { .. }) && !tab.docked {
            return Edit::Pin;
        }
        // The provider's own, or one whose View shows what its plan
        // resolved: the slot's spec is not the View's to set.
        let follows = (slot.in_baseline && !slot.detached) || resolved_elsewhere(&slot.spec);
        if follows && !tab.overridden {
            return Edit::Follow;
        }
        if spec.as_ref().is_ok_and(|spec| shown(spec, binding_socket) == shown(&slot.spec, binding_socket)) {
            return Edit::Keep;
        }
    }
    // An override keeps the provider's rebind policy: changing the content
    // isn't changing the policy.
    let rebind = slot.map_or(RebindPolicy::Replace, |slot| slot.rebind);
    Edit::Set(spec.clone().map(|spec| keeping_argv(spec, slot)), rebind)
}

/// Whether a slot's content is resolved for it, by its plan, so its View's
/// spec is never the slot's: a facet, and a host's state document.
fn resolved_elsewhere(spec: &ViewSpec) -> bool {
    matches!(spec.content, Content::ProviderFacet { .. } | Content::HostDocument { .. })
}

/// `spec` as a View shows it: a command as the line it runs, an agent's
/// binding as a session at its socket here, with no role (a View has none)
/// and no empty presentation.
fn shown(spec: &ViewSpec, binding_socket: BindingSocket<'_>) -> ViewSpec {
    let session = |scope: &str, name: &str| binding_socket(scope, name).unwrap_or_default();
    let content = match &spec.content {
        Content::Local(LocalRecipe::Command { line, cwd }) => {
            Content::Local(LocalRecipe::Command { line: CommandLine::Shell(line.shell_line()), cwd: cwd.clone() })
        }
        Content::Local(LocalRecipe::AgentBinding { scope, name, thread }) => Content::Local(LocalRecipe::AgentSession {
            transport: CleatTransport::Local,
            host: String::new(),
            endpoint: session(scope, name),
            thread: thread.clone(),
        }),
        Content::Local(LocalRecipe::AgentBindingDocument { scope, name, thread, key }) => Content::Local(LocalRecipe::AgentDocument {
            transport: CleatTransport::Local,
            host: String::new(),
            endpoint: session(scope, name),
            thread: thread.clone(),
            key: key.clone(),
        }),
        content => content.clone(),
    };
    ViewSpec { content, presentation: spec.presentation.clone().filter(|p| !p.is_empty()), role: None }
}

/// A View holds only the command line it runs: when that is still the line
/// of the slot's argv, the slot keeps its argv rather than becoming this
/// host's shell line.
fn keeping_argv(mut spec: ViewSpec, slot: Option<&SlotInfo>) -> ViewSpec {
    let Some(SlotInfo {
        spec: ViewSpec { content: Content::Local(LocalRecipe::Command { line: was @ CommandLine::Argv(_), .. }), .. },
        ..
    }) = slot
    else {
        return spec;
    };
    if let Content::Local(LocalRecipe::Command { line: line @ CommandLine::Shell(_), .. }) = &mut spec.content {
        if line.shell_line() == was.shell_line() {
            *line = was.clone();
        }
    }
    spec
}

/// Whether the core shows `stored` with other space than `committed` gave
/// it: a panel more or fewer (none for a layout's panel left empty), or one
/// given none, or space back for one committed at none. Main panels, then
/// each View Dock's.
fn spaced_otherwise(committed: &ArrangementDoc, stored: &ArrangementDoc) -> bool {
    let panels = |doc: &ArrangementDoc| -> Vec<f64> {
        let docks = doc.docks.iter().flat_map(|dock| dock.root.iter().flat_map(Panel::preorder));
        doc.panels().into_iter().chain(docks).map(|panel| panel.weight).collect()
    };
    let (committed, stored) = (panels(committed), panels(stored));
    committed.len() != stored.len() || committed.iter().zip(&stored).any(|(a, b)| (*a > 0.0) != (*b > 0.0))
}
