//! The `inbox` table through its public reads and changes: kept up by change, it says what one
//! opened anew over the same records says, and its changes say how each row became what it is.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use flotilla_engine_convoys_testkit::{single_agent, EngineHome};
use flotilla_engine_messages::{inbox_view::InboxView, MessagePrimitives};
use flotilla_engine_messages_testkit::{acknowledge, designate_fleet, intent, person_messages};
use flotilla_engine_store::views::Views;
use flotilla_messaging::{Intent, IntentExpectation};
use flotilla_protocol::table::Row;
use flotilla_provisioning::stored::{definition::FleetDesignationDefinition, project::ProjectDefinition};
use flotilla_resources::{
    attentions::{Attention, Attentions, Fact},
    ConvoySpec, MessageRelation, Project, ProjectSpec, RoleDefinition,
};
use flotilla_schema::{Kind, NewChange, Timestamp, Token, Tokens};
use flotilla_state_machines::{machines::message::Message, Resource};
use flotilla_store::{
    keyed_table::{KeyedChange, KeyedRead, KeyedRows, KeyedTable, Selection},
    kind_ports::ApplyMeta,
    load_metrics::measure,
};
use flotilla_store_testkit::PausedClock;
use serde_json::Value;
use tokio::sync::broadcast;

const NAMESPACE: &str = "flotilla";
const OPERATOR: &str = "fleet:lab/role:operator";
const OWNER: &str = "project:flotilla/role:owner";

fn opened(primitives: &Arc<MessagePrimitives>) -> Arc<InboxView> {
    let kinds = vec![FleetDesignationDefinition::CODE, ProjectDefinition::CODE];
    InboxView::new(Arc::clone(primitives), NAMESPACE.to_owned(), kinds)
}

fn index_of(table: &InboxView, columns: &[&str]) -> usize {
    table.shape().indexes.iter().position(|index| *index == columns).expect("an index")
}

/// Every part of the index over `columns`, under `key`.
fn selections(table: &InboxView, columns: &[&str], key: &[String]) -> Vec<Selection> {
    let index = index_of(table, columns);
    (0..table.shape().part.1.len()).map(|part| Selection { part, index, key: key.to_vec() }).collect()
}

async fn read(table: &InboxView, selections: Vec<Selection>, after: Option<Vec<Value>>, take: usize) -> KeyedRows {
    table.read(&[KeyedRead { selections, after, take }]).await.expect("read").0.remove(0)
}

fn text<'r>(row: &'r Row, column: &str) -> Option<&'r str> {
    row.get(column).and_then(Value::as_str)
}

fn key(row: &Row) -> String {
    text(row, "address").expect("an address").to_owned()
}

/// A home whose project has the crew `coder` in a convoy, its inbox table, and what a watcher that
/// read it once has been told since.
struct Watched {
    home: EngineHome,
    primitives: Arc<MessagePrimitives>,
    convoy: String,
    receiver: String,
    table: Arc<InboxView>,
    changes: broadcast::Receiver<Arc<KeyedChange>>,
    told: BTreeMap<String, Row>,
}

impl Watched {
    async fn start() -> Self {
        let clock = Arc::new(PausedClock::start());
        let home = EngineHome::open_with("home-a", NAMESPACE, clock);
        designate_fleet(home.reads(), NAMESPACE).await;
        let spec = ConvoySpec::builder().workflow_ref("w".into()).project_ref(NAMESPACE.into()).build();
        let convoy = home.admit("demo", spec, single_agent("coder")).await;
        let primitives = Arc::clone(home.messages.primitives());
        let receiver = flotilla_resources::crew_role_address(NAMESPACE, &convoy, "work", "coder");
        let table = opened(&primitives);
        let changes = table.changes();
        // Its first read is told of as a whole, not a row at a time.
        read(&table, selections(&table, &[], &[]), None, 0).await;
        let mut watched = Self { home, primitives, convoy, receiver, table, changes, told: BTreeMap::new() };
        assert!(matches!(watched.changes.try_recv().as_deref(), Ok(KeyedChange::Reset { .. })));
        watched.project(None).await;
        watched
    }

