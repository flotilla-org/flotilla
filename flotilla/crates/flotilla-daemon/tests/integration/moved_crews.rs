//! A standing role's crew moves to another host by a roll. Two linked hosts, `old` and `new`, ship
//! session logs to one fleet store. After the roll nothing touches the convoy, and no resync comes
//! due: each step is woken by the one before it.

use crate::text;
use std::{
    ops::Range,
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_environment::environment::dummy::AGENT_HELLO;
use flotilla_protocol::{commands::CommandValue, table::Row, CommandAction};
use flotilla_resources::{
    FleetDesignation, FleetDesignationSpec, FulfilmentKind, Host, Message, ResourceObject, WorkflowTemplate, FLEET_DESIGNATION_NAME,
};
use futures::stream::BoxStream;
use object_store::{
    memory::InMemory, path::Path, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore, PutMultipartOptions,
    PutOptions, PutPayload, PutResult, Result,
};

use crate::{
    later_build::{later_build, Cell},
    lines, logged,
    message_delivery::operator_message,
    session_logs::shipped_log,
    standing_rolls::{Standing, FEEDER, TERMINAL},
    unreadable_records::{ran_claude_code, session_state, terminal_ended},
};

/// Longer than any wait here.
const RESYNC: Duration = Duration::from_secs(24 * 3600);
/// The kind `new` declares for its own host.
const ON_NEW: &str = "on-new";

/// How the fleet's object store serves one host.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Serves {
    Promptly,
    /// Each upload fails after this long.
    Refusing(Duration),
    /// Each upload takes this long.
    Slowly(Duration),
    /// No upload ends.
    NoUpload,
    /// No memory file is read.
    NoMemory,
}

/// One host's connection to the fleet's object store, the service `[[blob_stores]]` names.
#[derive(Clone, Debug)]
pub(crate) struct Uplink {
    store: Arc<InMemory>,
    serves: Arc<Mutex<Serves>>,
}

impl Uplink {
    pub(crate) fn to(store: &Arc<InMemory>) -> Self {
        Self { store: Arc::clone(store), serves: Arc::new(Mutex::new(Serves::Promptly)) }
    }

    pub(crate) fn now_serves(&self, serves: Serves) {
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
            Serves::Refusing(after) => {
                tokio::time::sleep(after).await;
                return Err(object_store::Error::Generic { store: "fleet", source: "out of reach".into() });
            }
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
        Self::ready_after(choice, agent, async |old, new| (old, new)).await
    }

    /// [`Self::ready`], the two hosts first put through `before`, neither yet knowing the other.
    async fn ready_after(
        choice: &'static str,
        agent: &str,
        before: impl AsyncFnOnce(TestDaemon, TestDaemon) -> (TestDaemon, TestDaemon),
    ) -> Self {
        let (old, new, old_uplink, new_uplink) = Self::hosts(agent, Some(RESYNC)).await;
        let (old, new) = before(old, new).await;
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
        Self::declared(old, new, (old_uplink, new_uplink), kind, choice).await
    }

    /// The crew in a sandbox on `old`, which stays apart from `new`: both reach the one dummy drydockd.
    /// Resyncs come due, as each is when a sandbox whose agent was silent is tried again.
    async fn in_a_sandbox(agent: &str) -> Self {
        let (old, new, old_uplink, new_uplink) = Self::hosts(agent, None).await;
        Self::declared(old, new, (old_uplink, new_uplink), DUMMY_CLOUD_FULFILMENT_KIND, TERMINAL).await
    }

    async fn hosts(agent: &str, resync: Option<Duration>) -> (TestDaemon, TestDaemon, Uplink, Uplink) {
        let store = Arc::new(InMemory::new());
        let (old_uplink, new_uplink) = (Uplink::to(&store), Uplink::to(&store));
        let host = |name: &str, uplink: &Uplink| {
            let settings = format!("host_name = \"{name}\"\n");
            let uplink: Arc<dyn ObjectStore> = Arc::new(uplink.clone());
            let agent = agent.to_owned();
            async move {
                TestDaemon::builder()
                    .settings(&settings)
                    .agent(&agent)
                    .maybe_resync(resync)
                    .tender(true)
                    .session_logs_in(uplink)
                    .archive_store(true)
                    .start()
                    .await
            }
        };
        let old = host("old", &old_uplink).await;
        tokio::time::advance(Duration::from_secs(1)).await;
        let new = host("new", &new_uplink).await;
        (old, new, old_uplink, new_uplink)
    }

    async fn declared(
        old: TestDaemon,
        new: TestDaemon,
        (old_uplink, new_uplink): (Uplink, Uplink),
        kind: &str,
        choice: &'static str,
    ) -> Self {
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
        // Paused time gives both launches the same instant otherwise, and neither is the earlier.
        tokio::time::sleep(Duration::from_millis(1)).await;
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
        launched(daemon, &self.convoy, earlier).await
    }

