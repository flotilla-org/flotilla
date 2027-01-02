//! The menu of a sidebar row: the Core's openings of what the row stands for,
//! and what its owner says can be done to it. Made when it opens, so a row
//! costs nothing until then.
use binnacle_core::{Grid, ParamValue};
use wheelhouse_core::item_actions::{row_menu, MenuItem, Offers, SourceVerb};
use wheelhouse_core::{EntityRef, Sidebar};

use crate::{Act, Provider, Subject, Table};

pub(crate) const READING: &str = "Reading what can be done…";

/// What says what can be done with a row, while it is still read.
pub enum Owner<'a> {
    /// The provider of the fleet the row's entity comes from.
    Fleet(Option<&'a Provider>),
    /// The table the row is one of.
    Table(Option<&'a Table>),
}

impl Owner<'_> {
    fn revision(&self) -> Option<(u64, u64)> {
        match self {
            Owner::Fleet(provider) => provider.map(Provider::acts_revision),
            Owner::Table(table) => table.map(Table::acts_revision),
        }
    }

    fn connected(&self) -> bool {
        match self {
            Owner::Fleet(provider) => provider.is_some_and(Provider::connected),
            Owner::Table(table) => table.is_some(),
        }
    }

    fn acts(&self, subject: &Subject) -> Vec<Act> {
        match self {
            Owner::Fleet(provider) => provider.map(|provider| provider.acts(subject)),
            Owner::Table(table) => table.map(|table| table.acts_on(&subject.address)),
        }
        .unwrap_or_default()
    }

    fn wait(&self) -> Option<String> {
        match self {
            Owner::Fleet(provider) => provider.and_then(Provider::acts_wait),
            Owner::Table(table) => table.filter(|table| !table.verbs_read()).map(|_| READING.to_owned()),
        }
    }
}

pub struct RowMenu {
    entity: EntityRef,
    /// What a table's row can do beside its verbs; the core says for any other.
    offers: Option<Offers>,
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
        RowMenu::new(sidebar.presented_entity(entity), None)
    }

    /// The menu of a table's row for `subject`, which `opens` something or
    /// nothing when it is clicked.
    pub fn open_in_table(subject: Subject, opens: bool) -> RowMenu {
        RowMenu::new(EntityRef::new("", subject.kind, subject.address), Some(Offers { opens, ..Offers::default() }))
    }

    fn new(entity: EntityRef, offers: Option<Offers>) -> RowMenu {
        RowMenu { entity, offers, read_at: None, items: Vec::new(), acts: Vec::new(), wait: String::new() }
    }

    /// What its row stands for.
    pub fn entity(&self) -> &EntityRef {
        &self.entity
    }

    pub fn items(&self) -> &[MenuItem<usize>] {
        &self.items
    }

    /// Those its items name, then any it offered before and no longer does,
    /// so that a form open on one keeps what was typed and says so.
    pub fn acts(&self) -> &[Act] {
        &self.acts
    }

    /// Why the acts aren't known yet; empty once they are.
    pub fn wait(&self) -> &str {
        &self.wait
    }

    /// Brings it up to date with its owner; `false`, having allocated
    /// nothing, when it was.
    pub fn read(&mut self, sidebar: &Sidebar, owner: Owner) -> bool {
        let at = ReadAt { core: sidebar.revision(), acts: owner.revision(), connected: owner.connected() };
        if self.read_at.as_ref() == Some(&at) {
            return false;
        }
        self.read_at = Some(at);
        let acts = owner.acts(&self.subject());
        let before = std::mem::replace(&mut self.acts, acts);
        self.wait = owner.wait().unwrap_or_default();
        let offered = self.acts.len();
        for mut act in before {
            if self.acts[..offered].iter().all(|now| now.verb != act.verb) {
                act.unavailable = "It can't be done any more".to_owned();
                self.acts.push(act);
            }
        }
        let verbs = self.acts[..offered].iter().enumerate().map(|(index, act)| SourceVerb {
            verb: index,
            // One with a form to come says so.
            label: match act.asks() && !act.label.ends_with('…') {
                true => format!("{}…", act.label).into(),
                false => act.label.clone().into(),
            },
            destructive: act.destructive,
        });
        self.items = match self.offers {
            Some(offers) => row_menu(offers, &[], verbs),
            None => sidebar.row_menu(&self.entity, verbs),
        };
        true
    }

    /// Runs act `act` with a text for each of its fields, in order: the row
    /// waits for it from now on. `drafts` go once it is done. The error says
    /// what can't be sent as it is, and nothing runs.
    pub fn run(&self, sidebar: &mut Sidebar, act: usize, given: &[impl AsRef<str>], drafts: Vec<String>) -> Result<Asked, String> {
        let (verb, params) = self.asked(act, given)?;
        let request = sidebar.begin_verb(self.entity.clone(), drafts)?;
        Ok(Asked { request, verb, subject: self.subject(), params })
    }

    /// As [`RowMenu::run`], for a row of `table`, which runs it: what came of
    /// it is one of [`Table::ended`] for `window`.
    pub fn run_in_table(
        &self,
        table: &mut Table,
        grid: &mut Grid,
        window: u64,
        act: usize,
        given: &[impl AsRef<str>],
        drafts: Vec<String>,
    ) -> Result<(), String> {
        let (verb, params) = self.asked(act, given)?;
        table.run_on(grid, window, self.subject(), &verb, &params, drafts)
    }

    fn asked(&self, act: usize, given: &[impl AsRef<str>]) -> Result<(String, Vec<(String, ParamValue)>), String> {
        let act = self.acts.get(act).ok_or("it can't be done any more")?;
        Ok((act.verb.clone(), act.values(given)?))
    }

    fn subject(&self) -> Subject {
        Subject { kind: self.entity.kind.clone(), address: self.entity.id.clone() }
    }
}
