use std::{error::Error as StdError, fmt::Debug, ops::ControlFlow};

use rigging_sqlite::{Database, Error, FromValue, Store, Value, Write, params};

use crate::Place;

type Outcome = Result<(), Box<dyn StdError>>;

/// Every case, by name.
pub const CASES: &[&str] = &[
    "a_failed_transaction_leaves_nothing",
    "values_come_back_as_they_went_in",
    "large_integers_are_exact",
    "long_values_come_back_whole",
    "a_long_value_goes_with_its_row",
    "tables_can_be_strict_and_indexed",
    "a_read_cannot_write",
    "statements_say_what_they_changed",
    "wrong_types_and_parameters_are_errors",
    "what_was_committed_is_there_after_a_stop",
    "an_upgrade_keeps_what_was_there",
    "a_failed_upgrade_changes_nothing",
    "a_later_version_is_refused_unchanged",
    "another_kind_of_store_is_refused_unchanged",
    "tables_nobody_marked_are_refused_unchanged",
    "an_earlier_store_without_a_mark_is_recognised",
];

/// How many steps every case has. A case with nothing to do in one does nothing.
pub const STEPS: usize = 2;

/// Runs one step of `case`, and says what went wrong.
pub fn run(case: &str, step: usize, place: &impl Place) -> Result<(), String> {
    let first = step == 0;
    match case {
        "a_failed_transaction_leaves_nothing" => failed_transaction(place, first),
        "values_come_back_as_they_went_in" => values(place, first),
        "large_integers_are_exact" => large_integers(place, first),
        "long_values_come_back_whole" => long_values(place, first),
        "a_long_value_goes_with_its_row" => long_value_removed(place, first),
        "tables_can_be_strict_and_indexed" => table_kinds(place, first),
        "a_read_cannot_write" => read_only(place, first),
        "statements_say_what_they_changed" => changed(place, first),
        "wrong_types_and_parameters_are_errors" => wrong(place, first),
        "what_was_committed_is_there_after_a_stop" => stop(place, first),
        "an_upgrade_keeps_what_was_there" => upgrade(place, first),
        "a_failed_upgrade_changes_nothing" => failed_upgrade(place, first),
        "a_later_version_is_refused_unchanged" => later(place, first),
        "another_kind_of_store_is_refused_unchanged" => another_kind(place, first),
        "tables_nobody_marked_are_refused_unchanged" => unmarked(place, first),
        "an_earlier_store_without_a_mark_is_recognised" => recognised(place, first),
        _ => Err(format!("no case {case}").into()),
    }
    .map_err(|error| error.to_string())
}

const TABLE: &str = "CREATE TABLE item (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE, value ANY) STRICT;";

/// The store most cases use.
const ITEMS: Store = Store { name: "items", version: 1, prepare: |write, _| write.script(TABLE), unmarked: None };

fn same<T: PartialEq + Debug>(what: &str, found: T, wanted: T) -> Outcome {
    match found == wanted {
        true => Ok(()),
        false => Err(format!("{what}: found {found:?}, wanted {wanted:?}").into()),
    }
}

fn put(write: &Write<'_>, name: &str, value: &Value) -> Result<u64, Error> {
    write.execute("INSERT INTO item (name, value) VALUES (?1, ?2)", params![name, value])
}

fn get<T: FromValue>(db: &impl Database, name: &str) -> Result<Option<T>, Error> {
    db.read(|read| read.first("SELECT value FROM item WHERE name = ?1", params![name], |row| row.get(0)))
}

fn names(db: &impl Database) -> Result<Vec<String>, Error> {
    db.read(|read| read.query("SELECT name FROM item ORDER BY name", &[], |row| row.get(0)))
}