    /// The environment crew launch `launch` runs in at `daemon`.
    async fn environment(&self, daemon: &TestDaemon, launch: &str) -> String {
        let crew = daemon.rows("agent_session", "").await.into_iter().find(|row| text(row, "resource.name") == launch);
        flotilla_resources::checkout_path::environment_name(text(&crew.expect("the crew's session"), "vessel"), &daemon.home())
    }

    /// Sends the crew message `name`, as its operator at `old`.
    async fn send(&self, name: &str) {
        self.send_to(&self.convoy, name).await;
    }

    async fn send_to(&self, convoy: &str, name: &str) {
        tell(&self.old.fleet, convoy, name, "Carry on.").await;
    }

    /// Sends the crew message `name`, whose text is its name too, as its operator at `from`.
    async fn tell_from(&self, from: &TestDaemon, name: &str) {
        tell(from, &self.convoy, name, &said(name)).await;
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
        text(&self.settled(name).await, "receiver_id").to_owned()
    }

    async fn settled(&self, name: &str) -> Row {
        let suffix = format!("/message:{name}");
        let settled = |row: &Row| {
            text(row, "resource.name").ends_with(&suffix) && text(row, "state") == "Settled" && !text(row, "receiver_id").is_empty()
        };
        self.old.fleet.wait_row("the message received", "message", "", settled).await
    }

    /// Sends the crew each of `names` while its launch at `old` is on a long turn, so that each is
    /// typed behind that turn and none is taken up.
    async fn queue_behind_a_turn(&self, names: &[&str]) {
        for name in names {
            let typed = self.old.fleet.counts().turns_received;
            self.tell_from(&self.old.fleet, name).await;
            typed_after(&self.old.fleet, typed).await;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }

    /// Asserts that `launch` received each of `names`, and that the crew took each up once, in order.
    async fn received_once_by(&self, launch: &str, names: &[&str]) {
        for name in names {
            let message = self.settled(name).await;
            assert_eq!(text(&message, "receiver_id"), launch, "{message:?}");
        }
        self.taken_up_once(names).await;
    }

    /// Asserts that the crew's launches come to have taken up each of `names` once between them, in
    /// order, as their transcripts say.
    async fn taken_up_once(&self, names: &[&str]) {
        for name in names {
            self.settled(name).await;
        }
        // Long enough for one typed twice to be taken up twice.
        tokio::time::sleep(LONG_TURN * 3).await;
        let log = self.shipped().await;
        let at: Vec<Vec<usize>> = names.iter().map(|name| log.match_indices(&said(name)).map(|(at, _)| at).collect()).collect();
        assert!(at.iter().all(|at| at.len() == 1), "each once: {names:?} at {at:?}");
        assert!(at.is_sorted(), "in order: {names:?} at {at:?}");
    }

    /// The shipped logs of the crew's launches, one after another.
    async fn shipped(&self) -> String {
        // Each host logs its own launches; one that caught up from a snapshot has no log of the other's.
        let mut entries = self.old.fleet.rows("agent_session.log", "").await;
        entries.extend(self.new.rows("agent_session.log", "").await);
        let launches: std::collections::BTreeSet<&str> =
            entries.iter().filter(|entry| text(entry, "cause") == "Create").map(|entry| text(entry, "name")).collect();
        let mut log = String::new();
        for launch in launches {
            for generation in self.old.fleet.session_log("claude-code", &thread_of(launch)).await.unwrap_or_default() {
                log.push_str(&String::from_utf8_lossy(&generation.bytes));
            }
        }
        log
    }
}

/// The running launch of `convoy`'s crew at `daemon`, other than `earlier`, once its AgentSession
/// names its thread: its name and thread.
async fn launched(daemon: &TestDaemon, convoy: &str, earlier: &str) -> (String, String) {
    let home = daemon.home();
    let ours = |row: &Row| {
        text(row, "convoy") == convoy
            && text(row, "resource.name") != earlier
            && text(row, "resource.home") == home
            && text(row, "state") == "Live"
            && !text(row, "thread_id").is_empty()
    };
    let session = daemon.wait_row("the crew's session identified", "agent_session", "", ours).await;
    (text(&session, "resource.name").to_owned(), text(&session, "thread_id").to_owned())
}

/// The thread of crew launch `launch`: the dummy crew's Claude Code reports its crew id, in the
/// characters a session id has.
fn thread_of(launch: &str) -> String {
    launch.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Sends the crew of `convoy` message `name`, as its operator at `from`.
pub(crate) async fn tell(from: &TestDaemon, convoy: &str, name: &str, body: &str) {
    let applied = from.execute(message_to(convoy, name, body)).await;
    assert!(matches!(applied, CommandValue::ResourceObject(_)), "{name} is admitted: {applied:?}");
}

/// The command that sends the crew of `convoy` message `name`.
pub(crate) fn message_to(convoy: &str, name: &str, body: &str) -> CommandAction {
    let project = flotilla_address::Address::project("fleet").expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, convoy, "coder").expect("the coder's seat");
    let mut document = operator_message(name, &inbox.to_string());
    document["spec"]["body"] = body.into();
    CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }
}

