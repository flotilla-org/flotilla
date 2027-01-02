//! A row's menu, and where opening an item goes: its best workspace. See CONTEXT.md, "Item Action", and wheelhouse#974 (decided on
//! #957, #966 and #967).

use std::borrow::Cow;

use crate::sidebar::{Hold, Holder};
use crate::{EntityRef, WorkspaceId};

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

/// The primary action of an item of `kind`, which a click or Enter does: for
/// a host that draws many items and builds the rest when one is asked. Open,
/// for every kind: no kind overrides it yet (#966).
pub fn primary_action(_kind: &str) -> Opening {
    Opening::Best
}

/// A verb its Item Source offers on an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceVerb<V> {
    pub verb: V,
    pub label: Cow<'static, str>,
    pub destructive: bool,
}

/// The groups of a row's menu, in the order they show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MenuGroup {
    Openings,
    /// What its owner says can be done to it.
    Verbs,
    Link,
    /// The owner's verbs that destroy something.
    Destructive,
    /// What only this Wheelhouse forgets, or closes.
    Here,
}

/// What choosing one of a row menu's items does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction<V> {
    Open,
    OpenInSplit,
    Verb(V),
    OpenLink,
    CopyLink,
    Remove,
    /// Show this terminal, which keeps a finished crew's workspace open.
    GoTo {
        workspace: WorkspaceId,
        slot: String,
    },
    /// Close this workspace for good, whatever keeps it open.
    CloseAnyway(WorkspaceId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem<V> {
    pub action: MenuAction<V>,
    pub label: Cow<'static, str>,
    pub group: MenuGroup,
    /// What is asked first. An owner's verb has its own.
    pub question: Option<String>,
}

/// What the Core can do with an item, beside its source's verbs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub opens: bool,
    pub splits: bool,
    pub has_link: bool,
    pub removable: bool,
}

/// The menu of a row standing for an item whose source offers `verbs`, group
/// by group, each in the order given. What `held` says keeps a finished crew
/// open can be gone to, or closed anyway.
pub fn row_menu<V>(offers: Offers, held: &[Hold], verbs: impl IntoIterator<Item = SourceVerb<V>>) -> Vec<MenuItem<V>> {
    let own = |action, label, group| MenuItem { action, label: Cow::Borrowed(label), group, question: None };
    let mut items = Vec::new();
    items.extend(offers.opens.then(|| own(MenuAction::Open, Opening::Best.label(), MenuGroup::Openings)));
    items.extend(offers.splits.then(|| own(MenuAction::OpenInSplit, Opening::InSplit.label(), MenuGroup::Openings)));
    items.extend(verbs.into_iter().map(|verb| MenuItem {
        action: MenuAction::Verb(verb.verb),
        label: verb.label,
        group: if verb.destructive { MenuGroup::Destructive } else { MenuGroup::Verbs },
        question: None,
    }));
    for hold in held {
        if let Holder::Running(terminals) = &hold.by {
            items.extend(terminals.iter().map(|running| MenuItem {
                action: MenuAction::GoTo { workspace: running.workspace, slot: running.slot.clone() },
                label: format!("Go to {}", running.called()).into(),
                group: MenuGroup::Openings,
                question: None,
            }));
        }
        items.push(MenuItem {
            action: MenuAction::CloseAnyway(hold.workspace),
            label: format!("Close “{}” anyway…", hold.name).into(),
            group: MenuGroup::Here,
            question: Some(hold.question()),
        });
    }
    if offers.has_link {
        items.push(own(MenuAction::OpenLink, "Open in browser", MenuGroup::Link));
        items.push(own(MenuAction::CopyLink, "Copy link", MenuGroup::Link));
    }
    if offers.removable {
        items.push(own(MenuAction::Remove, "Remove from sidebar", MenuGroup::Here));
    }
    items.sort_by_key(|item| item.group);
    items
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
