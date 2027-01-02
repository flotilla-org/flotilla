//! A crew's saved conversation that cannot be read as its next launch restores it (#6196): the launch
//! waits for the store, its listing says so, and it goes on with that conversation once the store
//! answers. A conversation that is missing or damaged is another answer: a new one is started, and a
//! person is told.

use std::{
    ops::Range,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use bytes::Bytes;
use flotilla_daemon_testkit::{daemon::TestDaemon, fearnought::ProbeAnswer};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND};
use flotilla_log_testkit::Logs;
use flotilla_protocol::{
    agent_choice::FEARNOUGHT_NEED, commands::CommandValue, table::Row, CommandAction, CrewCommandContext, CrewListMember,
};
use flotilla_resources::{DispatchWeightsSpec, FulfilmentGrant, FulfilmentKind};
use futures::{stream::BoxStream, TryStreamExt};
use object_store::{
    memory::InMemory, path::Path, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore, PutMultipartOptions,
    PutOptions, PutPayload, PutResult, Result,
};

use crate::{
    dummy_accounts::declare,
    fearnought::probe,
    host_direct_kind,
    person_push::person_inbox,
    session_logs::shipped_log,
    standing_roles::explain,
    standing_rolls::{Standing, FEEDER},
    text,
};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// The reads left to a store that is not about to go away.
const STAYS: usize = usize::MAX;

/// The fleet's store of session logs, which can go away.
#[derive(Debug)]
struct Store {
    held: InMemory,
    /// How many more reads it answers; at none it is away, and answers nothing.
    reads: AtomicUsize,
    /// How many reads found it away.
    refused: AtomicUsize,
}

impl Store {
    fn here() -> Arc<Self> {
        Arc::new(Self { held: InMemory::new(), reads: AtomicUsize::new(STAYS), refused: AtomicUsize::new(0) })
    }

    /// It goes away once it has answered `reads` more reads.
    fn leaves_after(&self, reads: usize) {
        self.reads.store(reads, Ordering::SeqCst);
    }

    fn returns(&self) {
        self.reads.store(STAYS, Ordering::SeqCst);
    }

    fn refused(&self) -> usize {
        self.refused.load(Ordering::SeqCst)
    }

    fn is_away(&self) -> bool {
        self.reads.load(Ordering::SeqCst) == 0
    }

    fn answers(&self) -> Result<()> {
        match self.is_away() {
            true => Err(object_store::Error::Generic { store: "S3", source: "connection refused".into() }),
            false => Ok(()),
        }
    }

    fn answers_a_read(&self) -> Result<()> {
        let left = |reads: usize| (reads != STAYS && reads > 0).then(|| reads - 1);
        match self.reads.try_update(Ordering::SeqCst, Ordering::SeqCst, left) {
            Ok(_) => Ok(()),
            Err(_) => self.answers().inspect_err(|_| {
                self.refused.fetch_add(1, Ordering::SeqCst);
            }),
        }
    }

    /// Loses what it holds under `prefix`: all of it, or the end of each object.
    async fn loses(&self, prefix: &str, lost: Lost) {
        let held: Vec<ObjectMeta> = self.held.list(Some(&Path::from(prefix))).try_collect().await.expect("a listing");
        assert!(!held.is_empty(), "nothing is held under {prefix}");
        for ObjectMeta { location, .. } in &held {
            match lost {
                Lost::Whole => self.held.delete(location).await.expect("deleted"),
                Lost::Ends => {
                    let bytes = self.held.get(location).await.expect("held").bytes().await.expect("its bytes");
                    self.held.put(location, bytes.slice(..bytes.len() - 2).into()).await.expect("cut short");
                }
            }
        }
    }
}

impl std::fmt::Display for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the fleet's session-log store")
    }
}

#[async_trait::async_trait]
impl ObjectStore for Store {
    async fn put_opts(&self, at: &Path, payload: PutPayload, options: PutOptions) -> Result<PutResult> {
        self.answers()?;
        self.held.put_opts(at, payload, options).await
    }

    async fn put_multipart_opts(&self, at: &Path, options: PutMultipartOptions) -> Result<Box<dyn MultipartUpload>> {
        self.answers()?;
        self.held.put_multipart_opts(at, options).await
    }

