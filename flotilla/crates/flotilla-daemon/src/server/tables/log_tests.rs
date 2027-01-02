//! What a reader of a kind's log is sent, byte for byte, against what was recorded of the reader that
//! built every entry whole: both orders and encodings, filters, paging, archived records, another
//! home's entries, an earlier build's, and watches.
use super::{shared_log, Carrier, Failure, Query, Resume, Sent, TableSource};
use flotilla_engine_store::stream::Service;
use flotilla_protocol::table::Message;
use flotilla_provisioning_testkit::replicate_home_tail;
use flotilla_schema::{By, Edge, EdgeEvent, Kind, KindRegistry, NewChange, State, Stored, Timestamp};
use futures::{stream::BoxStream, StreamExt};
use rigging_http_wire::Encoding;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fmt::Write as _, sync::Arc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
enum RunLabel {
    #[store(code = "wt")]
    Waiting,
    #[store(code = "rn")]
    Running,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Stored)]
enum RunEdge {
    #[store(code = "go")]
    Start,
    #[store(code = "no")]
    Stop,
}

/// A run, which an earlier build's change does not say who started.
#[derive(Debug, Clone, PartialEq, Stored)]
#[store(kind = "LoggedRun", code = "lr", edges = RunEdge)]
struct LoggedRun {
    title: String,
    started_by_session: Option<String>,
    #[store(state)]
    state: State<RunLabel>,
}

