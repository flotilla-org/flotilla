//! What the hub keeps of one fleet: its homes, and while a home is connected the
//! keys it accepts.

use std::collections::{BTreeMap, BTreeSet};

use rigging_sqlite::{Database, Error, Store, Write, params};
use tender_hub::Kept;
use tender_types::Fingerprint;

pub const STORE: Store = Store { name: "tender-hub", version: 1, prepare, unmarked: None };

fn prepare(write: &Write<'_>, _from: u32) -> Result<(), Error> {
    write.script(
        "CREATE TABLE fleet (
           id    INTEGER PRIMARY KEY CHECK (id = 1),
           place TEXT NOT NULL CHECK (length(place) = 64)
         ) STRICT;
         CREATE TABLE home (
           fingerprint TEXT NOT NULL PRIMARY KEY CHECK (length(fingerprint) = 64)
         ) STRICT, WITHOUT ROWID;
         -- One row for each home that is connected, with fingerprints separated by spaces.
         CREATE TABLE accepted (
           home TEXT NOT NULL PRIMARY KEY CHECK (length(home) = 64),
           keys TEXT NOT NULL
         ) STRICT, WITHOUT ROWID;",
    )
}

/// What a store had when it was opened.
#[derive(Debug, Eq, PartialEq)]
pub struct Stored {
    pub homes: BTreeSet<Fingerprint>,
    /// What each home accepted that was connected when this was last written.
    pub accepts: BTreeMap<Fingerprint, BTreeSet<Fingerprint>>,
}

/// Reads the store of `place`, whose fleet begins with `first_home` if it is new.
pub fn open(database: &impl Database, place: &Fingerprint, first_home: &Fingerprint) -> Result<Stored, Error> {
    database.write(|write| {
        if write.first("SELECT 1 FROM fleet", &[], |row| row.get::<i64>(0))?.is_none() {
            write.execute("INSERT INTO fleet (id, place) VALUES (1, ?1)", params![place.0])?;
            write.execute("INSERT INTO home (fingerprint) VALUES (?1)", params![first_home.0])?;
        }
        let homes = write.query("SELECT fingerprint FROM home", &[], |row| row.get(0).map(Fingerprint))?;
        let accepts = write.query("SELECT home, keys FROM accepted", &[], |row| {
            let keys: String = row.get(1)?;
            Ok::<_, Error>((Fingerprint(row.get(0)?), keys.split_whitespace().map(|key| Fingerprint(key.to_owned())).collect()))
        })?;
        Ok(Stored { homes: homes.into_iter().collect(), accepts: accepts.into_iter().collect() })
    })
}

/// Whose store it is, once it was opened.
pub fn place(database: &impl Database) -> Result<Option<Fingerprint>, Error> {
    database.read(|read| read.first("SELECT place FROM fleet", &[], |row| row.get(0).map(Fingerprint)))
}

pub fn keep(database: &impl Database, kept: &Kept) -> Result<(), Error> {
    database.write(|write| {
        match kept {
            Kept::Home(home) => write.execute("INSERT INTO home (fingerprint) VALUES (?1) ON CONFLICT DO NOTHING", params![home.0])?,
            Kept::Accepts(home, keys) => {
                let keys = keys.iter().map(|key| &*key.0).collect::<Vec<_>>().join(" ");
                write.execute(
                    "INSERT INTO accepted (home, keys) VALUES (?1, ?2) ON CONFLICT DO UPDATE SET keys = excluded.keys",
                    params![home.0, keys],
                )?
            }
            Kept::Gone(home) => write.execute("DELETE FROM accepted WHERE home = ?1", params![home.0])?,
        };
        Ok(())
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use rigging_sqlite::file::File;

    use super::*;

    #[test]
    fn what_was_kept_is_read_again() {
        let file = File::in_memory(&STORE).expect("a store");
        let [fleet, attic, cellar, ipad] = ["5", "a", "b", "c"].map(|digit| Fingerprint(digit.repeat(64)));
        let first = Stored { homes: [attic.clone()].into(), accepts: BTreeMap::new() };
        assert_eq!(open(&file, &fleet, &attic).expect("read"), first);
        keep(&file, &Kept::Home(cellar.clone())).expect("kept");
        let both: BTreeSet<_> = [cellar.clone(), ipad.clone()].into();
        for keys in [BTreeSet::new(), both.clone()] {
            keep(&file, &Kept::Accepts(attic.clone(), keys)).expect("kept");
        }
        keep(&file, &Kept::Accepts(cellar.clone(), BTreeSet::new())).expect("kept");
        let all =
            Stored { homes: [attic.clone(), cellar.clone()].into(), accepts: [(attic.clone(), both), (cellar.clone(), [].into())].into() };
        assert_eq!(open(&file, &fleet, &ipad).expect("read"), all, "the first home is the one it began with");
        keep(&file, &Kept::Gone(attic.clone())).expect("kept");
        assert_eq!(open(&file, &fleet, &attic).expect("read").accepts, [(cellar, [].into())].into());
        assert_eq!(place(&file).expect("read"), Some(fleet));
    }
}