    /// Declares the project, whose `owner` is a person where `owner` names one.
    async fn project(&self, owner: Option<&str>) {
        let mut spec =
            ProjectSpec::builder().display_name("flotilla".into()).default_workflow_ref("w".into()).repositories(Vec::new()).build();
        if let Some(owner) = owner {
            spec.role_definitions.insert("owner".into(), RoleDefinition { principal: Some(owner.into()), ..Default::default() });
        }
        self.home.keyed::<Project>().apply(NAMESPACE, ApplyMeta::named(NAMESPACE), spec).await.expect("project");
    }

    async fn send(&self, name: &str, sender: &str, receiver: &str) {
        self.admit(name, intent(sender, receiver, MessageRelation::Peer, name)).await;
    }

    async fn admit(&self, name: &str, intent: Intent) {
        self.primitives.admit(name, &intent).await.expect("admitted");
    }

    /// Checks what the table answers against one opened anew and against what a watcher was told.
    async fn check(&mut self, step: &str) -> Vec<Row> {
        let every = read(&self.table, selections(&self.table, &[], &[]), None, usize::MAX).await;
        let fresh = opened(&self.primitives);
        assert_eq!(every, read(&fresh, selections(&fresh, &[], &[]), None, usize::MAX).await, "{step}: opened anew");
        assert_eq!(every.count, every.rows.len() as u64, "{step}");

        while let Ok(change) = self.changes.try_recv() {
            let KeyedChange::Row { before, after, .. } = change.as_ref() else { panic!("{step}: {change:?}") };
            let row = before.as_ref().or(after.as_ref()).expect("a row");
            assert_eq!(self.told.remove(&key(row)), *before, "{step}: the row as it was last told");
            self.told.extend(after.iter().map(|after| (key(after), after.clone())));
        }
        let rows: BTreeMap<String, Row> = every.rows.iter().map(|row| (key(row), row.clone())).collect();
        assert_eq!(self.told, rows, "{step}: what the changes add up to");

        let order: Vec<&str> = self.table.shape().order.split(',').map(|column| column.trim_start_matches('-')).collect();
        for columns in self.table.shape().indexes {
            let of = |row: &Row| columns.iter().map(|column| text(row, column).map(str::to_owned)).collect::<Option<Vec<_>>>();
            for wanted in every.rows.iter().filter_map(of).collect::<std::collections::BTreeSet<_>>() {
                let expected: Vec<Row> = every.rows.iter().filter(|row| of(row).as_ref() == Some(&wanted)).cloned().collect();
                let selected = selections(&self.table, columns, &wanted);
                // Three at a time, each page from where the last ended.
                let mut paged = Vec::new();
                let mut after = None;
                loop {
                    let page = read(&self.table, selected.clone(), after, 3).await;
                    assert_eq!(page.count, expected.len() as u64, "{step}: {columns:?} {wanted:?}");
                    let Some(last) = page.rows.last() else { break };
                    after = Some(order.iter().map(|column| last[*column].clone()).collect());
                    paged.extend(page.rows);
                }
                assert_eq!(paged, expected, "{step}: {columns:?} {wanted:?}");
            }
        }
        every.rows
    }

    /// Deletes message `address`, and expunges it once the table has read that.
    async fn archive(&mut self, address: &str) {
        let service = Arc::clone(self.home.service());
        let id = service
            .with_store(|store| {
                let mut write = store.write()?;
                let id = write.resolve(Resource::<Message>::CODE, address, "home-a")?.expect("held");
                let current = write.load::<Resource<Message>>(id)?.expect("held");
                write.delete::<Resource<Message>>(current.stamp(), &NewChange::new("test", Timestamp(1)))?;
                write.commit()?;
                Ok(id)
            })
            .expect("deleted");
        self.check("one is deleted").await;
        let expunged = service.with_store(|store| {
            let mut write = store.write()?;
            write.expunge::<Resource<Message>>(id, &NewChange::new("test", Timestamp(2)))?;
            write.commit()
        });
        expunged.expect("expunged");
    }
}

