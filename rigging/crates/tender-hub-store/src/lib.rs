//! What the hub keeps of one fleet: each key, whether it is a home's or a
//! device's, and whether it is in or out.

use rigging_sqlite::{Database, Error, Store, Write, params};
use tender_hub::Row;
use tender_types::Fingerprint;

pub const STORE: Store = Store { name: "tender-hub", version: 1, prepare, unmarked: None };

fn prepare(write: &Write<'_>, _from: u32) -> Result<(), Error> {
    write.script(
        "CREATE TABLE key (
           fingerprint TEXT NOT NULL PRIMARY KEY CHECK (length(fingerprint) = 64),
           role        TEXT NOT NULL CHECK (role IN ('home', 'device')),
           standing    TEXT NOT NULL CHECK (standing IN ('in', 'out'))
         ) STRICT, WITHOUT ROWID;
         CREATE TABLE fleet (
           id    INTEGER PRIMARY KEY CHECK (id = 1),
           place TEXT NOT NULL CHECK (length(place) = 64),
           store TEXT NOT NULL
         ) STRICT;",
    )
}

/// What a store had when it was opened.
#[derive(Debug, Eq, PartialEq)]
pub struct Kept {
    /// The store's own random name.
    pub store: String,
    pub rows: Vec<Row>,
}

/// Reads the store of `place`, which is called `store` if it is new.
pub fn open(database: &impl Database, place: &Fingerprint, store: &str) -> Result<Kept, Error> {
    database.write(|write| {
        write.execute("INSERT INTO fleet (id, place, store) VALUES (1, ?1, ?2) ON CONFLICT DO NOTHING", params![place.0, store])?;
        let store = write.first("SELECT store FROM fleet", &[], |row| row.get::<String>(0))?.unwrap_or_default();
        let rows = write.query("SELECT fingerprint, role = 'home', standing = 'out' FROM key", &[], |row| {
            Ok::<_, Error>(Row { key: Fingerprint(row.get(0)?), home: row.get::<i64>(1)? == 1, out: row.get::<i64>(2)? == 1 })
        })?;
        Ok(Kept { store, rows })
    })
}

/// Whose store it is, once it was opened.
pub fn place(database: &impl Database) -> Result<Option<Fingerprint>, Error> {
    database.read(|read| read.first("SELECT place FROM fleet", &[], |row| row.get(0).map(Fingerprint)))
}

/// Keeps all of `rows`, or none of them.
pub fn keep(database: &impl Database, rows: &[Row]) -> Result<(), Error> {
    database.write(|write| {
        for Row { key, home, out } in rows {
            write.execute(
                "INSERT INTO key (fingerprint, role, standing) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO UPDATE SET role = excluded.role, standing = excluded.standing",
                params![key.0, if *home { "home" } else { "device" }, if *out { "out" } else { "in" }],
            )?;
        }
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
        let [fleet, attic, ipad] = ["5", "a", "b"].map(|digit| Fingerprint(digit.repeat(64)));
        assert_eq!(open(&file, &fleet, "first").expect("read"), Kept { store: "first".into(), rows: Vec::new() });
        let row = |key: &Fingerprint, home, out| Row { key: key.clone(), home, out };
        keep(&file, &[row(&attic, true, false), row(&ipad, false, false)]).expect("kept");
        keep(&file, &[row(&ipad, false, true)]).expect("kept");
        let kept = Kept { store: "first".into(), rows: vec![row(&attic, true, false), row(&ipad, false, true)] };
        assert_eq!(open(&file, &fleet, "second").expect("read"), kept, "its name stays");
        assert_eq!(place(&file).expect("read"), Some(fleet));
    }
}
