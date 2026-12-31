//! What Views set their workspace's variables to
//! (docs/core/sidebar-design/following-panels.md), the text typed for each
//! item, and which of a View and its follower shows where there is room for
//! one.
use std::collections::BTreeMap;

use crate::{
    managed::{ManagedContent, SlotSource},
    suggested_layout::{LocalRecipe, PRIMARY_SLOT},
    EntityRef, WorkspaceId,
};

/// What a View has selected, as the View reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection<'a> {
    /// The item's own address, which a draft typed for it is kept by.
    pub item: &'a str,
    pub title: &'a str,
    /// What the item is about, the best to show first.
    pub about: &'a [EntityRef],
    /// The item itself, as Markdown: shown when nothing it is about opens.
    pub text: &'a str,
}

/// A [`Selection`] as kept.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selected {
    pub item: String,
    pub title: String,
    pub about: Vec<EntityRef>,
    pub text: String,
}

impl Selected {
    fn is(&self, selection: &Selection<'_>) -> bool {
        self.item == selection.item && self.title == selection.title && self.about == selection.about && self.text == selection.text
    }

    fn set(&mut self, selection: &Selection<'_>) {
        for (kept, given) in [(&mut self.item, selection.item), (&mut self.title, selection.title), (&mut self.text, selection.text)] {
            kept.clear();
            kept.push_str(given);
        }
        self.about.clear();
        self.about.extend_from_slice(selection.about);
    }

    /// The first thing it is about that opens, and the Facet to show: the one
    /// its reader prefers where it has that, else what it opens on.
    pub fn opens<'a>(&'a self, managed: &ManagedContent, prefer: Option<&'a str>) -> Option<(&'a EntityRef, &'a str)> {
        self.about
            .iter()
            .find_map(|entity| prefer.into_iter().chain([PRIMARY_SLOT]).find(|slot| managed.ready(entity, slot)).map(|slot| (entity, slot)))
    }

    pub(crate) fn source(&self, managed: &ManagedContent, prefer: Option<&str>) -> SlotSource {
        match self.opens(managed, prefer) {
            Some((entity, slot)) => SlotSource::Provider { entity: entity.clone(), slot: slot.to_owned() },
            None => SlotSource::Local(LocalRecipe::Text { markdown: self.text.clone() }),
        }
    }
}

/// How a following Slot stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowState {
    /// The followed View has nothing selected.
    Nothing,
    Showing,
    /// The followed Slot is gone: it keeps the item it showed, if any.
    Closed,
}

/// Which of a followed View and its follower show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Showing {
    Both,
    Followed,
    Follower,
}

/// What a View last set from one of its outputs.
#[derive(Debug, Default)]
struct Output {
    selected: Option<Selected>,
    /// Later than any set before it.
    at: u64,
}

#[derive(Debug, Default)]
struct Followed {
    outputs: BTreeMap<String, Output>,
    /// Where only one of the two fits, the follower is the one in front.
    entered: bool,
    /// The follower has something of its own to show with nothing selected.
    stands: bool,
}

impl Followed {
    fn enterable(&self) -> bool {
        self.stands || self.outputs.values().any(|output| output.selected.is_some())
    }
}

#[derive(Debug, Default)]
pub(crate) struct Following {
    followed: BTreeMap<WorkspaceId, BTreeMap<String, Followed>>,
    sets: u64,
    /// Kept past the workspace: an item is the same one wherever it shows.
    drafts: BTreeMap<String, String>,
}

impl Following {
    /// Returns whether it changed; the same selection again allocates nothing.
    pub(crate) fn select(&mut self, workspace: WorkspaceId, slot: &str, output: &str, selection: Option<&Selection<'_>>) -> bool {
        let same = match (self.selected(workspace, slot, output), selection) {
            (Some((_, kept)), Some(selection)) => kept.is(selection),
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        self.sets += 1;
        let followed = self.followed.entry(workspace).or_default().entry(slot.to_owned()).or_default();
        let set = followed.outputs.entry(output.to_owned()).or_default();
        set.at = self.sets;
        match selection {
            Some(selection) => set.selected.get_or_insert_with(Selected::default).set(selection),
            None => set.selected = None,
        }
        followed.entered &= followed.enterable();
        true
    }

    /// What `slot` last set from `output`, and when.
    pub(crate) fn selected(&self, workspace: WorkspaceId, slot: &str, output: &str) -> Option<(u64, &Selected)> {
        let set = self.set(workspace, slot, output)?;
        Some((set.at, set.selected.as_ref()?))
    }

    /// When `slot` last set `output`, to something or to nothing.
    pub(crate) fn set_at(&self, workspace: WorkspaceId, slot: &str, output: &str) -> Option<u64> {
        self.set(workspace, slot, output).map(|set| set.at)
    }

    fn set(&self, workspace: WorkspaceId, slot: &str, output: &str) -> Option<&Output> {
        self.followed.get(&workspace)?.get(slot)?.outputs.get(output)
    }

    /// Returns whether it changed; the same again allocates nothing.
    pub(crate) fn stand(&mut self, workspace: WorkspaceId, slot: &str, stands: bool) -> bool {
        let kept = self.followed.get_mut(&workspace).and_then(|slots| slots.get_mut(slot));
        let followed = match kept {
            Some(followed) => followed,
            None if !stands => return false,
            None => self.followed.entry(workspace).or_default().entry(slot.to_owned()).or_default(),
        };
        let changed = std::mem::replace(&mut followed.stands, stands) != stands;
        followed.entered &= followed.enterable();
        changed
    }

    /// Returns whether it changed. Only an item, or a follower that has
    /// something to show without one, can be entered.
    pub(crate) fn enter(&mut self, workspace: WorkspaceId, slot: &str, entered: bool) -> bool {
        let Some(followed) = self.followed.get_mut(&workspace).and_then(|slots| slots.get_mut(slot)) else {
            return false;
        };
        let entered = entered && followed.enterable();
        std::mem::replace(&mut followed.entered, entered) != entered
    }

    /// Both where there is room for each at its least width, else the
    /// follower once an item was entered, and the followed View until then.
    pub(crate) fn showing(&self, workspace: WorkspaceId, slot: &str, room: f32, least: f32) -> Showing {
        let entered = self.followed.get(&workspace).and_then(|slots| slots.get(slot)).is_some_and(|followed| followed.entered);
        match (room >= least, entered) {
            (true, _) => Showing::Both,
            (false, true) => Showing::Follower,
            (false, false) => Showing::Followed,
        }
    }

    pub(crate) fn draft(&self, item: &str) -> &str {
        self.drafts.get(item).map_or("", String::as_str)
    }

    /// An empty draft is none.
    pub(crate) fn set_draft(&mut self, item: &str, text: &str) {
        if text.is_empty() {
            self.drafts.remove(item);
        } else if let Some(draft) = self.drafts.get_mut(item) {
            if draft != text {
                draft.clear();
                draft.push_str(text);
            }
        } else {
            self.drafts.insert(item.to_owned(), text.to_owned());
        }
    }

    pub(crate) fn retain_workspaces(&mut self, live: impl Fn(&WorkspaceId) -> bool) {
        self.followed.retain(|id, _| live(id));
    }
}