fn failed_transaction(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    if first {
        db.write(|write| put(write, "before", &Value::Null))?;
        let failed: Outcome = db.write(|write| {
            put(write, "half", &Value::Integer(1))?;
            write.script("CREATE TABLE half (a INTEGER)")?;
            Err("half-way".into())
        });
        same("the function's own error", failed.map_err(|error| error.to_string()), Err("half-way".into()))?;
        let refused = db.write(|write| {
            put(write, "half", &Value::Null)?;
            put(write, "before", &Value::Null)
        });
        same("a constraint's refusal", matches!(refused, Err(Error::Constraint(_))), true)?;
        // A function can carry on from a statement that was refused.
        db.write(|write| {
            same("the refused statement", put(write, "before", &Value::Null).is_err(), true)?;
            put(write, "carried on", &Value::Null).map_err(Box::<dyn StdError>::from)
        })?;
    }
    same("what is there", names(&db)?, vec!["before".into(), "carried on".into()])?;
    same("the tables", db.read(|read| read.tables())?, vec!["item".into()])
}

fn values(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    let texts = ["", "é", "a\0b", "'quoted' ?1", "\u{1}rigging-sqlite:not one of ours"];
    if first {
        db.write(|write| {
            put(write, "null", &Value::Null)?;
            put(write, "integer", &Value::Integer(-7))?;
            put(write, "real", &Value::Real(0.1))?;
            put(write, "whole", &Value::Real(2.0))?;
            put(write, "huge", &Value::Real(1e300))?;
            put(write, "bytes", &Value::Bytes(vec![0, 255, 1]))?;
            put(write, "no bytes", &Value::Bytes(Vec::new()))?;
            put(write, "marked bytes", &Value::Bytes(texts[4].into()))?;
            texts
                .iter()
                .enumerate()
                .try_for_each(|(index, text)| put(write, &format!("text {index}"), &Value::Text((*text).into())).map(drop))
        })?;
    }
    same("null", get(&db, "null")?, Some(Value::Null))?;
    same("an optional null", get::<Option<String>>(&db, "null")?, Some(None))?;
    same("an integer", get(&db, "integer")?, Some(Value::Integer(-7)))?;
    same("a real", get(&db, "real")?, Some(Value::Real(0.1)))?;
    same("a whole real", get(&db, "whole")?, Some(2.0))?;
    same("a huge real", get(&db, "huge")?, Some(Value::Real(1e300)))?;
    same("bytes", get(&db, "bytes")?, Some(vec![0u8, 255, 1]))?;
    same("no bytes", get(&db, "no bytes")?, Some(Value::Bytes(Vec::new())))?;
    same("marked bytes", get(&db, "marked bytes")?, Some(texts[4].as_bytes().to_vec()))?;
    for (index, text) in texts.iter().enumerate() {
        same("text", get(&db, &format!("text {index}"))?, Some(Value::Text((*text).into())))?;
    }
    let types = db.read(|read| read.query("SELECT typeof(value) FROM item ORDER BY id LIMIT 6", &[], |row| row.get::<String>(0)))?;
    same("the types stored", types, ["null", "integer", "real", "real", "real", "blob"].map(String::from).to_vec())
}

fn large_integers(place: &impl Place, first: bool) -> Outcome {
    const LARGE: [i64; 6] = [i64::MAX, i64::MIN, (1 << 53) + 1, 1 << 53, (1 << 53) - 1, -(1 << 53) - 1];
    let db = place.open(&ITEMS)?;
    if first {
        db.write(|write| {
            LARGE.iter().enumerate().try_for_each(|(index, large)| put(write, &index.to_string(), &Value::Integer(*large)).map(drop))
        })?;
    }
    let found =
        db.read(|read| read.query("SELECT value, name FROM item ORDER BY id;", &[], |row| Ok::<_, Error>((row.get(0)?, row.get(1)?))))?;
    let wanted: Vec<(i64, String)> = LARGE.iter().enumerate().map(|(index, large)| (*large, index.to_string())).collect();
    same("every integer", found, wanted)?;
    for large in LARGE {
        let found = db.read(|read| read.query("SELECT value FROM item WHERE value = ?1", params![large], |row| row.get::<i64>(0)))?;
        same("an integer looked for", found, vec![large])?;
    }
    // Written by one statement and read by the next, in one transaction.
    let last = db.write(|write| {
        write.execute("UPDATE item SET value = ?1 WHERE name = '3'", params![i64::MAX - 1])?;
        write.first("SELECT value FROM item WHERE name = '3'", &[], |row| row.get::<i64>(0))
    })?;
    same("an integer just written", last, Some(i64::MAX - 1))?;
    db.write(|write| write.execute("UPDATE item SET value = ?1 WHERE name = '3'", params![LARGE[3]]))?;
    same("a u64 too large", db.read(|read| read.query("SELECT ?1", params![u64::MAX], |_| Ok::<_, Error>(()))).is_err(), true)
}