/// Waits until `daemon`'s crews have been typed more than `typed` turns.
async fn typed_after(daemon: &TestDaemon, typed: u64) {
    for _ in 0..600 {
        if daemon.counts().turns_received > typed {
            return;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("no turn is typed after the first {typed}: {:?}", daemon.counts());
}

/// Where message `name` stands as `daemon` shows it to a person, and what it says of that.
pub(crate) async fn status(daemon: &TestDaemon, name: &str) -> (String, String) {
    let suffix = format!("/message:{name}");
    let row = daemon.wait_row("the message", "message", "", |row| text(row, "resource.name").ends_with(&suffix)).await;
    let shown =
        daemon.list::<Message>().await.into_iter().find(|message| message.metadata.name.ends_with(name)).expect("the message is listed");
    (text(&row, "state").to_owned(), shown.status.and_then(|status| status.reason).unwrap_or_default())
}

/// `daemon` started again with `state` written as the state of session `name`, and the one it had.
async fn with_session_state(daemon: TestDaemon, name: &str, state: &str) -> (TestDaemon, String) {
    let dir = daemon.config_dir();
    let stopped = daemon.stop().await;
    let was = session_state(&dir, name, state);
    (stopped.start().await, was)
}

/// Waits until `there` holds all that `here`'s log has now. Each of a test's calls has a `mark` of
/// its own.
async fn followed(here: &TestDaemon, there: &TestDaemon, mark: u32) {
    // The operator's write comes after everything there, and is what they can name.
    here.apply::<WorkflowTemplate>("mark", CrewMix::Coder.workflow(mark)).await;
    there.at_least(&here.written()).await;
}

/// `daemon`, with each record it has removed gone from its log too, which a follower that was
/// behind then catches up with by a full copy: once two snapshots, all it keeps, are past it.
async fn past_what_it_removed(mut daemon: TestDaemon) -> TestDaemon {
    for mark in [1, 2] {
        let (dir, stopped) = (daemon.config_dir(), daemon.stop().await);
        later_build(&dir).snapshot();
        daemon = stopped.start().await;
        daemon.apply::<WorkflowTemplate>("mark", CrewMix::Coder.workflow(mark)).await;
    }
    daemon
}

/// The text of message `name`: its own, as no other message's is part of it.
fn said(name: &str) -> String {
    format!("<{name}>")
}

/// A crew whose every turn takes this long.
const LONG_TURN: Duration = Duration::from_secs(120);
const LONG_TURNS: &str = "turn_delay_ms = 120_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0";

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
        // As in [`Move::roll`].
        tokio::time::sleep(Duration::from_millis(1)).await;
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
    typed_after(&role.old.fleet, typed).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    role.roll().await;
    let rolled = tokio::time::Instant::now();
    let (second, _) = role.launched(&role.new).await;
    let waited = rolled.elapsed();
    assert!((Duration::from_secs(30)..Duration::from_secs(120)).contains(&waited), "a bounded wait: {waited:?}");
    logged(&logs, &["WARN", "may be missing", &second]).await;
    role.undelivered("on-its-way").await;
}

// Behaviour: messages typed behind the turn their crew is on as it is moved were never taken up. The
// new launch is given them, with nothing sent after the move: each once, in the order sent.
#[tokio::test(start_paused = true)]
async fn messages_waiting_as_their_crew_moves_reach_its_new_launch_once_and_in_order() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["first", "second"]).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    role.received_once_by(&moved, &["first", "second"]).await;
}

// Behaviour: a message the crew took up just before it moved is the old launch's, and is not given to
// the new one.
#[tokio::test(start_paused = true)]
async fn a_message_taken_up_just_before_its_crew_moves_is_not_typed_again() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, thread) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["taken-up"]).await;
    let taken = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(&said("taken-up"));
    shipped_log(&role.old.fleet, "claude-code", &thread, |generation| taken(&generation.bytes)).await;
    role.roll().await;
    role.launched(&role.new).await;
    role.received_once_by(&first, &["taken-up"]).await;
}

// Behaviour: a crew moved to another host and back again takes up what waited for it once: its
// launch there took it up, and the next here is not typed it.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_as_its_crew_moves_there_and_back_is_taken_up_once() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let home = role.old.kind.clone();
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    let taken = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(&said("waiting"));
    shipped_log(&role.new, "claude-code", &thread_of(&moved), |generation| taken(&generation.bytes)).await;
    role.roll_onto(&home).await;
    role.launched_after(&role.old.fleet, &first).await;
    role.received_once_by(&moved, &["waiting"]).await;
}