    async fn get_opts(&self, at: &Path, options: GetOptions) -> Result<GetResult> {
        self.answers_a_read()?;
        self.held.get_opts(at, options).await
    }

    async fn get_ranges(&self, at: &Path, ranges: &[Range<u64>]) -> Result<Vec<Bytes>> {
        self.answers_a_read()?;
        self.held.get_ranges(at, ranges).await
    }

    async fn delete(&self, at: &Path) -> Result<()> {
        self.answers()?;
        self.held.delete(at).await
    }

    fn list(&self, prefix: Option<&Path>) -> BoxStream<'static, Result<ObjectMeta>> {
        match self.answers_a_read() {
            Ok(()) => self.held.list(prefix),
            Err(away) => Box::pin(futures::stream::iter([Err(away)])),
        }
    }

    async fn list_with_delimiter(&self, prefix: Option<&Path>) -> Result<ListResult> {
        self.answers_a_read()?;
        self.held.list_with_delimiter(prefix).await
    }

    async fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        self.answers()?;
        self.held.copy(from, to).await
    }

    async fn copy_if_not_exists(&self, from: &Path, to: &Path) -> Result<()> {
        self.answers()?;
        self.held.copy_if_not_exists(from, to).await
    }
}

/// What a store loses of a conversation.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lost {
    Whole,
    Ends,
}

/// How a crew runs.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    /// A feeder of the dummy harness, which a roll moves to another vendor's vessel.
    Fed,
    /// Claude Code in a terminal on the host, lost together with the conversations in its home. A
    /// scripted crew plays it, under a thread of its own whatever it was told to resume, so what it
    /// resumes is read off the daemon's log.
    Terminal,
}

/// A standing role's crew whose first launch's conversation, `thread`, is in the store.
struct Crew {
    way: Way,
    standing: Standing,
    store: Arc<Store>,
    convoy: String,
    first: String,
    thread: String,
    /// The test's log, and how many of its lines are another crew's.
    logs: Logs,
    before: usize,
}