// Behaviour: through sends, answers, receipts, a stall, a rename, a change of who is a person, an
// archived message and a convoy's end, the table answers every read as one opened anew does, and each
// change names the row as it was last told. Several messages are sent at each moment, so pages divide
// rows of one time.
#[tokio::test(start_paused = true)]
async fn kept_up_by_change_it_answers_as_one_opened_anew() {
    let mut watched = Watched::start().await;
    let receiver = watched.receiver.clone();
    assert!(watched.check("none sent").await.is_empty());

    for n in 0..5 {
        watched.send(&format!("to-crew-{n}"), "system:nudge", &receiver).await;
        watched.send(&format!("to-operator-{n}"), &receiver, OPERATOR).await;
        watched.send(&format!("to-owner-{n}"), &receiver, OWNER).await;
    }
    watched.check("sent at one time").await;
    tokio::time::advance(Duration::from_secs(1)).await;

    let asks = Intent { expectation: IntentExpectation::Reply, ..intent(OWNER, &receiver, MessageRelation::Peer, "Which file?") };
    watched.admit("asked", asks).await;
    watched.check("asked").await;
    let answers = Intent { in_reply_to: Some("asked".into()), ..intent(&receiver, OWNER, MessageRelation::Peer, "main.rs") };
    watched.admit("answered", answers).await;
    let rows = watched.check("answered").await;
    let asked = rows.iter().find(|row| key(row).ends_with("/message:asked")).expect("the question");
    assert_eq!(text(asked, "state"), Some("over"));

    let stalled = Fact::Stalled { convoy: watched.convoy.clone(), role: Some("coder".into()), person: None };
    let stalled = Attention::new(stalled, "stopped", flotilla_resources::clock::now());
    watched.primitives.raise(NAMESPACE, &stalled).await.expect("raised");
    let rows = watched.check("a crew stalls").await;
    let stopped = rows.iter().find(|row| text(row, "kind") == Some("stopped")).expect("the stall");
    let stopped = key(stopped);

    let convoy = watched.home.convoy(&watched.convoy).launch;
    watched.home.convoys.path().rename(&convoy, "Fix the parser", "operator").await.expect("renamed");
    let rows = watched.check("its convoy is renamed").await;
    let about = rows.iter().filter(|row| text(row, "convoy").is_some());
    assert!(about.clone().count() > 5);
    about.for_each(|row| assert_eq!(text(row, "place"), Some("Fix the parser"), "{row:?}"));

    for message in person_messages(&watched.primitives, NAMESPACE).await.iter().filter(|message| message.name() != stopped).take(2) {
        acknowledge(&watched.primitives, NAMESPACE, message).await;
    }
    watched.check("some are acknowledged").await;

    for owner in ["principal:alice", "person:alice"] {
        watched.project(Some(owner)).await;
        let rows = watched.check("the owner is a person").await;
        assert_eq!(
            rows.iter().filter(|row| text(row, "to") == Some("operator")).count(),
            12,
            "the owner's six, the operator's five and the stall"
        );
    }
    watched.project(None).await;
    let rows = watched.check("the owner is none").await;
    assert_eq!(rows.iter().filter(|row| text(row, "to") == Some(OWNER)).count(), 6);

    let last = key(&rows[0]);
    let held = rows.len();
    watched.archive(&last).await;
    assert_eq!(watched.check("it is expunged").await.len(), held - 1);

    let convoy = watched.home.convoy(&watched.convoy).launch;
    watched.home.convoys.path().abandon(&convoy, "operator", "abandoned").await.expect("abandoned");
    watched.check("the convoy ends").await;
}

