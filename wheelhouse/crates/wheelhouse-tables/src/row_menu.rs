//! The menu of a sidebar row: the Core's openings of what the row stands for,
//! and what its owner says can be done to it. Made when it opens, so a row
//! costs nothing until then.
use binnacle_core::ParamValue;
use wheelhouse_core::item_actions::{MenuItem, SourceVerb};
use wheelhouse_core::{EntityRef, Sidebar};

use crate::{Act, Provider, Subject};

pub struct RowMenu {
    entity: EntityRef,
    read_at: Option<ReadAt>,
    /// Its verbs are indices into the acts.
    items: Vec<MenuItem<usize>>,
    acts: Vec<Act>,
    wait: String,
}

/// What a menu was last read at.
#[derive(PartialEq, Eq)]
struct ReadAt {
    core: u64,
    acts: Option<(u64, u64)>,
    connected: bool,
}

/// A run its row now waits for: give it to its provider.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub request: u64,
    pub verb: String,
    pub subject: Subject,
    pub params: Vec<(String, ParamValue)>,
}

impl RowMenu {
    /// The menu of a row for `entity`, whose provider has been asked to
    /// [`Provider::read_verbs`].
    pub fn open(sidebar: &Sidebar, entity: &EntityRef) -> RowMenu {
        RowMenu { entity: sidebar.presented_entity(entity), read_at: None, items: Vec::new(), acts: Vec::new(), wait: String::new() }
    }

    /// What its row stands for.
    pub fn entity(&self) -> &EntityRef {
        &self.entity
    }

    pub fn items(&self) -> &[MenuItem<usize>] {
        &self.items
    }

    pub fn acts(&self) -> &[Act] {
        &self.acts
    }

    /// Why the acts aren't known yet; empty once they are.
    pub fn wait(&self) -> &str {
        &self.wait
    }

    /// Brings it up to date, with its entity's provider if that is still
    /// read; `false`, having allocated nothing, when it was.
    pub fn read(&mut self, sidebar: &Sidebar, provider: Option<&Provider>) -> bool {
        let at = ReadAt {
            core: sidebar.revision(),
            acts: provider.map(Provider::acts_revision),
            connected: provider.is_some_and(Provider::connected),
        };
        if self.read_at.as_ref() == Some(&at) {
            return false;
        }
        self.read_at = Some(at);
        self.acts = provider.map(|provider| provider.acts(&self.subject())).unwrap_or_default();
        self.wait = provider.and_then(Provider::acts_wait).unwrap_or_default();
        let verbs = self.acts.iter().enumerate().map(|(index, act)| SourceVerb {
            verb: index,
            // One with a form to come says so.
            label: match act.asks() && !act.label.ends_with('…') {
                true => format!("{}…", act.label).into(),
                false => act.label.clone().into(),
            },
            destructive: act.destructive,
        });
        self.items = sidebar.row_menu(&self.entity, verbs);
        true
    }

    /// Runs act `act` with a text for each of its fields, in order: the row
    /// waits for it from now on. `drafts` go once it is done. The error says
    /// what can't be sent as it is, and nothing runs.
    pub fn run(&self, sidebar: &mut Sidebar, act: usize, given: &[impl AsRef<str>], drafts: Vec<String>) -> Result<Asked, String> {
        let act = self.acts.get(act).ok_or("it can't be done any more")?;
        let params = act.values(given)?;
        let request = sidebar.begin_verb(self.entity.clone(), drafts)?;
        Ok(Asked { request, verb: act.verb.clone(), subject: self.subject(), params })
    }

    fn subject(&self) -> Subject {
        Subject { kind: self.entity.kind.clone(), address: self.entity.id.clone() }
    }
}
