//! Reconciliation of each Slot's content: the core plans changes with
//! tokens, and the host prepares the runtime instance, validates the token,
//! commits and acknowledges. Bindings are keyed by workspace and slot key;
//! managed primary content is the `primary` slot.
//! Missing facts suspend updates; they never mean delete the existing content.
use crate::{
    suggested_layout::{CleatTransport, CommandLine, LocalRecipe, RebindPolicy},
    target_resolution::SavedResolution,
    EntityRef, WorkspaceId,
};
use std::collections::{BTreeMap, BTreeSet};

/// The `primary` slot's resolution as managed primary content describes it:
/// a shell command, its working directory, and the target it resolves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalContent {
    pub target: String,
    pub command: String,
    pub cwd: Option<String>,
}

/// What a slot's content resolves to now: the recipe a frontend runs, and
/// the identity of the backing instance, which changes whenever it is
/// replaced, even if the recipe does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub target: Option<String>,
    pub recipe: LocalRecipe,
}

impl Resolved {
    /// An opaque, stable identity for this resolution. A host records the
    /// identity of what it applied and passes it back to plan, which reports
    /// Current when it matches the desired resolution.
    pub fn id(&self) -> String {
        let mut out = String::new();
        let mut field = |value: &str| {
            out.push_str(&value.len().to_string());
            out.push(':');
            out.push_str(value);
        };
        field(self.target.as_deref().unwrap_or(""));
        match &self.recipe {
            LocalRecipe::Command { line, cwd } => {
                match line {
                    CommandLine::Shell(shell) => {
                        field("shell");
                        field(shell);
                    }
                    CommandLine::Argv(argv) => {
                        field("argv");
                        field(&argv.len().to_string());
                        argv.iter().for_each(|arg| field(arg));
                    }
                }
                match cwd {
                    Some(cwd) => {
                        field("cwd");
                        field(cwd);
                    }
                    None => field("no-cwd"),
                }
            }
            LocalRecipe::File { path } => {
                field("file");
                field(path);
            }
            LocalRecipe::Url { url } => {
                field("url");
                field(url);
            }
            LocalRecipe::Text { markdown } => {
                field("text");
                field(markdown);
            }
            LocalRecipe::Jackstay { launcher, endpoint } => {
                field("jackstay");
                field(launcher);
                field(endpoint);
            }
            LocalRecipe::CleatBinding { scope, name, session } => {
                field("cleat-binding");
                field(scope);
                field(name);
                field(session);
            }
            LocalRecipe::AgentSession { transport, host, endpoint, thread } => {
                field("agent-session");
                field(endpoint);
                field(thread);
                // A local session's identity is as it was before #737.
                if *transport != CleatTransport::Local {
                    field(transport.as_str());
                    field(host);
                }
            }
            LocalRecipe::AgentBinding { scope, name, thread } => {
                field("agent-binding");
                field(scope);
                field(name);
                field(thread);
            }
            LocalRecipe::SavedConversation { daemon, session } => {
                field("saved-conversation");
                field(daemon);
                field(session);
            }
            LocalRecipe::AgentBindingDocument { scope, name, thread, key } => {
                field("agent-binding-document");
                field(scope);
                field(name);
                field(thread);
                field(key);
            }
            LocalRecipe::AgentDocument { transport, host, endpoint, thread, key } => {
                field("agent-document");
                field(transport.as_str());
                field(host);
                field(endpoint);
                field(thread);
                field(key);
            }
        }
        out
    }

    /// The target, shell command and cwd of a command resolution with a
    /// target, as managed primary content describes it.
    pub fn as_terminal(&self) -> Option<(&str, &str, Option<&str>)> {
        match (&self.target, &self.recipe) {
            (Some(target), LocalRecipe::Command { line: CommandLine::Shell(command), cwd }) => Some((target, command, cwd.as_deref())),
            _ => None,
        }
    }
}

