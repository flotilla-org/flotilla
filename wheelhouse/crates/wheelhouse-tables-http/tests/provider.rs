//! The Content Provider over a Unix socket, against binnacle's fake tables:
//! it finds its tables in the listing, wakes its host as they come, and
//! reads them again when their streams end.
#![cfg(unix)]

#[path = "../../wheelhouse-tables/tests/support/mod.rs"]
mod support;

use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use binnacle_described::{Schema, Wire};
use binnacle_described_http::Endpoint;
use binnacle_testkit::fake_tables::{FakeTable, FakeTables, Running, Step};
use serde_json::Value as Json;
use support::*;
use wheelhouse_core::Sidebar;
use wheelhouse_tables::Offer;
use wheelhouse_tables_http::ServedProvider;

/// The project, its convoy and the convoy's running session.
fn crewed_tree() -> Vec<(usize, String, String)> {
    tree(&[(0, "project", "Wheelhouse"), (1, "convoy", "coder"), (2, "session", "coder")])
}

/// flotillad at the edge, on a Unix socket: binnacle's fake tables with
/// a project, its convoy and their session, the provider reading them, and
/// the core it feeds.
struct Edge {
    fake: Running,
    provider: ServedProvider,
    sidebar: Sidebar,
    woken: Receiver<()>,
    dir: std::path::PathBuf,
}

impl Edge {
    fn serve(name: &str, fake: impl FnOnce(FakeTables) -> FakeTables) -> Edge {
        let row = |json: Json| json.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Wire::from_json(v))).collect();
        let table = |name: &str, rows: Vec<Json>| {
            FakeTable::new(name, Schema::from_json(&description(name)).unwrap()).with_rows(rows.into_iter().map(row).collect())
        };
        let dir = std::env::temp_dir().join(format!("wheelhouse-provider-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("flotilla.sock");
        let tables = FakeTables::new()
            .table(table("projects", vec![project("wheelhouse", "Wheelhouse")]))
            .table(table("convoys", vec![convoy("c1", "wheelhouse", "coder", "Active")]))
            .table(table("agent_session", vec![session("s1", "c1", "coder", "Live")]))
            .table(table("terminal_session", vec![]))
            .unix(&socket);
        let fake = fake(tables).start().expect("the fake starts");
        let (wake, woken) = channel();
        let wake = Mutex::new(wake);
        let provider = ServedProvider::start(
            Endpoint::Unix(socket),
            Box::new(move || {
                let _ = wake.lock().unwrap().send(());
            }),
        )
        .unwrap();
        Edge { fake, provider, sidebar: Sidebar::new(TEMPLATE).unwrap(), woken, dir }
    }

    /// Polls the provider into the core, as the host does when woken,
    /// until `done` holds.
    fn until(&mut self, what: &str, done: impl Fn(&Edge) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.sidebar.apply(1, PROVIDER, self.provider.poll()).unwrap();
            if done(self) {
                return;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            self.woken.recv_timeout(left).unwrap_or_else(|_| panic!("no wake in time for {what}; shown {:?}", shown(&self.sidebar)));
        }
    }

    fn listings(&self) -> usize {
        self.fake.requests().iter().filter(|r| r.path() == "/tables").count()
    }
}

impl Drop for Edge {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.dir).ok();
    }
}

/// The provider at the edge: it finds the subject and facet tables in
/// flotillad's listing, watches them over its socket, and wakes its host
/// with their entities.
#[test]
fn the_provider_reads_the_listed_tables_over_the_daemons_socket() {
    let mut edge = Edge::serve("reads", |fake| fake);
    edge.until("the fleet", |e| shown(&e.sidebar) == crewed_tree() && e.provider.connected());
    assert_eq!(edge.listings(), 1);
}

/// A table's description and rows come before it is whole, which `synced`
/// says: until then the provider isn't connected, or a host would take rows
/// kept from before for what the daemon says now (#5392).
#[test]
fn the_provider_is_connected_once_every_table_has_synced() {
    let mut edge = Edge::serve("syncs", FakeTables::withhold_synced);
    edge.until("the rows", |e| shown(&e.sidebar) == crewed_tree() && e.fake.watches() == 4);
    assert!(!edge.provider.connected());
    edge.fake.sync();
    edge.until("the tables to sync", |e| e.provider.connected());
}

