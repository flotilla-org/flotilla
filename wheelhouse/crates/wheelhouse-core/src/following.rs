//! Views that follow another View's selection
//! (docs/core/sidebar-design/following-panels.md): what each followed Slot
//! has selected, the text typed for each item, and which of the two shows
//! where there is room for one.
use std::collections::BTreeMap;

use crate::{
    managed::{ManagedContent, SlotSource},
    suggested_layout::{LocalRecipe, CONVERSATION_FACET, PRIMARY_SLOT},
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

    /// The first thing it is about that opens, and the Facet to show: a
    /// conversation where there is one, being what one reads to answer, else
    /// what it opens on.
    pub fn opens(&self, managed: &ManagedContent) -> Option<(&EntityRef, &'static str)> {
        self.about.iter().find_map(|entity| {
            [CONVERSATION_FACET, PRIMARY_SLOT].into_iter().find(|slot| managed.ready(entity, slot)).map(|slot| (entity, slot))
        })
    }

    pub(crate) fn source(&self, managed: &ManagedContent) -> SlotSource {
        match self.opens(managed) {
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

#[derive(Debug, Default)]
struct Followed {
    selected: Option<Selected>,
    /// Where only one of the two fits, the follower is the one in front.
    entered: bool,
    /// The follower has something of its own to show with nothing selected.
    stands: bool,
}

impl Followed {
    fn enterable(&self) -> bool {
        self.selected.is_some() || self.stands
    }
}

#[derive(Debug, Default)]
pub(crate) struct Following {
    followed: BTreeMap<WorkspaceId, BTreeMap<String, Followed>>,
    /// Kept past the workspace: an item is the same one wherever it shows.
    drafts: BTreeMap<String, String>,
}

impl Following {
    /// Returns whether it changed; the same selection again allocates nothing.
    pub(crate) fn select(&mut self, workspace: WorkspaceId, slot: &str, selection: Option<&Selection<'_>>) -> bool {
        let kept = self.followed.get_mut(&workspace).and_then(|slots| slots.get_mut(slot));
        let same = match (kept.as_ref().and_then(|followed| followed.selected.as_ref()), selection) {
            (Some(kept), Some(selection)) => kept.is(selection),
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        let followed = match kept {
            Some(followed) => followed,
            None => self.followed.entry(workspace).or_default().entry(slot.to_owned()).or_default(),
        };
        match selection {
            Some(selection) => followed.selected.get_or_insert_with(Selected::default).set(selection),
            None => {
                followed.selected = None;
                followed.entered &= followed.stands;
            }
        }
        true
    }

    pub(crate) fn selected(&self, workspace: WorkspaceId, slot: &str) -> Option<&Selected> {
        self.followed.get(&workspace)?.get(slot)?.selected.as_ref()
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
