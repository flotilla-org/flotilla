//! A standing role's crew moves to another host by a roll. Two linked hosts, `old` and `new`, ship
//! session logs to one fleet store. After the roll nothing touches the convoy, and no resync comes
//! due: each step is woken by the one before it.

use std::{
    ops::Range,
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{FulfilmentKind, Host, ResourceObject};
use futures::stream::BoxStream;
use object_store::{
    memory::InMemory, path::Path, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore, PutMultipartOptions,
    PutOptions, PutPayload, PutResult, Result,
};

use crate::{
    lines, logged,
    message_delivery::operator_message,
    session_logs::shipped_log,
    standing_rolls::{Standing, FEEDER, TERMINAL},
};

/// Longer than any wait here.
const RESYNC: Duration = Duration::from_secs(24 * 3600);
/// The kind `new` declares for its own host.
const ON_NEW: &str = "on-new";

/// How the fleet's object store serves one host.
#[derive(Clone, Copy, Debug)]
enum Serves {
    Promptly,
    /// Each upload takes this long.
    Slowly(Duration),
    /// No upload ends.
    NoUpload,
    /// No memory file is read.
    NoMemory,
}

/// One host's connection to the fleet's object store, the service `[[blob_stores]]` names.
#[derive(Clone, Debug)]
struct Uplink {
    store: Arc<InMemory>,
    serves: Arc<Mutex<Serves>>,
}

impl Uplink {
    fn to(store: &Arc<InMemory>) -> Self {
        Self { store: Arc::clone(store), serves: Arc::new(Mutex::new(Serves::Promptly)) }
    }

    fn now_serves(&self, serves: Serves) {
        *self.serves.lock().expect("lock") = serves;
    }

    fn serves(&self) -> Serves {
        *self.serves.lock().expect("lock")
    }
}

impl std::fmt::Display for Uplink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the fleet's object store")
    }
}

#[async_trait::async_trait]
impl ObjectStore for Uplink {
    async fn put_opts(&self, at: &Path, payload: PutPayload, options: PutOptions) -> Result<PutResult> {
        match self.serves() {
            Serves::Slowly(takes) => tokio::time::sleep(takes).await,
            Serves::NoUpload => std::future::pending().await,
            Serves::Promptly | Serves::NoMemory => {}
        }
        self.store.put_opts(at, payload, options).await
    }

    async fn put_multipart_opts(&self, at: &Path, options: PutMultipartOptions) -> Result<Box<dyn MultipartUpload>> {
        self.store.put_multipart_opts(at, options).await
    }

    async fn get_opts(&self, at: &Path, options: GetOptions) -> Result<GetResult> {
        self.store.get_opts(at, options).await
    }

    async fn get_ranges(&self, at: &Path, ranges: &[Range<u64>]) -> Result<Vec<Bytes>> {
        self.store.get_ranges(at, ranges).await
    }

