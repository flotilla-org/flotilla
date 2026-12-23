//! A write whose read of its own resource moved is decided again (#4662): two writers of one kind
//! run at once over one log, and the store refuses the one whose read another write moved.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex, PoisonError,
};

use flotilla_quint_testkit::agent_session::agent_session_request;
use flotilla_schema::{Text, Timestamp};
use flotilla_state_machines::{
    machines::agent_session::{Activity, AgentSession, AgentSessionRefusal, MemoryAgentSessionWorld, Observe},
    EdgeEventOf, Home, InputRead, Log, LogError, MemoryLog, ReadMoved, Resource, StoredState, Version, WriteError,
};

type Race = Box<dyn FnOnce() + Send>;

/// A log over a shared [`MemoryLog`] that runs `race`, another writer's write, just after its first
/// read, so that write lands between a step's read and its own; `refuse` makes its next edge
/// refused as a moved read of another record.
struct Racing {
    log: Arc<MemoryLog<AgentSession>>,
    race: Mutex<Option<Race>>,
    refuse: Mutex<Option<ReadMoved>>,
    edges: AtomicUsize,
}

impl Racing {
    fn over(log: &Arc<MemoryLog<AgentSession>>) -> Self {
        Racing { log: Arc::clone(log), race: Mutex::new(None), refuse: Mutex::new(None), edges: AtomicUsize::new(0) }
    }
}

impl Log<AgentSession> for Racing {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<AgentSession>>>, LogError> {
        let read = self.log.get(name)?;
        let race = self.race.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(race) = race {
            race();
        }
        Ok(read)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<AgentSession>>>, LogError> {
        self.log.newest_launch(of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<AgentSession>>>, LogError> {
        self.log.resources()
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<AgentSession>, reads: &[InputRead]) -> Result<Version, LogError> {
        self.log.create(writer, at, resource, reads)
    }

    fn create_resource(
        &self,
        writer: &str,
        at: Timestamp,
        resource: Resource<AgentSession>,
        reads: &[InputRead],
    ) -> Result<Resource<AgentSession>, LogError> {
        self.log.create_resource(writer, at, resource, reads)
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<AgentSession>,
        next: &Resource<AgentSession>,
        event: &EdgeEventOf<AgentSession>,
    ) -> Result<Version, LogError> {
        self.edges.fetch_add(1, Ordering::SeqCst);
        if let Some(moved) = self.refuse.lock().unwrap_or_else(PoisonError::into_inner).take() {
            return Err(LogError::new(moved));
        }
        self.log.edge(writer, previous, next, event)
    }
}

fn observe(activity: Activity, cause: &str) -> Observe {
    Observe { activity, cause: cause.into(), stop: None }
}

/// A session `s` in a shared log, and a writer of it whose first read another writer's `race`
/// edge follows at once.
fn racing(race: Option<Observe>) -> (Arc<MemoryLog<AgentSession>>, Home<AgentSession, Racing>) {
    let log = Arc::new(MemoryLog::new());
    let other = Home::with_log("other", Racing::over(&log)).expect("valid declaration");
    other.create("s", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(0)).expect("created");
    let racing = Racing::over(&log);
    if let Some(edge) = race {
        *racing.race.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(move || {
            other.apply("s", edge, &MemoryAgentSessionWorld::default(), Timestamp(1)).expect("the other writer's edge");
        }));
    }
    (log, Home::with_log("writer", racing).expect("valid declaration"))
}

fn observed(log: &MemoryLog<AgentSession>) -> (Activity, Text, Version) {
    let session = log.get("s").expect("the log reads").expect("the session");
    let observation = session.state().observation().expect("an observation");
    (observation.activity, observation.activity_cause, session.version())
}

// Behaviour (#4662): an edge whose read of its own resource another write moves before it is
// written is read again and decided against what that write left: both land, the second on the
// first; and an edge that same write makes redundant is refused as the machine refuses it, not
// as a moved read.
#[test]
fn an_edge_whose_own_read_moved_is_decided_again_on_what_moved_it() {
    let (log, writer) = racing(Some(observe(Activity::Working, "screen")));
    writer.apply("s", observe(Activity::Idle, "hook"), &MemoryAgentSessionWorld::default(), Timestamp(2)).expect("applied again");
    let edges = log.history("s", Version(0), 10);
    assert_eq!(edges.len(), 2, "both observations land");
    let (activity, cause, version) = observed(&log);
    assert_eq!((activity, cause.as_ref(), version), (Activity::Idle, "hook", Version(edges[0].0 .0 + 1)), "written on the first");

    let (log, writer) = racing(Some(observe(Activity::Working, "screen")));
    let again = writer.apply("s", observe(Activity::Working, "hook"), &MemoryAgentSessionWorld::default(), Timestamp(2));
    assert_eq!(again.err(), Some(WriteError::Refused(AgentSessionRefusal::UnchangedActivity)), "decided against the first");
    assert_eq!(observed(&log).1.as_ref(), "screen");
}

// Behaviour (#4662): a moved read of another record still refuses the edge; only the resource's
// own moved read is taken again.
#[test]
fn an_edge_whose_read_of_another_record_moved_is_refused() {
    let (log, writer) = racing(None);
    let moved = ReadMoved { kind: "Message".into(), name: "m".into(), read: Some(Version(3)), now: Some(Version(4)) };
    *writer.log().refuse.lock().unwrap_or_else(PoisonError::into_inner) = Some(moved.clone());
    let refused = writer.apply("s", observe(Activity::Working, "hook"), &MemoryAgentSessionWorld::default(), Timestamp(2));
    let Err(WriteError::Log(error)) = refused else { panic!("not refused as a moved read: {refused:?}") };
    assert_eq!(error.moved(), Some(&moved));
    assert_eq!(writer.log().edges.load(Ordering::SeqCst), 1, "written once");
    assert!(log.history("s", Version(0), 10).is_empty());
}

// Behaviour (#4662): a create whose name another writer creates between its read and its write
// finds the record there, as it would have read after that write; the other writer's record stays.
#[test]
fn a_create_another_writer_makes_first_finds_the_record_there() {
    let log = Arc::new(MemoryLog::new());
    let other = Home::with_log("other", Racing::over(&log)).expect("valid declaration");
    let racing = Racing::over(&log);
    *racing.race.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(move || {
        other
            .create("s", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(1))
            .expect("the other writer's create");
    }));
    let writer = Home::with_log("writer", racing).expect("valid declaration");
    let created = writer.create("s", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(2));
    assert_eq!(created.err(), Some(WriteError::Exists("s".into())));
    assert_eq!(log.get("s").expect("the log reads").expect("the session").since(), Timestamp(1), "the first create stays");
}