/// Bytes that no part of repeats.
fn long(length: usize, seed: u32) -> Vec<u8> {
    let mut state = seed;
    let next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    std::iter::repeat_with(next).take(length).collect()
}

fn long_values(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    let bytes = long(9_000_000, 1);
    let text = "é€".repeat(1_800_000);
    let edges = [256 * 1024, 256 * 1024 + 1, 1024 * 1024, 1024 * 1024 + 1];
    if first {
        db.write(|write| {
            put(write, "bytes", &Value::Bytes(bytes.clone()))?;
            put(write, "text", &Value::Text(text.clone()))?;
            edges.iter().try_for_each(|edge| put(write, &edge.to_string(), &Value::Bytes(long(*edge, 2))).map(drop))
        })?;
        // Read back by the transaction that writes it.
        db.write(|write| {
            put(write, "again", &Value::Bytes(bytes.clone()))?;
            let again = write.first("SELECT value FROM item WHERE name = 'again'", &[], |row| row.get::<Vec<u8>>(0))?;
            same("a long value just written", again.as_ref() == Some(&bytes), true)?;
            write.execute("DELETE FROM item WHERE name = 'again'", &[]).map_err(Box::<dyn StdError>::from)
        })?;
    }
    same("9 MB of bytes", get(&db, "bytes")?.is_some_and(|found: Vec<u8>| found == bytes), true)?;
    same("9 MB of text", get(&db, "text")?.is_some_and(|found: String| found == text), true)?;
    for edge in edges {
        same("bytes at an edge", get(&db, &edge.to_string())?.is_some_and(|found: Vec<u8>| found == long(edge, 2)), true)?;
    }
    let found = db.read(|read| read.first("SELECT name FROM item WHERE value = ?1", params![bytes], |row| row.get::<String>(0)))?;
    same("a long value looked for", found, Some("bytes".into()))
}

fn long_value_removed(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    if first {
        db.write(|write| {
            put(write, "kept", &Value::Bytes(long(700_000, 3)))?;
            put(write, "shared", &Value::Bytes(long(700_000, 4)))?;
            put(write, "removed", &Value::Bytes(long(700_000, 4)))?;
            put(write, "gone", &Value::Bytes(long(700_000, 5)))?;
            write.execute("DELETE FROM item WHERE name IN ('removed', 'gone')", &[])
        })?;
    }
    // On the second step a driver has had a start in which to clear up.
    same("what is there", names(&db)?, vec!["kept".into(), "shared".into()])?;
    same("a long value", get(&db, "kept")?, Some(long(700_000, 3)))?;
    same("one of two the same", get(&db, "shared")?, Some(long(700_000, 4)))
}