/// `sender` sends the operator message `name` at home `there`, and `here` receives it.
async fn receive(here: &EngineHome, there: &EngineHome, name: &str, sender: &str) {
    there.messages.primitives().admit(name, &intent(sender, OPERATOR, MessageRelation::Peer, name)).await.expect("admitted");
    there.replicate_to(here);
    let position = there.service().last_sequence("home-b").expect("position");
    let views = Views::of(&here.service().store()).expect("views");
    views.at_least(&Tokens::from_iter([Token::new("home-b", position)])).await;
}

// Behaviour: the messages of a home first held after the table was read join it at once, among
// this home's, and are read again whole when that home's records are replaced whole.
#[tokio::test(start_paused = true)]
async fn another_homes_messages_join_it_once_held() {
    let mut watched = Watched::start().await;
    let receiver = watched.receiver.clone();
    watched.send("here", &receiver, OPERATOR).await;
    watched.check("sent here").await;

    let there = EngineHome::open_in("home-b", NAMESPACE);
    designate_fleet(there.reads(), NAMESPACE).await;
    // Each is received as a snapshot of the whole home, the second in place of the first.
    for (name, held) in [("there", 2), ("there again", 3)] {
        receive(&watched.home, &there, name, &receiver).await;
        let every = read(&watched.table, selections(&watched.table, &[], &[]), None, usize::MAX).await;
        assert!(matches!(watched.changes.try_recv().as_deref(), Ok(KeyedChange::Reset { .. })), "a watcher reads again: {name}");
        watched.told = every.rows.into_iter().map(|row| (key(&row), row)).collect();
        assert_eq!(watched.check(name).await.len(), held);
    }
    watched.send("here again", &receiver, OPERATOR).await;
    assert_eq!(watched.check("sent here again").await.len(), 4);
}

// Behaviour: taking one changed message reads as many records in a table of two hundred as in one of ten.
#[tokio::test(start_paused = true)]
async fn deciding_one_message_costs_the_same_however_many_are_held() {
    let mut costs = Vec::new();
    for held in [10, 200] {
        let watched = Watched::start().await;
        for n in 0..held {
            watched.send(&format!("held-{n}"), &watched.receiver, OPERATOR).await;
        }
        read(&watched.table, selections(&watched.table, &[], &[]), None, 0).await;
        watched.send("one-more", &watched.receiver, OPERATOR).await;
        let (_, sent) = measure(read(&watched.table, selections(&watched.table, &[], &[]), None, 0)).await;
        let pending = person_messages(&watched.primitives, NAMESPACE).await;
        acknowledge(&watched.primitives, NAMESPACE, &pending[held / 2]).await;
        let (_, acknowledged) = measure(read(&watched.table, selections(&watched.table, &[], &[]), None, 0)).await;
        assert!(sent.get("Message").is_some_and(|counts| counts.rows > 0), "{sent:?}");
        costs.push((sent, acknowledged));
    }
    assert_eq!(costs[0], costs[1]);
}

// Behaviour: what the table says it holds is what dropping it frees, loaded whole and kept up as
// messages come and are archived.
#[tokio::test(start_paused = true)]
async fn the_table_claims_what_dropping_it_frees() {
    let watched = Watched::start().await;
    let live = || rigging_alloc::thread().expect("counters").sum().live_bytes();
    let whole = |table: &InboxView| selections(table, &[], &[]);
    for n in 0..300 {
        watched.send(&format!("held-{n}"), &watched.receiver, OPERATOR).await;
        if n % 50 == 49 {
            read(&watched.table, whole(&watched.table), None, 0).await;
        }
    }
    let loaded = opened(&watched.primitives);
    read(&loaded, whole(&loaded), None, 0).await;
    // The table holds the buffer its changes are told through until the last receiver goes.
    drop(watched.changes);
    for (table, what) in [(loaded, "loaded"), (watched.table, "kept up")] {
        let (claimed, before) = (table.held_bytes(), live());
        drop(table);
        let freed = before - live();
        assert!((claimed - freed).abs() * 10 <= freed, "{what}: claimed {claimed}, freed {freed}");
    }
}