    async fn delete(&self, at: &Path) -> Result<()> {
        self.store.delete(at).await
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
        if matches!(self.serves(), Serves::NoMemory) && prefix.is_some_and(|prefix| prefix.as_ref().starts_with("memory")) {
            let refused = object_store::Error::PermissionDenied { path: "memory".into(), source: "refused".into() };
            return Box::pin(futures::stream::iter([Err(refused)]));
        }
        self.store.list(prefix)
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> Result<ListResult> {
        self.store.list_with_delimiter(prefix).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.store.copy(from, to).await
    }

    async fn copy_if_not_exists(&self, from: &Path, to: &Path) -> Result<()> {
        self.store.copy_if_not_exists(from, to).await
    }
}

fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// A standing role whose crew's first launch runs on `old`, the convoy's home.
struct Move {
    old: Standing,
    new: TestDaemon,
    old_uplink: Uplink,
    new_uplink: Uplink,
    convoy: String,
    choice: &'static str,
}

impl Move {
    /// The crew chosen as `choice`, whose dummy agent is configured as `agent`, running on `old`.
    async fn ready(choice: &'static str, agent: &str) -> Self {
        let store = Arc::new(InMemory::new());
        let (old_uplink, new_uplink) = (Uplink::to(&store), Uplink::to(&store));
        let host = |name: &str, uplink: &Uplink| {
            let settings = format!("host_name = \"{name}\"\n");
            let uplink: Arc<dyn ObjectStore> = Arc::new(uplink.clone());
            let agent = agent.to_owned();
            async move {
                TestDaemon::builder().settings(&settings).agent(&agent).resync(RESYNC).tender(true).session_logs_in(uplink).start().await
            }
        };
        let old = host("old", &old_uplink).await;
        tokio::time::advance(Duration::from_secs(1)).await;
        let new = host("new", &new_uplink).await;
        TestDaemon::trust(&new, &old).await;
        new.at_least(&old.written()).await;
        old.at_least(&new.written()).await;
        let kind = if choice == FEEDER { DUMMY_FEEDER_FULFILMENT_KIND } else { DUMMY_FULFILMENT_KIND };
        let own = new.get::<FulfilmentKind>(kind).await.expect("new's own kind");
        new.apply::<FulfilmentKind>(ON_NEW, own.spec.clone()).await;
        old.wait("new's host probed for its kind", |host: &ResourceObject<Host>| {
            let facts = host.status.as_ref().and_then(|status| status.fulfilment_facts.get(ON_NEW));
            host.metadata.name == own.spec.host_ref && facts.is_some_and(|facts| !facts.harnesses.is_empty())
        })
        .await;
        let old = Standing::over(old, kind.to_owned()).await;
        old.declare(vec![old.repository.key()], choice).await;
        let convoy = old.active_convoy().await;
        Self { old, new, old_uplink, new_uplink, convoy, choice }
    }

    /// Rolls the role onto `new`: the last thing that touches its convoy.
    async fn roll(&mut self) {
        self.roll_onto(ON_NEW).await;
    }

    async fn roll_onto(&mut self, kind: &str) {
        self.old.kind = kind.to_owned();
        self.old.declare(vec![self.old.repository.key()], self.choice).await;
        self.old.roll().await;
    }

    /// The crew's launch at `daemon`, once its AgentSession names its thread: its name and thread.
    async fn launched(&self, daemon: &TestDaemon) -> (String, String) {
        self.launched_after(daemon, "").await
    }

    /// [`Self::launched`], for a launch other than `earlier`.
    async fn launched_after(&self, daemon: &TestDaemon, earlier: &str) -> (String, String) {
        let home = daemon.home();
        let ours = |row: &Row| {
            text(row, "convoy") == self.convoy
                && text(row, "resource.name") != earlier
                && text(row, "resource.home") == home
                && !text(row, "thread_id").is_empty()
        };
        let session = daemon.wait_row("the crew's session identified", "agent_session", "", ours).await;
        (text(&session, "resource.name").to_owned(), text(&session, "thread_id").to_owned())
    }

    /// The environment crew launch `launch` runs in at `daemon`.
    async fn environment(&self, daemon: &TestDaemon, launch: &str) -> String {
        let crew = daemon.rows("agent_session", "").await.into_iter().find(|row| text(row, "resource.name") == launch);
        format!("env-{}", text(&crew.expect("the crew's session"), "vessel").replace([':', '/', '#'], "-"))
    }

    /// Sends the crew message `name`, as its operator at `old`.
    async fn send(&self, name: &str) {
        self.send_to(&self.convoy, name).await;
    }

    async fn send_to(&self, convoy: &str, name: &str) {
        let project = flotilla_address::Address::project("fleet").expect("the fleet project");
        let inbox = flotilla_resources::convoy::engine::seat_address(&project, convoy, "coder").expect("the coder's seat");
        let document = operator_message(name, &inbox.to_string());
        let applied = self.old.fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(!matches!(applied, CommandValue::Error { .. }), "{name} is admitted: {applied:?}");
    }