fn table_kinds(place: &impl Place, first: bool) -> Outcome {
    const KINDS: Store = Store {
        name: "kinds",
        version: 1,
        prepare: |write, _| {
            write.script(
                "CREATE TABLE owner (name TEXT PRIMARY KEY, size INTEGER NOT NULL) STRICT, WITHOUT ROWID;
                 CREATE TABLE thing (id INTEGER PRIMARY KEY, owner TEXT REFERENCES owner(name) ON DELETE CASCADE, live INTEGER) STRICT;
                 CREATE UNIQUE INDEX thing_live ON thing (owner) WHERE live = 1;",
            )
        },
        unmarked: None,
    };
    let db = place.open(&KINDS)?;
    if !first {
        return same("rows left", db.read(|read| read.first("SELECT count(*) FROM thing", &[], |row| row.get::<i64>(0)))?, Some(0));
    }
    let constraint = |result: Result<u64, Error>| matches!(result, Err(Error::Constraint(_)));
    let thing = |live: bool| db.write(|write| write.execute("INSERT INTO thing (owner, live) VALUES ('a', ?1)", params![live]));
    let row = db.write(|write| {
        write.first("INSERT INTO owner VALUES ('a', ?1) RETURNING name, size", params![3u32], |row| {
            Ok::<(String, u32), Error>((row.get(0)?, row.get(1)?))
        })
    })?;
    same("what an insert returns", row, Some(("a".into(), 3)))?;
    let wrong = db.write(|write| write.execute("INSERT INTO owner VALUES ('b', ?1)", params!["three"]));
    same("text in a strict integer column refused", constraint(wrong), true)?;
    same("rows outside a partial index", (thing(false)?, thing(false)?, thing(true)?), (1, 1, 1))?;
    same("a second row in a partial index refused", constraint(thing(true)), true)?;
    let orphan = db.write(|write| write.execute("INSERT INTO thing (owner) VALUES ('nobody')", &[]));
    same("a row of no owner refused", constraint(orphan), true)?;
    same("an owner removed with its rows", db.write(|write| write.execute("DELETE FROM owner", &[]))?, 1)
}

fn read_only(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    if first {
        for sql in ["INSERT INTO item (name) VALUES ('a') RETURNING id", "CREATE TABLE other (a INTEGER)"] {
            let written = db.read(|read| read.query(sql, &[], |_| Ok::<_, Error>(())));
            same(sql, matches!(written, Err(Error::ReadOnly(_))), true)?;
        }
    }
    same("what is there", names(&db)?, Vec::new())?;
    same("the tables", db.read(|read| read.tables())?, vec!["item".into()])
}

fn changed(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    if !first {
        return Ok(());
    }
    db.write(|write| {
        same("one put", put(write, "a", &Value::Null)?, 1)?;
        put(write, "b", &Value::Null)?;
        same("two changed", write.execute("UPDATE item SET value = 1", &[])?, 2)?;
        same("none changed", write.execute("UPDATE item SET value = 1 WHERE name = 'c'", &[])?, 0)?;
        let mut walked = Vec::new();
        write.walk("SELECT name FROM item ORDER BY name", &[], |row| {
            walked.push(row.get::<String>(0)?);
            Ok::<_, Error>(ControlFlow::Break(()))
        })?;
        same("a walk that broke off", walked, vec!["a".into()])?;
        same("one removed", write.execute("DELETE FROM item WHERE name = ?1", params!["a"])?, 1)
    })?;
    same("the columns", db.read(|read| read.columns("item"))?, ["id", "name", "value"].map(String::from).to_vec())
}

fn wrong(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    if !first {
        return Ok(());
    }
    db.write(|write| put(write, "a", &Value::Integer(-1)))?;
    same("a negative u64", matches!(get::<u64>(&db, "a"), Err(Error::Type { column: 0, .. })), true)?;
    same("an integer as text", matches!(get::<String>(&db, "a"), Err(Error::Type { .. })), true)?;
    let too_few = db.read(|read| read.query("SELECT ?1, ?2", params![1i64], |_| Ok::<_, Error>(())));
    same("a parameter missing", too_few.is_err(), true)?;
    same("no such table", db.read(|read| read.query("SELECT a FROM nothing", &[], |_| Ok::<_, Error>(()))).is_err(), true)?;
    same("rows from execute", db.write(|write| write.execute("SELECT id FROM item", &[])).is_err(), true)
}

fn stop(place: &impl Place, first: bool) -> Outcome {
    let db = place.open(&ITEMS)?;
    if first {
        for name in ["a", "b", "c"] {
            db.write(|write| put(write, name, &Value::Text(name.repeat(1000))))?;
        }
        drop(db);
        return same("opened again at once", names(&place.open(&ITEMS)?)?.len(), 3);
    }
    same("what is there", names(&db)?, vec!["a".into(), "b".into(), "c".into()])?;
    same("its value", get(&db, "c")?, Some("c".repeat(1000)))
}