// Behaviour: one moved back before its launch on the other host has started takes it up here.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_as_its_crew_moves_twice_quickly_is_taken_up_once() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let home = role.old.kind.clone();
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    role.roll_onto(&home).await;
    role.launched_after(&role.old.fleet, &first).await;
    role.taken_up_once(&["waiting"]).await;
}

// Behaviour (#5489): what waits for a crew is typed to its launch only once that has begun its brief. A
// launch moved on before then is typed nothing, and the message is the next launch's.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_as_its_crew_moves_on_before_its_brief_goes_on_with_the_crew() {
    let mut role = Move::ready(TERMINAL, &format!("session_start_delay_ms = 20_000\n{LONG_TURNS}")).await;
    let home = role.old.kind.clone();
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    let before = role.new.counts();
    role.roll().await;
    while role.new.counts().sessions_launched == before.sessions_launched {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(role.new.counts().turns_received, before.turns_received, "nothing is typed before the brief");
    role.roll_onto(&home).await;
    let (back, _) = role.launched_after(&role.old.fleet, &first).await;
    role.received_once_by(&back, &["waiting"]).await;
}

// Behaviour (#5481): of two messages typed one after the other behind a turn that calls tools, the
// launch took the first up as it moved. That one is its own, and the second is the next launch's.
#[tokio::test(start_paused = true)]
async fn only_the_message_its_crew_took_up_before_it_moves_stays_with_the_old_launch() {
    let mut role = Move::ready(TERMINAL, "turn_delay_ms = 120_000\nhooks_per_turn = 8.0\nhooks_per_turn_median = 8.0").await;
    let (first, thread) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["taken-up", "waiting"]).await;
    let taken = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(&said("taken-up"));
    shipped_log(&role.old.fleet, "claude-code", &thread, |generation| taken(&generation.bytes)).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    assert_eq!((role.received("taken-up").await, role.received("waiting").await), (first, moved));
    role.taken_up_once(&["taken-up"]).await;
    role.taken_up_once(&["waiting"]).await;
}

// Behaviour: once both hosts know where the crew goes, messages sent from either before its launch
// there reach that launch. Until then one that places it elsewhere refuses them.
#[tokio::test(start_paused = true)]
async fn messages_sent_from_either_host_during_a_move_reach_the_new_launch() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, _) = role.launched(&role.old.fleet).await;
    let vessel = role.new.wait_row("the crew's vessel", "vessel", "", |_| true).await;
    role.old_uplink.now_serves(Serves::Slowly(Duration::from_secs(8)));
    role.roll().await;
    role.old.fleet.wait_logged("terminal_session", &first, "Gone").await;
    let next = |row: &Row| text(row, "resource.name") != text(&vessel, "resource.name");
    role.new.wait_row("the crew's next vessel", "vessel", "", next).await;
    // Until it hears that the crew's session at `old` is gone, `new` places the crew there.
    role.new.wait_logged("terminal_session", &first, "Gone").await;
    role.tell_from(&role.old.fleet, "from-the-old-host").await;
    // Paused time gives both the same instant otherwise, and neither is the earlier.
    tokio::time::sleep(Duration::from_millis(1)).await;
    role.tell_from(&role.new, "from-the-new-host").await;
    let (moved, _) = role.launched(&role.new).await;
    role.received_once_by(&moved, &["from-the-old-host", "from-the-new-host"]).await;
}

// Behaviour: the new host records what its launch takes up while the message's own host is down, and
// types it to nobody again. The message's host records the delivery once it is back.
#[tokio::test(start_paused = true)]
async fn a_message_taken_up_while_its_host_is_down_is_recorded_as_delivered_once_that_is_back() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    role.new.wait_logged("agent_session", &first, "Ended").await;
    let old = role.old.fleet.stop().await;
    let taken = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(&said("waiting"));
    shipped_log(&role.new, "claude-code", &thread_of(&moved), |generation| taken(&generation.bytes)).await;
    role.new = role.new.restart().await;
    tokio::time::sleep(LONG_TURN * 3).await;
    assert_eq!(status(&role.new, "waiting").await.0, "Pending", "only its own host changes it");
    role.old.fleet = old.start().await;
    role.received_once_by(&moved, &["waiting"]).await;
}

/// Longer than an ended record is kept before it is archived and removed.
const OVER_A_WEEK: Duration = Duration::from_secs(8 * 24 * 3600);

/// `daemon`, down for longer than an ended record is kept, and back long enough to have removed
/// what it archived.
pub(crate) async fn down_for_a_week(daemon: TestDaemon) -> TestDaemon {
    let stopped = daemon.stop().await;
    tokio::time::advance(OVER_A_WEEK).await;
    let daemon = stopped.start().await;
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    daemon
}

