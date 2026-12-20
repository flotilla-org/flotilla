//! Item Actions with their roles, and where opening an item goes: its best
//! workspace. See CONTEXT.md, "Item Action", and wheelhouse#974 (decided on
//! #957, #966 and #967).

use std::borrow::Cow;

use crate::{EntityRef, WorkspaceId};

/// Where an Item View shows an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Click or Enter.
    Primary,
    /// `⋯` or right-click.
    Secondary,
    /// Pills and buttons.
    Inline,
}

/// How an item opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Opening {
    /// In its best workspace ([`best_workspace`]).
    Best,
    /// In a workspace of its own: the one whose subject it is, else a new one.
    OwnWorkspace,
    /// In a split of the current workspace.
    InSplit,
}

impl Opening {
    pub fn label(self) -> &'static str {
        match self {
            Opening::Best => "Open",
            Opening::OwnWorkspace => "Open as its own workspace",
            Opening::InSplit => "Open in split",
        }
    }
}

/// An action on an item: one of its kind's, or a verb of its Item Source,
/// whose verb type is `V`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ItemAction<V> {
    Open(Opening),
    Verb(V),
}

/// An action, its role and what it says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoledAction<V> {
    pub action: ItemAction<V>,
    pub role: Role,
    pub label: Cow<'static, str>,
}

/// A verb of an item's Item Source, as its Item Actions take it: a source's
/// verb that opens the item is its kind's Open, so it is not given here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceVerb<V> {
    pub verb: V,
    pub label: Cow<'static, str>,
    /// Secondary or inline: Open is every item's one primary action.
    pub role: Role,
}

/// An item's Item Actions: its primary action first, then the others in the
/// order their Item Views show them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemActions<V> {
    actions: Vec<RoledAction<V>>,
}

impl<V> ItemActions<V> {
    pub fn primary(&self) -> &RoledAction<V> {
        &self.actions[0]
    }

    pub fn secondary(&self) -> impl Iterator<Item = &RoledAction<V>> {
        self.with(Role::Secondary)
    }

    pub fn inline(&self) -> impl Iterator<Item = &RoledAction<V>> {
        self.with(Role::Inline)
    }

    pub fn iter(&self) -> impl Iterator<Item = &RoledAction<V>> {
        self.actions.iter()
    }

    /// The action `action` stands for here, if the item has it.
    pub fn find(&self, action: &ItemAction<V>) -> Option<&RoledAction<V>>
    where
        V: PartialEq,
    {
        self.actions.iter().find(|a| &a.action == action)
    }

    fn with(&self, role: Role) -> impl Iterator<Item = &RoledAction<V>> {
        self.actions.iter().filter(move |a| a.role == role)
    }
}

/// The opening actions of items of `kind`, with their roles. Every kind
/// has the same today; a kind for which opening proves wrong gets its own,
/// designed then (#966).
fn kind_openings(_kind: &str) -> &'static [(Opening, Role)] {
    &[(Opening::Best, Role::Primary), (Opening::OwnWorkspace, Role::Secondary), (Opening::InSplit, Role::Secondary)]
}

/// The primary action of an item of `kind`, without building the others:
/// for a host that draws many items and builds the rest when one is asked.
pub fn primary_action<V>(kind: &str) -> ItemAction<V> {
    let opening = kind_openings(kind).iter().find(|(_, role)| *role == Role::Primary).map_or(Opening::Best, |(opening, _)| *opening);
    ItemAction::Open(opening)
}

/// The Item Actions of an item of `kind` whose Item Source offers `verbs`:
/// Open, the kind's other openings, then the verbs, in the order given.
pub fn item_actions<V>(kind: &str, verbs: impl IntoIterator<Item = SourceVerb<V>>) -> ItemActions<V> {
    let openings = kind_openings(kind).iter().map(|&(opening, role)| RoledAction {
        action: ItemAction::Open(opening),
        role,
        label: Cow::Borrowed(opening.label()),
    });
    let verbs = verbs.into_iter().map(|verb| RoledAction {
        action: ItemAction::Verb(verb.verb),
        // A verb never takes Open's place.
        role: if verb.role == Role::Primary { Role::Secondary } else { verb.role },
        label: verb.label,
    });
    ItemActions { actions: openings.chain(verbs).collect() }
}

/// Address kinds that only aggregate: a workspace of one holds the items
/// under it without focusing any, so the walk to a best workspace stops
/// before them (#967).
pub const AGGREGATE_KINDS: [&str; 3] = ["convoy", "project", "host"];

/// A workspace as the walk to a best workspace sees it: its subject, and
/// the entities its panes show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub workspace: WorkspaceId,
    pub subject: Option<EntityRef>,
    pub panes: Vec<EntityRef>,
    /// It is the one shown, which wins among several that can focus the item.
    pub selected: bool,
}

/// Where opening an item goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Best {
    /// Focus this workspace, which can focus the item.
    Focus(WorkspaceId),
    /// No workspace can: open the item's kind's home workspace.
    Home,
}

/// The kind a facet address's segment names, as flotilla stamps them
/// (`kind:name`, the name percent-encoded).
fn segment_kind(segment: &str) -> &str {
    segment.split_once(':').map_or("", |(kind, _)| kind)
}

/// `item`'s best workspace among `held`: walking up its facet address from
/// the item itself, the first workspace that can focus it, one whose
/// subject is the item or whose subject is a level above it and that holds
/// the item's pane. The walk stops before a level that only aggregates
/// ([`AGGREGATE_KINDS`]), and finds [`Best::Home`] if nothing can focus it.
pub fn best_workspace(item: &EntityRef, held: &[Held]) -> Best {
    let same = |entity: &EntityRef, id: &str| entity.provider == item.provider && entity.id == id;
    let pick = |can: &dyn Fn(&Held) -> bool| {
        let mut able = held.iter().filter(|w| can(w));
        let first = able.next()?;
        Some(if first.selected { first } else { able.find(|w| w.selected).unwrap_or(first) }.workspace)
    };
    if let Some(workspace) = pick(&|w| w.subject.as_ref().is_some_and(|s| same(s, &item.id))) {
        return Best::Focus(workspace);
    }
    let address = item.id.as_str();
    for (at, _) in address.rmatch_indices('/') {
        let level = &address[..at];
        let last = level.rsplit('/').next().unwrap_or(level);
        if AGGREGATE_KINDS.contains(&segment_kind(last)) {
            break;
        }
        if let Some(workspace) = pick(&|w| w.subject.as_ref().is_some_and(|s| same(s, level)) && w.panes.iter().any(|p| same(p, address))) {
            return Best::Focus(workspace);
        }
    }
    Best::Home
}