/// A later build's store of the same kind: it adds a column.
const ITEMS_2: Store = Store {
    name: "items",
    version: 2,
    prepare: |write, from| {
        if from == 0 {
            write.script(TABLE)?;
        }
        write.script("ALTER TABLE item ADD COLUMN note TEXT; UPDATE item SET note = 'was here'")
    },
    unmarked: None,
};

fn upgrade(place: &impl Place, first: bool) -> Outcome {
    if first {
        let db = place.open(&ITEMS)?;
        return db.write(|write| put(write, "a", &Value::Integer(5))).map(drop).map_err(Into::into);
    }
    for opened in ["upgraded", "opened again"] {
        let db = place.open(&ITEMS_2)?;
        same(opened, get(&db, "a")?, Some(5i64))?;
        let note = db.read(|read| read.first("SELECT note FROM item", &[], |row| row.get::<String>(0)))?;
        same("the new column", note, Some("was here".into()))?;
    }
    Ok(())
}

fn failed_upgrade(place: &impl Place, first: bool) -> Outcome {
    const FAILS: Store = Store {
        name: "items",
        version: 2,
        prepare: |write, _| {
            write.script("DELETE FROM item; ALTER TABLE item ADD COLUMN note TEXT")?;
            Err(Error::Sql("half-way".into()))
        },
        unmarked: None,
    };
    if first {
        place.open(&ITEMS)?.write(|write| put(write, "a", &Value::Null))?;
    }
    same("the upgrade", place.open(&FAILS).is_err(), true)?;
    let db = place.open(&ITEMS)?;
    same("what is there", names(&db)?, vec!["a".into()])?;
    same("its columns", db.read(|read| read.columns("item"))?.len(), 3)
}

fn later(place: &impl Place, first: bool) -> Outcome {
    if first {
        place.open(&ITEMS_2)?.write(|write| put(write, "a", &Value::Integer(5)))?;
    }
    same("the refusal", matches!(place.open(&ITEMS), Err(Error::Later { found: 2, known: 1, .. })), true)?;
    same("what is there", get(&place.open(&ITEMS_2)?, "a")?, Some(5i64))
}

fn another_kind(place: &impl Place, first: bool) -> Outcome {
    // It would make a table of the same name, and knows every store it is shown.
    const OTHER: Store = Store { name: "other", version: 1, prepare: |write, _| write.script(TABLE), unmarked: Some(|_, _| Ok(Some(1))) };
    if first {
        place.open(&ITEMS)?.write(|write| put(write, "a", &Value::Integer(5)))?;
    }
    same("the refusal", matches!(place.open(&OTHER), Err(Error::NotThisStore { store: "other", .. })), true)?;
    same("what is there", get(&place.open(&ITEMS)?, "a")?, Some(5i64))
}

fn unmarked(place: &impl Place, first: bool) -> Outcome {
    if first {
        place.raw("CREATE TABLE item (a INTEGER)")?;
    }
    same("the refusal", matches!(place.open(&ITEMS), Err(Error::NotThisStore { .. })), true)?;
    // Still as it was: this row goes in, and nothing else was added.
    place.raw("INSERT INTO item (a) VALUES (1)")?;
    same("refused again", matches!(place.open(&ITEMS), Err(Error::NotThisStore { .. })), true)
}

fn recognised(place: &impl Place, first: bool) -> Outcome {
    const KNOWS: Store = Store {
        name: "items",
        version: 2,
        prepare: ITEMS_2.prepare,
        unmarked: Some(|read, _| Ok((read.columns("item")? == ["id", "name", "value"]).then_some(1))),
    };
    if first {
        place.raw(TABLE)?;
        place.raw("INSERT INTO item (name, value) VALUES ('old', 5)")?;
    }
    let db = place.open(&KNOWS)?;
    same("what is there", get(&db, "old")?, Some(5i64))?;
    let note = db.read(|read| read.first("SELECT note FROM item", &[], |row| row.get::<String>(0)))?;
    same("the upgrade", note, Some("was here".into()))
}