/// What `daemon`'s log holds of session `name`: each entry's edge, or its cause where that is none.
async fn logged_of(daemon: &TestDaemon, name: &str) -> Vec<String> {
    let entries = daemon.rows("agent_session.log", "").await;
    let of = |entry: &Row| [text(entry, "edge"), text(entry, "cause")].into_iter().find(|made| !made.is_empty()).map(str::to_owned);
    entries.iter().filter(|entry| text(entry, "name") == name).filter_map(of).collect()
}

/// Waits until launch `launch` at `daemon` has a receipt.
async fn receipted(daemon: &TestDaemon, launch: &str) {
    let mut sessions = daemon.watch_table("agent_session").await;
    while !logged_of(daemon, launch).await.contains(&"Receive".to_owned()) {
        sessions.next().await;
    }
}

/// Ends launch `launch`, of the crew of `convoy` at `daemon`, whose next launch takes its place.
async fn end_launch(daemon: &TestDaemon, convoy: &str, launch: &str) {
    assert!(daemon.end_crew(convoy, "coder"), "the crew runs");
    daemon.wait_logged("agent_session", launch, "Ended").await;
}

/// Whether `daemon` keeps session `launch`, ended and not retired, by its log. One it no longer
/// holds has no log.
async fn kept(daemon: &TestDaemon, launch: &str) -> bool {
    let logged = logged_of(daemon, launch).await;
    logged.iter().any(|made| made == "End") && !logged.iter().any(|made| made == "Retire")
}

// Behaviour: the message's host is down for so long that it can only catch up from a snapshot, and
// the crew's launch elsewhere, which took the message up, has ended and is due to be removed. That
// launch is kept until the message's host has recorded the delivery, and nobody is typed it again.
#[tokio::test(start_paused = true)]
async fn a_launch_that_took_a_message_up_is_kept_until_the_messages_host_has_recorded_it() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let home = role.old.kind.clone();
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    role.new.wait_logged("agent_session", &first, "Ended").await;
    let old = role.old.fleet.stop().await;
    let taken = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(&said("waiting"));
    shipped_log(&role.new, "claude-code", &thread_of(&moved), |generation| taken(&generation.bytes)).await;
    end_launch(&role.new, &role.convoy, &moved).await;
    role.new = past_what_it_removed(down_for_a_week(role.new).await).await;
    assert!(kept(&role.new, &moved).await, "{:?}", logged_of(&role.new, &moved).await);

    role.old.fleet = old.start().await;
    assert_eq!(text(&role.settled("waiting").await, "receiver_id"), moved);
    assert!(!logged_of(&role.old.fleet, &moved).await.contains(&"Create".to_owned()), "old caught up from a snapshot");
    role.roll_onto(&home).await;
    role.launched_after(&role.old.fleet, &first).await;
    role.received_once_by(&moved, &["waiting"]).await;

    role.new.wait_logged("agent_session", &moved, "Retired").await;
    let _old = role.old.fleet.stop().await;
    role.new = down_for_a_week(role.new).await;
    assert_eq!(logged_of(&role.new, &moved).await, Vec::<String>::new(), "it is archived and removed");
}

// Behaviour: the same, of a launch still running, whose receipt is the last thing it wrote.
#[tokio::test(start_paused = true)]
async fn a_message_a_running_launch_took_up_last_is_known_to_a_host_that_catches_up_from_a_snapshot() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    // A turn outlasts the rest of the week and the time between archiving a record and removing it.
    let turns = "turn_delay_ms = 3_600_000\nhooks_per_turn = 2.0\nhooks_per_turn_median = 2.0";
    let mut removed = String::new();
    let mut role = Move::ready_after(TERMINAL, turns, async |old, new| {
        let convoy = new.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        (removed, _) = launched(&new, &convoy, "").await;
        end_launch(&new, &convoy, &removed).await;
        new.wait_logged("agent_session", &removed, "Retired").await;
        let (old, new) = (old.stop().await, new.stop().await);
        tokio::time::advance(Duration::from_secs(7 * 24 * 3600 - 75 * 60)).await;
        (old.start().await, new.start().await)
    })
    .await;
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    // old goes down before new hears that its launch ended, so the message waits.
    role.old_uplink.now_serves(Serves::NoUpload);
    role.roll().await;
    logged(&logs, &["the launch waits for its crew's last one to end"]).await;
    let old = role.old.fleet.stop().await;
    let (running, _) = launched(&role.new, &role.convoy, "").await;
    // Typed while old is back for a moment, the message waits behind the launch's first turn, which
    // ends once old is down again.
    tokio::time::sleep(Duration::from_secs(30 * 60)).await;
    assert_eq!(status(&role.new, "waiting").await.0, "Pending");
    role.old_uplink.now_serves(Serves::Promptly);
    role.old.fleet = old.start().await;
    role.new.wait_logged("agent_session", &first, "Ended").await;
    assert!(!logged_of(&role.new, &removed).await.is_empty(), "nothing is removed while old is up");
    let old = role.old.fleet.stop().await;
    receipted(&role.new, &running).await;
    tokio::time::sleep(Duration::from_secs(40 * 60)).await;
    assert_eq!(logged_of(&role.new, &running).await.last().map(String::as_str), Some("Receive"));
    assert_eq!(logged_of(&role.new, &removed).await, Vec::<String>::new(), "new has removed a record since old was up");
    role.new = past_what_it_removed(role.new).await;

    role.old.fleet = old.start().await;
    assert_eq!(text(&role.settled("waiting").await, "receiver_id"), running);
    assert!(!logged_of(&role.old.fleet, &running).await.contains(&"Create".to_owned()), "old caught up from a snapshot");
}

