use chrono::DateTime;
use flotilla_schema::{EncodeError, Kind, Ref};
use flotilla_schema_sqlite::StoreError;

use crate::fixtures::{
    agent_session, kind_tables, origin, store,
    synthetic::{AgentName, Reference},
    AgentSession, Referral, Resource, LOCAL,
};

fn referral(seq: u64) -> Referral {
    Referral { seq, ordinal: u16::MAX, ..Referral::sample() }
}

// Behaviour (#3320 representation): a u64 above i64::MAX is refused with a typed error naming
// the column, never wrapped; i64::MAX itself is stored and loads back.
#[test]
fn u64_above_i64_max_is_refused() {
    let mut store = store();
    let mut write = store.write().expect("write");
    assert!(matches!(
        write.insert("max", &referral(u64::MAX), &origin()),
        Err(StoreError::Encode(EncodeError::OutOfRange { column, value })) if column == "seq" && value == u64::MAX
    ));
    assert!(matches!(
        write.insert("over", &referral(i64::MAX as u64 + 1), &origin()),
        Err(StoreError::Encode(EncodeError::OutOfRange { .. }))
    ));
    let stamp = write.insert("edge", &referral(i64::MAX as u64), &origin()).expect("i64::MAX fits");
    write.commit().expect("commit");
    let mut read = store.read().expect("read");
    assert_eq!(read.load::<Referral>(stamp.id).expect("load").expect("present").value.seq, i64::MAX as u64);
}

// Behaviour (#3320 representation): timestamps are stored as INTEGER microseconds, floored, so a
// load returns the truncated time (towards the past, also before the epoch).
#[test]
fn timestamps_truncate_to_microseconds() {
    let mut store = store();
    let mut write = store.write().expect("write");
    let after = DateTime::from_timestamp(1_700_000_000, 123_456_789).expect("in range");
    let before = DateTime::from_timestamp(-1, 999_999_999).expect("in range");
    let late = write.insert("late", &Referral { sent_at: Some(after), ..referral(1) }, &origin()).expect("insert");
    let early = write.insert("early", &Referral { sent_at: Some(before), ..referral(1) }, &origin()).expect("insert");
    write.commit().expect("commit");

    let mut read = store.read().expect("read");
    let late = read.load::<Referral>(late.id).expect("load").expect("present").value.sent_at;
    assert_eq!(late, Some(DateTime::from_timestamp(1_700_000_000, 123_456_000).expect("in range")));
    let early = read.load::<Referral>(early.id).expect("load").expect("present").value.sent_at;
    assert_eq!(early, Some(DateTime::from_timestamp(-1, 999_999_000).expect("in range")));
    drop(read);

    let conn = kind_tables(&store);
    let stored: i64 = conn.query_row("SELECT max(sent_at) FROM referral", [], |row| row.get(0)).expect("raw");
    assert_eq!(stored, 1_700_000_000_123_456);
}

// Behaviour (#3320 references): a reference may precede its target, which is held only from its own
// create: the reference reads back as written before and after it.
#[test]
fn a_reference_may_precede_its_target() {
    let mut store = store();
    let mut write = store.write().expect("write");
    let value = Referral { session: Ref::new("later", LOCAL), in_reply_to: Some(Ref::new("gone", "elsewhere")), ..Referral::sample() };
    let stamp = write.insert("m", &value, &origin()).expect("insert");
    assert_eq!(write.resolve(Resource::<AgentSession>::CODE, "later", LOCAL).expect("resolve"), None);
    assert_eq!(write.load::<Referral>(stamp.id).expect("load").expect("present").value, value);
    let target = write.insert("later", &agent_session::sample(), &origin()).expect("target inserted after the reference");
    write.commit().expect("commit");

    let mut read = store.read().expect("read");
    assert_eq!(read.resolve(Resource::<AgentSession>::CODE, "later", LOCAL).expect("resolve"), Some(target.id));
    assert_eq!(read.load::<Referral>(stamp.id).expect("load").expect("present").value, value);
}

// Behaviour (#3320 interning): equal interned strings share one row per domain across resources;
// agent names and service names are different sorts even when their text is equal.
#[test]
fn equal_interned_strings_share_one_row_per_domain() {
    let mut store = store();
    let mut write = store.write().expect("write");
    let reference = Reference::ChangeRequest { service: "carol".into(), scope: "s".into(), number: 1, revision: "r".into() };
    for name in ["a", "b"] {
        let value = Referral { sender: AgentName("carol".into()), references: vec![reference.clone()], ..Referral::sample() };
        write.insert(name, &value, &origin()).expect("insert");
    }
    write.commit().expect("commit");
    let conn = kind_tables(&store);
    let rows: i64 = conn.query_row("SELECT count(*) FROM strings WHERE s = 'carol'", [], |row| row.get(0)).expect("count");
    assert_eq!(rows, 2);
    let distinct: i64 = conn
        .query_row(
            "SELECT count(DISTINCT m.sender) + count(DISTINCT r.service) \
             FROM referral m JOIN referral_references r ON r.referral = m.id",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(distinct, 2, "each column shares its domain row across resources");
    let same: i64 = conn
        .query_row(
            "SELECT count(*) FROM referral m JOIN referral_references r ON r.referral = m.id WHERE m.sender = r.service",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(same, 0, "agent and service domains have different ids");
}
