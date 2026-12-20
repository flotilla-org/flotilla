//! A server's verbs catalogue: its `verbs` and `verbs_params` tables, read
//! through whole-table watches the host opens, and shared by every
//! Described Table source of that server as a handle.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::rc::Rc;

use rigging_verbs::{Catalogue, Fields};
use serde_json::Value as Json;

use crate::message::{Message, Row};
use crate::scope::{HostRequest, ROW_CAP, Scope, WatchRequest};

const TABLES: [&str; 2] = ["verbs", "verbs_params"];

/// One server's verbs catalogue. Clones share it: give one to each
/// [`crate::DescribedSource`] of the server. Until both tables have synced
/// it holds no verbs; after that, a stream that ends or resyncs keeps the
/// verbs it had until the new one syncs.
#[derive(Clone)]
pub struct Verbs(Rc<RefCell<Watched>>);

struct Watched {
    scope: Scope,
    requests: VecDeque<HostRequest>,
    tables: [Table; 2],
    catalogue: Option<Catalogue>,
    kinds: BTreeSet<String>,
}

#[derive(Default)]
struct Table {
    primary: Vec<String>,
    rows: HashMap<String, Fields>,
    synced: bool,
}

impl Verbs {
    /// The verbs of the server whose tables are read within `scope`. It
    /// asks first to open both watches.
    pub fn new(scope: Scope) -> Verbs {
        let mut watched = Watched {
            scope,
            requests: VecDeque::new(),
            tables: Default::default(),
            catalogue: None,
            kinds: BTreeSet::new(),
        };
        for table in TABLES {
            watched.open(table);
        }
        Verbs(Rc::new(RefCell::new(watched)))
    }

    /// The next watch to open: each table's, first and again after its
    /// stream ends.
    pub fn poll_request(&self) -> Option<HostRequest> {
        self.0.borrow_mut().requests.pop_front()
    }

    /// Takes a message of table `table`'s stream. A host then declares each
    /// source again, so their row menus offer what changed.
    pub fn receive(&self, table: &str, message: Message) {
        let mut watched = self.0.borrow_mut();
        let Some(index) = TABLES.iter().position(|t| *t == table) else {
            return;
        };
        let rows = &mut watched.tables[index];
        match message {
            Message::Table(t) => {
                rows.primary = t.schema.primary_key;
                rows.rows.clear();
                rows.synced = false;
            }
            Message::Rows(page) => {
                for row in page.rows {
                    let key = (rows.primary.iter())
                        .map(|f| row.get(f).map_or(Json::Null, |w| w.to_json()))
                        .collect();
                    rows.rows.insert(key_text(key), fields(row));
                }
            }
            Message::Upsert { key, row } => {
                let key = key.iter().map(|w| w.to_json()).collect();
                rows.rows.insert(key_text(key), fields(row));
            }
            Message::Delete { key } => {
                rows.rows
                    .remove(&key_text(key.iter().map(|w| w.to_json()).collect()));
            }
            Message::Synced { .. } => rows.synced = true,
            Message::Resync => rows.synced = false,
            _ => return,
        }
        watched.rebuild();
    }

    /// Table `table`'s stream ended: it asks to open it again.
    pub fn ended(&self, table: &str) {
        if let Some(table) = TABLES.iter().find(|t| **t == table) {
            self.0.borrow_mut().open(table);
        }
    }

    /// What `read` makes of the catalogue, once both tables have synced: a
    /// host's own view of the verbs, such as its items' actions.
    pub fn catalogue<R>(&self, read: impl FnOnce(&Catalogue) -> R) -> Option<R> {
        self.read(|catalogue, _| read(catalogue))
    }

    /// What `read` makes of the catalogue and every subject kind a verb
    /// acts on, once both tables have synced.
    pub(crate) fn read<R>(
        &self,
        read: impl FnOnce(&Catalogue, &BTreeSet<String>) -> R,
    ) -> Option<R> {
        let watched = self.0.borrow();
        Some(read(watched.catalogue.as_ref()?, &watched.kinds))
    }
}

impl Watched {
    fn open(&mut self, table: &str) {
        self.requests
            .push_back(HostRequest::OpenWatch(WatchRequest {
                table: table.into(),
                scope: self.scope.clone(),
                wheres: Vec::new(),
                values: Vec::new(),
                limit: ROW_CAP,
            }));
    }

    /// The catalogue again from both tables' rows, once both have synced.
    /// A row that doesn't read as a verb or a parameter is left out.
    fn rebuild(&mut self) {
        if !self.tables.iter().all(|t| t.synced) {
            return;
        }
        let mut catalogue = Catalogue::new();
        for row in self.tables[0].rows.values() {
            let _ = catalogue.upsert_verb(row.clone());
        }
        for row in self.tables[1].rows.values() {
            let _ = catalogue.upsert_param(row.clone());
        }
        self.kinds = (self.tables[0].rows.values())
            .filter_map(|row| row.get("subject")?.as_str().map(String::from))
            .collect();
        self.catalogue = Some(catalogue);
    }
}

fn key_text(key: Vec<Json>) -> String {
    Json::Array(key).to_string()
}

fn fields(row: Row) -> Fields {
    row.into_iter().map(|(k, w)| (k, w.to_json())).collect()
}