// Behaviour: a launch kept for a message whose host is down is let go once the fleet no longer lists
// that host, and not while it does.
#[tokio::test(start_paused = true)]
async fn a_launch_kept_for_a_host_that_is_down_is_let_go_once_the_fleet_no_longer_lists_that_host() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    role.new.wait_logged("agent_session", &first, "Ended").await;
    let _old = role.old.fleet.stop().await;
    receipted(&role.new, &moved).await;
    end_launch(&role.new, &role.convoy, &moved).await;
    role.new = down_for_a_week(role.new).await;
    assert!(kept(&role.new, &moved).await, "{:?}", logged_of(&role.new, &moved).await);

    let own = role.new.account_tender().identity().await.fingerprint.0;
    let held = role.new.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the designation").spec;
    role.new.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, FleetDesignationSpec { homes: vec![own], ..held }).await;
    role.new.wait_logged("agent_session", &moved, "Retired").await;
    role.new = down_for_a_week(role.new).await;
    assert_eq!(logged_of(&role.new, &moved).await, Vec::<String>::new(), "it is archived and removed");
}

// Behaviour: a list of the fleet's homes that names none, is not there or does not read says nothing
// of who has left: a launch kept for a host that is down stays.
#[tokio::test(start_paused = true)]
async fn a_launch_kept_for_a_host_that_is_down_stays_while_the_fleets_homes_are_not_known() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    role.new.wait_logged("agent_session", &first, "Ended").await;
    let _old = role.old.fleet.stop().await;
    receipted(&role.new, &moved).await;
    end_launch(&role.new, &role.convoy, &moved).await;

    for what in ["names no homes", "does not read", "is not there"] {
        let (dir, stopped) = (role.new.config_dir(), role.new.stop().await);
        let mut build = later_build(&dir);
        for designation in build.records("fleet_designation") {
            match what {
                "names no homes" => build.empty(&designation, "fleet_designation_homes"),
                // This build can't read a cache without its credentials.
                "does not read" => {
                    let cache = [
                        ("image_cache_repository", Cell::Text("registry.example.test/cache")),
                        ("image_cache_pull_credential", Cell::Null),
                    ];
                    build.write("fleet_designation", &designation, &cache);
                }
                _ => build.delete(&designation),
            }
        }
        drop(build);
        role.new = stopped.start().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(kept(&role.new, &moved).await, "the list {what}: {:?}", logged_of(&role.new, &moved).await);
        let held = role.new.rows("unreadable", "").await;
        assert_eq!(held.iter().any(|row| text(row, "kind") == "FleetDesignation"), what == "does not read", "{held:?}");
    }
}

// Behaviour: the new host restarts with a message typed and not yet taken up: it is not typed again.
#[tokio::test(start_paused = true)]
async fn a_new_host_that_restarts_before_its_receipt_types_nothing_again() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["first", "second"]).await;
    let typed = role.new.counts().turns_received;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    typed_after(&role.new, typed).await;
    assert_eq!(status(&role.new, "first").await.0, "Pending", "it is typed behind the launch's first turn");
    let typed = role.new.counts().turns_received;
    role.new = role.new.restart().await;
    role.received_once_by(&moved, &["first", "second"]).await;
    assert_eq!(role.new.counts().turns_received, typed, "nothing is typed again");
}

