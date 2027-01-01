//! A table's first rows as part of a page (docs/design/page-parts.md, "A
//! table on a page"), and what they cost a frame.
#[path = "support/served.rs"]
mod served;

use binnacle_described::{Row, Schema, Wire};
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Request, Running, Step};
use rigging_alloc::allocations;
use serde_json::json;
use served::{param, text, verb, verbs, verbs_params, Host};
use std::time::Duration;
use wheelhouse_tables::{Acting, PageRow};
use wheelhouse_tables_http::ServedLink;

#[global_allocator]
static ALLOCATOR: rigging_alloc::CountingAllocator = rigging_alloc::CountingAllocator;

fn boat(name: &str, state: &str, leaks: bool) -> Row {
    let address = text(&format!("harbour:h/boat:{name}"));
    let row = [("name", text(name)), ("address", address), ("state", text(state)), ("berth", text("North")), ("leaks", Wire::Bool(leaks))];
    row.map(|(name, value)| (name.to_owned(), value)).into()
}

/// Boats, their `sink` refused.
fn harbour(rows: Vec<Row>) -> Running {
    let schema = Schema::from_json(&json!({
        "fields": [
            {"name": "name", "type": "string", "roles": ["caption"], "sortable": true},
            {"name": "address", "type": "string"},
            {"name": "state", "type": "string", "roles": ["state"]},
            {"name": "berth", "type": "string", "roles": ["place"]},
            {"name": "leaks", "type": "boolean", "title": "Leaks", "sortable": true},
        ],
        "primaryKey": ["name"],
    }))
    .unwrap();
    let verbs = verbs().with_rows(vec![verb("boat.sink", "boat", "Sink", "write"), verb("boat.name", "boat", "Name", "write")]);
    FakeTables::new()
        .table(FakeTable::new("boats", schema).with_rows(rows).with_subject("boat", "address"))
        .table(verbs)
        .table(verbs_params().with_rows(vec![param("boat.name", "title", "Its name", "text", true, None)]))
        .heartbeat(Duration::from_secs(3600))
        .route("POST", "/verbs/boat.sink", |request: &Request| {
            let run: serde_json::Value = serde_json::from_slice(&request.body).unwrap();
            let outcome = json!({"subject": run["subjects"][0], "status": "refused", "reason": "it floats"});
            (200, serde_json::to_vec(&json!({"invocation": run["invocation"], "outcomes": [outcome]})).unwrap())
        })
        .start()
        .expect("the fake starts")
}

fn open(fake: &Running, page: &str) -> Host {
    let url = format!("{}/tables/boats?namespace=flotilla&{page}", fake.url().unwrap());
    Host::open_link(&ServedLink::parse(&url).unwrap())
}

fn page(host: &mut Host) -> Vec<PageRow> {
    host.table.page(None).to_vec()
}

fn titles(host: &mut Host) -> Vec<String> {
    page(host).into_iter().map(|row| row.title).collect()
}

fn fleet() -> Vec<Row> {
    vec![boat("ann", "afloat", false), boat("bea", "afloat", true), boat("cat", "moored", false)]
}

#[test]
fn a_page_has_a_lists_first_rows_and_what_can_be_done_with_each() {
    let fake = harbour(fleet());
    let mut host = open(&fake, "rows=list&sort=name&limit=2");
    host.until("the rows and their verbs", |h| page(h).len() == 2 && page(h).iter().all(|row| row.buttons.len() == 2));
    let first = page(&mut host).remove(0);
    assert_eq!((first.title.as_str(), first.detail.as_str(), first.address.as_str()), ("ann", "North", "harbour:h/boat:ann"));
    let buttons: Vec<_> = first.buttons.iter().map(|button| (button.label.as_str(), button.runs)).collect();
    assert!(buttons.contains(&("Sink", true)) && buttons.contains(&("Name", false)), "{buttons:?}");

    let sink = buttons.iter().position(|(label, _)| *label == "Sink").unwrap();
    host.table.page_press(&mut host.grid, &first.address, sink).unwrap();
    host.until("its owner's refusal", |h| matches!(h.table.page_acting(&mut h.grid, 0), Acting::Failed(reason) if reason == "it floats"));
    assert_eq!(host.table.page_acting(&mut host.grid, 1), Acting::Idle);
    assert!(host.table.page_press(&mut host.grid, "harbour:h/boat:gone", sink).is_err());
}

#[test]
fn cards_say_their_state_and_why_they_are_first_and_offer_nothing() {
    let fake = harbour(fleet());
    let mut host = open(&fake, "rows=cards&sort=-leaks,name");
    host.until("the cards", |h| page(h).len() == 3);
    let cards = page(&mut host);
    assert_eq!(titles(&mut host), ["bea", "ann", "cat"]);
    assert_eq!((cards[0].state.as_str(), cards[0].flags.as_slice()), ("Afloat", ["Leaks".to_owned()].as_slice()));
    assert!(cards[1].flags.is_empty() && cards.iter().all(|card| card.buttons.is_empty()));
}

/// An older server's table can lack a field a template sorts by.
#[test]
fn a_sort_by_a_field_the_table_lacks_leaves_the_rest_of_the_sort() {
    let fake = harbour(fleet());
    let mut host = open(&fake, "rows=cards&sort=-barnacles,-name");
    host.until("the cards", |h| page(h).len() == 3);
    assert_eq!(titles(&mut host), ["cat", "bea", "ann"]);
}

#[test]
fn a_pages_idle_frame_allocates_nothing() {
    for shape in ["rows=list&limit=2&sort=name", "rows=cards&sort=name"] {
        let fake = harbour(fleet());
        let mut host = open(&fake, shape);
        host.until("the rows", |h| !page(h).is_empty());
        fake.push(Step::Upsert { table: "boats".into(), row: boat("ann", "sunk", false) });
        host.until("the last change", |h| shape.contains("list") || page(h)[0].state == "Sunk");
        let frame = |host: &mut Host| {
            host.frame();
            let rows = host.table.page(None).len();
            for index in 0..rows {
                std::hint::black_box(host.table.page_acting(&mut host.grid, index));
            }
        };
        // A table and its catalogue are read apart, so what opening them brings
        // can still come among these; were an idle frame to allocate, every run
        // would.
        let runs: Vec<u64> = (0..10).map(|_| (0..200).map(|_| allocations(|| frame(&mut host))).sum()).collect();
        let before = host.table.revision();
        fake.push(Step::Upsert { table: "boats".into(), row: boat("ann", "raised", false) });
        let busy = loop {
            host.wait();
            let cost = allocations(|| frame(&mut host));
            if host.table.revision() != before {
                break cost;
            }
        };
        eprintln!("{shape}: 200 idle frames {:?} allocations, one that took in a row {busy}", runs.iter().min());
        assert!(runs.contains(&0), "in each run of 200 frames: {runs:?}");
    }
}