/// Streams that end are opened again: the provider isn't connected until
/// they are, and reads the listing again once they come back. The fleet
/// stays as it was.
#[test]
fn the_provider_reconnects_and_reads_the_listing_again_when_the_daemons_streams_end() {
    let mut edge = Edge::serve("reconnects", |fake| fake);
    edge.until("the fleet", |e| shown(&e.sidebar) == crewed_tree() && e.provider.connected());
    let watches = edge.fake.watches();
    edge.fake.push(Step::End);
    edge.until("the streams to end", |e| !e.provider.connected());
    edge.until("them to open again, and the listing", |e| e.provider.connected() && e.fake.watches() >= watches && e.listings() >= 2);
    assert_eq!(shown(&edge.sidebar), crewed_tree());
}

/// A table flotillad refuses leaves the fleet incomplete: the provider
/// gives the rest, and isn't connected.
#[test]
fn a_table_the_daemon_refuses_leaves_the_provider_unconnected() {
    let mut edge =
        Edge::serve("refused", |fake| fake.route("GET", "/tables/terminal_session/rows", |_| (403, br#"{"code":"forbidden"}"#.to_vec())));
    edge.until("the rest", |e| shown(&e.sidebar) == crewed_tree());
    edge.until("the refusal", |e| e.fake.requests().iter().any(|r| r.path() == "/tables/terminal_session/rows"));
    assert!(!edge.provider.connected());
}

/// A daemon that doesn't serve its listing leaves the provider
/// unconnected, with nothing.
#[test]
fn a_listing_not_served_leaves_the_provider_unconnected() {
    let mut edge = Edge::serve("unlisted", |fake| fake.route("GET", "/tables", |_| (503, br#"{"code":"unavailable"}"#.to_vec())));
    let deadline = Instant::now() + Duration::from_secs(30);
    while edge.listings() == 0 && Instant::now() < deadline {
        edge.fake.settle(Duration::from_millis(50));
    }
    assert_eq!(edge.listings(), 1, "it was asked for");
    assert!(edge.provider.poll().is_empty());
    assert!(!edge.provider.connected());
}

/// The tables to choose from are the listing's own, by title: those linked
/// to one that is open come first, and say so, whatever they are called.
#[test]
fn the_tables_offered_are_those_listed_the_linked_first() {
    let schema = |json: Json| Schema::from_json(&json).unwrap();
    let field = |name: &str| serde_json::json!([{"name": name, "type": "string"}]);
    let berths = serde_json::json!({
        "fields": field("quay"),
        "primaryKey": ["quay"],
        "foreignKeys": [{"fields": ["quay"], "reference": {"resource": "quays", "fields": ["code"]}}],
    });
    let mut edge = Edge::serve("offers", |fake| {
        fake.table(FakeTable::new("berths", schema(berths)))
            .table(FakeTable::new("quays", schema(serde_json::json!({"fields": field("code")}))).saying("All quays", "Where ships tie up."))
    });
    assert!(edge.provider.link("flotilla:/tables/quays").is_none(), "nothing is known yet");
    edge.until("the listing", |e| e.provider.listing().is_some());
    let said = |offers: Vec<Offer>| offers.into_iter().map(|o| (o.title, o.about)).collect::<Vec<_>>();
    let offers = edge.provider.offers("", &[]);
    assert_eq!(offers[0].link, "flotilla:/tables/agent_session?namespace=flotilla");
    let titles = ["Agent session", "All quays", "Berths", "Convoys", "Projects", "Terminal session"];
    assert_eq!(said(offers).into_iter().map(|(title, _)| title).collect::<Vec<_>>(), titles);
    let open = ["flotilla:/tables/quays?namespace=flotilla", "records"];
    let beside = said(edge.provider.offers("", &open));
    assert_eq!(beside[0], ("Berths".into(), "Linked to All quays".into()));
    assert_eq!(beside[2], ("All quays".into(), "Where ships tie up.".into()));
    // The same table of another subscription is another table.
    assert_eq!(said(edge.provider.offers("0198", &open))[0].0, "Agent session");
    assert_eq!(edge.provider.offers("0198", &[])[0].link, "flotilla:0198/tables/agent_session?namespace=flotilla");
    assert_eq!(edge.provider.title(open[0]), Some("All quays"));
    let listings = edge.provider.listings();
    edge.provider.retry();
    edge.until("the listing again", |e| e.listings() >= 2 && e.provider.connected());
    assert_eq!(edge.provider.listings(), listings, "it lists the same");
}