// Behaviour: the old host goes down before the new one hears that the crew's launch there ended. That
// launch may have taken the message up, so it waits, saying for which host, until that is back; what
// is sent to the new launch waits behind it only until that host is known to be down.
#[tokio::test(start_paused = true)]
async fn a_message_waits_for_a_host_that_went_down_before_its_launch_was_seen_to_end() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.old_uplink.now_serves(Serves::NoUpload);
    role.roll().await;
    logged(&logs, &["the launch waits for its crew's last one to end"]).await;
    // From here the new host hears nothing of the old one.
    role.old.fleet.stop_answering();
    let (moved, _) = role.launched(&role.new).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    tell(&role.new, &role.convoy, "sent-since", &said("sent-since")).await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let (state, reason) = status(&role.new, "sent-since").await;
    assert_eq!(state, "Pending", "the earlier one goes first while the old host may answer");
    assert!(reason.contains("waiting on host old: a message sent before this one"), "{reason}");
    let typed = role.new.counts().turns_received;
    let old = role.old.fleet.stop().await;
    typed_after(&role.new, typed).await;
    tokio::time::sleep(LONG_TURN * 3).await;
    assert_ne!(status(&role.new, "sent-since").await.0, "Pending", "a host that is down holds up only its own");
    let (state, reason) = status(&role.new, "waiting").await;
    assert_eq!(state, "Pending");
    assert!(reason.contains("waiting on host old"), "{reason}");
    role.old_uplink.now_serves(Serves::Promptly);
    role.old.fleet = old.start().await;
    role.received_once_by(&moved, &["sent-since", "waiting"]).await;
}

/// A crew whose launch at `old` took message `taken` up with no daemon running there, as the last
/// thing it did: only its vessel's transcript says so. `old` then starts, knowing that the launch
/// ended, beside its vessel, placed by `kind`, whose agent is silent. With the launch and its vessel's
/// environment.
async fn ended_in_a_silent_vessel(kind: &str) -> (Move, String, String) {
    // A crew that stalls waits for its next turn, though the daemon is not there to be told.
    let agent = format!("{LONG_TURNS}\nstall_rate = 1.0");
    let mut role = if kind == DUMMY_CLOUD_FULFILMENT_KIND { Move::in_a_sandbox(&agent).await } else { Move::ready(TERMINAL, &agent).await };
    let (first, thread) = role.launched(&role.old.fleet).await;
    let environment = role.environment(&role.old.fleet, &first).await;
    // A daemon that starts without a record of the crew at its brief holds its messages until the crew
    // shows it again. The hook that names the thread comes before the one that shows this.
    let at_its_brief = |row: &Row| text(row, "resource.name") == first && text(row, "activity") == "Working";
    role.old.fleet.wait_row("the crew at its brief", "agent_session", "", at_its_brief).await;
    let (dir, stopped) = (role.old.fleet.config_dir(), role.old.fleet.stop().await);
    ran_claude_code(&dir, &first);
    role.old.fleet = stopped.start().await;
    role.queue_behind_a_turn(&["taken"]).await;
    assert!(role.old.fleet.vendor().silence_agent(&environment, true));
    // What was shipping does not end with the daemon, as it would with its process.
    role.old_uplink.now_serves(Serves::NoUpload);
    let stopped = role.old.fleet.stop().await;
    // Its turn ends, and it gives up on reaching the stopped daemon before it takes the next.
    tokio::time::sleep(LONG_TURN * 8).await;
    terminal_ended(&dir, &first);
    role.old_uplink.now_serves(Serves::Promptly);
    role.old.fleet = stopped.start().await;
    let shipped = role.old.fleet.session_log("claude-code", &thread).await.expect("what was shipped");
    let holds = |bytes: &[u8]| String::from_utf8_lossy(bytes).contains(&said("taken"));
    assert!(!shipped.iter().any(|generation| holds(&generation.bytes)), "its end is not shipped");
    (role, first, environment)
}

// Behaviour: what a launch took up is not known while its vessel is there and not taken back, so its
// session has not ended, and its message waits, saying why. Other crews' messages do not. Once the
// vessel is taken back the launch is seen to have taken the message up, and nobody is typed it again.
#[tokio::test(start_paused = true)]
async fn a_message_an_ended_launch_took_up_waits_for_its_silent_vessel_and_is_not_typed_again() {
    // A container is taken back without its agent once that is given up on, and a dummy's files are
    // then read; a sandbox is not taken back until its agent answers.
    for (kind, silent) in [(DUMMY_FULFILMENT_KIND, AGENT_HELLO / 2), (DUMMY_CLOUD_FULFILMENT_KIND, Duration::from_secs(10 * 60))] {
        let (role, first, environment) = ended_in_a_silent_vessel(kind).await;
        let old = &role.old.fleet;
        let started = tokio::time::Instant::now();
        let other = old.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        launched(old, &other, "").await;
        let typed = old.counts().turns_received;
        role.send_to(&other, "to-the-other").await;
        typed_after(old, typed).await;
        tokio::time::sleep_until(started + silent).await;
        let (state, reason) = status(old, "taken").await;
        assert_eq!(state, "Pending", "{kind}");
        assert!(reason.contains(&environment), "{kind}: {reason}");
        assert!(!logged_of(old, &first).await.contains(&"End".to_owned()), "{kind}: {:?}", logged_of(old, &first).await);

        assert!(old.vendor().silence_agent(&environment, false));
        assert_eq!(role.received("taken").await, first, "{kind}");
        old.wait_logged("agent_session", &first, "Ended").await;
        role.send("later").await;
        assert_ne!(role.received("later").await, first, "{kind}");
        // The launch's own end was never shipped: what is, is another launch's.
        assert!(!role.shipped().await.contains(&said("taken")), "{kind}: typed again");
    }
}