    /// Asserts that message `name` waits undelivered, received by no launch.
    async fn undelivered(&self, name: &str) {
        let suffix = format!("/message:{name}");
        let ours = |row: &Row| text(row, "resource.name").ends_with(&suffix);
        let row = self.old.fleet.wait_row("the message", "message", "", ours).await;
        assert_eq!((text(&row, "state"), text(&row, "receiver_id")), ("Pending", ""), "{row:?}");
    }

    /// The launch that received message `name`, once one has.
    async fn received(&self, name: &str) -> String {
        let suffix = format!("/message:{name}");
        let settled = |row: &Row| {
            text(row, "resource.name").ends_with(&suffix) && text(row, "state") == "Settled" && !text(row, "receiver_id").is_empty()
        };
        text(&self.old.fleet.wait_row("the message received", "message", "", settled).await, "receiver_id").to_owned()
    }
}

// Behaviour: a standing role rolled onto another host launches there once its launch here has
// ended, with nothing else touching its convoy, and carries its thread on. So does its move back,
// whose roll is known everywhere before the launch it ends, at `new`, has ended.
#[tokio::test(start_paused = true)]
async fn a_crew_moved_to_another_host_launches_there_by_itself() {
    let mut role = Move::ready(FEEDER, "").await;
    let (first, thread) = role.launched(&role.old.fleet).await;
    shipped_log(&role.old.fleet, "dummy", &thread, |generation| generation.launch == first).await;
    let home = role.old.kind.clone();
    for (kind, back) in [(ON_NEW, false), (home.as_str(), true)] {
        role.roll_onto(kind).await;
        let rolled = tokio::time::Instant::now();
        let to = if back { &role.old.fleet } else { &role.new };
        let (next, continued) = role.launched_after(to, &first).await;
        assert_eq!(continued, thread, "{next} continues the thread of {first}");
        assert!(rolled.elapsed() < Duration::from_secs(60), "no wait ran out: {:?}", rolled.elapsed());
        shipped_log(to, "dummy", &thread, |generation| generation.launch == next).await;
    }
}

// Behaviour (#5283): a standing role whose crew has finished launches on the host it is rolled onto,
// and that launch receives its messages. Its role keeps running: a launch lost with its
// environment is replaced, though its crew owes nothing.
#[tokio::test(start_paused = true)]
async fn a_finished_crew_moved_to_another_host_launches_there_and_is_kept_running() {
    let mut role = Move::ready(TERMINAL, "").await;
    role.old.finished(&role.convoy).await;
    role.roll().await;
    let (second, _) = role.launched(&role.new).await;
    role.send("after-the-move").await;
    assert_eq!(role.received("after-the-move").await, second);
    role.old.finished(&role.convoy).await;

    let environment = role.environment(&role.new, &second).await;
    assert!(role.new.vendor().vanish(&environment), "{environment} was there");
    role.launched_after(&role.new, &second).await;
}

// Behaviour: the new host starts the crew only from a log its last launch has closed, however long
// the old host takes to ship the end of it: the new launch's part begins where all of the old's ends.
#[tokio::test(start_paused = true)]
async fn a_moved_crew_waits_for_the_old_hosts_last_upload() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let mut role = Move::ready(FEEDER, "").await;
    let (first, thread) = role.launched(&role.old.fleet).await;
    shipped_log(&role.old.fleet, "dummy", &thread, |generation| generation.launch == first).await;
    role.send("the-last-word").await;
    role.received("the-last-word").await;
    role.old_uplink.now_serves(Serves::Slowly(Duration::from_secs(8)));
    role.roll().await;
    let (second, continued) = role.launched(&role.new).await;
    assert_eq!(continued, thread, "{second} continues the thread of {first}");
    let log = shipped_log(&role.new, "dummy", &thread, |generation| generation.launch == second).await;
    let [before, after] = log.as_slice() else { panic!("a generation a launch: {log:?}") };
    assert!(before.closed, "{first} closed its part");
    assert!(String::from_utf8_lossy(&before.bytes).contains("Carry on."), "the last message is in it");
    assert_eq!(after.start, before.bytes.len() as u64, "{second} started with all of it");
    assert_eq!(lines(&logs, &["may be missing"]), 0, "{}", logs.text());
}