impl Crew {
    async fn saved(way: Way, logs: &Logs) -> Self {
        let before = logs.lines().len();
        let store = Store::here();
        let kept = Arc::clone(&store) as Arc<dyn ObjectStore>;
        let fleet = TestDaemon::builder().session_logs_in(kept).tender(true);
        let (fleet, kind) = match way {
            Way::Fed => {
                let fleet = fleet.start().await;
                let mut cloud = catalog::cloud_fulfilment_kind();
                cloud.grants.insert(FulfilmentGrant(FEARNOUGHT_NEED.to_owned()));
                fleet.apply::<FulfilmentKind>(DUMMY_CLOUD_FULFILMENT_KIND, cloud).await;
                (fleet, DUMMY_FEEDER_FULFILMENT_KIND.to_owned())
            }
            Way::Terminal => {
                let (_, claude) = probe(ProbeAnswer::Found);
                let fleet = fleet.host_direct(true).claude_code(claude).terminal(r#"other_harness_script = "supervisor""#).start().await;
                declare(&fleet, DispatchWeightsSpec::builtin()).await;
                let kind = host_direct_kind(&fleet).await;
                (fleet, kind)
            }
        };
        let standing = Standing::over(fleet, kind).await;
        standing.declare(vec![standing.repository.key()], way.choice()).await;
        let convoy = standing.active_convoy().await;
        let (first, thread) = launched(&standing.fleet, &convoy, "").await;
        shipped_log(&standing.fleet, way.harness(), &thread, |generation| generation.launch == first).await;
        Self { way, standing, store, convoy, first, thread, logs: logs.clone(), before }
    }

    fn fleet(&self) -> &TestDaemon {
        &self.standing.fleet
    }

    /// Has the crew launched again, in a home that holds nothing of the conversation.
    async fn relaunched(&mut self) {
        match self.way {
            Way::Fed => {
                self.standing.kind = DUMMY_CLOUD_FULFILMENT_KIND.to_owned();
                self.standing.declare(vec![self.standing.repository.key()], self.way.choice()).await;
                self.standing.roll().await;
            }
            Way::Terminal => {
                assert!(self.fleet().lose_crew(&self.convoy, "coder"), "the coder's session");
                let transcript = format!("{}.jsonl", self.thread);
                assert_ne!(remove_named(self.fleet().config_dir().parent().expect("the host's home"), &transcript), 0, "{transcript}");
            }
        }
    }

    /// The crew's second launch and its thread, once its session names one.
    async fn second(&self) -> (String, String) {
        launched(self.fleet(), &self.convoy, &self.first).await
    }

    /// The second launch's threads so far: none while it waits.
    async fn second_threads(&self) -> Vec<String> {
        let rows = self.fleet().rows("agent_session", "").await;
        rows.iter().filter(|row| names_thread(row, &self.convoy, &self.first)).map(|row| text(row, "thread_id").to_owned()).collect()
    }

    /// The coder, as `flotilla crew list` shows it; none between its vessels.
    async fn listed(&self) -> Option<CrewListMember> {
        let vessels = self.fleet().rows("vessel", "").await;
        let vessel = vessels.iter().filter(|row| text(row, "convoy") == self.convoy).max_by_key(|row| row["launch"].as_u64());
        let vessel = vessel.map(|row| text(row, "resource.name")).unwrap_or_else(|| panic!("its vessel: {vessels:#?}"));
        let context = CrewCommandContext {
            namespace: Some("flotilla".into()),
            convoy: Some(self.convoy.clone()),
            vessel_ref: Some(vessel.into()),
            role: Some("coder".into()),
            ..Default::default()
        };
        let CommandValue::CrewList(list) = self.fleet().execute(CommandAction::QueryCrewList { context }).await else {
            return None;
        };
        list.members.into_iter().find(|member| member.role == "coder")
    }

    /// Whether the second launch waits for the conversation, as its listing says, or has started.
    async fn waits(&self) -> bool {
        for _ in 0..600 {
            if !self.second_threads().await.is_empty() {
                return false;
            }
            if says_it_waits(self.listed().await.as_ref()) {
                return true;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("the crew neither starts nor says why not: {:?}", self.listed().await);
    }

    /// The crew still waits after `long`, and nothing else has come of it.
    async fn still_waits_after(&self, long: Duration) {
        tokio::time::sleep(long).await;
        assert_eq!(self.second_threads().await, [""; 0], "it starts no conversation of its own");
        let listed = self.listed().await.expect("the coder");
        assert!(says_it_waits(Some(&listed)) && listed.state == "starting", "{listed:?}");
        let explained = format!("{:?}", explain(self.fleet(), &self.convoy).await.crew_deliveries);
        assert!(explained.contains(WAITS), "{explained}");
        let convoy = self.fleet().convoy(&self.convoy).expect("the convoy");
        assert!(!convoy.phase.is_terminal(), "{:?}: {:?}", convoy.phase, convoy.message());
        assert_eq!(self.told().await, [""; 0], "its conversation is not lost");
    }

    /// The crew goes on with its conversation, and nothing is left of its wait.
    async fn goes_on(&self) {
        let (second, thread) = self.second().await;
        let (second, conversation) = (format!("launch={second}"), format!("thread={}", self.thread));
        let continued = ["continues its crew's earlier thread", &second, &conversation];
        let logged = self.of_threads();
        assert_eq!(logged.lines().filter(|line| continued.iter().all(|part| line.contains(part))).count(), 1, "{logged}");
        assert!(self.way == Way::Terminal || thread == self.thread, "{second} is on {thread}, not {conversation}");
        tokio::time::sleep(MINUTE).await;
        let listed = self.listed().await.expect("the coder");
        assert!(listed.state == "active" && listed.reason.is_none(), "{listed:?}");
        assert_eq!(self.told().await, [""; 0], "its conversation was not lost");
    }

    /// What the daemon logged of the threads its crews start on.
    fn of_threads(&self) -> String {
        let lines = self.logs.lines();
        let of_threads = lines.iter().skip(self.before).filter(|line| line.contains("earlier thread") || line.contains("new thread"));
        of_threads.map(|line| format!("{line}\n")).collect()
    }

    /// What a person is told of a conversation started anew.
    async fn told(&self) -> Vec<String> {
        person_inbox(self.fleet()).await.into_iter().map(|item| item.body).filter(|body| body.contains(STARTED_ANEW)).collect()
    }
}

/// What the crew's listing says while it waits.
const WAITS: &str = "its saved conversation cannot be read";
/// What a person is told where it cannot be had back.
const STARTED_ANEW: &str = "started a new conversation";

fn says_it_waits(listed: Option<&CrewListMember>) -> bool {
    listed.and_then(|listed| listed.reason.as_deref()).is_some_and(|reason| reason.contains(WAITS) && reason.contains("connection refused"))
}

/// Whether `row` is a launch of `convoy`'s crew other than `earlier` whose session names a thread.
fn names_thread(row: &Row, convoy: &str, earlier: &str) -> bool {
    text(row, "convoy") == convoy && text(row, "resource.name") != earlier && !text(row, "thread_id").is_empty()
}

async fn launched(fleet: &TestDaemon, convoy: &str, earlier: &str) -> (String, String) {
    let row = fleet.wait_row("the launch's thread identified", "agent_session", "", |row| names_thread(row, convoy, earlier)).await;
    (text(&row, "resource.name").to_owned(), text(&row, "thread_id").to_owned())
}

/// What the daemons of a test log, while the guard is held.
fn captured() -> (tracing::dispatcher::DefaultGuard, Logs) {
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    (tracing::dispatcher::set_default(&dispatch), logs)
}

/// Removes every file called `name` under `dir`: how many there were.
fn remove_named(dir: &std::path::Path, name: &str) -> usize {
    let entries = std::fs::read_dir(dir).expect("a directory").map(|entry| entry.expect("an entry"));
    let removed = entries.map(|entry| match entry.file_type().expect("its type") {
        kind if kind.is_dir() => remove_named(&entry.path(), name),
        _ if entry.file_name() == name => std::fs::remove_file(entry.path()).map(|()| 1).expect("removed"),
        _ => 0,
    });
    removed.sum()
}

impl Way {
    fn choice(self) -> &'static str {
        match self {
            Self::Fed => FEEDER,
            Self::Terminal => "coding=claude-code:opus",
        }
    }

    fn harness(self) -> &'static str {
        match self {
            Self::Fed => "dummy",
            Self::Terminal => "claude-code",
        }
    }
}

/// A crew whose store goes away after `reads` reads of its restore, for half an hour: whether it had
/// to wait. It continues its conversation either way.
async fn restored_over_an_absence(way: Way, reads: usize, logs: &Logs) -> bool {
    let mut crew = Crew::saved(way, logs).await;
    crew.store.leaves_after(reads);
    crew.relaunched().await;
    let waited = crew.waits().await;
    if waited {
        crew.still_waits_after(30 * MINUTE).await;
        crew.store.returns();
    }
    crew.goes_on().await;
    waited
}

/// The store away from each read of a restore in turn, from the first until one restore needs no more.
async fn away_from_any_read(way: Way) {
    let (_logging, logs) = captured();
    let mut reads = 0;
    while restored_over_an_absence(way, reads, &logs).await {
        reads += 1;
        assert!(reads < 50, "a restore ends");
    }
    assert!(reads > 2, "a conversation takes a listing and its chunks: {reads}");
}

// Behaviour (#6196): a store that is away as a crew's conversation is restored, from the start or from
// any read after it, keeps the crew waiting, and its listing says so. Once the store is back the crew
// goes on with its conversation. A restore that has read all it needs finishes without the store.
#[tokio::test(start_paused = true)]
async fn a_feeder_whose_store_goes_away_at_any_read_of_its_restore_waits_and_goes_on() {
    away_from_any_read(Way::Fed).await;
}

// Behaviour (#6196): the same of a crew in a terminal.
#[tokio::test(start_paused = true)]
async fn a_terminal_whose_store_goes_away_at_any_read_of_its_restore_waits_and_goes_on() {
    away_from_any_read(Way::Terminal).await;
}

/// A store that stays away, from the start of a restore or from half-way through it, keeps the crew
/// waiting for hours, also over a restart of its daemon, with no launch of it failed.
async fn waits_for_good(way: Way) {
    let (_logging, logs) = captured();
    for reads in [0, 2] {
        let mut crew = Crew::saved(way, &logs).await;
        crew.store.leaves_after(reads);
        crew.relaunched().await;
        assert!(crew.waits().await, "{way:?}, away after {reads} reads: {}", crew.of_threads());
        crew.still_waits_after(6 * HOUR).await;
        crew.standing.fleet = crew.standing.fleet.restart().await;
        crew.still_waits_after(HOUR).await;
        crew.store.returns();
        crew.goes_on().await;
    }
}

// Behaviour (#6196)
#[tokio::test(start_paused = true)]
async fn a_feeder_whose_store_stays_away_waits_for_good() {
    waits_for_good(Way::Fed).await;
}

// Behaviour (#6196)
#[tokio::test(start_paused = true)]
async fn a_terminal_whose_store_stays_away_waits_for_good() {
    waits_for_good(Way::Terminal).await;
}

// Behaviour (#6196): a waiting crew goes on as soon as another crew's log finds the store answering, not
// only on its own next try, by now minutes away.
#[tokio::test(start_paused = true)]
async fn a_waiting_crew_goes_on_as_another_crews_log_finds_the_store_answering() {
    let (_logging, logs) = captured();
    let mut crew = Crew::saved(Way::Fed, &logs).await;
    crew.store.leaves_after(0);
    crew.relaunched().await;
    assert!(crew.waits().await, "{}", crew.of_threads());
    // Just after one of its tries, which are then the longest apart.
    tokio::time::sleep(2 * HOUR).await;
    let tried = crew.store.refused();
    while crew.store.refused() == tried {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    crew.store.returns();
    let back = tokio::time::Instant::now();
    crew.fleet().dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    crew.second().await;
    assert!(back.elapsed() < MINUTE, "{:?}", back.elapsed());
    crew.goes_on().await;
}

// Behaviour (#6196): a crew that waits for its conversation can be ended, and leaves nothing behind.
#[tokio::test(start_paused = true)]
async fn a_crew_that_waits_for_its_conversation_can_be_ended() {
    let (_logging, logs) = captured();
    let mut crew = Crew::saved(Way::Fed, &logs).await;
    crew.store.leaves_after(0);
    crew.relaunched().await;
    assert!(crew.waits().await, "{}", crew.of_threads());
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: crew.convoy.clone(), reason: "done".into() };
    let abandoned = crew.fleet().execute(abandon).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    tokio::time::sleep(HOUR).await;
    assert_eq!(crew.second_threads().await, [""; 0], "it never started");
    let convoy = crew.fleet().convoy(&crew.convoy).expect("the convoy");
    assert!(convoy.phase.is_terminal(), "{:?}: {:?}", convoy.phase, convoy.message());
    let vessels = crew.fleet().rows("vessel", "").await;
    let left: Vec<_> = vessels.iter().filter(|row| text(row, "convoy") == crew.convoy && text(row, "state") != "Gone").collect();
    assert!(left.is_empty(), "{left:#?}");
}

// Behaviour (#6196): a conversation the store answers it does not hold, or holds in part, is missing or
// damaged, not away: its crew starts a new one, as before, and a person is told once which crew and why.
#[tokio::test(start_paused = true)]
async fn a_crew_whose_conversation_is_missing_or_damaged_starts_a_new_one_and_a_person_is_told() {
    let (_logging, logs) = captured();
    for (way, lost) in [(Way::Fed, Lost::Whole), (Way::Terminal, Lost::Whole), (Way::Fed, Lost::Ends)] {
        let mut crew = Crew::saved(way, &logs).await;
        // It goes as the store is away, once nothing writes to it any more.
        crew.store.leaves_after(0);
        crew.relaunched().await;
        assert!(crew.waits().await, "{way:?}: {}", crew.of_threads());
        let (first, harness) = (crew.thread.clone(), way.harness());
        crew.store.loses(&format!("sessions/{harness}/{first}"), lost).await;
        crew.store.returns();

        let (second, thread) = crew.second().await;
        assert_ne!(thread, first, "{way:?}: {second} starts a conversation of its own");
        tokio::time::sleep(HOUR).await;
        let told = crew.told().await;
        let [told] = told.as_slice() else { panic!("{way:?}: told once: {told:?}") };
        assert_eq!(told.contains("no fleet store holds its session log"), lost == Lost::Whole, "{told}");
        assert!(told.contains(&format!("{harness}:{first}")) && told.contains("could not be restored"), "{told}");
    }
}
