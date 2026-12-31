//! Muster's changes in a SQLite file, `muster.sqlite`: the one table flotilla-org/flotilla#5370
//! agreed. Who is in a fleet and which devices are theirs are not stored: a [`muster::Keeper`]
//! works them out from the changes, checking every signature again as it opens.

use std::path::Path;

use flotilla_cbor::{Limits, from_slice, to_vec};
use muster::{ChangeId, FleetId, Held, PersonId, Record, Signed, Store};
use rigging_sqlite::{
    Database, Error, Store as Tables, Write,
    file::{File, Options},
    params,
};

/// What the file is called, beside the program's other stores.
pub const FILE_NAME: &str = "muster.sqlite";

const TABLES: Tables = Tables { name: "muster", version: 1, prepare, unmarked: None };

/// A change's envelope holds a payload of up to 64 KiB, and its signatures.
const LIMITS: Limits = Limits { max_message: 256 * 1024, max_depth: 16, max_elements: 4096, max_byte_string: 64 * 1024 };

fn prepare(write: &Write<'_>, _from: u32) -> Result<(), Error> {
    write.script(
        "CREATE TABLE change (
           list    TEXT    NOT NULL CHECK (list IN ('device-list', 'roster')),
           owner   BLOB    NOT NULL CHECK (length(owner) = 32),
           id      BLOB    NOT NULL CHECK (length(id) = 32),
           arrival INTEGER NOT NULL CHECK (arrival > 0),
           signed  BLOB    NOT NULL,
           PRIMARY KEY (list, owner, id)
         ) STRICT, WITHOUT ROWID;",
    )
}

/// Why the changes could not be kept or read.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] Error),
    #[error("a stored change does not read: {0}")]
    Unreadable(String),
}

/// A keeper's changes in a file.
#[derive(Debug)]
pub struct SqliteStore(File);

impl SqliteStore {
    /// Opens the file at `path`, making it when there is none. Its directory holds other files, so
    /// its access is left as it is; the file is this account's alone.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Ok(Self(File::open(path, &TABLES, Options { private_directory: false, ..Options::default() })?))
    }

    /// A store gone when it is dropped, for tests.
    pub fn in_memory() -> Result<Self, StoreError> {
        Ok(Self(File::in_memory(&TABLES)?))
    }
}

impl Store for SqliteStore {
    type Error = StoreError;

    fn add(&mut self, record: &Record, change: &Held) -> Result<(), StoreError> {
        let (list, owner) = columns(record);
        let (owner, id) = (bytes(owner), bytes(&change.id));
        let signed = to_vec(&change.change, &LIMITS).map_err(|error| StoreError::Unreadable(error.to_string()))?;
        self.0.write(|write| {
            write.execute(
                "INSERT INTO change (list, owner, id, arrival, signed) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
                params![list, owner, id, change.arrival, signed],
            )?;
            Ok(())
        })
    }

    fn read(&self, record: &Record) -> Result<Vec<Held>, StoreError> {
        let (list, owner) = columns(record);
        self.0.read(|read| {
            read.query("SELECT id, arrival, signed FROM change WHERE list = ?1 AND owner = ?2", params![list, bytes(owner)], |row| {
                let signed: Vec<u8> = row.get(2)?;
                let change: Signed = from_slice(&signed, &LIMITS).map_err(|error| StoreError::Unreadable(error.to_string()))?;
                Ok(Held { id: id(&row.get::<Vec<u8>>(0)?)?, arrival: row.get(1)?, change })
            })
        })
    }

    fn records(&self) -> Result<Vec<Record>, StoreError> {
        self.0.read(|read| {
            read.query("SELECT DISTINCT list, owner FROM change", params![], |row| {
                let owner = id(&row.get::<Vec<u8>>(1)?)?;
                Ok(match row.get::<String>(0)?.as_str() {
                    "roster" => Record::Roster(FleetId(owner)),
                    _ => Record::DeviceList(PersonId(owner)),
                })
            })
        })
    }
}

fn columns(record: &Record) -> (&'static str, &ChangeId) {
    match record {
        Record::DeviceList(PersonId(id)) => ("device-list", id),
        Record::Roster(FleetId(id)) => ("roster", id),
    }
}

/// An id's 32 bytes.
fn bytes(id: &ChangeId) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok()).expect("an id is hex");
    id.as_str().as_bytes().chunks(2).map(|pair| digit(pair[0]) << 4 | digit(pair[1])).collect()
}

fn id(bytes: &[u8]) -> Result<ChangeId, StoreError> {
    let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    text.parse().map_err(|error: muster::InvalidId| StoreError::Unreadable(error.to_string()))
}

#[cfg(test)]
mod tests {
    use muster::{Device, Keeper, RecoveryCode, SecretKey, begin_person, contract};

    use super::*;

    #[test]
    fn it_keeps_the_store_contract() {
        let directory = tempfile::tempdir().expect("a directory");
        let (count, path) = (std::cell::Cell::new(0), std::cell::RefCell::new(directory.path().join("none")));
        let fresh = || {
            count.set(count.get() + 1);
            *path.borrow_mut() = directory.path().join(format!("{}.sqlite", count.get()));
            SqliteStore::open(&path.borrow()).expect("open a fresh store")
        };
        let reopen = |store| {
            drop(store);
            SqliteStore::open(&path.borrow()).expect("open it again")
        };
        contract::check(fresh, reopen);
    }

    #[test]
    fn a_keeper_finds_its_people_after_a_restart() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join(FILE_NAME);
        let key = SecretKey::from_seed([1; 32]);
        let device = Device { label: "kiwi".into(), key: key.key(), seen_as: vec![] };
        let begin = begin_person(device, &RecoveryCode::from_entropy([2; 16]).secret().key(), "2027-01-04T10:01:00Z");
        let begin = begin.and_then(|draft| draft.sign(&[&key])).expect("a first change");
        let person = PersonId(begin.id());

        let mut keeper = Keeper::open(SqliteStore::open(&path).expect("open")).expect("a keeper");
        assert!(keeper.receive(vec![begin]).expect("keep it")[0].outcome.is_held());
        drop(keeper);

        let keeper = Keeper::open(SqliteStore::open(&path).expect("open again")).expect("a keeper");
        assert_eq!(keeper.devices(&person).map(|devices| devices.len()), Some(1));
    }
}