#[derive(Debug, Clone, PartialEq, Stored)]
#[store(kind = "LoggedOther", code = "lo")]
struct LoggedOther {
    text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Why {
    reason: String,
}

fn at(time: i64, by: By) -> NewChange {
    NewChange { by, ..NewChange::new("test", Timestamp(time * 1_000_001)) }
}

fn run(title: &str) -> LoggedRun {
    LoggedRun { title: title.into(), started_by_session: None, state: State::new(RunLabel::Waiting, Timestamp(0)) }
}

fn write(
    service: &Service,
    work: impl FnOnce(&mut flotilla_engine_store::store::Write<'_>, &str) -> Result<(), flotilla_engine_store::store::StoreError>,
) {
    let written = service.with_store(|store| {
        let home = store.home().to_owned();
        let mut write = store.write()?;
        work(&mut write, &home)?;
        write.commit()
    });
    written.expect("write");
}

fn insert(service: &Service, name: &str, run: &LoggedRun, change: &NewChange) {
    write(service, |write, _| write.insert(name, run, change).map(drop));
}

fn retitle(service: &Service, name: &str, title: &str, change: &NewChange) {
    write(service, |write, home| {
        let id = write.resolve(LoggedRun::CODE, name, home)?.expect("the run");
        let current = write.load::<LoggedRun>(id)?.expect("the run");
        write.update(&current, &LoggedRun { title: title.into(), ..current.value.clone() }, change).map(drop)
    });
}

fn step(service: &Service, name: &str, edge: RunEdge, change: &NewChange) {
    write(service, |write, home| {
        let id = write.resolve(LoggedRun::CODE, name, home)?.expect("the run");
        let current = write.load::<LoggedRun>(id)?.expect("the run");
        let (from, to) = match edge {
            RunEdge::Start => (RunLabel::Waiting, RunLabel::Running),
            RunEdge::Stop => (RunLabel::Running, RunLabel::Waiting),
        };
        let event = EdgeEvent { edge, from, to, at: change.at, arguments: Why { reason: "é \"because\"".repeat(20) } };
        let edge = Edge::transition(LoggedRun::STATE, &current.value.state, &State::new(to, change.at), &event).expect("an edge");
        write.apply_edge(current.stamp(), edge, change).map(drop)
    });
}

fn delete(service: &Service, name: &str, change: &NewChange) {
    write(service, |write, home| {
        let id = write.resolve(LoggedRun::CODE, name, home)?.expect("the run");
        let current = write.load::<LoggedRun>(id)?.expect("the run");
        write.delete::<LoggedRun>(current.stamp(), change)
    });
}

/// Archives the deleted run `name`.
fn archive(service: &Service, name: &str, change: &NewChange) {
    write(service, |write, home| {
        let id = write.resolve(LoggedRun::CODE, name, home)?.expect("the run");
        write.expunge::<LoggedRun>(id, change).map(drop)
    });
}

/// A home with each kind of entry its log can show, and the home it follows.
struct Logs {
    _directory: tempfile::TempDir,
    here: Arc<Service>,
    there: Service,
}

impl Logs {
    fn open() -> Self {
        let directory = tempfile::tempdir().expect("directory");
        let kinds = || {
            let mut kinds = KindRegistry::new();
            kinds.register::<LoggedRun>().expect("a run");
            kinds.register::<LoggedOther>().expect("another");
            kinds
        };
        let open = |home: &str| Service::open(&directory.path().join(home), home, kinds()).expect("open the store");
        let (here, there) = (Arc::new(open("here")), open("there"));
        let person = |name: &str| By::person(name);
        insert(&here, "plain", &run("a"), &at(1, By::Nobody));
        insert(&here, "b\"é\n", &run("b"), &at(2, person("ada")));
        write(&here, |write, _| write.insert("between", &LoggedOther { text: "x".into() }, &at(3, By::Nobody)).map(drop));
        insert(&here, "earlier", &LoggedRun { started_by_session: Some("host:h/session:s1".into()), ..run("c") }, &at(4, By::Nobody));
        insert(&here, "asked", &LoggedRun { started_by_session: Some("host:h/session:s2".into()), ..run("d") }, &at(5, person("grace")));
        step(&here, "plain", RunEdge::Start, &at(6, By::NotKnown));
        // Nine more entries than one page of a record's history holds.
        for index in 0..8 {
            let edge = if index % 2 == 0 { RunEdge::Stop } else { RunEdge::Start };
            step(&here, "plain", edge, &at(7 + index, person("ada")));
        }
        for name in ["gone", "used again", "twice"] {
            insert(&here, name, &run("old"), &at(20, person("old")));
            retitle(&here, name, "older", &at(21, By::Nobody));
            delete(&here, name, &at(22, By::Nobody));
            archive(&here, name, &at(23, By::Nobody));
        }
        for name in ["used again", "twice", "deleted"] {
            insert(&here, name, &run("new"), &at(24, person("new")));
        }
        delete(&here, "twice", &at(25, By::Nobody));
        archive(&here, "twice", &at(26, By::Nobody));
        insert(&here, "twice", &run("newest"), &at(27, person("newest")));
        delete(&here, "deleted", &at(28, person("ada")));
        // Several entries of one change.
        write(&here, |write, home| {
            let change = write.open_change(&at(29, person("bulk")))?;
            for name in ["b0", "b1", "b2"] {
                write.insert(name, &run("bulk"), change)?;
            }
            let id = write.resolve(LoggedRun::CODE, "earlier", home)?.expect("the run");
            let current = write.load::<LoggedRun>(id)?.expect("the run");
            write.update(&current, &LoggedRun { title: "edited".into(), ..current.value.clone() }, change).map(drop)
        });
        // Older and newer than this home's, and some of the same moment.
        for (name, time) in [("plain", 0), ("far", 5), ("far2", 10), ("far3", 29), ("far4", 40)] {
            insert(&there, name, &run("far"), &at(time, person("eve")));
        }
        step(&there, "far", RunEdge::Start, &at(41, By::Nobody));
        replicate_home_tail(&there, "there", &here);
        Self { _directory: directory, here, there }
    }

    fn table(&self) -> TableSource {
        TableSource::Decided {
            service: Arc::clone(&self.here),
            people: Arc::new(flotilla_muster::People::in_memory()),
            name: "logged_run.log".into(),
            subject: None,
        }
    }
}

type Messages = BoxStream<'static, Result<Sent, Failure>>;

fn carriers() -> [Carrier; 3] {
    let id = Some(serde_json::json!("r\"1"));
    [
        Carrier { encoding: Encoding::Json, id: None, lines: true },
        Carrier { encoding: Encoding::Json, id, lines: false },
        Carrier { encoding: Encoding::Cbor, id: None, lines: true },
    ]
}

async fn read(source: &TableSource, params: &[(&str, &str)], resume: Option<Resume>, carrier: &Carrier) -> Result<Messages, Failure> {
    let params = source.ordered(params.iter().map(|(name, value)| ((*name).into(), (*value).into())).collect());
    let description = source.describe().await.expect("described");
    let query = Query::parse(&params, &description.shape).expect("a query");
    source.clone().messages(description, query, resume, carrier.clone()).await
}

fn decode(carrier: &Carrier, bytes: &[u8]) -> Message {
    match carrier.encoding {
        Encoding::Json => serde_json::from_slice(bytes).expect("a message"),
        Encoding::Cbor => flotilla_cbor::from_slice(bytes, &rigging_http_wire::LIMITS).expect("a message"),
    }
}

/// What has been sent, as the recording holds it: JSON whole, and CBOR by its digest.
#[derive(Default)]
struct Transcript {
    text: String,
    /// Whether messages of rows are told by their digests alone.
    brief: bool,
}

impl Transcript {
    fn title(&mut self, title: &str) {
        writeln!(self.text, "# {title}").expect("text");
    }

    fn message(&mut self, carrier: &Carrier, bytes: &[u8]) -> Message {
        if self.brief || carrier.encoding == Encoding::Cbor || carrier.id.is_some() {
            let digest = hex::encode(&Sha256::digest(bytes)[..16]);
            writeln!(self.text, "{:?} {} {digest}", carrier.encoding, bytes.len()).expect("text");
        } else {
            writeln!(self.text, "{}", std::str::from_utf8(bytes).expect("JSON").trim_end_matches('\n')).expect("text");
        }
        decode(carrier, bytes)
    }

    /// Records `messages` to their `synced`, and gives the cursor of the next page and the last message.
    async fn answer(&mut self, carrier: &Carrier, messages: &mut Messages) -> (Option<String>, Message) {
        let mut next = None;
        loop {
            let sent = messages.next().await.expect("the answer").expect("a message");
            let message = self.message(carrier, &sent.bytes());
            if let Message::Rows { cursor, .. } = &message {
                next.clone_from(cursor);
            }
            if matches!(message, Message::Synced { .. }) {
                return (next, message);
            }
        }
    }

    /// Records the next `count` rows a watch tells. The store wakes it from a thread of its own, which
    /// virtual time does not wait for: it may say in between that it is still where it was.
    async fn told(&mut self, carrier: &Carrier, messages: &mut Messages, count: usize) {
        let mut told = 0;
        while told < count {
            let sent = messages.next().await.expect("the watch").expect("a message");
            if matches!(decode(carrier, &sent.bytes()), Message::Progress { .. }) {
                std::thread::yield_now();
                continue;
            }
            self.message(carrier, &sent.bytes());
            told += 1;
        }
    }

    async fn pages(&mut self, source: &TableSource, params: &[(&str, &str)]) {
        for carrier in carriers() {
            self.title(&format!("{params:?}"));
            let mut cursor: Option<String> = None;
            loop {
                let mut params = params.to_vec();
                params.extend(cursor.as_deref().map(|cursor| ("cursor", cursor)));
                let mut messages = read(source, &params, None, &carrier).await.expect("a read");
                (cursor, _) = self.answer(&carrier, &mut messages).await;
                assert!(messages.next().await.is_none());
                if cursor.is_none() {
                    break;
                }
            }
        }
    }
}

/// `text` is what the file `name` beside this one holds. With `FLOTILLA_RECORD` naming a directory it
/// is written there instead: done once, with the reader before this one.
fn recorded(name: &str, text: &str, held: &str) {
    if let Some(directory) = std::env::var_os("FLOTILLA_RECORD") {
        std::fs::write(std::path::Path::new(&directory).join(name), text).expect("record");
        return;
    }
    for (line, (now, then)) in text.lines().zip(held.lines()).enumerate() {
        assert_eq!(now, then, "line {} of {name}", line + 1);
    }
    assert_eq!(text.lines().count(), held.lines().count(), "{name}");
}

#[tokio::test(start_paused = true)]
async fn a_log_is_sent_as_it_was_byte_for_byte() {
    let logs = Logs::open();
    let source = logs.table();
    let mut transcript = Transcript::default();
    for order in ["home,sequence", "-at"] {
        transcript.pages(&source, &[("sort", order)]).await;
        transcript.pages(&source, &[("sort", order), ("limit", "7")]).await;
        for filter in [
            r#"cause == "Edge""#,
            r#"edge == "Stop" && from == "Running""#,
            "!has(edge)",
            r#"by == "person:ada""#,
            r#"by == "host:h/session:s1""#,
            r#"name in ["twice", "used again", "plain"]"#,
            r#"home == "there" || sequence < 10"#,
            r#"at > timestamp("1970-01-01T00:00:20Z") && to != "Running""#,
            r#"name == "nothing""#,
        ] {
            transcript.pages(&source, &[("sort", order), ("where", filter), ("limit", "3")]).await;
        }
        transcript.pages(&source, &[("sort", order), ("columns", "by,at,name"), ("limit", "1000")]).await;
    }
    recorded("log_reads.txt", &transcript.text, include_str!("log_reads.txt"));
}

/// Four thousand more runs, a hundred to a change, with `long` more letters in each name.
fn many(here: &Service, long: usize) {
    for round in 0..40 {
        write(here, |write, _| {
            let change = write.open_change(&at(100 + round, By::person(&format!("p{}", round % 7))))?;
            for index in 0..100 {
                write.insert(&format!("run-{round:03}-{index:03}-{}", "x".repeat(long)), &run("many"), change)?;
            }
            Ok(())
        });
    }
}

#[tokio::test(start_paused = true)]
async fn a_log_of_several_messages_is_sent_as_it_was_byte_for_byte() {
    let logs = Logs::open();
    many(&logs.here, 40);
    let source = logs.table();
    let mut transcript = Transcript { brief: true, ..Transcript::default() };
    for order in ["home,sequence", "-at"] {
        for limit in ["10000", "3000"] {
            transcript.pages(&source, &[("sort", order), ("limit", limit)]).await;
        }
    }
    recorded("log_messages.txt", &transcript.text, include_str!("log_messages.txt"));
}

#[tokio::test(start_paused = true)]
async fn a_watch_of_a_log_is_told_as_it_was_byte_for_byte() {
    let mut transcript = Transcript::default();
    for filter in [None, Some(r#"name != "b1""#)] {
        for carrier in carriers() {
            let logs = Logs::open();
            let source = logs.table();
            let mut params = vec![("watch", "true"), ("limit", "4")];
            params.extend(filter.map(|filter| ("where", filter)));
            transcript.title(&format!("{params:?}"));
            let mut watch = read(&source, &params, None, &carrier).await.expect("a watch");
            let (_, synced) = transcript.answer(&carrier, &mut watch).await;
            let Message::Synced { sequence, position } = synced else { unreachable!("synced") };
            let incarnation = incarnation(&source, &params).await;

            // An entry written, several at once, and a record archived: its entries go.
            insert(&logs.here, "added", &run("added"), &at(50, By::person("ada")));
            transcript.told(&carrier, &mut watch, 1).await;
            step(&logs.here, "added", RunEdge::Start, &at(51, By::Nobody));
            transcript.told(&carrier, &mut watch, 1).await;
            delete(&logs.here, "plain", &at(52, By::NotKnown));
            transcript.told(&carrier, &mut watch, 1).await;
            archive(&logs.here, "plain", &at(53, By::Nobody));
            transcript.told(&carrier, &mut watch, 11).await;
            insert(&logs.there, "further", &run("further"), &at(54, By::person("eve")));
            replicate_home_tail(&logs.there, "there", &logs.here);
            transcript.told(&carrier, &mut watch, 1).await;
            drop(watch);

            // One that comes back hears all of it at once.
            transcript.title("back");
            let resume = Resume { incarnation, sequence, position };
            let mut back = read(&source, &params, Some(resume), &carrier).await.expect("a watch");
            transcript.answer(&carrier, &mut back).await;
        }
    }
    recorded("log_watches.txt", &transcript.text, include_str!("log_watches.txt"));
}

/// Every message left of `messages`, to its `synced`.
async fn rest(messages: &mut Messages) -> Vec<Vec<u8>> {
    let mut sent = Vec::new();
    while let Some(message) = messages.next().await {
        sent.push(message.expect("a message").bytes());
    }
    sent
}

// Behaviour (#6231): subscribers that ask the same at once are sent one writing of one read, each with
// its own request's id. One that takes nothing holds up no other, and has messages it is too far behind
// for written again, the same; what they share goes with the last of them. One that asks after the log
// has gone on is told of that too.
#[tokio::test(start_paused = true)]
async fn subscribers_that_ask_the_same_share_one_read() {
    let logs = Logs::open();
    // More messages than are kept.
    many(&logs.here, 900);
    let source = logs.table();
    for encoding in [Encoding::Json, Encoding::Cbor] {
        let carrier = |id: &str| Carrier { encoding, id: Some(serde_json::json!(id)), lines: false };
        let params = [("limit", "10000")];
        let open = |id: &str| {
            let (source, carrier) = (source.clone(), carrier(id));
            async move { read(&source, &params, None, &carrier).await.expect("a read") }
        };
        let alone = rest(&mut open("a").await).await;
        assert!(alone.len() > 7, "{} messages", alone.len());
        assert_eq!(shared_log::reads_of(&logs.here), 0);

        let (mut first, mut second, mut slow) = (open("a").await, open("b").await, open("a").await);
        assert_eq!(shared_log::reads_of(&logs.here), 1);
        let mut kept = Vec::new();
        for expected in &alone {
            let (one, other) =
                (first.next().await.expect("sent").expect("a message"), second.next().await.expect("sent").expect("a message"));
            assert_eq!(&one.bytes(), expected);
            assert_eq!(one.rest.as_ptr(), other.rest.as_ptr(), "one writing");
            assert_eq!(one.rest.len(), other.rest.len());
            kept.push(one.rest);
        }
        assert!(first.next().await.is_none() && second.next().await.is_none());
        assert_eq!(shared_log::reads_of(&logs.here), 1);
        assert_eq!(rest(&mut slow).await, alone);
        assert_eq!(shared_log::reads_of(&logs.here), 0);

        // The log a moment later is another read.
        let _before = open("a").await;
        insert(&logs.here, &format!("later {encoding:?}"), &run("later"), &at(5_000, By::Nobody));
        let after = rest(&mut open("a").await).await;
        assert!(after.iter().any(|message| message.windows(6).any(|bytes| bytes == b"later ")));
    }
}

/// The incarnation a read of `params` names.
async fn incarnation(source: &TableSource, params: &[(&str, &str)]) -> String {
    let carrier = Carrier { encoding: Encoding::Json, id: None, lines: false };
    let mut messages = read(source, params, None, &carrier).await.expect("a read");
    let first = messages.next().await.expect("the answer").expect("a message");
    match decode(&carrier, &first.bytes()) {
        Message::Table { incarnation, .. } => incarnation,
        message => panic!("{message:?}"),
    }
}