// Behaviour: a host that never closes the crew's log holds its next launch for a bounded time; then
// it launches and warns that the end may be missing. The message on its way to the crew is left
// undelivered: no launch that may have lost it is said to have received it.
#[tokio::test(start_paused = true)]
async fn a_moved_crew_whose_log_is_never_closed_launches_after_a_bounded_wait_and_says_so() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let mut role = Move::ready(TERMINAL, "turn_delay_ms = 600_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0").await;
    let (first, thread) = role.launched(&role.old.fleet).await;
    shipped_log(&role.old.fleet, "claude-code", &thread, |generation| generation.launch == first).await;
    role.old_uplink.now_serves(Serves::NoUpload);
    let typed = role.old.fleet.counts().turns_received;
    role.send("on-its-way").await;
    while role.old.fleet.counts().turns_received == typed {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    role.roll().await;
    let rolled = tokio::time::Instant::now();
    let (second, _) = role.launched(&role.new).await;
    let waited = rolled.elapsed();
    assert!((Duration::from_secs(30)..Duration::from_secs(120)).contains(&waited), "a bounded wait: {waited:?}");
    logged(&logs, &["WARN", "may be missing", &second]).await;
    role.undelivered("on-its-way").await;
}

// Behaviour: a message typed behind the turn its crew is on as it is moved was never taken up, and
// is left undelivered: the launch it was typed into is not said to have received it.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_behind_a_turn_as_its_crew_moves_is_left_undelivered() {
    let mut role = Move::ready(TERMINAL, "turn_delay_ms = 600_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0").await;
    role.launched(&role.old.fleet).await;
    let typed = role.old.fleet.counts().turns_received;
    role.send("behind-a-turn").await;
    while role.old.fleet.counts().turns_received == typed {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    tokio::time::sleep(Duration::from_secs(5)).await;
    role.roll().await;
    role.launched(&role.new).await;
    role.undelivered("behind-a-turn").await;
}

// Behaviour: a launch that could not read its crew's memory files says so, and does not go on to
// say they are restored.
#[tokio::test(start_paused = true)]
async fn memory_files_that_could_not_be_read_are_not_said_to_be_restored() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let mut role = Move::ready(FEEDER, "").await;
    let (_, thread) = role.launched(&role.old.fleet).await;
    shipped_log(&role.old.fleet, "dummy", &thread, |_| true).await;
    role.new_uplink.now_serves(Serves::NoMemory);
    role.roll().await;
    let (second, _) = role.launched(&role.new).await;
    logged(&logs, &["memory files could not be read", &second]).await;
    assert_eq!(lines(&logs, &["memory files are restored", &second]), 0, "{}", logs.text());
}

// Behaviour: a session that cannot be reached delays only its own messages. One crew's environment is
// gone as it and a healthy crew are each sent a message: the healthy one receives its own, and the
// dead one is found ended by the same daemon.
#[tokio::test(start_paused = true)]
async fn a_session_whose_environment_is_gone_holds_up_no_other_sessions_messages() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let role = Move::ready(FEEDER, "stall_rate = 1.0").await;
    let old = &role.old.fleet;
    let healthy = old.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    let stopped = |row: &Row| text(row, "convoy") == healthy && text(row, "activity_cause") == "Stop";
    let reachable = old.wait_row("the healthy crew's turn stopped", "agent_session", "", stopped).await;
    let (dead, _) = role.launched(old).await;
    let environment = role.environment(old, &dead).await;
    assert!(old.vendor().vanish(&environment), "{environment} was there");
    role.send("to-the-dead").await;
    role.send_to(&healthy, "to-the-healthy").await;

    assert_eq!(role.received("to-the-healthy").await, text(&reachable, "resource.name"));
    old.wait_logged("agent_session", &dead, "Ended").await;
    assert_eq!(lines(&logs, &["message delivery pass failed"]), 0, "{}", logs.text());
}