// Behaviour: once the silent vessel is known to be gone, what was shipped of its log is all there is: the
// message it does not show taken up goes to the crew's next launch.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_for_a_silent_vessel_goes_to_the_next_launch_once_that_is_gone() {
    let (role, first, environment) = ended_in_a_silent_vessel(DUMMY_CLOUD_FULFILMENT_KIND).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(status(&role.old.fleet, "taken").await.0, "Pending");
    assert!(role.old.fleet.vendor().vanish(&environment));
    assert_ne!(role.received("taken").await, first);
}

// Behaviour: a crew's earlier launch whose session a build can't read may have taken its messages up,
// so they wait, and no other crew's do. Once the session reads they are taken up, once.
#[tokio::test(start_paused = true)]
async fn an_earlier_launch_that_cannot_be_read_holds_up_its_own_crews_messages_alone() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, _) = role.launched(&role.old.fleet).await;
    role.roll().await;
    let (moved, _) = role.launched(&role.new).await;
    role.send("before").await;
    assert_eq!(role.received("before").await, moved);

    let ended;
    (role.old.fleet, ended) = with_session_state(role.old.fleet, &first, "zz").await;
    followed(&role.old.fleet, &role.new, 1).await;
    role.tell_from(&role.new, "to-the-moved").await;
    let other = role.old.fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    launched(&role.old.fleet, &other, "").await;
    role.send_to(&other, "to-the-other").await;
    role.received("to-the-other").await;
    tokio::time::sleep(LONG_TURN * 3).await;
    role.undelivered("to-the-moved").await;

    (role.old.fleet, _) = with_session_state(role.old.fleet, &first, &ended).await;
    followed(&role.old.fleet, &role.new, 2).await;
    role.received_once_by(&moved, &["to-the-moved"]).await;
}

// Behaviour: a host that can't read the ended launch of a crew moved off it still delivers its other
// crews' messages. What waits there for the moved crew is taken up at the other host, once, when a
// build that reads the launch has run here: what this home's log says of it is all any host reads.
#[tokio::test(start_paused = true)]
async fn a_host_that_cannot_read_a_moved_crews_ended_launch_serves_its_other_crews() {
    let mut role = Move::ready(TERMINAL, LONG_TURNS).await;
    let (first, _) = role.launched(&role.old.fleet).await;
    role.queue_behind_a_turn(&["waiting"]).await;
    role.roll().await;
    let new = role.new.stop().await;
    role.old.fleet.wait_logged("agent_session", &first, "Ended").await;
    let ended;
    (role.old.fleet, ended) = with_session_state(role.old.fleet, &first, "zz").await;
    let other = role.old.fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    launched(&role.old.fleet, &other, "").await;
    tell(&role.old.fleet, &other, "to-the-other", "Carry on.").await;
    let settled = |row: &Row| text(row, "resource.name").ends_with("/message:to-the-other") && text(row, "state") == "Settled";
    role.old.fleet.wait_row("the other crew's message received", "message", "", settled).await;
    assert_eq!(status(&role.old.fleet, "waiting").await.0, "Pending");
    role.new = new.start().await;
    (role.old.fleet, _) = with_session_state(role.old.fleet, &first, &ended).await;
    let (moved, _) = role.launched(&role.new).await;
    role.received_once_by(&moved, &["waiting"]).await;
}

// Behaviour (#6196): a launch that cannot read its crew's memory files waits for them, and does not say
// they are restored until they are.
#[tokio::test(start_paused = true)]
async fn a_launch_waits_for_memory_files_that_cannot_be_read() {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let mut role = Move::ready(FEEDER, "").await;
    let (_, thread) = role.launched(&role.old.fleet).await;
    shipped_log(&role.old.fleet, "dummy", &thread, |_| true).await;
    role.new_uplink.now_serves(Serves::NoMemory);
    let restored = lines(&logs, &["memory files are restored"]);
    role.roll().await;
    logged(&logs, &["its saved conversation cannot be read, and it waits for the store"]).await;
    assert_eq!(lines(&logs, &["memory files are restored"]), restored, "{}", logs.text());
    role.new_uplink.now_serves(Serves::Promptly);
    let (second, continued) = role.launched(&role.new).await;
    assert_eq!(continued, thread, "{second} continues the crew's thread");
    assert_eq!(lines(&logs, &["memory files are restored", &second]), 1, "{}", logs.text());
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