impl From<TerminalContent> for Resolved {
    fn from(content: TerminalContent) -> Self {
        Self { target: Some(content.target), recipe: LocalRecipe::Command { line: CommandLine::Shell(content.command), cwd: content.cwd } }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesiredContent {
    Ready(Resolved),
    Held,
}

/// Where a slot's desired resolution comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotSource {
    /// Published by a provider: `slot` of the Suggested Layout `entity`
    /// suggests (`primary` for the `workspace.primary.*` facts).
    Provider { entity: EntityRef, slot: String },
    /// A local recipe, which is its own resolution.
    Local(LocalRecipe),
    /// A host-relative document whose host has no agent session now, or a
    /// View following a selection that is empty: it waits, and doesn't fail.
    Held,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotUpdate {
    pub token: u64,
    pub resolution: Resolved,
    /// `resolution.id()`: what the host records once it has applied it.
    pub id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentState {
    Unavailable,
    Held,
    Current,
    Updating,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotPlan {
    pub state: ContentState,
    /// Present only while Updating.
    pub update: Option<SlotUpdate>,
    /// What the host does with the instance it replaces: `Replace` closes
    /// it, `KeepPrevious` keeps it reachable (see `previous`), and `Ask`
    /// asks the user first; declining is completing the update unsuccessfully.
    pub rebind: RebindPolicy,
    /// Under `KeepPrevious`, the identity of the resolution a committed
    /// rebind replaced, until the host releases that instance.
    pub previous: Option<String>,
    /// The portable Target Resolution saved with the workspace for this
    /// slot, if any. It was made for the resolution whose identity is its
    /// `against`: while Updating to that resolution (a host starting with
    /// no instance), try connecting through it before resolving the target
    /// afresh. A saved resolution the slot no longer resolves to is cleared,
    /// so it is never one for other content.
    pub saved: Option<SavedResolution>,
}

struct Binding {
    source: SlotSource,
    rebind: RebindPolicy,
    applied: String,
    pending: Option<SlotUpdate>,
    failed: bool,
    previous: Option<String>,
}

type BindingKey = (WorkspaceId, String);

#[derive(Default)]
pub struct ManagedContent {
    /// Provider-published resolutions, by entity and slot.
    desired: BTreeMap<EntityRef, BTreeMap<String, DesiredContent>>,
    bindings: BTreeMap<BindingKey, Binding>,
    next_token: u64,
}

impl ManagedContent {
    /// Replace one provider entity's published resolutions, by slot (empty:
    /// none). A binding whose desired resolution changed loses its pending
    /// token and its failure. Returns whether any resolution changed.
    pub fn publish(&mut self, entity: &EntityRef, desired: BTreeMap<String, DesiredContent>) -> bool {
        let current = self.desired.remove(entity).unwrap_or_default();
        let changed = current != desired;
        if changed {
            for binding in self.bindings.values_mut() {
                if let SlotSource::Provider { entity: bound, slot } = &binding.source {
                    if bound == entity && current.get(slot) != desired.get(slot) {
                        binding.pending = None;
                        binding.failed = false;
                    }
                }
            }
        }
        if !desired.is_empty() {
            self.desired.insert(entity.clone(), desired);
        }
        changed
    }

    /// The entities with published resolutions.
    pub fn has_published(&self, entity: &EntityRef) -> bool {
        self.desired.contains_key(entity)
    }

    pub fn published(&self) -> impl Iterator<Item = &EntityRef> {
        self.desired.keys()
    }

    /// The resolution `source` has now; `None` is Unavailable.
    pub fn desired(&self, source: &SlotSource) -> Option<DesiredContent> {
        match source {
            SlotSource::Provider { entity, slot } => self.desired.get(entity).and_then(|slots| slots.get(slot)).cloned(),
            SlotSource::Local(recipe) => Some(DesiredContent::Ready(Resolved { target: None, recipe: recipe.clone() })),
            SlotSource::Held => Some(DesiredContent::Held),
        }
    }

    /// Whether `slot` of `entity` resolves to something now. Allocates nothing.
    pub fn ready(&self, entity: &EntityRef, slot: &str) -> bool {
        matches!(self.desired.get(entity).and_then(|slots| slots.get(slot)), Some(DesiredContent::Ready(_)))
    }

    /// The agent session a slot resolving from `source` shows now, as its
    /// docked Views address it: a provider facet's own, or else (one showing
    /// its terminal, say) the first other Facet of its entity that resolves
    /// to one, since sources attach to the agent View, not a Facet (#734).
    pub fn agent_session(&self, source: &SlotSource) -> Option<LocalRecipe> {
        let session = |desired: Option<&DesiredContent>| match desired {
            Some(DesiredContent::Ready(Resolved {
                recipe: recipe @ (LocalRecipe::AgentSession { .. } | LocalRecipe::AgentBinding { .. }),
                ..
            })) => Some(recipe.clone()),
            _ => None,
        };
        match source {
            SlotSource::Local(recipe @ (LocalRecipe::AgentSession { .. } | LocalRecipe::AgentBinding { .. })) => Some(recipe.clone()),
            SlotSource::Provider { entity, slot } => {
                let facets = self.desired.get(entity)?;
                session(facets.get(slot)).or_else(|| facets.values().find_map(|desired| session(Some(desired))))
            }
            SlotSource::Local(_) | SlotSource::Held => None,
        }
    }

    pub fn retain_workspaces(&mut self, ids: &[WorkspaceId]) {
        let live: BTreeSet<_> = ids.iter().copied().collect();
        self.bindings.retain(|(id, _), _| live.contains(id));
    }

    /// Forget one slot's binding, as when the slot is removed.
    pub fn forget_slot(&mut self, workspace: WorkspaceId, slot: &str) {
        self.bindings.remove(&(workspace, slot.to_owned()));
    }

    /// Plan `slot` of `workspace`, whose content comes from `source`, given
    /// the identity of the resolution the host applied (empty for none).
    pub fn plan_slot(&mut self, workspace: WorkspaceId, slot: &str, source: SlotSource, rebind: RebindPolicy, applied: &str) -> SlotPlan {
        let desired = self.desired(&source);
        let binding = self.bindings.entry((workspace, slot.to_owned())).or_insert_with(|| Binding {
            source: source.clone(),
            rebind,
            applied: applied.to_owned(),
            pending: None,
            failed: false,
            previous: None,
        });
        if binding.source != source || binding.applied != applied {
            let previous = binding.previous.take().filter(|_| binding.source == source);
            *binding = Binding { source, rebind, applied: applied.to_owned(), pending: None, failed: false, previous };
        }
        binding.rebind = rebind;
        let state = match &desired {
            None => ContentState::Unavailable,
            Some(DesiredContent::Held) => ContentState::Held,
            Some(DesiredContent::Ready(content)) if content.id() == binding.applied => ContentState::Current,
            Some(DesiredContent::Ready(_)) if binding.failed => ContentState::Failed,
            Some(DesiredContent::Ready(content)) => {
                if binding.pending.as_ref().is_none_or(|pending| pending.resolution != *content) {
                    self.next_token += 1;
                    binding.pending = Some(SlotUpdate { token: self.next_token, id: content.id(), resolution: content.clone() });
                }
                ContentState::Updating
            }
        };
        SlotPlan {
            state,
            update: binding.pending.clone().filter(|_| state == ContentState::Updating),
            rebind: binding.rebind,
            previous: binding.previous.clone(),
            saved: None,
        }
    }

    /// Host calls immediately before mutation, on the same owner thread as publication.
    pub fn slot_valid(&self, workspace: WorkspaceId, slot: &str, token: u64) -> bool {
        self.bindings.get(&(workspace, slot.to_owned())).is_some_and(|b| {
            b.pending
                .as_ref()
                .is_some_and(|u| u.token == token && self.desired(&b.source) == Some(DesiredContent::Ready(u.resolution.clone())))
        })
    }

    pub fn complete_slot(&mut self, workspace: WorkspaceId, slot: &str, token: u64, success: bool) -> bool {
        if !self.slot_valid(workspace, slot, token) {
            return false;
        }
        let binding = self.bindings.get_mut(&(workspace, slot.to_owned())).unwrap();
        let update = binding.pending.take().unwrap();
        if success {
            let replaced = std::mem::replace(&mut binding.applied, update.id);
            if binding.rebind == RebindPolicy::KeepPrevious && !replaced.is_empty() {
                binding.previous = Some(replaced);
            }
        } else {
            binding.failed = true;
        }
        true
    }

    pub fn retry_slot(&mut self, workspace: WorkspaceId, slot: &str) {
        if let Some(binding) = self.bindings.get_mut(&(workspace, slot.to_owned())) {
            binding.failed = false;
        }
    }

    /// The host closed the instance a `KeepPrevious` rebind kept. Returns
    /// whether there was one.
    pub fn release_previous(&mut self, workspace: WorkspaceId, slot: &str) -> bool {
        self.bindings.get_mut(&(workspace, slot.to_owned())).and_then(|binding| binding.previous.take()).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A host passes back the id of what it applied, saved across restarts:
    // a local agent session keeps the id it had before #737, and one over
    // ssh differs by its host, so a move to another host is an update.
    #[test]
    fn agent_session_ids_keep_local_ones_and_tell_hosts_apart() {
        let id = |transport, host: &str| {
            let recipe = LocalRecipe::AgentSession { transport, host: host.into(), endpoint: "/p.sock".into(), thread: "t1".into() };
            Resolved { target: None, recipe }.id()
        };
        assert_eq!(id(CleatTransport::Local, ""), "0:13:agent-session7:/p.sock2:t1");
        let (feta, brie) = (id(CleatTransport::Ssh, "feta"), id(CleatTransport::Ssh, "brie"));
        assert!(feta != brie && feta != id(CleatTransport::Local, ""));
    }
}
