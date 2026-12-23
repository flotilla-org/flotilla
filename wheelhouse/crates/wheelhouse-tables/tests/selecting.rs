//! What a table has selected, as a View that follows it is told
//! (docs/core/sidebar-design/following-panels.md).
#[path = "support/served.rs"]
mod served;

use binnacle_core::{Action, Axis, FocusStep};
use binnacle_described::Wire;
use binnacle_testkit::fake_tables::Step;
use served::{convoy, convoys, server, Host};

fn address(name: &str) -> String {
    format!("project:p/convoy:{name}")
}

/// Convoys a, b and c, the row of `focus` selected.
fn open(focus: &str) -> (binnacle_testkit::fake_tables::Running, Host) {
    let fake = server(convoys().with_rows(["a", "b", "c"].map(|name| convoy(name, "Running", "Under way")).to_vec()));
    let mut host = Host::open(&fake, "convoys");
    host.table.select(&address(focus));
    host.until("the selected row", |h| polled(h) && h.table.selected().is_some());
    (fake, host)
}

fn polled(host: &mut Host) -> bool {
    let changed = host.table.poll_selection(&mut host.grid);
    if host.table.settling() {
        host.frame();
        return host.table.poll_selection(&mut host.grid) || changed;
    }
    changed
}

fn selected(host: &Host) -> Option<String> {
    host.table.selected().map(|item| item.address.clone())
}

fn delete(name: &str) -> Step {
    Step::Delete { table: "convoys".into(), key: vec![Wire::Text(name.into())] }
}

fn down(host: &mut Host) {
    host.grid.action(Action::MoveFocus { axis: Axis::Rows, by: FocusStep::Item, forward: true, extend: false });
    host.frame();
}

#[test]
fn a_row_is_selected_by_its_address_as_what_it_is_about() {
    let (_fake, mut host) = open("b");
    let item = host.table.selected().unwrap();
    assert_eq!((item.address.as_str(), item.title.as_str()), ("project:p/convoy:b", "b"));
    assert_eq!(item.about, [("convoy".to_owned(), address("b"))]);
    assert_eq!(item.text, "**Name** b\n\n**Message** Under way");
    host.frame();
    assert!(!polled(&mut host), "nothing changed");
    down(&mut host);
    assert!(polled(&mut host));
    assert_eq!(selected(&host), Some(address("c")));
}

// Behaviour: a change to the selected row is reported, one to another isn't.
#[test]
fn only_a_change_to_the_selected_item_is_reported() {
    let (fake, mut host) = open("b");
    fake.push(Step::Upsert { table: "convoys".into(), row: convoy("a", "Running", "Elsewhere") });
    fake.push(Step::Upsert { table: "convoys".into(), row: convoy("b", "Running", "Landed") });
    host.until("the change", polled);
    assert!(host.table.selected().unwrap().text.ends_with("Landed"));
}

// Behaviour: an item that leaves by another's doing stays selected until the
// user moves on, or chooses the row focus fell to.
#[hegel::test(test_cases = 8)]
fn an_item_that_leaves_by_itself_stays_selected(tc: hegel::TestCase) {
    let (fake, mut host) = open("b");
    fake.push(delete("b"));
    host.until("the row to leave", |h| {
        assert!(!polled(h), "still the item it was");
        h.grid.snapshot().count(Axis::Rows) == 2
    });
    host.frame();
    assert!(!polled(&mut host));
    assert_eq!(selected(&host), Some(address("b")));
    if tc.draw(hegel::generators::booleans()) {
        host.table.choose();
        assert!(polled(&mut host));
        assert_eq!(selected(&host), Some(address("c")));
    } else {
        host.grid.action(Action::MoveFocus { axis: Axis::Rows, by: FocusStep::Item, forward: false, extend: false });
        host.frame();
        assert!(polled(&mut host));
        assert_eq!(selected(&host), Some(address("a")));
    }
}

// Behaviour: once an item dealt with here leaves, the one now in its place
// is selected, else the one before, else nothing.
#[test]
fn after_an_item_is_dealt_with_the_next_is_selected() {
    let (fake, mut host) = open("b");
    for (gone, next) in [("b", Some("c")), ("c", Some("a")), ("a", None)] {
        host.until("the verbs", |h| h.table.act("convoy.land", &[], &mut h.grid));
        fake.push(delete(gone));
        host.until("the next", polled);
        assert_eq!(selected(&host), next.map(address), "after {gone}");
    }
}
