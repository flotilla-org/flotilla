//! Many watches on one connection, against a server and a clock the tests
//! hold: whatever is cut short, dropped or ended, each source comes to hold
//! what the server does, and what has not moved is not sent again.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use binnacle_described::{
    Backoff, DescribedSource, Event, HostRequest, Message, RowsMessage, Schema, Scope,
    TableMessage, Wire,
};
use binnacle_surface::{Socket, Surface};
use hegel::TestCase;
use hegel::generators as gs;

const SECOND: Duration = Duration::from_secs(1);

fn text(s: &str) -> Wire {
    Wire::Text(s.into())
}

fn row(id: i64, value: i64) -> BTreeMap<String, Wire> {
    [
        ("id".to_owned(), Wire::Int(id.into())),
        ("value".to_owned(), Wire::Int(value.into())),
    ]
    .into()
}

fn schema() -> Schema {
    let field = |name: &str| format!(r#"{{"name":"{name}","type":"integer"}}"#);
    let json = format!(
        r#"{{"fields":[{},{}],"primaryKey":["id"]}}"#,
        field("id"),
        field("value")
    );
    Schema::from_json_bytes(json.as_bytes()).unwrap()
}

/// One table as the server holds it.
#[derive(Default)]
struct Table {
    rows: BTreeMap<i64, i64>,
    sequence: u64,
    life: u64,
}

impl Table {
    fn incarnation(&self) -> String {
        format!("life {}", self.life)
    }

    fn snapshot(&self) -> Vec<(Message, Option<u64>)> {
        let sequence = Some(self.sequence);
        let table = TableMessage {
            schema: schema(),
            incarnation: Some(self.incarnation()),
            table: None,
            sequence,
        };
        let rows = self
            .rows
            .iter()
            .map(|(&id, &value)| row(id, value))
            .collect();
        let rows = RowsMessage {
            rows,
            cursor: None,
            partial: false,
            sequence,
        };
        [
            Message::Table(table),
            Message::Rows(rows),
            Message::Synced { sequence },
        ]
        .map(|message| (message, sequence))
        .into()
    }
}

/// The server's end: its tables, the subscriptions of the open connection
/// and the frames on their way, which a lost connection loses.
#[derive(Default)]
struct Server {
    tables: Vec<Table>,
    open: Option<u64>,
    /// The table each subscription's id watches.
    watched: BTreeMap<u64, usize>,
    sending: VecDeque<Vec<u8>>,
    /// How many times a table was sent whole.
    snapshots: usize,
    resumed: usize,
}

impl Server {
    fn send(&mut self, id: u64, message: Wire) {
        let Wire::Map(mut map) = message else {
            unreachable!("a message")
        };
        map.insert("id".into(), Wire::Int(id.into()));
        self.sending.push_back(frame(&Wire::Map(map)));
    }

    /// Every table message the server sends names its sequence.
    fn tell(&mut self, id: u64, message: &Message, sequence: Option<u64>) {
        let Wire::Map(mut map) = message.to_wire() else {
            unreachable!("a message")
        };
        if let Some(sequence) = sequence {
            map.insert("sequence".into(), Wire::Int(sequence.into()));
        }
        self.send(id, Wire::Map(map));
    }

    fn take(&mut self, sent: &[u8]) {
        let wire: Wire = ciborium_read(sent);
        let map = wire.as_map().unwrap();
        let Some(Wire::Int(id)) = map.get("id") else {
            panic!("no id: {wire:?}")
        };
        let id = u64::try_from(*id).unwrap();
        if map["type"].as_str() == Some("unsubscribe") {
            assert!(self.watched.remove(&id).is_some(), "it ends what is open");
            return;
        }
        let at: usize = map["table"].as_str().unwrap().parse().unwrap();
        assert!(self.watched.insert(id, at).is_none(), "an id is used once");
        let table = &self.tables[at];
        let cursor = map
            .get("cursor")
            .and_then(Wire::as_map)
            .map(|cursor| (cursor["incarnation"].clone(), cursor["sequence"].clone()));
        let sequence = Some(table.sequence);
        let now = (
            Wire::Text(table.incarnation()),
            Wire::Int(table.sequence.into()),
        );
        if cursor.as_ref() == Some(&now) {
            self.resumed += 1;
            return self.tell(id, &Message::Synced { sequence }, sequence);
        }
        let snapshot = table.snapshot();
        self.snapshots += 1;
        if cursor.is_some() {
            self.tell(id, &Message::Resync, None);
        }
        snapshot
            .iter()
            .for_each(|(message, sequence)| self.tell(id, message, *sequence));
    }

    /// Changes `at` in one group, whose messages share its sequence.
    fn write(&mut self, at: usize, changes: &[(i64, Option<i64>)]) {
        let table = &mut self.tables[at];
        table.sequence += 1;
        let sequence = Some(table.sequence);
        let messages: Vec<Message> = (changes.iter())
            .filter_map(|&(id, value)| {
                let key = vec![Wire::Int(id.into())];
                match value {
                    Some(value) => {
                        table.rows.insert(id, value);
                        Some(Message::Upsert {
                            key,
                            row: row(id, value),
                        })
                    }
                    None => table.rows.remove(&id).map(|_| Message::Delete { key }),
                }
            })
            .collect();
        for id in self.watching(at) {
            messages
                .iter()
                .for_each(|message| self.tell(id, message, sequence));
        }
    }

    fn watching(&self, at: usize) -> Vec<u64> {
        self.watched
            .iter()
            .filter(|(_, table)| **table == at)
            .map(|(&id, _)| id)
            .collect()
    }

    /// The table begins a new life, whose sequences start again.
    fn restart(&mut self, at: usize) {
        let table = &mut self.tables[at];
        table.life += 1;
        table.sequence = 0;
        self.end(at);
    }

    fn end(&mut self, at: usize) {
        for id in self.watching(at) {
            self.watched.remove(&id);
            self.tell(id, &Message::Resync, None);
            self.send(id, Wire::Map([("type".to_owned(), text("ended"))].into()));
        }
    }

    fn drop_connection(&mut self) -> Option<u64> {
        self.watched.clear();
        self.sending.clear();
        self.open.take()
    }
}

fn frame(wire: &Wire) -> Vec<u8> {
    binnacle_described::deterministic_cbor(wire)
}

fn ciborium_read(bytes: &[u8]) -> Wire {
    ciborium::from_reader(bytes).expect("CBOR")
}

/// The page's end: a source for each table, over one surface.
struct Client {
    surface: Surface,
    sources: Vec<DescribedSource>,
    server: Server,
    now: Duration,
    /// Each source's events that were not messages.
    told: Vec<Vec<Event>>,
}

impl Client {
    fn new(tables: usize) -> Client {
        let source = |at: usize| DescribedSource::new(at.to_string(), Scope::new("n"));
        let mut client = Client {
            surface: Surface::new(Backoff::default(), 1),
            sources: (0..tables).map(source).collect(),
            server: Server {
                tables: (0..tables).map(|_| Table::default()).collect(),
                ..Server::default()
            },
            now: Duration::ZERO,
            told: vec![Vec::new(); tables],
        };
        client.settle();
        client
    }

    /// Moves what each side asks, up to the frames on their way.
    fn turn(&mut self) {
        for (key, source) in self.sources.iter_mut().enumerate() {
            while let Some(request) = source.poll_request() {
                self.surface.watch(key as u64, request, self.now);
            }
        }
        self.surface.tick(self.now);
        while let Some(ask) = self.surface.poll_socket() {
            match ask {
                Socket::Open(socket) => {
                    assert_eq!(self.server.open, None, "one socket at a time");
                    self.server.open = Some(socket);
                    self.surface.opened(socket, self.now);
                }
                Socket::Send(socket, frame) => {
                    assert_eq!(self.server.open, Some(socket));
                    self.server.take(&frame);
                }
                Socket::Close(socket) => assert_eq!(self.server.drop_connection(), Some(socket)),
            }
        }
        while let Some((key, event)) = self.surface.poll_event() {
            match event {
                Event::Message(message) => drop(self.sources[key as usize].receive(message)),
                told => self.told[key as usize].push(told),
            }
        }
    }

    fn deliver(&mut self, most: usize) {
        for _ in 0..most {
            let Some(frame) = self.server.sending.pop_front() else {
                break;
            };
            self.surface
                .received(self.server.open.unwrap(), &frame, self.now);
        }
        self.turn();
    }

    fn drop_connection(&mut self) {
        if let Some(socket) = self.server.drop_connection() {
            self.surface.closed(socket, "it broke", self.now);
        }
        self.turn();
    }

    /// Runs until nothing is on its way and every table has synced.
    fn settle(&mut self) {
        for _ in 0..200 {
            self.turn();
            self.deliver(usize::MAX);
            if self.server.sending.is_empty()
                && self.sources.iter().all(|source| source.status().synced)
                && self.surface.is_open()
            {
                return;
            }
            self.now += SECOND;
        }
        panic!("it never settled");
    }

    fn holds(&self, at: usize) -> BTreeMap<i64, i64> {
        let source = &self.sources[at];
        let cell = |row, col: usize| match source.cell(row, source.columns()[col].key()) {
            Some(binnacle_format::Value::Int(n)) => *n,
            other => panic!("{other:?}"),
        };
        source
            .row_keys()
            .iter()
            .map(|&row| (cell(row, 0), cell(row, 1)))
            .collect()
    }

    fn check(&self) {
        for at in 0..self.sources.len() {
            assert_eq!(self.holds(at), self.server.tables[at].rows, "table {at}");
        }
    }
}

#[hegel::test(test_cases = 300)]
fn every_source_comes_to_hold_what_the_server_does(tc: TestCase) {
    let tables = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
    let mut client = Client::new(tables);
    for _ in 0..tc.draw(gs::integers::<usize>().max_value(25)) {
        let at = tc.draw(gs::integers::<usize>().max_value(tables - 1));
        match tc.draw(gs::integers::<u8>().max_value(9)) {
            0..=3 => {
                let ids = gs::integers::<i64>().min_value(0).max_value(4);
                let values = gs::optional(gs::integers::<i64>().min_value(0).max_value(9));
                let ids = tc.draw(gs::vecs(ids).min_size(1).max_size(3));
                let changes: Vec<_> = ids.into_iter().map(|id| (id, tc.draw(&values))).collect();
                client.server.write(at, &changes);
            }
            4..=6 => client.deliver(tc.draw(gs::integers::<usize>().min_value(1).max_value(4))),
            7 => client.drop_connection(),
            8 => {
                client.now += SECOND * tc.draw(gs::integers::<u32>().max_value(30));
                client.turn();
            }
            _ => match tc.draw(gs::booleans()) {
                true => client.server.restart(at),
                false => client.server.end(at),
            },
        }
    }
    client.settle();
    client.check();
}

#[test]
fn a_dropped_connection_sends_again_only_the_table_that_moved() {
    let mut client = Client::new(3);
    (0..3).for_each(|at| client.server.write(at, &[(1, Some(1)), (2, Some(2))]));
    client.deliver(usize::MAX);
    // A heartbeat says each table's last change is whole.
    for at in 0..3 {
        let sequence = Some(client.server.tables[at].sequence);
        let id = client.server.watching(at)[0];
        client
            .server
            .tell(id, &Message::Progress { sequence }, sequence);
    }
    client.deliver(usize::MAX);
    let before = client.server.snapshots;
    client.drop_connection();
    assert!(
        client
            .told
            .iter()
            .all(|told| matches!(told[..], [Event::Retrying { attempt: 1, .. }]))
    );
    assert_eq!(client.holds(0).len(), 2, "the rows stay while it is away");
    client.server.write(1, &[(1, None)]);
    client.settle();
    client.check();
    assert_eq!(
        (client.server.snapshots - before, client.server.resumed),
        (1, 2)
    );
}

#[test]
fn a_change_cut_short_is_not_taken_for_whole() {
    let mut client = Client::new(1);
    client.server.write(0, &[(1, Some(1)), (2, Some(2))]);
    client.deliver(1);
    client.drop_connection();
    client.settle();
    client.check();
}

#[test]
fn a_silent_connection_is_opened_again_and_a_refused_watch_is_not() {
    let mut client = Client::new(2);
    let id = client.server.watching(1)[0];
    client.server.watched.remove(&id);
    let refused = [
        ("type", text("error")),
        ("code", text("invalid_filter")),
        ("message", text("no such column")),
    ];
    client.server.send(
        id,
        Wire::Map(refused.map(|(name, value)| (name.to_owned(), value)).into()),
    );
    client.deliver(1);
    assert_eq!(
        client.told[1],
        [Event::Failed {
            status: None,
            body: b"no such column".to_vec()
        }]
    );
    let first = client.server.open.unwrap();
    while client.server.open == Some(first) {
        client.now = client
            .surface
            .due()
            .expect("it says when it has something to do");
        client.turn();
    }
    client.settle();
    assert!(client.server.open.unwrap() > first);
    assert_eq!(client.server.watched.len(), 1, "the refused watch is left");
    client.surface.closed(first, "late", client.now);
    assert!(
        client.surface.is_open(),
        "what a replaced socket brings is ignored"
    );
}

#[test]
fn a_replaced_watch_brings_nothing_of_the_last() {
    let mut client = Client::new(1);
    client.server.write(0, &[(1, Some(1))]);
    let HostRequest::OpenWatch(mut request) = DescribedSource::new("0", Scope::new("n"))
        .poll_request()
        .unwrap()
    else {
        panic!()
    };
    request.wheres.push("id == 1".into());
    client
        .surface
        .watch(0, HostRequest::OpenWatch(request), client.now);
    client.surface.received(
        client.server.open.unwrap(),
        &client.server.sending.pop_front().unwrap(),
        client.now,
    );
    assert_eq!(client.surface.poll_event(), None);
}
