//! Message on the engine (#3317).
//!
//! [`MessagePrimitives`] is the new path's composition at one home: the
//! decided store, the engine inbox over it ([`SqliteInbox`]), the minimal
//! AgentSession records receipts are written on, and the observations the
//! Message gates read. Producers keep building their intents; the receiver
//! home's admission ([`MessagePrimitives::admit`]) maps an intent onto the
//! engine spec and enqueues it, so routing stays where the receiver-home
//! router already puts it. A turn's framing reads the records it names
//! through the engine's ports for their kinds ([`FramingRecords`]).

pub mod admission;
pub mod attention;
pub mod attentions;
pub mod awaiting;
pub mod crews;
pub mod framing;
pub mod held_roles;
pub mod inbox_view;
pub mod keyed_reads;
mod line;
mod moot;
pub mod outside;
mod phase_changes;
pub mod ports;
mod principal_roles;
pub mod records;
pub mod roles;
pub mod session_inbox;
pub mod sweep;
pub mod unconfirmed;
mod untaken;
pub mod view;

use flotilla_resources::launch_name::LaunchName;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

pub use self::framing::FramingRecords;
use self::{
    roles::{designated_fleet_roles, FleetRoles, FLEET_STORE, OPERATOR, TURN_RULES},
    view::{old_view, record_name},
};
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::{store::StoreError, stream::Service};
use flotilla_engine_store::{
    views::{Found, ViewRead, Views},
    StoreLog,
};
use flotilla_inbox::{
    sqlite::{BySubject, SqliteInbox, SubjectRule},
    ConsumerLog, ConsumerPort, InboxBackend, Observations, ReceiptScope, Supervision,
};
use flotilla_messaging::MessageResolution;
use flotilla_resources::convoy::engine::convoy_reference_address;
use flotilla_resources::{
    convoy_records::ConvoyRecords, lifecycle_reads::LifecycleReads, vessel_records::VesselRecords, Message as OldMessage,
    ReadResourceObject, ResourceError, ResourceObject, ResourceProvenance,
};
use flotilla_schema::{
    by::{asked, asking},
    By, Text,
};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record},
    reads::{self, carry},
    CreatedAt, Identity, Kind as StoredKind, ReadError, Ref, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{
            is_outside, AgentSession, AgentSessionLabel, AgentSessionRequest, AgentSessionSpec, AgentSessionState, MemoryAgentSessionWorld,
            Receive, SessionRequest,
        },
        consumer::{ConsumerKind, Receiver},
        convoy::ConvoyId,
        message::{
            Deliver, DropReason, Expectation, MemoryMessageWorld, Message, MessageLabel, MessageRef, MessageSpec, MessageState, Relation,
            Supersedes,
        },
        person::{self, Person},
        service::{self as service_machine, Service as ServiceMachine},
    },
    Home, Resource, Transport,
};
use flotilla_verbs::{Duplicate, SubjectTable, VerbRegistry};

/// The world the Message gates read at this home: a snapshot the delivery
/// adapter and admission keep current, and the home clock.
pub struct GateWorld {
    world: Mutex<MemoryMessageWorld>,
    clock: Arc<dyn flotilla_resources::Clock>,
}

impl GateWorld {
    pub fn new(clock: Arc<dyn flotilla_resources::Clock>) -> Self {
        Self { world: Mutex::new(MemoryMessageWorld::default()), clock }
    }

    /// Edit the observed world; the next gate reads the result.
    pub fn update<T>(&self, edit: impl FnOnce(&mut MemoryMessageWorld) -> T) -> T {
        edit(&mut self.world.lock().expect("gate world"))
    }
}

impl Observations for GateWorld {
    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }
    fn with_snapshot(&self, read: &mut dyn FnMut(&MemoryMessageWorld)) {
        read(&self.world.lock().expect("gate world"));
    }
}

/// Where the inbox sends a dead letter, the notice that a message was dropped undelivered: to the
/// operator of its sender's context, the person role `operator` in the sender's project, or under
/// the fleet for a sender in none, sent as turn-rules. A person's own message is not
/// dead-lettered to a person. The fleet's roles are learned on each sweep, the pass that drops
/// messages; none is sent before the first.
struct DeadLetters {
    keyed: Arc<keyed_reads::KeyedReads>,
    roles: std::sync::RwLock<Option<FleetRoles>>,
}

impl DeadLetters {
    fn new(keyed: Arc<keyed_reads::KeyedReads>) -> Self {
        Self { keyed, roles: std::sync::RwLock::default() }
    }

    fn learn(&self, roles: &FleetRoles) {
        *self.roles.write().expect("dead letter roles") = Some(roles.clone());
    }
}

impl Supervision for DeadLetters {
    fn supervisor(&self, sender: &Address) -> Option<Address> {
        let roles = self.roles.read().expect("dead letter roles");
        let roles = roles.as_ref()?;
        if roles.person_role_of(sender).is_some() {
            return None;
        }
        match sender.get(AddressKind::Project) {
            Some(project) => Address::project(project).and_then(|project| project.child(AddressKind::Role, OPERATOR.name)).ok(),
            None => roles.person(OPERATOR.name),
        }
    }
    fn system_sender(&self) -> Address {
        // Asked only after `supervisor` named one, so the roles are learned.
        let roles = self.roles.read().expect("dead letter roles");
        roles.as_ref().and_then(|roles| roles.address(TURN_RULES.name)).expect("turn-rules is a declared fleet role")
    }
    fn called(&self, inbox: &Address) -> Option<String> {
        let called = self.keyed.lifecycle().and_then(|reads| keyed_reads::party_called(reads.as_ref(), inbox));
        called.inspect_err(|error| tracing::debug!(%inbox, %error, "whom an undelivered message was to could not be read")).ok()
    }
}

pub use flotilla_resources::agent_activity::SCREEN_CAUSE;

/// How long a hook's activity stands over a screen read that disagrees.
pub const HOOK_STANDS_FOR: std::time::Duration = std::time::Duration::from_secs(120);

/// The minimal AgentSession records at this home (#3317): one per crew
/// launch, named by the launch (`<session>#<n>`), holding the receipts, read
/// from the store's views.
pub struct Sessions {
    home: Home<AgentSession, StoreLog>,
    /// The names of the Live records at this home, kept by its one writer: taken from the views
    /// when the home opens, then by each create and end. Who ends sessions reads this, not the
    /// whole kind.
    live: Mutex<LiveSessions>,
    /// How many connections each session flotilla did not start has open now (#5323), by name: it
    /// is attached while it has one. Held across each lookup, attach, detach and end of such a
    /// session, so a conversation coming back finds its session or makes one, never two.
    connections: Mutex<BTreeMap<String, usize>>,
    observed: tokio::sync::broadcast::Sender<SessionObserved>,
    _observed_held: rigging_alloc::held::Claim,
}

/// The thread a relaunch continues, and the earliest earlier launch of its crew identified with
/// it: the one whose launch wrote where the harness keeps the thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlierThread {
    pub thread: String,
    pub started_by: String,
    /// The newest earlier launch identified with it, and the home that launch is recorded at.
    pub last_run_by: String,
    pub last_run_at: String,
}

/// A crew's place in its convoy, the same wherever its vessels are leased.
#[derive(Clone, Copy, Debug)]
pub struct CrewSeat<'a> {
    pub convoy: &'a ConvoyId,
    pub role: &'a str,
    /// What its work's vessels are launches of.
    pub vessels: &'a str,
}

/// What this home's writer recorded of one of its sessions, as it recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionObserved {
    /// A session's harness and thread, as now observed.
    Identified,
    /// The session's activity changed to this.
    Activity(String, flotilla_state_machines::machines::agent_session::Activity),
}

/// The Live records' names, and how many records this home has created since it opened.
#[derive(Default)]
struct LiveSessions {
    names: BTreeSet<String>,
    created: u64,
}

/// How many observations a slow follower may fall behind by: more than the sessions one host runs at
/// once, each of which may be observed while the follower looks at one. An activity missed is not
/// told again.
const OBSERVATIONS: usize = 256;

impl Sessions {
    /// The sessions `home` holds, their Live names read from it. One this build cannot decode is not
    /// named: nothing ends it here.
    fn over(home: Home<AgentSession, StoreLog>) -> Result<Self, String> {
        let names = home.log().asked(|read| crews::sessions_in(read, home.log().home(), &[AgentSessionLabel::Live]));
        let names = names.map_err(|error| format!("AgentSession home: {error}"))?;
        let (observed, _observed_held) =
            rigging_alloc::held::made("session observations being told", || tokio::sync::broadcast::channel(OBSERVATIONS).0);
        Ok(Self {
            home,
            live: Mutex::new(LiveSessions { names: names.into_iter().collect(), created: 0 }),
            connections: Mutex::default(),
            observed,
            _observed_held,
        })
    }

    /// What this home records of its sessions' identities and activity from now on.
    pub fn observed(&self) -> tokio::sync::broadcast::Receiver<SessionObserved> {
        self.observed.subscribe()
    }

    /// The Live records at this home, and how many records it had created when they were read:
    /// a later create changes that count.
    pub fn live(&self) -> (u64, BTreeSet<String>) {
        let live = self.live.lock().expect("live sessions");
        (live.created, live.names.clone())
    }

    /// How many records this home has created since it opened.
    pub fn created(&self) -> u64 {
        self.live.lock().expect("live sessions").created
    }

    /// Creates the session's record from `request`, Live and detached, unless it exists.
    pub fn ensure(&self, name: &str, request: impl Into<SessionRequest>, now: Timestamp) -> Result<bool, String> {
        match self.home.create(name, request.into(), &MemoryAgentSessionWorld::default(), now) {
            Ok(_) => {}
            // It exists: created before this create read it, or by another writer after. One that did
            // not read as this home opened is named Live from now on, if it is.
            Err(flotilla_state_machines::WriteError::Exists(_)) => {
                let mut live = self.live.lock().expect("live sessions");
                if self.get(name)?.is_some_and(|session| session.state().end_reason().is_none()) {
                    live.names.insert(name.to_owned());
                }
                return Ok(false);
            }
            Err(error) => return Err(format!("AgentSession `{name}`: {error:?}")),
        }
        let mut live = self.live.lock().expect("live sessions");
        live.names.insert(name.to_owned());
        live.created += 1;
        Ok(true)
    }

    /// Creates crew `role`'s session aboard vessel launch `vessel` unless it exists, reading the
    /// vessel only then ([`session_request`]). Flotilla makes it itself, but for the first session
    /// of a seat a handoff added, which the session that handed over asked for
    /// ([`Self::seat_asker`]).
    pub fn ensure_crew(
        &self,
        name: &str,
        reads: &dyn LifecycleReads,
        vessel: Option<&str>,
        role: &str,
        now: Timestamp,
    ) -> Result<(), String> {
        if self.get(name)?.is_none() {
            let request = session_request(reads.vessels()?, vessel, role)?;
            let by = self.asker(reads, &request);
            asked(by, || self.ensure(name, request, now))?;
        }
        Ok(())
    }

    /// Who asked for the session `request` makes: [`Self::seat_asker`], or nobody where that does
    /// not read.
    fn asker(&self, reads: &dyn LifecycleReads, request: &AgentSessionRequest) -> By {
        let Ok(convoys) = reads.convoys() else { return By::Nobody };
        let asker = reads.vessels().and_then(|vessels| self.seat_asker(convoys, vessels, request));
        asker.unwrap_or_else(|error| {
            tracing::warn!(%error, role = %request.role, "the session that asked for this seat did not read; the session names no asker");
            By::Nobody
        })
    }

    /// Who asked for the seat `request` creates a session for (#4959): the live session of the seat
    /// it was added under, its parent, when this is the seat's first session here. Nobody for a seat
    /// admission created, and for a later session of the seat (a restart or a replacement).
    fn seat_asker(&self, convoys: &dyn ConvoyRecords, vessels: &dyn VesselRecords, request: &AgentSessionRequest) -> Result<By, String> {
        let Some(vessel) = &request.vessel else { return Ok(By::Nobody) };
        let Some(vessel) = vessels.find(&vessel.name)? else { return Ok(By::Nobody) };
        let Some(convoy) = convoys.get(&request.convoy.name, Some(&request.convoy.home))? else { return Ok(By::Nobody) };
        let parent = convoy.seats.get(vessel.work()).and_then(|roles| roles.get(&request.role)).and_then(|seat| seat.parent.clone());
        let Some((_, parent_role)) = parent else { return Ok(By::Nobody) };
        self.first_session_asker(&request.convoy, &request.role, &parent_role)
    }

    /// Who asked for the first session of seat `role` in `convoy`, added under the seat
    /// `parent_role`: the parent seat's live session, by its address, whether or not its harness has
    /// reported itself (#5123). Nobody once the seat has had a session here, or while the parent has
    /// no live one.
    pub fn first_session_asker(
        &self,
        convoy: &flotilla_state_machines::machines::convoy::ConvoyId,
        role: &str,
        parent_role: &str,
    ) -> Result<By, String> {
        let home = self.home.log().home();
        let parents = self.home.log().asked(|read| crews::live_parents(read, home, convoy, role, parent_role));
        let parents = parents.map_err(|error| format!("AgentSession home: {error}"))?;
        let parent = parents.iter().find_map(|parent| session_address(&convoy.home, &convoy.name, parent_role, parent));
        Ok(parent.map_or(By::Nobody, |parent| By::known(&parent)))
    }

    /// Ends a session whose terminal is gone, as observed.
    pub fn end(
        &self,
        name: &str,
        reason: flotilla_state_machines::machines::agent_session::EndReason,
        now: Timestamp,
    ) -> Result<(), String> {
        use flotilla_state_machines::machines::agent_session::{End, SessionEnd};
        let Some(session) = self.home.get(name).map_err(|error| format!("AgentSession `{name}`: {error}"))? else { return Ok(()) };
        if session.state().end_reason().is_some() {
            return Ok(());
        }
        let mut world = MemoryAgentSessionWorld::default();
        let observed = flotilla_state_machines::Ref::<SessionEnd>::new(name);
        world.ends.put(&observed, reason);
        self.home.apply_to(&session, End { reason, observed }, &world, now).map_err(|error| format!("AgentSession `{name}`: {error:?}"))?;
        self.live.lock().expect("live sessions").names.remove(name);
        Ok(())
    }

    /// A keyed hint for avoiding duplicate hook I/O. Observe's gate checks again, since another
    /// hook can win after this read.
    pub fn needs_observation(
        &self,
        name: &str,
        activity: flotilla_state_machines::machines::agent_session::Activity,
    ) -> Result<bool, String> {
        Ok(self.get(name)?.is_none_or(|session| {
            session.state().end_reason().is_none() && session.state().observation().is_none_or(|old| old.activity != activity)
        }))
    }

    /// Records only a real hook activity change on the session's record; repeated and late hooks
    /// write nothing.
    pub fn observe(
        &self,
        name: &str,
        activity: flotilla_state_machines::machines::agent_session::Activity,
        cause: String,
        now: Timestamp,
    ) -> Result<bool, String> {
        self.observe_stop(name, activity, cause, None, now)
    }

    /// [`Self::observe`], with the harness's own notice that it stopped the turn when the hook
    /// carried one (#4906): the same activity is written again when it brings a notice other than
    /// the one held.
    pub fn observe_stop(
        &self,
        name: &str,
        activity: flotilla_state_machines::machines::agent_session::Activity,
        cause: String,
        stop: Option<flotilla_state_machines::machines::agent_session::ObservedStop>,
        now: Timestamp,
    ) -> Result<bool, String> {
        use flotilla_state_machines::{
            machines::agent_session::{AgentSessionRefusal, Observe},
            WriteError,
        };
        match self.home.apply(name, Observe { activity, cause, stop }, &MemoryAgentSessionWorld::default(), now) {
            Ok(_) => {
                let _ = self.observed.send(SessionObserved::Activity(name.to_owned(), activity));
                Ok(true)
            }
            Err(WriteError::Refused(
                AgentSessionRefusal::UnchangedActivity | AgentSessionRefusal::StopHeld | AgentSessionRefusal::AlreadyEnded,
            )) => Ok(false),
            Err(error) => Err(format!("AgentSession `{name}`: {error:?}")),
        }
    }

    /// Whether `harness` and `thread_id` are not what the session's record holds: a keyed hint
    /// for keeping hooks' repeated identities off the writer, as [`Self::needs_observation`] is
    /// for their activity.
    pub fn needs_identity(&self, name: &str, harness: &str, thread_id: &str) -> Result<bool, String> {
        Ok(self
            .get(name)?
            .is_none_or(|session| session.state().end_reason().is_none() && session.state().identity() != Some((harness, thread_id))))
    }

    /// Records the session's harness and its thread id as observed: a thread the harness moves to
    /// within the session replaces the one before, and the same again writes nothing.
    pub fn identify(&self, name: &str, harness: &str, thread_id: &str, now: Timestamp) -> Result<bool, String> {
        use flotilla_state_machines::{
            machines::agent_session::{AgentSessionRefusal, Identify},
            WriteError,
        };
        let edge = Identify { harness: harness.to_owned(), thread_id: thread_id.to_owned() };
        match self.home.apply(name, edge, &MemoryAgentSessionWorld::default(), now) {
            Ok(_) => {
                let _ = self.observed.send(SessionObserved::Identified);
                Ok(true)
            }
            Err(WriteError::Refused(AgentSessionRefusal::AlreadyIdentified | AgentSessionRefusal::AlreadyEnded)) => Ok(false),
            Err(error) => Err(format!("AgentSession `{name}`: {error:?}")),
        }
    }

    /// Records activity read from the agent's screen, with cause [`SCREEN_CAUSE`].
    /// A hook reports the agent itself, so its observation stands over a screen
    /// read while it is younger than [`HOOK_STANDS_FOR`]; a screen read still
    /// records an idle agent working again, and an agent waiting on a person,
    /// which some harnesses' hooks (Codex) never report.
    pub fn observe_screen(
        &self,
        name: &str,
        activity: flotilla_state_machines::machines::agent_session::Activity,
        now: Timestamp,
    ) -> Result<bool, String> {
        use flotilla_state_machines::machines::agent_session::Activity;
        if let Some(session) = self.get(name)? {
            if let Some(old) = session.state().observation() {
                let from_hook = old.activity_cause != SCREEN_CAUSE;
                let fresh = now.since(old.activity_since) < HOOK_STANDS_FOR.as_micros() as i64;
                let screen_wins = activity == Activity::NeedsInput || (old.activity == Activity::Idle && activity == Activity::Working);
                if from_hook && fresh && !screen_wins {
                    return Ok(false);
                }
            }
        }
        self.observe(name, activity, SCREEN_CAUSE.to_owned(), now)
    }

    /// The thread of `harness` that the newest earlier launch of crew `launch`'s session was
    /// identified with, as its record holds it, Ended or Retired: what a relaunch continues. A
    /// session is named as its launch, `<session>#<n>`, so the earlier launches are the names its
    /// session prefixes with a lower number. A launch that never named its thread is passed over
    /// for the one before it; a crew with none starts afresh.
    pub fn earlier_thread(&self, launch: &str, harness: &str) -> Result<Option<EarlierThread>, String> {
        let Some(LaunchName { of: session, .. }) = LaunchName::parse(launch) else { return Ok(None) };
        self.earlier_thread_in(&[session.to_owned()], launch, harness)
    }

    /// [`Self::earlier_thread`] over the crew's sessions `lineage`, oldest first and ending with
    /// `launch`'s own: a crew relaunched on a new vessel launch in its convoy (#4957) runs a new
    /// session, named for that vessel launch, whose earlier ones are those of the work's earlier
    /// vessel launches. Every launch of an earlier session is earlier than `launch`.
    pub fn earlier_thread_in(&self, lineage: &[String], launch: &str, harness: &str) -> Result<Option<EarlierThread>, String> {
        let Some(LaunchName { of: session, number }) = LaunchName::parse(launch) else {
            return Ok(None);
        };
        let home = self.home.log().home();
        let mut identified: Vec<((usize, u64), String, String)> = Vec::new();
        for (order, of) in lineage.iter().enumerate() {
            let before = (of.as_str() == session).then_some(number);
            let threads = self.home.log().asked(|read| crews::threads_of_launches(read, home, of, before, harness));
            let threads = threads.map_err(|error| format!("AgentSession {of}#*: {error}"))?;
            identified.extend(threads.into_iter().map(|(n, name, thread)| ((order, n), name, thread)));
        }
        let Some((_, last, thread)) = identified.iter().max_by_key(|(at, _, _)| *at) else { return Ok(None) };
        let started_by = identified.iter().filter(|(_, _, other)| other == thread).min_by_key(|(at, _, _)| *at);
        Ok(started_by.map(|(_, name, _)| EarlierThread {
            thread: thread.clone(),
            started_by: name.clone(),
            last_run_by: last.clone(),
            last_run_at: home.to_owned(),
        }))
    }

    /// Records on session `name` its receipt for `message`, stored at another home.
    fn receive_from(&self, name: &str, message: &MessageRef, transport: Transport, now: Timestamp) -> Result<(), String> {
        let about = self.home.log().about_messages_at(&message.home);
        let home = Home::<AgentSession, _>::with_log(self.home.writer(), about).map_err(|error| format!("AgentSession home: {error:?}"))?;
        home.apply(name, Receive { message: message.name.to_string(), transport }, &MemoryAgentSessionWorld::default(), now)
            .map(drop)
            .map_err(|error| format!("{error:?}"))
    }

    /// One keyed read of a session; absence means no such record.
    pub fn get(&self, name: &str) -> Result<Option<Resource<AgentSession>>, String> {
        let held = self.home.get(name).map_err(|error| format!("AgentSession `{name}`: {error}"))?;
        Ok(held.map(|session| Resource::clone(&session)))
    }

    /// Refuses session `name` where its record is held here and this build cannot read it.
    fn readable(&self, name: &str) -> Result<(), Unregistered> {
        let Err(error) = self.home.get(name) else { return Ok(()) };
        let why = format!("AgentSession `{name}`: {error}");
        Err(match error.source().downcast_ref::<StoreError>() {
            Some(StoreError::Unreadable { .. }) => Unregistered::Unreadable(why),
            _ => Unregistered::Failed(why),
        })
    }

    /// The names of the Ended records at this home: the ones retirement waits on.
    pub fn ended(&self) -> Result<Vec<String>, String> {
        let ended = self.home.log().asked(|read| crews::sessions_in(read, self.home.log().home(), &[AgentSessionLabel::Ended]));
        ended.map_err(|error| format!("AgentSession home: {error}"))
    }

    /// The Ended record `name`, if this home holds one.
    pub fn ended_one(&self, name: &str) -> Result<Option<Resource<AgentSession>>, String> {
        Ok(self.get(name)?.filter(|session| session.label() == AgentSessionLabel::Ended))
    }

    /// The messages session `name` here has a receipt for, wherever each is stored, as `service`'s
    /// log holds them.
    pub fn received(&self, service: &Service, name: &str) -> Result<Vec<MessageRef>, StoreError> {
        let written = service.with_reader(|store| {
            let mut read = store.read()?;
            let id = read.resolve(<Resource<AgentSession> as StoredKind>::CODE, name, self.home.log().home())?;
            id.map(|id| read.written_about(id)).transpose()
        })?;
        let about = written.into_iter().flatten().filter_map(|event| event.about);
        Ok(about
            .filter(|about| about.kind == <Resource<Message> as StoredKind>::CODE)
            .map(|about| MessageRef::new(about.name.as_str(), about.home.as_str()))
            .collect())
    }

    /// The sessions here with a receipt for `message`, as `service`'s log holds them.
    pub fn receivers_here(&self, service: &Service, message: &MessageRef) -> Result<Vec<String>, String> {
        let home = self.home.log().home();
        let received = crews::receivers(service, self.home.log(), message)?;
        let here = received.into_iter().filter(|(receiver, _)| receiver.kind == ConsumerKind::AgentSession && *receiver.host == *home);
        Ok(here.map(|(receiver, _)| receiver.id.to_string()).collect())
    }

    /// Retires ended session `name` with the holds its home read: the log records why it retired,
    /// and the store keeps it.
    pub fn retire(&self, name: &str, holds: BTreeSet<String>, now: Timestamp) -> Result<SessionRetirement, String> {
        use flotilla_state_machines::{
            machines::agent_session::{AgentSessionRefusal, Holds, Retire},
            WriteError,
        };
        let Some(session) = self.home.get(name).map_err(|error| format!("AgentSession `{name}`: {error}"))? else {
            return Ok(SessionRetirement::Retired);
        };
        match session.label() {
            AgentSessionLabel::Ended => {}
            AgentSessionLabel::Live => return Ok(SessionRetirement::NotEnded),
            AgentSessionLabel::Retired => return Ok(SessionRetirement::Retired),
        }
        let reference = format!("{name}/holds");
        let mut world = MemoryAgentSessionWorld::default();
        world.holds.put(&flotilla_state_machines::Ref::<Holds>::new(reference.as_str()), holds);
        match self.home.apply_to(&session, Retire { holds: flotilla_state_machines::Ref::new(reference) }, &world, now) {
            Ok(_) => Ok(SessionRetirement::Retired),
            Err(WriteError::Refused(AgentSessionRefusal::Held(held))) => Ok(SessionRetirement::Held(held)),
            Err(error) => Err(format!("AgentSession `{name}`: {error:?}")),
        }
    }
}

/// What [`Sessions::retire`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionRetirement {
    /// It is Live.
    NotEnded,
    /// It ended, and these dependents still hold it.
    Held(BTreeSet<String>),
    /// It is retired.
    Retired,
}

/// What the session of crew `role` aboard vessel launch `vessel` is created with: it works for the
/// vessel's convoy.
pub fn session_request(vessels: &dyn VesselRecords, vessel: Option<&str>, role: &str) -> Result<AgentSessionRequest, String> {
    let vessel = vessel.ok_or("an agent's terminal is aboard no vessel")?;
    let vessel = vessels.find(vessel)?.ok_or_else(|| format!("vessel {vessel} is not read here"))?;
    Ok(AgentSessionRequest {
        convoy: Ref::new(vessel.convoy, vessel.convoy_home),
        role: role.to_owned(),
        vessel: Some(Ref::new(vessel.name, vessel.home)),
    })
}

/// Registers the session and message subject tables. An `agent_session` row (#4438) is addressed
/// as its role's session in its convoy,
/// `host:<convoy home>/convoy:<convoy>/role:<role>/session:<name>`, or, one flotilla did not start,
/// `host:<its home>/session:<name>` ([`outside_address`]); a session an earlier build created names
/// no convoy and has no address. A `message` row (#5002) is addressed by its own
/// name, the message's address under the inbox that receives it, so the message verbs take a
/// message as their subject.
///
/// The inbox lists messages too, so the message verbs are offered on its rows.
pub fn register_subjects(registry: &mut VerbRegistry) -> Result<(), Duplicate> {
    inbox_view::description().tables.into_iter().for_each(|table| registry.register_listing(table));
    registry.register_subject(SubjectTable {
        kind: AddressKind::Session.token(),
        table: "agent_session",
        address: |row| {
            let text = |field: &str| row(field).filter(|text| !text.is_empty());
            let name = text("resource.name")?;
            match text("convoy") {
                Some(convoy) => session_address(&text("convoy.home")?, &convoy, &text("role")?, &name),
                None => outside_address(&text("resource.home")?, &name),
            }
        },
        described: &[],
        parent: None,
    })?;
    registry.register_subject(SubjectTable {
        kind: AddressKind::Message.token(),
        table: "message",
        address: |row| row("resource.name")?.parse::<Address>().ok().filter(|address| address.kind() == AddressKind::Message),
        described: &[],
        parent: None,
    })
}

/// Session `name`'s address, as role `role`'s in convoy `convoy` at `home`.
pub fn session_address(home: &str, convoy: &str, role: &str, name: &str) -> Option<Address> {
    Address::root(AddressKind::Host, home)
        .and_then(|host| host.child(AddressKind::Convoy, convoy))
        .and_then(|convoy| convoy.child(AddressKind::Role, role))
        .and_then(|role| role.child(AddressKind::Session, name))
        .ok()
}

/// The address of session `name` at `home` when it is one flotilla did not start (#5323), which
/// acts for no role: `host:<home>/session:<name>`. It is that session's inbox too. None for a
/// session an earlier build created with no convoy.
pub fn outside_address(home: &str, name: &str) -> Option<Address> {
    let host = Address::root(AddressKind::Host, home).ok().filter(|_| is_outside(name))?;
    host.child(AddressKind::Session, name).ok()
}

/// The inbox's consumer port for one session: `Receive` on its own record.
struct SessionReceipts {
    sessions: Arc<Sessions>,
    name: String,
    scope: Option<ReceiptScope>,
}

impl ConsumerPort for SessionReceipts {
    fn receipt_scope(&self) -> Option<ReceiptScope> {
        self.scope.clone()
    }
    fn receive(&mut self, message: &str, transport: Transport, now: Timestamp) -> Result<(), flotilla_inbox::Error> {
        self.sessions
            .home
            .apply(&self.name, Receive { message: message.into(), transport }, &MemoryAgentSessionWorld::default(), now)
            .map(|_| ())
            .map_err(|error| flotilla_inbox::Error::Consumer(format!("{error:?}")))
    }
}

/// How the inbox table names the people a message is from or to, who are one party there: any
/// person may take what waits on another.
pub const PEOPLE: &str = "operator";

/// The person consumer of whoever takes a message and is not known by name. It is bound to every
/// person role's inbox, of every project and of the fleet, so what is sent there waits for a
/// person; whoever takes it is recorded by their own name.
pub const NOT_KNOWN: &str = "not-known";

/// The person consumers' records at this home (#3938), holding their receipts:
/// an acknowledgement or an answer, never a surface loading the message.
pub struct People {
    home: Home<Person, StoreLog>,
}

impl People {
    /// Creates the person's record, Active, unless it exists.
    pub fn ensure(&self, name: &str, now: Timestamp) -> Result<bool, String> {
        if self.get(name)?.is_some() {
            return Ok(false);
        }
        self.home.create(name, (), &(), now).map_err(|error| format!("Person `{name}`: {error:?}"))?;
        Ok(true)
    }

    /// One keyed read of a person's record; absence means no such record.
    pub fn get(&self, name: &str) -> Result<Option<Resource<Person>>, String> {
        let held = self.home.get(name).map_err(|error| format!("Person `{name}`: {error}"))?;
        Ok(held.map(|person| Resource::clone(&person)))
    }
}

/// The inbox's consumer port for one person: `Receive` on their own record.
struct PersonReceipts {
    people: Arc<People>,
    name: String,
    scope: Option<ReceiptScope>,
}

impl ConsumerPort for PersonReceipts {
    fn receipt_scope(&self) -> Option<ReceiptScope> {
        self.scope.clone()
    }
    fn receive(&mut self, message: &str, transport: Transport, now: Timestamp) -> Result<(), flotilla_inbox::Error> {
        self.people
            .home
            .apply(&self.name, person::Receive { message: message.into(), transport }, &(), now)
            .map(|_| ())
            .map_err(|error| flotilla_inbox::Error::Consumer(format!("{error:?}")))
    }
}

/// The records of this home's services (#3108), the daemon code that takes messages from an
/// inbox, holding their receipts: one per service, created when it first registers and kept
/// across restarts. Daemon code that consumes no inbox has none.
pub struct Services {
    home: Home<ServiceMachine, StoreLog>,
}

impl Services {
    /// Creates the service's record, Running, unless it exists.
    pub fn ensure(&self, name: &str, now: Timestamp) -> Result<bool, String> {
        if self.get(name)?.is_some() {
            return Ok(false);
        }
        self.home.create(name, (), &(), now).map_err(|error| format!("Service `{name}`: {error:?}"))?;
        Ok(true)
    }

    /// One keyed read of a service's record; absence means no such record.
    pub fn get(&self, name: &str) -> Result<Option<Resource<ServiceMachine>>, String> {
        let held = self.home.get(name).map_err(|error| format!("Service `{name}`: {error}"))?;
        Ok(held.map(|record| Resource::clone(&record)))
    }
}

/// What a gate's request to a service (an inspection, #3108) has come to, read from the
/// request's own Message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestAnswer {
    /// Not yet taken: the gate waits for the next change to the message.
    Waiting,
    /// The service took it: its receipt is written, after the records it wrote for it.
    Answered { receiver: Receiver },
    /// It will never be answered: dropped as undeliverable (the inbox stayed unbound), expired,
    /// superseded or withdrawn, or gone. The gate fails, never proceeds on older evidence.
    Dropped { reason: String },
    /// Its service could not do it, for the service's own reason; or it was taken, and settled
    /// with no receiver.
    Failed { reason: String },
}

/// Why a request to a service was not answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unanswered {
    /// Its inbox's home could not be reached: nothing was admitted, and nothing is learned of
    /// what it asked about until that home is heard again.
    Unreached { home: String, reason: String },
    /// It was dropped, or is gone: it says nothing of what it asked about.
    Dropped(String),
    /// Anything else.
    Failed(String),
    /// Admitted, and not answered yet: what it waits on (#4800). Asking again with the same key
    /// reads the same request; its record's next change is when to look again.
    Waiting(Box<Waiting>),
}

/// A request admitted to a service's inbox and not answered yet (#4800): which request, where it
/// is held, whose inbox it waits in, and what is known there of the service that answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The request's record name, as its home stores it.
    pub message: String,
    /// The home that holds the request: its inbox's.
    pub home: String,
    /// What it waits on, said for a person.
    pub reason: String,
}

/// A request to a service as admitted: its home, its record name there and its inbox.
struct Sent {
    home: String,
    message: String,
    inbox: Address,
}

impl Unanswered {
    /// The same, its reason put as `reword` puts it.
    fn reworded(self, reword: impl FnOnce(String) -> String) -> Self {
        match self {
            Self::Unreached { home, reason } => Self::Unreached { home, reason: reword(reason) },
            Self::Dropped(reason) => Self::Dropped(reword(reason)),
            Self::Failed(reason) => Self::Failed(reword(reason)),
            Self::Waiting(waiting) => Self::Waiting(Box::new(Waiting { reason: reword(waiting.reason), ..*waiting })),
        }
    }
}

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreached { reason, .. } | Self::Dropped(reason) | Self::Failed(reason) => f.write_str(reason),
            Self::Waiting(waiting) => f.write_str(&waiting.reason),
        }
    }
}

impl From<String> for Unanswered {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<&str> for Unanswered {
    fn from(reason: &str) -> Self {
        Self::Failed(reason.to_owned())
    }
}

impl RequestAnswer {
    /// The answer `state` gives to a request sent to a service.
    pub fn of(state: &MessageState) -> RequestAnswer {
        match state {
            MessageState::Pending => RequestAnswer::Waiting,
            MessageState::Dropped { reason: DropReason::Failed { detail }, .. } => RequestAnswer::Failed { reason: detail.to_string() },
            MessageState::Dropped { reason, .. } => RequestAnswer::Dropped { reason: format!("the request was dropped: {reason:?}") },
            MessageState::Awaiting { receiver, .. } | MessageState::Settled { receiver: Some(receiver), .. } => {
                RequestAnswer::Answered { receiver: receiver.clone() }
            }
            MessageState::Settled { receiver: None, .. } => RequestAnswer::Failed { reason: "the request settled with no receiver".into() },
        }
    }
}

/// The inbox's consumer port for one service: `Receive` on its own record.
struct ServiceReceipts {
    services: Arc<Services>,
    name: String,
    scope: Option<ReceiptScope>,
}

impl ConsumerPort for ServiceReceipts {
    fn receipt_scope(&self) -> Option<ReceiptScope> {
        self.scope.clone()
    }
    fn receive(&mut self, message: &str, transport: Transport, now: Timestamp) -> Result<(), flotilla_inbox::Error> {
        self.services
            .home
            .apply(&self.name, service_machine::Receive { message: message.into(), transport }, &(), now)
            .map(|_| ())
            .map_err(|error| flotilla_inbox::Error::Consumer(format!("{error:?}")))
    }
}

/// Who acknowledges or answers a message (#5002): a person, by name where they are known, a crew
/// session by its launch's name, which takes it with the AgentSession that launch declares, or a
/// session flotilla did not start by its address, which is its inbox (#5323).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Taker {
    Person(Option<String>),
    Crew { session: String },
    Outside { session: Address },
}

/// A crew session that ran a thread of its harness.
struct Ran {
    name: String,
    home: String,
    at: CreatedAt,
    thread: String,
}

/// The sessions of `seat`'s crew aboard its vessel's launches that ran a thread of `harness`.
fn threads_of(read: &impl EngineRead, seat: &CrewSeat<'_>, harness: &str) -> Result<Vec<Ran>, ReadError> {
    let mut threads = Vec::new();
    for session in read.walk(AgentSessionSpec::by_convoy(seat.convoy))? {
        let session = session?;
        let Some(vessel) = session.get(AgentSessionSpec::VESSEL)? else { continue };
        if session.get(AgentSessionSpec::ROLE)? != Some(seat.role) || LaunchName::launch_of(vessel.name) != seat.vessels {
            continue;
        }
        let recorded = session.datum(AgentSessionSpec::STATE, AgentSessionState::HARNESS)?;
        let thread = session.datum(AgentSessionSpec::STATE, AgentSessionState::THREAD_ID)?;
        if let Some(thread) = thread.filter(|_| recorded == Some(harness)) {
            threads.push(Ran {
                name: session.name().to_owned(),
                home: session.home().to_owned(),
                at: session.created()?.unwrap_or(CreatedAt(0)),
                thread: thread.to_owned(),
            });
        }
    }
    Ok(threads)
}

/// The newest session of `role`'s crew in `convoy` aboard one of `vessels`: its name and home.
pub fn newest_aboard(
    read: &impl EngineRead,
    convoy: &ConvoyId,
    role: &str,
    vessels: &BTreeSet<(String, String)>,
) -> Result<Option<(String, String)>, ReadError> {
    let mut newest: Option<(Option<CreatedAt>, (String, String))> = None;
    for session in read.walk(AgentSessionSpec::by_convoy(convoy))? {
        let session = session?;
        let vessel = session.get(AgentSessionSpec::VESSEL)?;
        let aboard = vessel.is_some_and(|vessel| vessels.iter().any(|(name, home)| (vessel.name, vessel.home) == (name, home)));
        if !aboard || session.get(AgentSessionSpec::ROLE)? != Some(role) {
            continue;
        }
        let created = session.created()?;
        if newest.as_ref().is_none_or(|(at, _)| created >= *at) {
            newest = Some((created, (session.name().to_owned(), session.home().to_owned())));
        }
    }
    Ok(newest.map(|(_, session)| session))
}

/// `text`, `field` of `record`, as the address it is.
pub fn address_in<K>(text: &str, record: &Record<K, impl HeldRecord>, field: &'static str) -> Result<Address, ReadError> {
    text.parse().map_err(|_| ReadError::Unreadable { record: record.identity(), field })
}

/// The replies homed at `home` to `message`, each with the inbox it is in.
pub fn replies_at(read: &impl EngineRead, message: &MessageRef, home: &str) -> Result<Vec<(MessageRef, Address)>, ReadError> {
    let mut replies = Vec::new();
    for reply in read.walk(MessageSpec::by_reply(message))? {
        let reply = reply?;
        if reply.home() == home {
            let inbox = address_in(reply.get(MessageSpec::INBOX)?.as_str(), &reply, "inbox")?;
            replies.push((MessageRef::new(reply.name(), home), inbox));
        }
    }
    Ok(replies)
}

/// The message of `inbox` delivered last and not dropped since: its name and home.
pub fn delivered_last(read: &impl EngineRead, inbox: &Address) -> Result<Option<(String, String)>, ReadError> {
    for message in read.walk_down(MessageSpec::delivered_by_inbox(inbox))? {
        let message = message?;
        if message.get(MessageSpec::STATE)? != MessageLabel::Dropped {
            return Ok(Some((message.name().to_owned(), message.home().to_owned())));
        }
    }
    Ok(None)
}

/// The message of `inbox` delivered last, after `after` when given, that a supervisor sent and no fleet
/// role did, as `by_role` tells its sender: its name and home. One dropped since is delivered after no
/// moment unless its receiver is kept.
pub fn last_guidance(
    read: &impl EngineRead,
    inbox: &Address,
    after: Option<chrono::DateTime<chrono::Utc>>,
    by_role: impl Fn(&Address) -> bool,
) -> Result<Option<(String, String)>, ReadError> {
    for message in read.walk_down(MessageSpec::delivered_by_inbox(inbox))? {
        let message = message?;
        if let Some(after) = after {
            let received = message.datum(MessageSpec::STATE, MessageState::RECEIVER.then(Receiver::KIND))?.is_some();
            let delivered = message.datum(MessageSpec::STATE, MessageState::DELIVERED_AT)?.and_then(|at| at.to_datetime());
            if !received || delivered.is_none_or(|delivered| delivered <= after) {
                return Ok(None);
            }
        }
        if message.get(MessageSpec::RELATION)? == Relation::Supervisor
            && !by_role(&address_in(message.get(MessageSpec::SENDER)?.as_str(), &message, "sender")?)
        {
            return Ok(Some((message.name().to_owned(), message.home().to_owned())));
        }
    }
    Ok(None)
}

/// Why a held launch's AgentSession is not registered as a consumer
/// ([`MessagePrimitives::register_held`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unregistered {
    /// Its launch declares no AgentSession.
    NoAgentSession,
    /// Its record cannot be created yet: its vessel is not read. Routing it again may.
    NotYet(String),
    /// Its record is there and this build cannot read it (#5339): the record's next change may read.
    Unreadable(String),
    /// Registering it failed.
    Failed(String),
}

impl std::fmt::Display for Unregistered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoAgentSession => f.write_str("its launch declares no agent session to take its receipts"),
            Self::NotYet(error) | Self::Unreadable(error) | Self::Failed(error) => f.write_str(error),
        }
    }
}

/// Why each inbox holding a message this build cannot read does.
#[derive(Default)]
struct UnreadInboxes {
    named: BTreeMap<String, String>,
    /// A message whose inbox does not read either may be in any.
    unknown: Option<String>,
}

impl UnreadInboxes {
    fn of(&self, inbox: &Address) -> Option<&String> {
        self.named.get(inbox.as_str()).or(self.unknown.as_ref())
    }
}

/// The new path at one home.
pub struct MessagePrimitives {
    home: String,
    service: Arc<Service>,
    inbox: SqliteInbox,
    sessions: Arc<Sessions>,
    people: Arc<People>,
    services: Arc<Services>,
    awaiting: Arc<awaiting::AwaitingReplies>,
    world: Arc<GateWorld>,
    /// Where the inbox sends its dead letters, from the fleet roles each sweep learns.
    dead_letters: Arc<DeadLetters>,
    consumers: Mutex<BTreeSet<Receiver>>,
    /// Taken to open or close a connection of a session flotilla did not start, so its inbox is
    /// bound exactly while it has one ([`outside`]).
    connecting: tokio::sync::Mutex<()>,
    receipts: StoreLog,
    charter_pass: Arc<tokio::sync::Mutex<()>>,
    bindings: Arc<dyn ports::RoleBindings>,
    conditions: Arc<dyn ports::ConditionReads>,
    /// The observers' freshness windows the conditions judge by, once installed.
    observation_staleness: Arc<std::sync::OnceLock<(std::time::Duration, std::time::Duration)>>,
    home_reads: std::sync::OnceLock<Arc<dyn ports::HomeReads>>,
    /// How a home is named to a person, once installed.
    host_names: std::sync::OnceLock<HostNames>,
    /// How the fleet names its people, once installed.
    person_names: std::sync::OnceLock<Arc<dyn ports::PersonNames>>,
    /// The messages this host holds back from each session here, each with why, by session.
    held_back: Mutex<BTreeMap<String, BTreeMap<MessageRef, String>>>,
    /// The messages handed to each connected session flotilla did not start that it has not
    /// received, by session ([`session_inbox`]).
    handed: Mutex<BTreeMap<Address, BTreeSet<String>>>,
    /// How a message reaches its inbox at another home, once installed.
    delivery: std::sync::OnceLock<Arc<dyn ports::Delivery>>,
    /// The records messages name, each read by its key; the ports read through them too.
    keyed: Arc<keyed_reads::KeyedReads>,
    /// Signalled after an attention here is raised, cleared or acknowledged, and after another
    /// home's Messages are applied.
    attention_changes: tokio::sync::broadcast::Sender<()>,
    /// Signalled after a person acknowledges an attention here.
    acknowledgements: tokio::sync::broadcast::Sender<()>,
    /// One follower of the Message log, shared by every reader woken by its commits.
    changes: flotilla_engine_store::watch::SharedChanges,
    /// The service roles this home serves, by inbox, and how each stands (#4800).
    served: Mutex<BTreeMap<Address, RoleState>>,
}

/// The name a person knows a home by: its host's, where this home holds it.
pub type HostNames = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// How a service role at this home stands (#4800), as its consumer says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleState {
    /// Its consumer takes its inbox's requests as they arrive.
    Serving,
    /// Its consumer stopped, for this reason: nothing here answers its inbox, and a request to it
    /// is refused.
    Ended(String),
}

impl MessagePrimitives {
    /// Opens the new path over `service`, homed at `home` (this daemon's
    /// node id, the home every follower names it by).
    pub fn open(
        home: &str,
        service: Arc<Service>,
        kinds: keyed_reads::MessageKinds,
        clock: Arc<dyn flotilla_resources::Clock>,
    ) -> Result<Self, String> {
        let open = awaiting::OpenAwaiting::open(&service)?;
        Self::open_over(home, service, kinds, clock, open)
    }

    /// [`Self::open`], its AwaitingReply writer keeping `open`, the store's one set of open
    /// records, which the daemon's other readers share.
    pub fn open_over(
        home: &str,
        service: Arc<Service>,
        kinds: keyed_reads::MessageKinds,
        clock: Arc<dyn flotilla_resources::Clock>,
        open: Arc<awaiting::OpenAwaiting>,
    ) -> Result<Self, String> {
        let store = service.store();
        let log = flotilla_engine_store::MessageLog::new(store);
        let receipts = log.consumers();
        let world = Arc::new(GateWorld::new(Arc::clone(&clock)));
        let keyed = Arc::new(keyed_reads::KeyedReads::new(home, Arc::clone(&service), kinds));
        let dead_letters = Arc::new(DeadLetters::new(Arc::clone(&keyed)));
        let inbox = SqliteInbox::open(home, log, world.clone(), Arc::clone(&dead_letters) as Arc<dyn Supervision>)
            .map_err(|error| error.to_string())?;
        service.carry_receipts(<Resource<AgentSession> as StoredKind>::CODE, Arc::new(crews::needs_receipts));
        let sessions =
            Arc::new(Sessions::over(Home::with_log(home, receipts.clone()).map_err(|error| format!("AgentSession home: {error:?}"))?)?);
        let people = Arc::new(People { home: Home::with_log(home, receipts.clone()).map_err(|error| format!("Person home: {error:?}"))? });
        let services =
            Arc::new(Services { home: Home::with_log(home, receipts.clone()).map_err(|error| format!("Service home: {error:?}"))? });
        let awaiting = Arc::new(awaiting::AwaitingReplies::over(home, &service, open)?);
        // Attentions homed elsewhere arrive with their homes' entries; their readers read again then.
        let attention_changes = tokio::sync::broadcast::channel(16).0;
        let replicated = attention_changes.clone();
        service.on_applied(Arc::new(move |kinds| {
            if kinds.contains(&<Resource<Message> as StoredKind>::CODE) {
                let _ = replicated.send(());
            }
        }));
        let changes =
            flotilla_engine_store::watch::SharedChanges::new(Arc::clone(&service), [<Resource<Message> as StoredKind>::CODE], "messages");
        let observation_staleness = Arc::new(std::sync::OnceLock::new());
        Ok(Self {
            home: home.to_owned(),
            changes,
            service,
            inbox,
            sessions,
            people,
            services,
            awaiting,
            world,
            dead_letters,
            consumers: Mutex::new(BTreeSet::new()),
            connecting: tokio::sync::Mutex::default(),
            receipts,
            charter_pass: Arc::default(),
            bindings: Arc::new(ports::RoleRouting { keyed: Arc::clone(&keyed) }),
            conditions: Arc::new(ports::RecordConditions {
                keyed: Arc::clone(&keyed),
                staleness: Arc::clone(&observation_staleness),
                clock: Arc::clone(&clock),
            }),
            observation_staleness,
            home_reads: std::sync::OnceLock::new(),
            host_names: std::sync::OnceLock::new(),
            person_names: std::sync::OnceLock::new(),
            held_back: Mutex::default(),
            handed: Mutex::default(),
            delivery: std::sync::OnceLock::new(),
            keyed,
            attention_changes,
            acknowledgements: tokio::sync::broadcast::channel(16).0,
            served: Mutex::new(BTreeMap::new()),
        })
    }

    /// Service role `inbox`'s consumer takes its requests here from now (#4800).
    pub fn role_serving(&self, inbox: &Address) {
        self.served.lock().expect("served roles").insert(inbox.clone(), RoleState::Serving);
    }

    /// Service role `inbox`'s consumer stopped for `reason` (#4800): a request to it is refused
    /// from now, and its consumer's last act is to drop those it holds with the same reason.
    pub fn role_ended(&self, inbox: &Address, reason: &str) {
        self.served.lock().expect("served roles").insert(inbox.clone(), RoleState::Ended(reason.to_owned()));
    }

    /// How service role `inbox` stands here; none when no consumer of it has started here.
    pub fn role_state(&self, inbox: &Address) -> Option<RoleState> {
        self.served.lock().expect("served roles").get(inbox).cloned()
    }

    pub fn home(&self) -> &str {
        &self.home
    }
    pub fn inbox(&self) -> &SqliteInbox {
        &self.inbox
    }
    pub fn sessions(&self) -> &Arc<Sessions> {
        &self.sessions
    }
    /// This home's person consumer records (#3938).
    pub fn people(&self) -> &Arc<People> {
        &self.people
    }
    /// This home's services' records (#3108).
    pub fn services(&self) -> &Arc<Services> {
        &self.services
    }
    /// This home's AwaitingReply records (#3587 layer 7).
    pub fn awaiting(&self) -> &Arc<awaiting::AwaitingReplies> {
        &self.awaiting
    }
    pub fn world(&self) -> &Arc<GateWorld> {
        &self.world
    }
    pub fn service(&self) -> &Arc<Service> {
        &self.service
    }

    /// The thread launch `launch` of the crew in `seat` continues, wherever it last ran:
    /// [`Sessions::earlier_thread_in`] at this home, or the thread of `harness` its newest launch
    /// at another home was identified with, when that launch is the later (#4960).
    pub fn earlier_thread(
        &self,
        seat: CrewSeat<'_>,
        lineage: &[String],
        launch: &str,
        harness: &str,
    ) -> Result<Option<EarlierThread>, String> {
        let here = self.sessions.earlier_thread_in(lineage, launch, harness)?;
        let views = Views::of(&self.service.store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        let state = views.in_place();
        let threads =
            threads_of(&state, &seat, harness).map_err(|error| format!("AgentSessions of convoy {}: {error}", seat.convoy.name))?;
        let elsewhere: Vec<_> = threads.into_iter().filter(|ran| ran.home != self.home).collect();
        let Some(newest) = elsewhere.iter().max_by_key(|ran| ran.at) else { return Ok(here) };
        if let Some(here) = &here {
            let last = state.get::<AgentSessionSpec>(&here.last_run_by, &self.home).map_err(|error| error.to_string())?;
            let last = last.map(|last| last.created()).transpose().map_err(|error| error.to_string())?.flatten();
            if last.is_some_and(|last| last >= newest.at) {
                return Ok(Some(here.clone()));
            }
        }
        // The thread's first launch is this home's, where it ran here before it moved.
        let started_here = here.filter(|here| here.thread == newest.thread).map(|here| here.started_by);
        let first = elsewhere.iter().filter(|ran| ran.thread == newest.thread).min_by_key(|ran| ran.at);
        Ok(Some(EarlierThread {
            thread: newest.thread.clone(),
            started_by: started_here.or_else(|| first.map(|ran| ran.name.clone())).unwrap_or_else(|| newest.name.clone()),
            last_run_by: newest.name.clone(),
            last_run_at: newest.home.clone(),
        }))
    }

    /// The newest AgentSession of `role`'s crew in `convoy` aboard one of `vessels`, each its name
    /// and home: the session's own name and home.
    pub fn newest_session(
        &self,
        convoy: &ConvoyId,
        role: &str,
        vessels: &BTreeSet<(String, String)>,
    ) -> Result<Option<(String, String)>, String> {
        let views = Views::of(&self.service.store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        newest_aboard(&views.in_place(), convoy, role, vessels).map_err(|error| format!("AgentSessions of convoy {}: {error}", convoy.name))
    }

    /// A tick for each commit after this call that writes a Message, this home's or one applied
    /// from another home's log, read from the log rather than by listing the messages.
    pub fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        self.changes.subscribe().map_err(|error| ResourceError::other(format!("Message changes: {error}")))
    }
    /// The inboxes each commit after this call that writes a Message wrote to, this home's or
    /// another's, read from the log: a message's name is its address, under its inbox's.
    pub fn inbox_changes(&self) -> Result<futures::stream::BoxStream<'static, flotilla_messaging::InboxChange>, ResourceError> {
        use futures::StreamExt;
        let kinds = [
            <Resource<Message> as StoredKind>::CODE,
            <Resource<flotilla_state_machines::machines::awaiting_reply::AwaitingReply> as StoredKind>::CODE,
        ];
        let watch = flotilla_engine_store::watch::EngineWatch::start(Arc::clone(&self.service), kinds)
            .map_err(|error| ResourceError::other(format!("Message inbox changes: {error}")))?;
        let open = Arc::clone(self.awaiting.open_records());
        Ok(futures::stream::unfold((watch, open), |(mut watch, open)| async move {
            loop {
                watch.woken().await;
                if let Some(change) = inbox_change(watch.take(), &open) {
                    return Some((change, (watch, open)));
                }
            }
        })
        .boxed())
    }
    /// The bindings port: who holds each role inbox, from today's role routing.
    pub fn bindings(&self) -> &Arc<dyn ports::RoleBindings> {
        &self.bindings
    }
    /// The conditions port: condition values over old-store records.
    pub fn conditions(&self) -> &Arc<dyn ports::ConditionReads> {
        &self.conditions
    }
    /// Installs the read of replica misses at their homes; the daemon reaches each home through
    /// its front door.
    pub fn install_home_reads(&self, reads: Arc<dyn ports::HomeReads>) -> Result<(), String> {
        self.home_reads.set(reads).map_err(|_| "home reads are already installed".to_owned())
    }

    /// The homes this host follows, as the installed home reads know them; none before they are.
    pub fn followed_homes(&self) -> std::collections::BTreeSet<String> {
        self.home_reads.get().map(|reads| reads.followed()).unwrap_or_default()
    }

    /// Installs how homes are named to a person; the composition root reads their Host records.
    pub fn install_host_names(&self, names: HostNames) -> Result<(), String> {
        self.host_names.set(names).map_err(|_| "the host names are already installed".to_owned())
    }

    /// How home `home` is named to a person.
    pub fn host_named(&self, home: &str) -> String {
        self.host_names.get().and_then(|names| names(home)).unwrap_or_else(|| home.to_owned())
    }

    /// Installs how the fleet names its people; until then everyone is their name.
    pub fn install_person_names(&self, names: Arc<dyn ports::PersonNames>) -> Result<(), String> {
        self.person_names.set(names).map_err(|_| "the people's names are already installed".to_owned())
    }

    fn person_names(&self) -> Arc<dyn ports::PersonNames> {
        self.person_names.get().map_or_else(|| Arc::new(ports::NamedByCharter) as Arc<dyn ports::PersonNames>, Arc::clone)
    }

    /// The person a charter means by `name`: as records say them, or `name` where nobody has it.
    pub fn person_named(&self, name: &str) -> String {
        self.person_names().typed(name).unwrap_or_else(|_| name.to_owned())
    }

    /// Says why this host holds `messages` back from session `session` here, in place of what it
    /// held back from it before.
    pub fn hold_back(&self, session: &str, messages: BTreeMap<MessageRef, String>) {
        let mut held = self.held_back.lock().expect("held back");
        match messages.is_empty() {
            true => held.remove(session),
            false => held.insert(session.to_owned(), messages),
        };
    }

    /// What a pending message waits for, where that is more than its consumer.
    fn waits_for(&self, read: &ViewRead, home: &str, created: CreatedAt, resource: &Resource<Message>) -> Option<String> {
        if *resource.state() != MessageState::Pending {
            return None;
        }
        let message = MessageRef::new(resource.name(), home);
        let held = self.held_back.lock().expect("held back").values().find_map(|held| held.get(&message).cloned());
        held.or_else(|| {
            self.waits_on_host(read, home, created, resource).unwrap_or_else(|error| {
                tracing::debug!(message_name = resource.name(), %error, "what a message waits for could not be read");
                None
            })
        })
    }

    /// `view`, of `resource` stored at `home`, saying what it waits for.
    fn saying_what_it_waits_for(
        &self,
        read: &ViewRead,
        home: &str,
        created: CreatedAt,
        resource: &Resource<Message>,
        mut view: ResourceObject<OldMessage>,
    ) -> ReadResourceObject<OldMessage> {
        if let (Some(why), Some(status)) = (self.waits_for(read, home, created, resource), view.status.as_mut()) {
            status.reason = Some(why);
        }
        ReadResourceObject { object: view, provenance: self.provenance(home) }
    }

    /// Installs the delivery of messages to other homes; the daemon's server owns the way there.
    pub fn install_delivery(&self, delivery: Arc<dyn ports::Delivery>) -> Result<(), String> {
        self.delivery.set(delivery).map_err(|_| "the delivery is already installed".to_owned())
    }

    /// Admits the Message `document` at `home`, another home, through the installed delivery.
    pub async fn deliver(
        &self,
        home: &str,
        namespace: &str,
        document: serde_json::Value,
    ) -> Result<flotilla_messaging::Admitted, ports::Undelivered> {
        let delivery =
            self.delivery.get().ok_or_else(|| ports::Undelivered::Unreachable("no delivery to another home is installed".into()))?;
        delivery.admit(home, namespace, document).await
    }

    /// Installs the engine's convoy, vessel and terminal session reads; the composition root owns them.
    pub fn install_lifecycle_reads(&self, reads: Arc<dyn flotilla_resources::lifecycle_reads::LifecycleReads>) -> Result<(), String> {
        self.keyed.install_lifecycle(reads)
    }

    /// Installs the engine's record ports, once, during composition.
    pub fn install_record_ports(&self, ports: keyed_reads::RecordPorts) -> Result<(), String> {
        self.keyed.install_records(ports)
    }

    /// Installs the change-request and issue observers' freshness windows the conditions judge
    /// by, once, during composition.
    pub fn install_observation_staleness(&self, change_request: std::time::Duration, issue: std::time::Duration) -> Result<(), String> {
        self.observation_staleness.set((change_request, issue)).map_err(|_| "the observation windows are already installed".to_owned())
    }

    /// The freshness windows the conditions judge by: the installed ones, else
    /// [`ports::UNINSTALLED_STALENESS`].
    pub fn observation_staleness(&self) -> (std::time::Duration, std::time::Duration) {
        self.observation_staleness.get().copied().unwrap_or((ports::UNINSTALLED_STALENESS, ports::UNINSTALLED_STALENESS))
    }

    /// The keyed reads of the records messages name.
    pub fn keyed_reads(&self) -> &Arc<keyed_reads::KeyedReads> {
        &self.keyed
    }

    /// Runs `spell` on the records it names, each read by its key: a lookup
    /// `records` does not hold asks for its record, the asked records are read, and `spell`
    /// runs again, until it asks for nothing it has not had. `records` keeps what was read, so
    /// a later spelling over the same records reads only what is new to it.
    pub async fn spell<T>(&self, records: &mut FramingRecords, mut spell: impl FnMut(&FramingRecords) -> T) -> Result<T, ResourceError> {
        loop {
            let spelled = spell(records);
            let asked = records.take_asked();
            if asked.is_empty() {
                return Ok(spelled);
            }
            records.read(&self.keyed, asked).await.map_err(ResourceError::other)?;
        }
    }

    /// The records a turn's framing reads, none read yet, naming people as the fleet does.
    pub fn framing_records(&self, namespace: &str) -> FramingRecords {
        FramingRecords::empty(namespace, self.person_names())
    }

    /// `resources`, each with when it was created, in the old shape, each read on the records it
    /// names.
    pub async fn old_views(
        &self,
        namespace: &str,
        roles: &FleetRoles,
        resources: &[(CreatedAt, Resource<Message>)],
    ) -> Result<Vec<Result<ResourceObject<OldMessage>, String>>, ResourceError> {
        let mut records = self.framing_records(namespace);
        let views = self
            .spell(&mut records, |records| {
                resources.iter().map(|(created, resource)| old_view(resource, *created, namespace, roles, records)).collect()
            })
            .await?;
        reads::converted(<Resource<Message> as StoredKind>::KIND, resources.len());
        Ok(views)
    }

    /// When each of `messages`, held with its home, was created, read by its identity.
    fn created_of(&self, messages: &[(String, Resource<Message>)]) -> Result<Vec<CreatedAt>, ResourceError> {
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        messages
            .iter()
            .map(|(home, message)| {
                let held =
                    read.held(Resource::<Message>::CODE, message.name(), home).map_err(|error| ResourceError::other(error.to_string()))?;
                let held = held.ok_or_else(|| {
                    let identity = Identity { kind: Resource::<Message>::CODE, name: message.name().to_owned(), home: home.clone() };
                    ResourceError::other(StoreError::NotCreated { identity }.to_string())
                })?;
                Ok(held.created_at)
            })
            .collect()
    }

    /// The message `id` held here: the inbox reads the store only for one it does not hold.
    pub async fn message(&self, id: &str) -> Result<Option<Resource<Message>>, ResourceError> {
        self.inbox.get_async(id).await.map_err(|error| ResourceError::other(error.to_string()))
    }

    /// The consumer identity of a crew session's record at this home.
    pub fn consumer(&self, session: &str) -> Receiver {
        Receiver { kind: ConsumerKind::AgentSession, id: session.into(), host: self.home.as_str().into() }
    }

    /// Whether crew session `session` is registered as a consumer here.
    pub fn registered(&self, session: &str) -> bool {
        self.consumers.lock().expect("consumers").contains(&self.consumer(session))
    }

    /// Registers a crew session as a consumer: its record exists, created from `request`, and the
    /// inbox writes its receipts there.
    pub async fn register(&self, session: &str, request: AgentSessionRequest, now: Timestamp) -> Result<Receiver, String> {
        let consumer = self.consumer(session);
        // Registered consumers already have their record; skip the blocking hop and the
        // session home's lock, which the Message loop would otherwise take per holder per pass.
        if self.registered(session) {
            return Ok(consumer);
        }
        let sessions = Arc::clone(&self.sessions);
        let name = session.to_owned();
        // A SQLite write: off the async workers.
        tokio::task::spawn_blocking(carry(move || sessions.ensure(&name, request, now))).await.map_err(|error| error.to_string())??;
        self.register_receipts(session, &consumer).await?;
        Ok(consumer)
    }

    /// Registers a crew session whose record exists as a consumer, as one whose launch ended before
    /// this daemon started is not when it was never held here.
    pub async fn register_recorded(&self, session: &str) -> Result<Receiver, String> {
        let consumer = self.consumer(session);
        self.register_receipts(session, &consumer).await?;
        Ok(consumer)
    }

    /// Has the inbox write the receipts of `consumer`, session `session`, on that session's record.
    async fn register_receipts(&self, session: &str, consumer: &Receiver) -> Result<(), String> {
        if self.consumers.lock().expect("consumers").insert(consumer.clone()) {
            let port =
                SessionReceipts { sessions: Arc::clone(&self.sessions), name: session.to_owned(), scope: self.receipts.receipt_scope() };
            if let Err(error) = self.inbox.register_async(consumer.clone(), port).await {
                self.consumers.lock().expect("consumers").remove(consumer);
                return Err(error.to_string());
            }
        }
        Ok(())
    }

    /// Lets go of ended crew session `session` as a consumer: it takes no more receipts.
    pub async fn unregister(&self, session: &str) -> Result<(), String> {
        let consumer = self.consumer(session);
        self.inbox.unregister_async(consumer.clone()).await.map_err(|error| error.to_string())?;
        self.consumers.lock().expect("consumers").remove(&consumer);
        Ok(())
    }

    /// Registers person `name`'s consumer, or [`NOT_KNOWN`]'s: its record exists, and the inbox
    /// writes its receipts there.
    pub async fn register_person(&self, name: Option<&str>, now: Timestamp) -> Result<Receiver, String> {
        let name = name.unwrap_or(NOT_KNOWN);
        let consumer = Receiver { kind: ConsumerKind::Person, id: name.into(), host: self.home.as_str().into() };
        // Registered consumers already have their record; skip the blocking hop.
        if self.consumers.lock().expect("consumers").contains(&consumer) {
            return Ok(consumer);
        }
        let (people, owned) = (Arc::clone(&self.people), name.to_owned());
        // A SQLite write: off the async workers.
        tokio::task::spawn_blocking(carry(move || people.ensure(&owned, now))).await.map_err(|error| error.to_string())??;
        if self.consumers.lock().expect("consumers").insert(consumer.clone()) {
            let port = PersonReceipts { people: Arc::clone(&self.people), name: name.to_owned(), scope: self.receipts.receipt_scope() };
            if let Err(error) = self.inbox.register_async(consumer.clone(), port).await {
                self.consumers.lock().expect("consumers").remove(&consumer);
                return Err(error.to_string());
            }
        }
        Ok(consumer)
    }

    /// The consumer identity of service `name` at this home (#3108).
    pub fn service_receiver(&self, name: &str) -> Receiver {
        Receiver { kind: ConsumerKind::Service, id: name.into(), host: self.home.as_str().into() }
    }

    /// Registers service `name` as a consumer (#3108): its record exists, and the inbox writes
    /// its receipts there. It fills roles through ordinary bindings; other homes address the
    /// role, never the record.
    pub async fn register_service(&self, name: &str, now: Timestamp) -> Result<Receiver, String> {
        let consumer = self.service_receiver(name);
        // Registered consumers already have their record; skip the blocking hop.
        if self.consumers.lock().expect("consumers").contains(&consumer) {
            return Ok(consumer);
        }
        let services = Arc::clone(&self.services);
        let owned = name.to_owned();
        // A SQLite write: off the async workers.
        tokio::task::spawn_blocking(carry(move || services.ensure(&owned, now))).await.map_err(|error| error.to_string())??;
        if self.consumers.lock().expect("consumers").insert(consumer.clone()) {
            let port =
                ServiceReceipts { services: Arc::clone(&self.services), name: name.to_owned(), scope: self.receipts.receipt_scope() };
            if let Err(error) = self.inbox.register_async(consumer.clone(), port).await {
                self.consumers.lock().expect("consumers").remove(&consumer);
                return Err(error.to_string());
            }
        }
        Ok(consumer)
    }

    /// What request `message`, homed here, sent to a service has come to (#3108). A request
    /// that is gone has failed.
    pub async fn request_answer(&self, message: &str) -> Result<RequestAnswer, String> {
        Ok(match self.inbox.get_async(message).await.map_err(|error| error.to_string())? {
            Some(message) => RequestAnswer::of(message.state()),
            None => RequestAnswer::Dropped { reason: format!("request `{message}` is gone") },
        })
    }

    /// Asks the checkout inspector at `home` to inspect checkout `checkout` afresh, reading its
    /// branch's remote ref, and waits for its answer (#3108): a CheckoutInspection request to
    /// `host:<home>/role:checkout-inspector` from the teardown role, about
    /// `host:<home>/checkout:<checkout>`. Answered, the inspection is on the checkout's launch.
    /// A request that will never be answered fails.
    pub async fn inspect_checkout(&self, namespace: &str, home: &str, checkout: &str) -> Result<(), Unanswered> {
        let subject = Address::root(AddressKind::Host, home)
            .and_then(|host| host.child(AddressKind::Checkout, checkout))
            .map_err(|error| format!("checkout {checkout} at {home} has no address: {error}"))?;
        let body = flotilla_messaging::IntentRequest::CheckoutInspection { remote: true };
        self.ask(namespace, home, roles::checkout_inspector(home)?, subject, body, None)
            .await
            .map_err(|unanswered| unanswered.reworded(|reason| format!("checkout {checkout}'s inspection at {home} failed: {reason}")))
    }

    /// Asks the forge observer at `owner`, the home that observes `repository`'s change requests,
    /// to look for a change request from `branch` of it (#3108): a ChangeRequestBranch request to
    /// `host:<owner>/role:forge-observer` from the teardown role, about the repository. `asking`
    /// names the question for whoever asks it, so asking it again is the request already admitted.
    /// Answered, what it found is on the change requests' records, read through their `by_branch`
    /// index. While the FleetDesignation is missing or invalid the request waits for it, as
    /// message delivery does: a checkout's branch validation then goes on once it is designated.
    ///
    /// It does not wait for the answer (#4800): a request admitted and not answered yet is
    /// [`Unanswered::Waiting`], naming the request, where it is held and what is known there of
    /// the observer that answers it. Asking again once that request's record changes reads its
    /// answer. A request whose observer stopped is dropped by it, or refused, with its reason.
    pub async fn observe_branch(
        &self,
        namespace: &str,
        owner: &str,
        repository: &Address,
        branch: &str,
        asking: &str,
    ) -> Result<(), Unanswered> {
        let looked_up = async {
            self.designated_roles(namespace).await?;
            let body = flotilla_messaging::IntentRequest::ChangeRequestBranch { branch: branch.to_owned() };
            let key = format!("branch\0{repository}\0{branch}\0{asking}");
            let sent = self.send(namespace, owner, roles::forge_observer(owner)?, repository.clone(), body, Some(key)).await?;
            match self.answer_at(&sent.home, &sent.message)? {
                Some(RequestAnswer::Answered { .. }) => Ok(()),
                Some(RequestAnswer::Dropped { reason }) => Err(Unanswered::Dropped(reason)),
                Some(RequestAnswer::Failed { reason }) => Err(Unanswered::Failed(reason)),
                held => Err(Unanswered::Waiting(Box::new(self.waiting(sent, held.is_some())))),
            }
        };
        looked_up.await.map_err(|unanswered| match unanswered {
            waiting @ Unanswered::Waiting(_) => waiting,
            unanswered => unanswered.reworded(|reason| format!("branch {branch} of {repository} could not be looked up: {reason}")),
        })
    }

    /// What request `sent`, not answered yet, waits on, as this home knows it (#4800). A request
    /// held here names how its service role stands here; one held at another home is known only
    /// by its record, `recorded` once that home's log has brought it.
    fn waiting(&self, sent: Sent, recorded: bool) -> Waiting {
        let Sent { home, message, inbox } = sent;
        let state = if home == self.home {
            match self.role_state(&inbox) {
                Some(RoleState::Serving) => "its consumer here is serving and has not answered it".to_owned(),
                Some(RoleState::Ended(reason)) => format!("its consumer here stopped: {reason}"),
                None => "no consumer of it has started here".to_owned(),
            }
        } else if recorded {
            format!("{home} holds it and has not answered it")
        } else {
            format!("{home} admitted it, and its record has not reached this home yet")
        };
        let reason = format!("request {message} waits in {inbox} at {home}: {state}");
        Waiting { message, home, reason }
    }

    /// The fleet roles once the FleetDesignation is designated: while it is missing or invalid,
    /// this waits on its record's changes.
    async fn designated_roles(&self, namespace: &str) -> Result<FleetRoles, String> {
        if let Ok(roles) = self.roles_or_wait(namespace).await? {
            return Ok(roles);
        }
        let mut changes =
            self.keyed.kinds().designations.changes().await.map_err(|error| format!("follow the FleetDesignation: {error}"))?;
        loop {
            // Read after following, so a designation made in between is not missed.
            if let Ok(roles) = self.roles_or_wait(namespace).await? {
                return Ok(roles);
            }
            futures::StreamExt::next(&mut changes).await.ok_or("the FleetDesignation's changes ended")?;
        }
    }

    /// Sends `body` about `subject` to the service inbox `inbox` at `home` as the teardown role,
    /// and waits for its answer: the request as `home` writes it, read here at each commit of a
    /// Message. The request is named by `key`, so asking again is the request already admitted;
    /// with none, each ask is a request of its own. The error is why it was not answered. A
    /// request its service's consumer stopped before answering is dropped by it with the reason
    /// (#4800), which ends the wait.
    async fn ask(
        &self,
        namespace: &str,
        home: &str,
        inbox: Address,
        subject: Address,
        body: flotilla_messaging::IntentRequest,
        key: Option<String>,
    ) -> Result<(), Unanswered> {
        use futures::StreamExt;
        // Followed before the request is sent, so its answer cannot be missed.
        let mut changes = self.changes.subscribe().map_err(|error| format!("follow the Message changes: {error}"))?;
        let Sent { home: admitted, message, .. } = self.send(namespace, home, inbox, subject, body, key).await?;
        loop {
            match self.answer_at(&admitted, &message)? {
                Some(RequestAnswer::Answered { .. }) => return Ok(()),
                Some(RequestAnswer::Dropped { reason }) => return Err(Unanswered::Dropped(reason)),
                Some(RequestAnswer::Failed { reason }) => return Err(Unanswered::Failed(reason)),
                // Admitted at another home, it is here once that home's log is.
                Some(RequestAnswer::Waiting) | None => {}
            }
            changes.next().await.ok_or_else(|| format!("the Message changes ended before request `{message}` was answered"))?;
        }
    }

    /// Sends `body` about `subject` to the service inbox `inbox` at `home` as the teardown role:
    /// the request as admitted, named by `key` so that sending again is the request already
    /// admitted; with none, each send is a request of its own.
    async fn send(
        &self,
        namespace: &str,
        home: &str,
        inbox: Address,
        subject: Address,
        body: flotilla_messaging::IntentRequest,
        key: Option<String>,
    ) -> Result<Sent, Unanswered> {
        let roles = self.roles(namespace).await?;
        let sender = roles.address("teardown").ok_or("the teardown role is not declared")?;
        let key = key.unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let name = flotilla_inbox::keyed_id(&inbox, &sender, &key);
        let mut intent = flotilla_messaging::Intent::new(sender, inbox.clone(), flotilla_resources::MessageRelation::System, "");
        // The request's own name is the revision it is about, so another question about the same
        // subject neither replaces it nor is suppressed by it.
        let revision = flotilla_address::Revision::new(name.clone()).map_err(|error| error.to_string())?;
        intent.references.push(flotilla_messaging::IntentReference::subject(subject, revision));
        intent.request = Some(body);
        let admitted = if home == self.home {
            self.admit(&name, &intent).await.map_err(|error| error.to_string())?
        } else {
            self.deliver(home, namespace, message_document(namespace, &name, &intent)).await.map_err(|undelivered| match undelivered {
                ports::Undelivered::Unreachable(reason) => Unanswered::Unreached { home: home.to_owned(), reason },
                ports::Undelivered::Refused(reason) => Unanswered::Failed(format!("its home refused it: {reason}")),
            })?
        };
        let message = Address::message(&inbox, &admitted.record).map_err(|error| error.to_string())?.as_str().to_owned();
        Ok(Sent { home: admitted.home, message, inbox })
    }

    /// What request `message`, homed at `home`, has come to as this home holds it; none while
    /// this home holds none.
    fn answer_at(&self, home: &str, message: &str) -> Result<Option<RequestAnswer>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let held = read.get::<Resource<Message>>(message, home).map_err(|error| error.to_string())?;
        Ok(held.map(|message| RequestAnswer::of(message.state())))
    }

    /// A service here could not do what request `message` asked, for `reason` (#3108, #4478): it
    /// publishes the delivery failure, the evidence a failed drop needs, and drops the request
    /// with the service's reason, so its sender's wait fails with that reason instead of reading
    /// what is not there. A request that ended meanwhile is left as it ended.
    pub async fn fail_request(&self, message: &str, reason: &str) -> Result<(), String> {
        self.fail(message, reason).await
    }

    async fn fail(&self, message: &str, reason: &str) -> Result<(), String> {
        let failure = flotilla_state_machines::Ref::new(message);
        self.world.update(|world| world.delivery_failure.put(&failure, ()));
        let dropped = self.inbox.drop(message, DropReason::Failed { detail: reason.into() }).await;
        self.world.update(|world| world.delivery_failure.remove(&failure));
        match dropped {
            Err(error) if !sweep::already_ended(&error) => Err(error.to_string()),
            _ => Ok(()),
        }
    }

    /// Every person role's inbox in `namespace` (#3938): each person role
    /// under the fleet and under every declared project, and each role a
    /// project's charter declares a principal holds. A convoy with no project
    /// is addressed under its namespace, so the namespace counts as one. The
    /// person consumer is bound to all of them. The projects' inboxes are held,
    /// followed from the Projects' changes: no Project is listed.
    pub async fn person_inboxes(&self, namespace: &str) -> Result<BTreeSet<Address>, String> {
        let roles = self.roles(namespace).await?;
        let mut inboxes: BTreeSet<Address> = roles::PERSON_ROLES.iter().filter_map(|role| roles.person(role.name)).collect();
        inboxes.extend(
            principal_roles::inboxes(&*self.keyed.kinds().project_declarations, namespace).await.map_err(|error| error.to_string())?,
        );
        Ok(inboxes)
    }

    /// The inbox messages to `receiver`, an old address, are admitted to. The address alone and
    /// the fleet roles name it: no other record is read.
    pub async fn inbox_for(&self, namespace: &str, receiver: &str) -> Result<Address, String> {
        self.roles(namespace).await?.inbox(receiver)
    }

    /// The message a person names by its old record name, by its exact identity in each person
    /// role's inbox: its id and home, or `None` when no such inbox holds it. A name in more than
    /// one of those inboxes is refused, naming them, rather than one picked.
    pub async fn locate_for_person(&self, namespace: &str, record: &str) -> Result<Option<(String, String)>, String> {
        let mut found = Vec::new();
        for inbox in self.person_inboxes(namespace).await? {
            if let Some(located) = self.locate_in(&inbox, record)? {
                found.push((inbox, located));
            }
        }
        match found.len() {
            0 => Ok(None),
            1 => Ok(Some(found.remove(0).1)),
            _ => {
                let inboxes: Vec<String> = found.iter().map(|(inbox, _)| inbox.to_string()).collect();
                Err(format!(
                    "message `{record}` is in more than one person role's inbox ({}), so which one is meant is unknown",
                    inboxes.join(", ")
                ))
            }
        }
    }

    async fn person_message(&self, namespace: &str, record: &str) -> Result<(String, String), String> {
        self.locate_for_person(namespace, record)
            .await?
            .ok_or_else(|| format!("message `{record}` is in no person role's inbox in this home's replica"))
    }

    /// Where an answer to message `message` goes, read before anyone takes it (#5060): see
    /// [`attention::answer_receiver`]. A message that cannot be answered is refused here, so it is
    /// not taken and stays waiting.
    pub async fn answer_receiver(&self, namespace: &str, message: &Address) -> Result<Address, String> {
        let inbox =
            message.parent().filter(|_| message.kind() == AddressKind::Message).ok_or_else(|| format!("`{message}` is not a message"))?;
        let located = self.locate_in(&inbox, message.name())?;
        self.answer_receiver_at(namespace, message.as_str(), located).await
    }

    /// The standing convoy message `message` offers to relaunch: see
    /// [`attention::drifted_convoy`]. Refused when it is no such message.
    pub async fn drifted_convoy(&self, namespace: &str, message: &Address) -> Result<Address, String> {
        let inbox =
            message.parent().filter(|_| message.kind() == AddressKind::Message).ok_or_else(|| format!("`{message}` is not a message"))?;
        let told = self.stored_at(message.as_str(), self.locate_in(&inbox, message.name())?)?;
        let roles = self.roles(namespace).await?;
        let convoy = attention::drifted_convoy(&roles, told.spec());
        convoy.cloned().ok_or_else(|| format!("message `{message}` tells of no standing role running with old settings"))
    }

    /// The message `named` at `located`, its record name and home.
    fn stored_at(&self, named: &str, located: Option<(String, String)>) -> Result<Resource<Message>, String> {
        let absent = || format!("message `{named}` is not in this home's replica");
        let (id, home) = located.ok_or_else(absent)?;
        let (_, _, stored) = self.load_at(id, home).map_err(|error| error.to_string())?.ok_or_else(absent)?;
        Ok(stored)
    }

    async fn answer_receiver_at(&self, namespace: &str, named: &str, located: Option<(String, String)>) -> Result<Address, String> {
        let original = self.stored_at(named, located)?;
        let roles = self.roles(namespace).await?;
        attention::answer_receiver(&roles, original.spec()).map_err(|why| format!("message `{named}` cannot be answered: {why}"))
    }

    /// Message `message` acknowledged by `taker` (#5002): a person, for a message in one of the
    /// person roles' inboxes, or a crew session, for one in an inbox that session holds here (its
    /// seat, or the project's standing role it holds). The receipt is the taker's own, then the
    /// message's deliver, which settles one expecting nothing and leaves one expecting a reply
    /// awaiting it; a message the taker already took is acknowledged as it is. A crew whose seat took it through an earlier session took it too.
    pub async fn acknowledge_as(&self, namespace: &str, message: &Address, taker: &Taker) -> Result<Resource<Message>, String> {
        let inbox =
            message.parent().filter(|_| message.kind() == AddressKind::Message).ok_or_else(|| format!("`{message}` is not a message"))?;
        let located = self.locate_in(&inbox, message.name())?.ok_or_else(|| format!("message `{message}` is not in this home's replica"));
        match taker {
            Taker::Person(name) => {
                if !self.person_inboxes(namespace).await?.contains(&inbox) {
                    return Err(format!("message `{message}` is in no person role's inbox"));
                }
                let (id, home) = located?;
                let person = self.register_person(name.as_deref(), self.world.now()).await?;
                // One any person took is taken for them all.
                self.take(&id, &home, message.as_str(), &person, |receiver| receiver.kind == ConsumerKind::Person).await
            }
            Taker::Crew { session } => {
                let holder = self.holder(namespace, session).await?;
                if !holder.as_ref().is_some_and(|holder| holder.inboxes.contains(&inbox)) {
                    return Err(format!("message `{message}` is not addressed to an inbox this crew holds"));
                }
                let (id, home) = located?;
                let launch = holder.expect("a holder holds the inbox").launch;
                let agent = launch.agent_session().ok_or(Unregistered::NoAgentSession).map_err(|error| error.to_string())?.to_owned();
                // The delivery loop registers each holder as it routes it; a crew acknowledging
                // before that pass registers its session the same way.
                let consumer = self.register_held(&launch, self.world.now()).await.map_err(|error| error.to_string())?;
                let read = self.read().map_err(|error| error.to_string())?;
                let seat = |name: &str, home: &str| -> Option<(Option<String>, Option<String>)> {
                    let state = read.in_place();
                    let session = state.get::<AgentSessionSpec>(name, home).ok().flatten()?;
                    let convoy = session.get(AgentSessionSpec::CONVOY).ok()?.map(|convoy| convoy.name.to_owned());
                    Some((convoy, session.get(AgentSessionSpec::ROLE).ok()?.map(str::to_owned)))
                };
                let own = seat(&agent, &self.home);
                let of_seat = |receiver: &Receiver| {
                    receiver == &consumer
                        || (receiver.kind == ConsumerKind::AgentSession && own.is_some() && seat(&receiver.id, &receiver.host) == own)
                };
                self.take(&id, &home, message.as_str(), &consumer, of_seat).await
            }
            Taker::Outside { session } => {
                if *session != inbox || !self.sessions.connected(session.name()) {
                    return Err(format!("message `{message}` is not addressed to a session connected here"));
                }
                let (id, home) = located?;
                let consumer = self.consumer(session.name());
                self.take(&id, &home, message.as_str(), &consumer, |receiver| receiver == &consumer).await
            }
        }
    }

    /// The inboxes crew session `session` (its launch's name, or its session's) holds at this
    /// home, as role routing reads them: its seat, and the standing role it holds. A session that
    /// holds nothing here holds no inbox.
    pub async fn crew_inboxes(&self, namespace: &str, session: &str) -> Result<BTreeSet<Address>, String> {
        Ok(self.holder(namespace, session).await?.map(|holder| holder.inboxes).unwrap_or_default())
    }

    /// Crew session `session` (its launch's name, or its session's) as role routing holds it at
    /// this home, if it holds anything here.
    async fn holder(&self, namespace: &str, session: &str) -> Result<Option<ports::RoleHolder>, String> {
        let roles = self.roles(namespace).await?;
        let routed = self.bindings.route(namespace, &roles, Some(&BTreeSet::from([session.to_owned()]))).await?;
        Ok(routed.holders.into_iter().find(|holder| holder.launch.launch() == session || holder.launch.session() == session))
    }

    /// Registers the AgentSession held launch `launch` declares as a consumer here (#3108, #4438),
    /// created for the role it holds aboard its vessel: its consumer. The delivery loop registers
    /// each holder it routes so; a crew acknowledging before that pass does the same (#5002).
    pub async fn register_held(&self, launch: &ports::HeldLaunch, now: Timestamp) -> Result<Receiver, Unregistered> {
        let agent_session = launch.agent_session().ok_or(Unregistered::NoAgentSession)?;
        if self.registered(agent_session) {
            return Ok(self.consumer(agent_session));
        }
        let (vessel, role) = (launch.vessel().map(str::to_owned), launch.role().to_owned());
        let (sessions, name) = (Arc::clone(&self.sessions), agent_session.to_owned());
        // Store reads: off the async workers.
        let (by, request) = self
            .keyed
            .blocking(move |reads| {
                let held = sessions.readable(&name);
                Ok(held.and_then(|()| {
                    let request = reads
                        .vessels()
                        .and_then(|vessels| session_request(vessels, vessel.as_deref(), &role))
                        .map_err(Unregistered::NotYet)?;
                    Ok((sessions.asker(reads, &request), request))
                }))
            })
            .await
            .map_err(Unregistered::NotYet)??;
        asking(by, self.register(agent_session, request, now)).await.map_err(Unregistered::Failed)
    }

    /// `taker`'s receipt of message `id` homed at `home`, then its deliver. A message already
    /// taken is acknowledged as it is when `taken_by_taker` says its receiver is the taker's.
    async fn take(
        &self,
        id: &str,
        home: &str,
        shown: &str,
        taker: &Receiver,
        taken_by_taker: impl Fn(&Receiver) -> bool,
    ) -> Result<Resource<Message>, String> {
        let here = home == self.home;
        if !here && taker.kind != ConsumerKind::AgentSession {
            return Err(format!("message `{shown}` is homed at {home}; acknowledge it there"));
        }
        let message = match here {
            true => self.inbox.get_async(id).await.map_err(|error| error.to_string())?,
            false => self.load_at(id.to_owned(), home.to_owned()).map_err(|error| error.to_string())?.map(|(_, _, message)| message),
        };
        let message = message.ok_or_else(|| format!("message `{shown}` is gone"))?;
        match message.state() {
            MessageState::Pending => {}
            // Acknowledged before: answering it takes nothing more.
            taken if taken.receiver().is_some_and(&taken_by_taker) => return Ok(message),
            taken => return Err(format!("message `{shown}` was already taken: {taken:?}")),
        }
        if !here {
            // Its home records the delivery on this receipt.
            self.receive(taker, &MessageRef::new(id, home), Transport::Turn).await.map_err(|error| error.to_string())?;
            return Ok(message);
        }
        if !self.receive_delivered(taker, id, Transport::Turn).await? {
            return Err(format!("message `{shown}` ended before it was taken"));
        }
        let _ = self.attention_changes.send(());
        let _ = self.acknowledgements.send(());
        self.inbox.get_async(id).await.map_err(|error| error.to_string())?.ok_or_else(|| format!("message `{shown}` is gone"))
    }

    /// Records that `consumer` took message `id` by `transport`, its receipt and then its deliver:
    /// whether the message is the consumer's, or had ended first, as one withdrawn meanwhile has.
    /// The sweep delivers a committed receipt too, so a deliver refused because the sweep's
    /// came first is a message taken.
    pub async fn receive_delivered(&self, consumer: &Receiver, id: &str, transport: Transport) -> Result<bool, String> {
        let taken = match self.inbox.receive(consumer, id, transport).await {
            Ok(()) => self.inbox.deliver(id, Deliver { receiver: consumer.clone(), transport }).await,
            Err(error) => Err(error),
        };
        let Err(error) = taken else { return Ok(true) };
        let held = self.inbox.get_async(id).await.map_err(|error| error.to_string())?;
        match held {
            Some(message) if delivered_to(message.state(), consumer) => Ok(true),
            Some(message) if matches!(message.state(), MessageState::Settled { .. } | MessageState::Dropped { .. }) => Ok(false),
            _ => Err(error.to_string()),
        }
    }

    /// The fleet roles of `namespace`, using the designation's fleet identity.
    pub async fn roles(&self, namespace: &str) -> Result<FleetRoles, String> {
        self.roles_or_wait(namespace).await?.map_err(|wait| format!("the fleet roles are read from the FleetDesignation record: {wait}"))
    }

    /// The fleet roles, or the plain-words reason delivery waits when the FleetDesignation is missing or invalid.
    pub async fn roles_or_wait(&self, namespace: &str) -> Result<Result<FleetRoles, String>, String> {
        let roles = match designated_fleet_roles(&*self.keyed.kinds().designations, namespace).await {
            Ok(roles) => roles,
            Err(ResourceError::NotFound { .. }) => {
                return Ok(Err(format!(
                    "FleetDesignation `{}` is missing; message delivery waits for it",
                    flotilla_resources::FLEET_DESIGNATION_NAME
                )))
            }
            Err(ResourceError::Invalid { message }) => {
                return Ok(Err(format!(
                    "FleetDesignation `{}` is invalid ({message}); message delivery waits for a valid one",
                    flotilla_resources::FLEET_DESIGNATION_NAME
                )))
            }
            Err(error) => return Err(format!("the fleet roles are read from the FleetDesignation record: {error}")),
        };
        Ok(Ok(roles))
    }

    /// Why delivery waits, when the FleetDesignation is missing or invalid.
    pub async fn delivery_wait(&self, namespace: &str) -> Result<Option<String>, String> {
        Ok(self.roles_or_wait(namespace).await?.err())
    }

    /// The inbox of fleet role `role`, read on the FleetDesignation by its name.
    pub async fn fleet_role(&self, namespace: &str, role: &str) -> Result<Address, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        roles.address(role).ok_or_else(|| ResourceError::invalid(format!("fleet role `{role}` is not declared")))
    }

    /// The inbox of the role `person` holds in `project`, or under the fleet with no project, read on
    /// the project's declaration by its name; the operator's where they are not known by name.
    pub async fn person_role(&self, namespace: &str, person: Option<&str>, project: Option<&str>) -> Result<Address, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        self.person_inbox(namespace, &roles, person, project).await.map_err(ResourceError::invalid)
    }

    /// Whether `inbox` is a person's own inbox as [`FleetRoles::person_role`] names one (#4720):
    /// a person role under the fleet, or a project role its project's own charter declares a
    /// principal holds. A project role nobody is declared to hold is none.
    pub async fn is_person_inbox(&self, namespace: &str, inbox: &Address) -> Result<bool, String> {
        if inbox.kind() != AddressKind::Role || inbox.get(AddressKind::Convoy).is_some() {
            return Ok(false);
        }
        let Some(project) = inbox.get(AddressKind::Project) else {
            let roles = self.roles(namespace).await?;
            return Ok(roles.person_role_of(inbox).is_some());
        };
        let declared = self.keyed_reads().project(namespace, project).await.map_err(|error| error.to_string())?;
        Ok(declared.is_some_and(|project| project.spec.role_definitions.get(inbox.name()).is_some_and(|role| role.principal.is_some())))
    }

    /// The person who holds person role `inbox`, when it is one: the principal its project's
    /// charter declares for the role, else the role's own name. Read on the project's declaration
    /// by its name.
    pub async fn person_holding(&self, namespace: &str, inbox: &Address) -> Result<Option<String>, String> {
        if inbox.kind() != AddressKind::Role || inbox.get(AddressKind::Convoy).is_some() {
            return Ok(None);
        }
        if let Some(project) = inbox.get(AddressKind::Project) {
            let declared = self.keyed_reads().project(namespace, project).await.map_err(|error| error.to_string())?;
            let principal = declared.as_ref().and_then(|project| project.spec.role_definitions.get(inbox.name())?.holder());
            if let Some(principal) = principal {
                return Ok(Some(flotilla_resources::person_name(&principal).unwrap_or(&principal).to_owned()));
            }
        }
        Ok(self.roles(namespace).await?.person_role_of(inbox).map(str::to_owned))
    }

    /// The people `seat`, an old crew address, awaits a reply from, as
    /// [`flotilla_messaging::EngineMessages::awaited_people`] gives them.
    pub async fn awaited_people(&self, namespace: &str, seat: &str) -> Result<Vec<String>, String> {
        let sender = self.inbox_for(namespace, seat).await?;
        let mut people = BTreeSet::new();
        for record in self.awaiting.open_from(&sender)? {
            let spec = record.spec();
            if &*spec.kind != awaiting::REPLY {
                continue;
            }
            if flotilla_resources::outside_session(&spec.recipient).is_some() {
                // One that ended, or is no longer held, replies to nothing.
                if self.outside_session(&spec.recipient)?.is_some_and(|session| !session.ended) {
                    people.insert(spec.recipient.to_string());
                }
            } else {
                people.extend(self.person_holding(namespace, &spec.recipient).await?);
            }
        }
        Ok(people.into_iter().collect())
    }

    /// Admits an intent at this home, its receiver's: maps it onto the engine spec and enqueues it
    /// as `<inbox>/message:<record name>`. A repeated name is the message already admitted.
    pub async fn admit(&self, name: &str, intent: &flotilla_messaging::Intent) -> Result<flotilla_messaging::Admitted, ResourceError> {
        let (_, admitted) = self.admit_at(name, intent).await?;
        Ok(admitted)
    }

    /// [`Self::admit`], with the admitted message's engine address.
    pub(crate) async fn admit_at(
        &self,
        name: &str,
        intent: &flotilla_messaging::Intent,
    ) -> Result<(String, flotilla_messaging::Admitted), ResourceError> {
        self.admit_by(name, intent, SubjectRule::Revision).await
    }

    /// [`Self::admit`] of a notice that a later revision of its subject replaces: an intent naming
    /// nothing it supersedes supersedes the newest open message from its sender about its subject
    /// admitted here, as its admission's own write finds it.
    pub async fn admit_succeeding(&self, name: &str, intent: &flotilla_messaging::Intent) -> Result<(), ResourceError> {
        self.admit_by(name, intent, SubjectRule::Succession).await.map(drop)
    }

    /// [`Self::admit_at`], an intent about a subject that names nothing it supersedes deciding what
    /// it supersedes under `rule`.
    async fn admit_by(
        &self,
        name: &str,
        intent: &flotilla_messaging::Intent,
        rule: SubjectRule,
    ) -> Result<(String, flotilla_messaging::Admitted), ResourceError> {
        intent.validate().map_err(ResourceError::invalid)?;
        // A request to a service role whose consumer here stopped would wait for nobody (#4800).
        if let Some(RoleState::Ended(reason)) = self.role_state(&intent.inbox) {
            return Err(ResourceError::invalid(format!("{} at {} stopped, so nothing here answers it: {reason}", intent.inbox, self.home)));
        }
        // A message about a subject revision replaces an undelivered one from the same sender to the
        // same receiver about it, and is suppressed while a delivered one awaits its answer
        // (ADR 0055), as its admission's own write decides; one that names what it supersedes
        // supersedes only that.
        let by_subject = intent.subject().is_some() && intent.supersedes.is_none();
        // The messages it names, read from this replica, or at their home on a miss.
        let mut referenced = BTreeMap::new();
        // A reply's original was sent to this sender; a successor's predecessor to this receiver.
        for (old, inbox) in [(&intent.in_reply_to, &intent.sender), (&intent.supersedes, &intent.inbox)] {
            let Some(old) = old else { continue };
            let read = self.read_message(old, inbox.clone()).await.map_err(ResourceError::invalid)?;
            referenced.insert(old.clone(), read);
        }
        let spec = {
            let message = |old: &Option<String>| {
                old.as_ref().and_then(|old| referenced.get(old)).map(|read| MessageRef::new(read.id.clone(), read.home.clone()))
            };
            admission::engine_spec(intent, message(&intent.in_reply_to), message(&intent.supersedes)).map_err(ResourceError::invalid)?
        };
        // Admission's reads of the messages it names, at the versions read.
        self.world.update(|world| {
            for read in referenced.values() {
                let reference = flotilla_state_machines::machines::message::sent(&MessageRef::new(read.id.clone(), read.home.clone()));
                world.sent.put_at(&reference, (), flotilla_state_machines::Version(read.version));
            }
        });
        let inbox_address = spec.inbox.clone();
        let in_reply_to = spec.in_reply_to.clone();
        let refused = |error: flotilla_inbox::Error| ResourceError::invalid(error.to_string());
        let (id, supersedes) = if by_subject {
            match self.inbox.enqueue_by_subject(spec, name, rule).await.map_err(refused)? {
                BySubject::Admitted { name, supersedes } => (name, supersedes),
                BySubject::Suppressed { id, home } => {
                    let record = record_name(&id).ok_or_else(|| ResourceError::other(format!("message `{id}` has no record name")))?;
                    return Ok((id, flotilla_messaging::Admitted { record, home }));
                }
            }
        } else {
            let supersedes = spec.supersedes.clone();
            (self.inbox.enqueue_as(spec, name).await.map_err(refused)?, supersedes)
        };
        // A reply landing in its sender's inbox here answers the sender's record (#3587 layer 7).
        if in_reply_to.is_some() {
            let awaiting = Arc::clone(&self.awaiting);
            let reply = MessageRef::new(id.clone(), self.home.clone());
            let now = self.world.now();
            match tokio::task::spawn_blocking(carry(move || awaiting.landed(&reply, &inbox_address, in_reply_to.as_ref(), now))).await {
                Ok(Ok(Some(record))) => tracing::debug!(%record, "a reply answered its awaiting record"),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => tracing::warn!(message_name = %name, %error, "answering the awaiting record failed"),
                Err(error) => tracing::warn!(message_name = %name, %error, "answering the awaiting record did not run"),
            }
        }
        if let Some(older) = supersedes.filter(|older| older.home == self.home) {
            // A successor that awaits a reply withdraws its predecessor's record once
            // its own is written (`await_reply`), so the sender never reads as not waiting.
            let awaits = !matches!(intent.expectation, flotilla_messaging::IntentExpectation::Nothing);
            self.supersede(&older.name, &id, !awaits).await;
        }
        Ok((id, flotilla_messaging::Admitted { record: name.to_owned(), home: self.home.clone() }))
    }

    /// Records the sender's half of a send expecting a reply or an outcome
    /// (#3587 layer 7), once the message is admitted at `home`, its
    /// receiver's. The record is homed here, the sender's home, and named by
    /// the message. A reply that already landed in the sender's inbox here
    /// answers it at once. A send expecting nothing records nothing. A stall's record carries the
    /// stall's evidence, so every home can show it.
    pub async fn await_reply(
        &self,
        namespace: &str,
        name: &str,
        intent: &flotilla_messaging::Intent,
        home: &str,
        kind: &str,
        stall: Option<&flotilla_messaging::StallOf>,
    ) -> Result<bool, String> {
        use flotilla_messaging::IntentExpectation;
        use flotilla_state_machines::machines::awaiting_reply::{Awaited, AwaitingReplySpec};
        let awaited = match intent.expectation {
            IntentExpectation::Nothing => return Ok(false),
            IntentExpectation::Reply => Awaited::Reply,
            IntentExpectation::Outcome { .. } => Awaited::Outcome,
        };
        let roles = self.roles(namespace).await?;
        let (sender, recipient) = (intent.sender.clone(), intent.inbox.clone());
        let message = MessageRef::new(Address::message(&recipient, name).map_err(|error| error.to_string())?.as_str(), home);
        let subject = stall.map(|stall| roles.stall_subject(&stall.about)).transpose()?;
        // The predecessor whose record this send's record replaces, wherever it is homed.
        let superseded = match &intent.supersedes {
            Some(older) => {
                let read = self.read_message(older, recipient.clone()).await?;
                Some(MessageRef::new(read.id, read.home))
            }
            None => None,
        };
        let spec = AwaitingReplySpec {
            message: message.clone(),
            sender: sender.clone(),
            recipient,
            subject,
            kind: kind.into(),
            awaited,
            deadline: intent.deadline.as_ref().map(Timestamp::from_datetime),
            report: stall.and_then(|stall| stall.report.as_deref()).map(Text::from),
            stall_reason: stall.and_then(|stall| stall.reason).map(awaiting::stored_reason),
            proposed_disposition: stall.and_then(|stall| stall.proposed_disposition).map(awaiting::stored_disposition),
        };
        let awaiting = Arc::clone(&self.awaiting);
        let service = Arc::clone(&self.service);
        let here = self.home.clone();
        let now = self.world.now();
        tokio::task::spawn_blocking(carry(move || {
            // What this record replaces, withdrawn only once it is written, so the
            // seat or the sender never reads as not waiting in between. A repeat
            // withdraws again what an earlier attempt left open.
            let replace = |spec: &AwaitingReplySpec| -> Result<(), String> {
                let about_seat = [awaiting::STALL, awaiting::QUESTION].contains(&&*spec.kind);
                if let (true, Some(subject)) = (about_seat, &spec.subject) {
                    let (keep, subject) = (awaiting::record_name(&spec.message), std::slice::from_ref(subject));
                    awaiting.end_about(&spec.kind, subject, Some(&keep), "replaced by a newer stall about the seat", now)?;
                }
                if let Some(older) = &superseded {
                    awaiting.withdraw(older, &spec.sender, &format!("superseded by {}", spec.message.name), now)?;
                }
                Ok(())
            };
            let recorded = awaiting.record(spec.clone(), now)?;
            replace(&spec)?;
            // A prior attempt may have persisted the record but failed before
            // reconciling its evidence. Retry while open; never reopen an ended record.
            if !awaiting.has_open_record(&message)? {
                return Ok(recorded);
            }
            // A reply may have landed before the record: replies are indexed by what they answer.
            let read = Views::of(&service.store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
            let replies = replies_at(&read.in_place(), &message, &here).map_err(|error| error.to_string())?;
            // Each reply is its own evidence: one that fails does not stop the others.
            let failures: Vec<String> =
                replies.iter().filter_map(|(reply, inbox)| awaiting.landed(reply, inbox, Some(&message), now).err()).collect();
            match failures.is_empty() {
                true => Ok(recorded),
                false => Err(format!("recorded, but answering it from earlier replies failed: {}", failures.join("; "))),
            }
        }))
        .await
        .map_err(|error| error.to_string())?
    }

    /// Withdraws this home's open stall records about crew role or convoy
    /// subjects no longer stalled. Subjects shared with `stalled` keep
    /// their records. With no open stall here it reads no further.
    pub async fn end_stalls(&self, namespace: &str, seats: &[String], stalled: &[String], reason: &str) -> Result<Vec<String>, String> {
        if seats.is_empty() || !self.awaiting.any_open_stall()? {
            return Ok(Vec::new());
        }
        let roles = self.roles(namespace).await?;
        let kept = stalled.iter().map(|seat| roles.stall_subject(seat)).collect::<Result<Vec<_>, _>>()?;
        let mut subjects = Vec::new();
        for seat in seats {
            let subject = roles.stall_subject(seat)?;
            if !kept.contains(&subject) && !subjects.contains(&subject) {
                subjects.push(subject);
            }
        }
        let (awaiting, reason, now) = (Arc::clone(&self.awaiting), reason.to_owned(), self.world.now());
        tokio::task::spawn_blocking(carry(move || awaiting.end_stalls(&subjects, None, &reason, now)))
            .await
            .map_err(|error| error.to_string())?
    }

    /// The message `record` in `inbox`, in the old shape: from this replica by its exact
    /// identity, or read at its home on a miss and marked remote with its age.
    pub async fn read_view(
        &self,
        namespace: &str,
        record: &str,
        inbox: Address,
    ) -> Result<Option<ReadResourceObject<OldMessage>>, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let Some(found) = self.find_stored(record, &inbox).await? else { return Ok(None) };
        let object = self.view_of(found.created, &found.resource, namespace, &roles).await?.map_err(ResourceError::invalid)?;
        let provenance = match found.age_micros {
            None => self.provenance(&found.home),
            Some(age_micros) => ResourceProvenance::Replica {
                origin_root: flotilla_protocol::NodeId::new(found.home),
                last_synced_at: flotilla_resources::clock::now() - chrono::Duration::microseconds(age_micros),
            },
        };
        Ok(Some(ReadResourceObject { object, provenance }))
    }

    /// The message `record` in `inbox` as the engine stores it, with its home: from this replica
    /// by its exact identity, or, on a miss, read at its home through [`ports::HomeReads`].
    pub async fn find_stored(&self, record: &str, inbox: &Address) -> Result<Option<StoredMessage>, ResourceError> {
        if let Some((id, home)) = self.locate_in(inbox, record).map_err(ResourceError::other)? {
            if let Some((home, created, resource)) = self.load_at(id, home)? {
                return Ok(Some(StoredMessage { home, created, resource, age_micros: None }));
            }
        }
        let Some(reads) = self.home_reads.get() else { return Ok(None) };
        let id = Address::message(inbox, record).map_err(|error| ResourceError::invalid(error.to_string()))?;
        let Some(read) = reads.find(Resource::<Message>::CODE, id.as_str()).await.map_err(ResourceError::other)? else { return Ok(None) };
        let Some(snapshot) = read.value else { return Ok(None) };
        let home = snapshot.home.clone();
        let created = snapshot.created_at.ok_or_else(|| ResourceError::other(format!("message {id} at {home} has no creation time")))?;
        let resource = snapshot.into_value::<Resource<Message>>().map_err(|error| ResourceError::decode(error.to_string()))?;
        tracing::info!(message_name = %id, %home, remote = read.remote, age_micros = read.age_micros, "replica miss read at the message's home");
        Ok(Some(StoredMessage { home, created, resource, age_micros: Some(read.age_micros) }))
    }

    /// The message `record` in `inbox`, where it was sent, which names it at its home: from this
    /// replica by its exact identity, or, on a miss, read at its home through
    /// [`ports::HomeReads`] and marked remote with its age.
    pub async fn read_message(&self, record: &str, inbox: Address) -> Result<MessageRead, String> {
        self.find_message(record, inbox).await?.ok_or_else(|| format!("message `{record}` is at no reachable home"))
    }

    /// [`Self::read_message`], with None when every home answered that it
    /// holds no such message; an error when one could not be asked.
    async fn find_message(&self, record: &str, inbox: Address) -> Result<Option<MessageRead>, String> {
        if let Some((id, home, version)) = self.locate_in_versioned(&inbox, record)? {
            return Ok(Some(MessageRead { id, home, version, remote: false, age_micros: 0 }));
        }
        let Some(reads) = self.home_reads.get() else {
            return Err(format!("message `{record}` is not in this home's replica, and no home read can reach it"));
        };
        let id = Address::message(&inbox, record).map_err(|error| error.to_string())?.as_str().to_owned();
        let read = reads.find(Resource::<Message>::CODE, &id).await?;
        Ok(read.and_then(|read| read.value.map(|value| (value, read.remote, read.age_micros))).map(|(value, remote, age_micros)| {
            tracing::info!(message_name = %id, home = %value.home, remote, age_micros, "replica miss read at the message's home");
            MessageRead { id, home: value.home, version: value.version, remote, age_micros }
        }))
    }

    /// Where the message `intent` replies to stands, read as its admission
    /// reads it: in this replica, or at its home on a miss.
    pub async fn resolve_in_reply_to(&self, intent: &flotilla_messaging::Intent) -> MessageResolution {
        let Some(original) = &intent.in_reply_to else { return MessageResolution::Absent };
        match self.find_message(original, intent.sender.clone()).await {
            Ok(Some(_)) => MessageResolution::Found,
            Ok(None) => MessageResolution::Absent,
            Err(error) => MessageResolution::Unknown(error),
        }
    }

    /// Drops `older` as superseded by `newer`, both homed here, once its
    /// successor is admitted, and with `withdraw` its sender's record here.
    /// Already ended is no error.
    pub async fn supersede(&self, older: &str, newer: &str, withdraw: bool) {
        let Ok(by) = newer.parse::<Address>() else { return };
        let successor = flotilla_state_machines::Ref::new(newer);
        self.world.update(|world| world.supersession.put(&successor, Supersedes { older: older.to_owned() }));
        let dropped = self.inbox.drop(older, DropReason::Superseded { by: by.clone() }).await;
        self.world.update(|world| world.supersession.remove(&successor));
        match dropped {
            Ok(()) => {}
            // #4851: ended already, as by the sweep that follows the successor in the log.
            Err(error) if sweep::already_ended(&error) => {
                tracing::debug!(%older, %newer, "a superseded message had ended already");
                return;
            }
            Err(error) => {
                // The sweep follows the successor in the log and retries.
                tracing::warn!(%older, %newer, %error, "superseded message did not drop yet");
                return;
            }
        }
        // Its sender's record here, if it awaited a reply, waits no longer (#3587 layer 7).
        if withdraw {
            self.withdraw_awaiting(older, &by, &format!("superseded by {newer}")).await;
        }
    }

    /// Withdraws the awaiting record of a message dropped here, when its
    /// sender's record is homed here too.
    async fn withdraw_awaiting(&self, message: &str, by: &Address, reason: &str) {
        let awaiting = Arc::clone(&self.awaiting);
        let (message, by, reason, now) = (MessageRef::new(message, self.home.clone()), by.clone(), reason.to_owned(), self.world.now());
        match tokio::task::spawn_blocking(carry(move || awaiting.withdraw(&message, &by, &reason, now))).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::warn!(%error, "withdrawing the awaiting record failed"),
            Err(error) => tracing::warn!(%error, "withdrawing the awaiting record did not run"),
        }
    }

    /// An operator withdraws a queued message homed here: dropped as
    /// withdrawn by turn-rules on the convoy's authority, which the
    /// operator's command is.
    pub async fn withdraw(&self, namespace: &str, receiver: &str, record: &str, convoy: &str) -> Result<(), String> {
        let roles = self.roles(namespace).await?;
        let inbox = roles.inbox(receiver)?;
        let (id, home) = self.locate_in(&inbox, record)?.ok_or_else(|| format!("message `{record}` is not in this home's replica"))?;
        if home != self.home {
            return Err(format!("message `{record}` is homed at {home}; withdraw it there"));
        }
        let by = roles.address("turn-rules").ok_or("turn-rules is not declared")?;
        // The convoy's own record names its project: one keyed read.
        let held = self.keyed.convoy(convoy).await?.ok_or_else(|| format!("convoy `{convoy}` is not held here"))?;
        let project = held.convoy.launch.project;
        let authority = convoy_reference_address(convoy, &project)?;
        self.world.update(|world| world.authority.put(&flotilla_state_machines::Ref::new(authority.as_str()), true));
        self.inbox.drop(&id, DropReason::Withdrawn { by: by.clone(), authority }).await.map_err(|error| error.to_string())?;
        self.withdraw_awaiting(&id, &by, "withdrawn by an operator").await;
        Ok(())
    }

    /// The exact message `record` under `inbox`, at whichever followed home holds it: its id and
    /// home.
    pub fn locate_in(&self, inbox: &Address, record: &str) -> Result<Option<(String, String)>, String> {
        Ok(self.locate_in_versioned(inbox, record)?.map(|(id, home, _)| (id, home)))
    }

    /// [`Self::locate_in`], with the version this replica holds.
    pub fn locate_in_versioned(&self, inbox: &Address, record: &str) -> Result<Option<(String, String, u64)>, String> {
        let id = Address::message(inbox, record).map_err(|error| error.to_string())?.as_str().to_owned();
        let read = self.read().map_err(|error| error.to_string())?;
        let found = read.homes().find_map(|home| Some((home.to_owned(), read.version(Resource::<Message>::CODE, &id, home)?)));
        Ok(found.map(|(home, version)| (id, home, version)))
    }

    /// The messages of `inbox` in `label`, at every followed home, with their homes, in
    /// [`Self::in_admission_order`]: read through the inbox's index, loading only those rows.
    pub fn in_inbox(&self, inbox: &Address, label: MessageLabel) -> Result<Vec<(String, Resource<Message>)>, String> {
        let mut out = Vec::new();
        let read = self.read().map_err(|error| error.to_string())?;
        read.walk::<_, Resource<Message>>(&MessageSpec::by_inbox(inbox, &label), false, |message| {
            out.push((message.home.to_string(), Resource::clone(&message.value)));
            true
        })
        .map_err(|error| error.to_string())?;
        self.in_admission_order(&mut out, |message| message.spec().admitted_seq);
        Ok(out)
    }

    /// `rows` of several homes a home at a time, in the order this replica follows the homes, and
    /// each home's in its admission order: one home's admission order says nothing of another's.
    fn in_admission_order<T>(&self, rows: &mut [(String, T)], admitted: impl Fn(&T) -> u64) {
        let homes = self.service.homes();
        let place = |home: &str| homes.iter().position(|followed| followed == home);
        rows.sort_by_cached_key(|(home, row)| (place(home), admitted(row)));
    }

    /// The latest of `rows`, as [`flotilla_messaging::latest_admitted`] picks it.
    fn latest_admitted(&self, rows: Vec<(String, Resource<Message>)>) -> Result<Option<(String, Resource<Message>)>, ResourceError> {
        let created = self.created_of(&rows)?;
        let latest = flotilla_messaging::latest_admitted(rows.into_iter().zip(created), |((home, message), created)| {
            (home.clone(), message.spec().admitted_seq, *created)
        });
        Ok(latest.map(|(row, _)| row))
    }

    /// The pending messages in `inbox`, with their homes, in [`Self::in_admission_order`].
    pub fn pending_in(&self, inbox: &Address) -> Result<Vec<(String, Resource<Message>)>, String> {
        self.in_inbox(inbox, MessageLabel::Pending)
    }

    /// The messages of `inbox` in `label` that can be read, as [`Self::in_inbox`] orders them: for a
    /// reader that shows or acts on each it is given and decides nothing on the others.
    pub fn readable_in(&self, inbox: &Address, label: MessageLabel) -> Result<Vec<(String, Resource<Message>)>, String> {
        let selected = self.read().and_then(|read| read.select::<_, Resource<Message>>(&MessageSpec::by_inbox(inbox, &label)));
        let found = selected.map_err(|error| error.to_string())?.found;
        let mut out: Vec<_> = found.into_iter().map(|message| (message.home.to_string(), Resource::clone(&message.value))).collect();
        self.in_admission_order(&mut out, |message| message.spec().admitted_seq);
        Ok(out)
    }

    /// Every message in `inbox` in each state, a state at a time, each in [`Self::in_admission_order`].
    pub fn inbox_messages(&self, inbox: &Address) -> Result<Vec<(String, Resource<Message>)>, String> {
        let mut all = Vec::new();
        for label in [MessageLabel::Pending, MessageLabel::Awaiting, MessageLabel::Settled, MessageLabel::Dropped] {
            all.extend(self.in_inbox(inbox, label)?);
        }
        Ok(all)
    }

    /// The open messages in `inbox`, Pending then Awaiting, each in [`Self::in_admission_order`].
    pub fn open_in(&self, inbox: &Address) -> Result<Vec<(String, Resource<Message>)>, String> {
        let mut open = self.in_inbox(inbox, MessageLabel::Pending)?;
        open.extend(self.in_inbox(inbox, MessageLabel::Awaiting)?);
        Ok(open)
    }

    /// Each followed home's last message of `inbox` admitted among those in `label`, read from
    /// the top of its index at that home: no one of them is last across homes.
    pub fn newest_in(&self, inbox: &Address, label: MessageLabel) -> Result<Vec<(String, Resource<Message>)>, String> {
        let query = MessageSpec::by_inbox(inbox, &label);
        let read = self.read().map_err(|error| error.to_string())?;
        let mut newest = Vec::new();
        for home in read.homes() {
            read.walk_at::<_, Resource<Message>>(&query, home, true, |message| {
                newest.push((message.home.to_string(), Resource::clone(&message.value)));
                false
            })
            .map_err(|error| error.to_string())?;
        }
        Ok(newest)
    }

    /// The message of `inbox` delivered last and not dropped since, read down its delivered
    /// index past any dropped after delivery.
    pub fn newest_delivered(&self, inbox: &Address) -> Result<Option<(String, Resource<Message>)>, String> {
        let read = self.read().map_err(|error| error.to_string())?;
        let newest = delivered_last(&read.in_place(), inbox).map_err(|error| error.to_string())?;
        let Some((name, home)) = newest else { return Ok(None) };
        let held = read.get::<Resource<Message>>(&name, &home).map_err(|error| error.to_string())?;
        Ok(held.map(|message| (home, Arc::unwrap_or_clone(message))))
    }

    /// The messages of `inbox` settled at or after `since`, latest first, read down its settled
    /// index until one settled before, past any that cannot be read.
    pub fn settled_since(&self, inbox: &Address, since: Timestamp) -> Result<Vec<(String, Resource<Message>)>, String> {
        let mut settled = Vec::new();
        let read = self.read().map_err(|error| error.to_string())?;
        read.walk_readable::<_, Resource<Message>>(&MessageSpec::settled_by_inbox(inbox), true, |message| {
            if message.value.since() < since {
                return false;
            }
            settled.push((message.home.to_string(), Resource::clone(&message.value)));
            true
        })
        .map_err(|error| error.to_string())?;
        Ok(settled)
    }

    /// The store's views as of now, this home's writes in them.
    fn read(&self) -> Result<ViewRead, StoreError> {
        Views::of(&self.service.store())?.read()
    }

    fn provenance(&self, home: &str) -> ResourceProvenance {
        if home == self.home {
            ResourceProvenance::Local
        } else {
            let applied = self.service.watermark(home).map(|watermark| watermark.applied_through).unwrap_or(Timestamp(0));
            ResourceProvenance::Replica {
                origin_root: flotilla_protocol::NodeId::new(home),
                last_synced_at: applied.to_datetime().unwrap_or(chrono::DateTime::<chrono::Utc>::UNIX_EPOCH),
            }
        }
    }

    /// The inbox of `receiver`, an old crew address, and the messages in it from people and other
    /// agents that it has not taken up, with those it took up at or after `claimed`, where that is
    /// given. A started convoy's news is its crew's report, so it counts; what else the fleet's
    /// roles send does not.
    pub async fn uncovered_work(
        &self,
        namespace: &str,
        receiver: &str,
        claimed: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<flotilla_messaging::UncoveredWork, String> {
        // Nothing is admitted until the fleet is designated.
        let Ok(roles) = self.roles_or_wait(namespace).await? else { return Ok(Default::default()) };
        let inbox = roles.inbox(receiver)?;
        let mut open = self.readable_in(&inbox, MessageLabel::Pending)?;
        if let Some(claimed) = claimed.map(|at| flotilla_schema::Timestamp::from_datetime(&at)) {
            let since = |(_, message): &(String, Resource<Message>)| message.state().delivered_at().is_some_and(|at| at >= claimed);
            open.extend(self.readable_in(&inbox, MessageLabel::Awaiting)?.into_iter().filter(since));
            open.extend(self.settled_since(&inbox, claimed)?.into_iter().filter(since));
        }
        let given = |sender: &Address| roles.role_of(sender).is_none_or(|role| role == roles::STARTED_CONVOYS.name);
        let messages = open.iter().filter(|(_, message)| given(&message.spec().sender)).map(|(_, message)| message.name().to_owned());
        Ok(flotilla_messaging::UncoveredWork { messages: messages.collect(), inbox: Some(inbox) })
    }

    /// The generic resource verbs' listing (`flotilla get message`, through [`records`]): every
    /// message this home holds, its own and those it follows, as the record the engine stores,
    /// with no lookup ([`view::Stored`]). Walked one home's page at a time and converted page by
    /// page; the one Message read proportional to the table, so it serves only that verb.
    pub(crate) fn verb_listing(&self, namespace: &str) -> Result<Vec<ReadResourceObject<OldMessage>>, ResourceError> {
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        let mut out = Vec::new();
        for home in read.homes() {
            let mut messages = read.every::<Resource<Message>>(home).map_err(|error| ResourceError::other(error.to_string()))?.found;
            // In the order its home wrote them.
            messages.sort_by_key(|message| message.arrival);
            for message in messages {
                let object = view::stored_view(&message.value, message.created_at, namespace).map_err(ResourceError::invalid)?;
                out.push(self.saying_what_it_waits_for(&read, home, message.created_at, &message.value, object));
            }
        }
        Ok(out)
    }

    /// One message as [`Self::verb_listing`] shows it. Its full address is resolved by its exact
    /// identity at the followed homes; a bare record name names no inbox, so it is looked for among
    /// the messages' names, the first the listing would show, and only that message is read.
    pub(crate) fn verb_get(&self, namespace: &str, name: &str) -> Result<Option<ReadResourceObject<OldMessage>>, ResourceError> {
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        let held = match record_name(name) {
            Some(_) => read.homes().find_map(|home| read.found::<Resource<Message>>(name, home).transpose()).transpose(),
            None => {
                let mut looked = 0;
                let named = read.homes().find_map(|home| {
                    let names = read.names(Resource::<Message>::CODE, "", home).inspect(|_| looked += 1);
                    // Compared as text first: an address is parsed only where it could match.
                    let named = names.filter(|full| full.ends_with(name) && record_name(full).as_deref() == Some(name));
                    let held =
                        named.filter_map(|full| read.held(Resource::<Message>::CODE, full, home).ok().flatten().map(|held| (full, held)));
                    held.min_by_key(|(_, held)| held.arrival).map(|(full, _)| (full, home))
                });
                flotilla_schema::reads::rows(<Resource<Message> as StoredKind>::KIND, looked);
                named.map_or(Ok(None), |(full, home)| read.found::<Resource<Message>>(full, home))
            }
        };
        let found = held.map_err(|error| ResourceError::other(error.to_string()))?;
        found.map(|found| self.stored_read(&read, namespace, &found)).transpose()
    }

    /// The message `home` stores as `full`, its whole address, as [`Self::verb_listing`] shows it.
    pub(crate) fn verb_get_at(
        &self,
        namespace: &str,
        full: &str,
        home: &str,
    ) -> Result<Option<ReadResourceObject<OldMessage>>, ResourceError> {
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        let found = read.found::<Resource<Message>>(full, home).map_err(|error| ResourceError::other(error.to_string()))?;
        found.map(|found| self.stored_read(&read, namespace, &found)).transpose()
    }

    /// `found` as the record the engine stores, with what it waits for.
    fn stored_read(
        &self,
        read: &ViewRead,
        namespace: &str,
        found: &Found<Resource<Message>>,
    ) -> Result<ReadResourceObject<OldMessage>, ResourceError> {
        let object = view::stored_view(&found.value, found.created_at, namespace).map_err(ResourceError::invalid)?;
        Ok(self.saying_what_it_waits_for(read, &found.home, found.created_at, &found.value, object))
    }

    /// The open messages to `receiver`, as [`Self::verb_listing`] shows them: Pending then Awaiting,
    /// read through the inbox's index. The listing spells each receiver as its inbox address, so a
    /// receiver that is no address has none.
    pub(crate) fn verb_open_to(&self, namespace: &str, receiver: &str) -> Result<Vec<ReadResourceObject<OldMessage>>, ResourceError> {
        let Ok(inbox) = receiver.parse::<Address>() else { return Ok(Vec::new()) };
        let mut rows = self.readable_in(&inbox, MessageLabel::Pending).map_err(ResourceError::other)?;
        rows.extend(self.readable_in(&inbox, MessageLabel::Awaiting).map_err(ResourceError::other)?);
        let created = self.created_of(&rows)?;
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        rows.into_iter()
            .zip(created)
            .map(|((home, resource), created)| {
                let object = view::stored_view(&resource, created, namespace).map_err(ResourceError::invalid)?;
                Ok(self.saying_what_it_waits_for(&read, &home, created, &resource, object))
            })
            .collect()
    }

    /// The message `id` homed at `home`, as the store holds it.
    pub fn found_at(&self, id: &str, home: &str) -> Result<Option<Found<Resource<Message>>>, ResourceError> {
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        read.found::<Resource<Message>>(id, home).map_err(|error| ResourceError::other(error.to_string()))
    }

    /// The message `id` homed at `home`, with its home and when it was created.
    pub fn load_at(&self, id: String, home: String) -> Result<Option<(String, CreatedAt, Resource<Message>)>, ResourceError> {
        let found = self.found_at(&id, &home)?;
        Ok(found.map(|found| (home, found.created_at, Resource::clone(&found.value))))
    }

    /// The message `id` homed at `home`, in the old shape.
    async fn view_at(
        &self,
        namespace: &str,
        roles: &FleetRoles,
        id: String,
        home: String,
    ) -> Result<Option<ReadResourceObject<OldMessage>>, ResourceError> {
        let Some((home, created, resource)) = self.load_at(id, home)? else { return Ok(None) };
        let object = self.view_of(created, &resource, namespace, roles).await?.map_err(ResourceError::invalid)?;
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        Ok(Some(self.saying_what_it_waits_for(&read, &home, created, &resource, object)))
    }

    /// The message `record` in `receiver`'s inbox (an old address), read by its exact identity.
    pub async fn view_to(
        &self,
        namespace: &str,
        receiver: &str,
        record: &str,
    ) -> Result<Option<ReadResourceObject<OldMessage>>, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let inbox = roles.inbox(receiver);
        self.view_in(namespace, &roles, inbox, record).await
    }

    /// Whether `inbox` holds the message `record`, read by its exact identity at every followed
    /// home without loading it.
    pub fn holds(&self, inbox: &Address, record: &str) -> Result<bool, ResourceError> {
        Ok(self.locate_in(inbox, record).map_err(ResourceError::other)?.is_some())
    }

    /// The message a person names by its old record name, in the old shape: read by its exact
    /// identity in each person role's inbox, refused when more than one holds the name.
    pub async fn view_for_person(&self, namespace: &str, record: &str) -> Result<ReadResourceObject<OldMessage>, String> {
        let (id, home) = self.person_message(namespace, record).await?;
        let roles = self.roles(namespace).await?;
        self.view_at(namespace, &roles, id, home)
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| format!("message `{record}` is not in this home's replica"))
    }

    /// Where the message `record` in `inbox` stands, read by its exact
    /// identity: the home holding it and what superseded it. Nothing of it is spelled.
    pub fn admitted(&self, inbox: &Address, record: &str) -> Result<Option<flotilla_messaging::AdmittedMessage>, ResourceError> {
        let Some((id, home)) = self.locate_in(inbox, record).map_err(ResourceError::other)? else { return Ok(None) };
        let Some((home, _, resource)) = self.load_at(id, home)? else { return Ok(None) };
        let superseded_by = match resource.state() {
            MessageState::Dropped { reason: DropReason::Superseded { by }, .. } => Some(by.name().to_owned()),
            _ => None,
        };
        Ok(Some(flotilla_messaging::AdmittedMessage { home, superseded_by }))
    }

    /// The delivered message in `intent`'s inbox that suppresses `intent`, if one does: one from
    /// its sender about its subject revision, awaiting a reply or an outcome (ADR 0055).
    /// Admission suppresses `intent` by it too; a producer that must act before admitting asks
    /// first. Its record name.
    pub fn open_superseded(&self, intent: &flotilla_messaging::Intent) -> Result<Option<String>, ResourceError> {
        self.answering(intent)
    }

    /// The delivered message in `intent`'s inbox from its sender about its subject revision that
    /// awaits a reply or an outcome, by its record name.
    fn answering(&self, intent: &flotilla_messaging::Intent) -> Result<Option<String>, ResourceError> {
        let Some(subject) = intent.subject() else { return Ok(None) };
        let (inbox, sender) = (&intent.inbox, &intent.sender);
        for (_, message) in self.in_inbox(inbox, MessageLabel::Awaiting).map_err(ResourceError::other)? {
            let spec = message.spec();
            if matches!(spec.expectation, Expectation::Nothing) || spec.sender != *sender {
                continue;
            }
            let about = spec.references.iter().rev().find(|reference| reference.subject);
            if about.is_some_and(|about| about.address == subject.address && about.revision == subject.revision.as_str()) {
                return Ok(record_name(message.name()));
            }
        }
        Ok(None)
    }

    async fn view_in(
        &self,
        namespace: &str,
        roles: &FleetRoles,
        inbox: Result<Address, String>,
        record: &str,
    ) -> Result<Option<ReadResourceObject<OldMessage>>, ResourceError> {
        // No message is admitted to a receiver that converts to no inbox.
        let inbox = match inbox {
            Ok(inbox) => inbox,
            Err(error) => {
                tracing::debug!(%record, %error, "a receiver with no inbox holds no message");
                return Ok(None);
            }
        };
        let Some((id, home)) = self.locate_in(&inbox, record).map_err(ResourceError::other)? else { return Ok(None) };
        self.view_at(namespace, roles, id, home).await
    }

    /// What the stall judge reads of crew seats' inboxes, in the old shape: for each of
    /// `receivers` (old crew addresses), its open messages, the last one admitted among those
    /// settled, and the one delivered last and not dropped since; then each `named` message,
    /// a (receiver, record) pair, by its exact identity. Each is read through an index or by
    /// key, so the read grows with the seats, not the inboxes' history. A message the records
    /// it names cannot spell is left out.
    pub async fn seat_messages(
        &self,
        namespace: &str,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Vec<ReadResourceObject<OldMessage>>, ResourceError> {
        let (roles, inboxes) = self.inboxes_of(namespace, receivers).await?;
        let rows = self.seat_rows(&inboxes, &named_inboxes(&roles, named))?;
        let receivers: Vec<String> = receivers.iter().cloned().chain(named.iter().map(|(receiver, _)| receiver.clone())).collect();
        self.spelled_to(rows, namespace, &roles, &receivers).await
    }

    /// What the stall judge reads of crew seats' inboxes: the messages [`Self::seat_messages`]
    /// reads, each as where it stands, with nothing of it spelled. A message is read as in the
    /// first of `receivers` or `named` (old crew addresses) asked for whose inbox holds it, as a
    /// convoy role's inbox is spelled with the first vessel its workflow gives the role.
    pub async fn seat_standings(
        &self,
        namespace: &str,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Vec<flotilla_messaging::SeatMessage>, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let mut seats = BTreeMap::new();
        for receiver in receivers {
            match roles.inbox(receiver) {
                Ok(inbox) => {
                    seats.entry(inbox).or_insert_with(|| receiver.clone());
                }
                Err(error) => tracing::debug!(%receiver, %error, "a receiver with no inbox holds no message"),
            }
        }
        let inboxes: BTreeSet<Address> = seats.keys().cloned().collect();
        let named = named_inboxes(&roles, named);
        for (inbox, receiver, _) in &named {
            seats.entry(inbox.clone()).or_insert_with(|| (*receiver).to_owned());
        }
        let rows = self.seat_rows(&inboxes, &named)?;
        let created = self.created_of(&rows)?;
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        Ok(rows
            .into_iter()
            .zip(created)
            .filter_map(|((home, resource), created)| {
                let seat = seats.get(&resource.spec().inbox)?.clone();
                standing(seat, &home, &resource, created, self.waits_for(&read, &home, created, &resource))
            })
            .collect())
    }

    /// Each `named` (receiver, record) message by its exact identity, where it stands with its
    /// body, read as in the receiver (an old crew address) it was asked for. Nothing of it is
    /// spelled.
    pub async fn sent_messages(
        &self,
        namespace: &str,
        named: &[(String, String)],
    ) -> Result<Vec<flotilla_messaging::SentMessage>, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let mut sent = Vec::new();
        for (inbox, receiver, record) in named_inboxes(&roles, named) {
            let Some((id, home)) = self.locate_in(&inbox, record).map_err(ResourceError::other)? else { continue };
            let Some((home, created, resource)) = self.load_at(id, home)? else { continue };
            sent.extend(self.sent_message(receiver.to_owned(), &home, &resource, created)?);
        }
        Ok(sent)
    }

    /// The latest message admitted to `intent`'s inbox from its sender that is still waiting for
    /// delivery, as [`Self::latest_admitted`] picks it: read through the inbox's pending index.
    pub fn undelivered_from(&self, intent: &flotilla_messaging::Intent) -> Result<Option<flotilla_messaging::SentMessage>, ResourceError> {
        let from: Vec<_> = self
            .pending_in(&intent.inbox)
            .map_err(ResourceError::other)?
            .into_iter()
            .filter(|(_, message)| message.spec().sender == intent.sender)
            .collect();
        let Some(row) = self.latest_admitted(from)? else { return Ok(None) };
        let created = self.created_of(std::slice::from_ref(&row))?;
        match created.into_iter().next() {
            Some(created) => self.sent_message(intent.inbox.to_string(), &row.0, &row.1, created),
            None => Ok(None),
        }
    }

    /// The latest open message admitted to `inbox` from `sender` that expects a reply and refers
    /// to one of `about`, at any revision, as [`Self::latest_admitted`] picks it: its record name.
    /// Read through the inbox's open indexes.
    pub fn awaited_reply_from(&self, sender: &Address, inbox: &Address, about: &[Address]) -> Result<Option<String>, ResourceError> {
        let awaited: Vec<_> = self
            .open_in(inbox)
            .map_err(ResourceError::other)?
            .into_iter()
            .filter(|(_, message)| {
                let spec = message.spec();
                let refers = spec.references.iter().any(|reference| about.contains(&reference.address));
                spec.sender == *sender && spec.expectation == Expectation::Reply && refers
            })
            .collect();
        Ok(self.latest_admitted(awaited)?.and_then(|(_, message)| record_name(message.name())))
    }

    /// The messages to `seats` (old crew addresses) still waiting for delivery that a supervisor
    /// sent and no fleet role did: each seat's pending index, in [`Self::in_admission_order`].
    pub async fn queued_briefs(&self, namespace: &str, seats: &[String]) -> Result<Vec<flotilla_messaging::SentMessage>, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let mut briefs = Vec::new();
        for seat in seats {
            let inbox = match roles.inbox(seat) {
                Ok(inbox) => inbox,
                Err(error) => {
                    tracing::debug!(%seat, %error, "a seat with no inbox holds no message");
                    continue;
                }
            };
            let rows: Vec<_> = self
                .pending_in(&inbox)
                .map_err(ResourceError::other)?
                .into_iter()
                .filter(|(_, message)| {
                    let spec = message.spec();
                    spec.relation == Relation::Supervisor && roles.role_of(&spec.sender).is_none()
                })
                .collect();
            let created = self.created_of(&rows)?;
            for ((home, message), created) in rows.iter().zip(created) {
                briefs.extend(self.sent_message(seat.clone(), home, message, created)?.map(|brief| (home.clone(), brief)));
            }
        }
        self.in_admission_order(&mut briefs, |brief| brief.standing.accepted_sequence);
        Ok(briefs.into_iter().map(|(_, brief)| brief).collect())
    }

    /// The newest message delivered to `seat` (an old crew address) that a supervisor sent and no
    /// fleet role did, delivered after `after` when given: an operator's resume or a supervisor's
    /// guidance. Read down the inbox's delivered index, newest first, to the first such message or
    /// the first delivered at or before `after`.
    pub async fn latest_guidance(
        &self,
        namespace: &str,
        seat: &str,
        after: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<flotilla_messaging::SeatMessage>, ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let inbox = match roles.inbox(seat) {
            Ok(inbox) => inbox,
            Err(error) => {
                tracing::debug!(%seat, %error, "a seat with no inbox holds no message");
                return Ok(None);
            }
        };
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        let found = last_guidance(&read.in_place(), &inbox, after, |sender| roles.role_of(sender).is_some());
        let Some((name, home)) = found.map_err(|error| ResourceError::other(error.to_string()))? else { return Ok(None) };
        let held = read.get::<Resource<Message>>(&name, &home).map_err(|error| ResourceError::other(error.to_string()))?;
        let Some(row) = held.map(|message| (home, Arc::unwrap_or_clone(message))) else { return Ok(None) };
        let created = self.created_of(std::slice::from_ref(&row))?;
        Ok(created.into_iter().next().and_then(|created| standing(seat.to_owned(), &row.0, &row.1, created, None)))
    }

    /// Each of `inboxes`' open messages, each home's last admitted among those settled and the one
    /// delivered last and not dropped since; then each `named` message by its exact identity,
    /// each held with its home. An inbox of [`Self::unread_inboxes`] is left out whole, and so is a
    /// named message that does not read.
    fn seat_rows(
        &self,
        inboxes: &BTreeSet<Address>,
        named: &[(Address, &str, &str)],
    ) -> Result<Vec<(String, Resource<Message>)>, ResourceError> {
        let mut rows = BTreeMap::new();
        let mut keep = |(home, message): (String, Resource<Message>)| {
            rows.entry(message.name().to_owned()).or_insert((home, message));
        };
        let unread = self.unread_inboxes()?;
        for inbox in inboxes.iter().filter(|inbox| unread.of(inbox).is_none()) {
            self.open_in(inbox).map_err(ResourceError::other)?.into_iter().for_each(&mut keep);
            self.newest_in(inbox, MessageLabel::Settled).map_err(ResourceError::other)?.into_iter().for_each(&mut keep);
            self.newest_delivered(inbox).map_err(ResourceError::other)?.into_iter().for_each(&mut keep);
        }
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        for (inbox, _, record) in named {
            if let Some((id, home)) = self.locate_in(inbox, record).map_err(ResourceError::other)? {
                if read.unreadable(Resource::<Message>::CODE, &id, &home).is_some() {
                    continue;
                }
                self.load_at(id, home)?.map(|(home, _, message)| (home, message)).into_iter().for_each(&mut keep);
            }
        }
        Ok(rows.into_values().collect())
    }

    /// The inboxes holding a message this build cannot read (#5339).
    fn unread_inboxes(&self) -> Result<UnreadInboxes, ResourceError> {
        let mut unread = UnreadInboxes::default();
        for message in self.read().map_err(|error| ResourceError::other(error.to_string()))?.every_unreadable(Resource::<Message>::CODE) {
            let reason = message.error().to_string();
            match message.texts.get("inbox") {
                Some(inbox) => drop(unread.named.entry(inbox.clone()).or_insert(reason)),
                None => drop(unread.unknown.get_or_insert(reason)),
            }
        }
        Ok(unread)
    }

    /// Those of `receivers` (old crew addresses) whose inbox holds a message this build cannot
    /// read, each with why: what waits there is not known.
    pub async fn unread_seats(&self, namespace: &str, receivers: &[String]) -> Result<BTreeMap<String, String>, ResourceError> {
        let unread = self.unread_inboxes()?;
        if unread.named.is_empty() && unread.unknown.is_none() {
            return Ok(BTreeMap::new());
        }
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let reason = |receiver: &String| Some((receiver.clone(), unread.of(&roles.inbox(receiver).ok()?)?.clone()));
        Ok(receivers.iter().filter_map(reason).collect())
    }

    /// The inboxes old receivers' messages are in. A person's role depends on the message's
    /// context, so a person is read in every person role's inbox.
    async fn inboxes_of(&self, namespace: &str, receivers: &[String]) -> Result<(FleetRoles, BTreeSet<Address>), ResourceError> {
        let roles = self.roles(namespace).await.map_err(ResourceError::invalid)?;
        let mut inboxes = BTreeSet::new();
        for receiver in receivers {
            if flotilla_resources::person_name(receiver).is_some() {
                inboxes.extend(self.person_inboxes(namespace).await.map_err(ResourceError::other)?);
                continue;
            }
            match roles.inbox(receiver) {
                Ok(inbox) => {
                    inboxes.insert(inbox);
                }
                Err(error) => tracing::debug!(%receiver, %error, "a receiver with no inbox holds no message"),
            }
        }
        Ok((roles, inboxes))
    }

    /// `rows` in the old shape, those spelled to one of `receivers`: a convoy role's inbox is
    /// spelled with the vessel holding it. The records read are those the rows name.
    async fn spelled_to(
        &self,
        rows: Vec<(String, Resource<Message>)>,
        namespace: &str,
        roles: &FleetRoles,
        receivers: &[String],
    ) -> Result<Vec<ReadResourceObject<OldMessage>>, ResourceError> {
        let created = self.created_of(&rows)?;
        let messages: Vec<(CreatedAt, Resource<Message>)> =
            created.into_iter().zip(&rows).map(|(created, (_, resource))| (created, resource.clone())).collect();
        let views = self.old_views(namespace, roles, &messages).await?;
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        Ok(rows
            .into_iter()
            .zip(&messages)
            .zip(views)
            .filter_map(|(((home, resource), (created, _)), view)| match view {
                Ok(object) if receivers.contains(&object.spec.receiver) => {
                    Some(self.saying_what_it_waits_for(&read, &home, *created, &resource, object))
                }
                Ok(_) => None,
                Err(error) => {
                    tracing::debug!(message_name = resource.name(), %error, "engine message has no old-shaped view");
                    None
                }
            })
            .collect())
    }

    /// A message created at `created` in the old shape, on the records it names, read now.
    async fn view_of(
        &self,
        created: CreatedAt,
        resource: &Resource<Message>,
        namespace: &str,
        roles: &FleetRoles,
    ) -> Result<Result<ResourceObject<OldMessage>, String>, ResourceError> {
        Ok(self.old_views(namespace, roles, &[(created, resource.clone())]).await?.pop().expect("one view per message"))
    }
}

/// A message as the engine stores it, read by [`MessagePrimitives::find_stored`].
#[derive(Debug, Clone)]
pub struct StoredMessage {
    /// Its home: its receiver's, which admitted it.
    pub home: String,
    pub created: CreatedAt,
    pub resource: Resource<Message>,
    /// On a replica miss, the age of the read at its home.
    pub age_micros: Option<i64>,
}

/// A message an admission read: its id, its home, the version read, and,
/// for a read routed to its home, that it was remote and how old it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRead {
    pub id: String,
    pub home: String,
    pub version: u64,
    pub remote: bool,
    pub age_micros: i64,
}

/// An admitted intent in the old shape, waiting for its consumer.
/// Crew code's port onto this path (`flotilla_messaging::EngineMessages`).
#[async_trait::async_trait]
impl flotilla_messaging::EngineMessages for MessagePrimitives {
    async fn holds(&self, inbox: &Address, record: &str) -> Result<bool, ResourceError> {
        MessagePrimitives::holds(self, inbox, record)
    }
    async fn admitted(&self, inbox: &Address, record: &str) -> Result<Option<flotilla_messaging::AdmittedMessage>, ResourceError> {
        MessagePrimitives::admitted(self, inbox, record)
    }
    async fn open_superseded(&self, intent: &flotilla_messaging::Intent) -> Result<Option<String>, ResourceError> {
        MessagePrimitives::open_superseded(self, intent)
    }
    async fn undelivered_from(
        &self,
        intent: &flotilla_messaging::Intent,
    ) -> Result<Option<flotilla_messaging::SentMessage>, ResourceError> {
        MessagePrimitives::undelivered_from(self, intent)
    }
    async fn awaited_reply_from(&self, sender: &Address, inbox: &Address, about: &[Address]) -> Result<Option<String>, ResourceError> {
        MessagePrimitives::awaited_reply_from(self, sender, inbox, about)
    }
    async fn fleet_role(&self, namespace: &str, role: &str) -> Result<Address, ResourceError> {
        MessagePrimitives::fleet_role(self, namespace, role).await
    }
    async fn person(&self, namespace: &str, person: Option<&str>, project: Option<&str>) -> Result<Address, ResourceError> {
        MessagePrimitives::person_role(self, namespace, person, project).await
    }
    async fn queued_briefs(&self, namespace: &str, seats: &[String]) -> Result<Vec<flotilla_messaging::SentMessage>, ResourceError> {
        MessagePrimitives::queued_briefs(self, namespace, seats).await
    }
    async fn latest_guidance(
        &self,
        namespace: &str,
        seat: &str,
        after: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<Option<flotilla_messaging::SeatMessage>, ResourceError> {
        MessagePrimitives::latest_guidance(self, namespace, seat, after).await
    }
    async fn unread_seats(&self, namespace: &str, receivers: &[String]) -> Result<BTreeMap<String, String>, ResourceError> {
        MessagePrimitives::unread_seats(self, namespace, receivers).await
    }

    async fn seat_standings(
        &self,
        namespace: &str,
        receivers: &[String],
        named: &[(String, String)],
    ) -> Result<Vec<flotilla_messaging::SeatMessage>, ResourceError> {
        MessagePrimitives::seat_standings(self, namespace, receivers, named).await
    }
    async fn sent_messages(
        &self,
        namespace: &str,
        named: &[(String, String)],
    ) -> Result<Vec<flotilla_messaging::SentMessage>, ResourceError> {
        MessagePrimitives::sent_messages(self, namespace, named).await
    }
    async fn admit(&self, name: &str, intent: &flotilla_messaging::Intent) -> Result<flotilla_messaging::Admitted, ResourceError> {
        MessagePrimitives::admit(self, name, intent).await
    }
    async fn resolve_in_reply_to(&self, intent: &flotilla_messaging::Intent) -> MessageResolution {
        MessagePrimitives::resolve_in_reply_to(self, intent).await
    }
    async fn withdraw(&self, namespace: &str, receiver: &str, record: &str, convoy: &str) -> Result<(), String> {
        MessagePrimitives::withdraw(self, namespace, receiver, record, convoy).await
    }
    fn home(&self) -> String {
        self.home.clone()
    }
    async fn await_reply(
        &self,
        namespace: &str,
        name: &str,
        intent: &flotilla_messaging::Intent,
        home: &str,
        kind: &str,
        stall: Option<&flotilla_messaging::StallOf>,
    ) -> Result<bool, String> {
        MessagePrimitives::await_reply(self, namespace, name, intent, home, kind, stall).await
    }
    async fn end_stalls(&self, namespace: &str, seats: &[String], stalled: &[String], reason: &str) -> Result<Vec<String>, String> {
        MessagePrimitives::end_stalls(self, namespace, seats, stalled, reason).await
    }
    async fn uncovered_work(
        &self,
        namespace: &str,
        receiver: &str,
        claimed: Option<chrono::DateTime<chrono::Utc>>,
    ) -> Result<flotilla_messaging::UncoveredWork, String> {
        MessagePrimitives::uncovered_work(self, namespace, receiver, claimed).await
    }
    async fn delivery_wait(&self, namespace: &str) -> Result<Option<String>, String> {
        MessagePrimitives::delivery_wait(self, namespace).await
    }
    fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, ResourceError> {
        MessagePrimitives::changes(self)
    }
    fn inbox_changes(&self) -> Result<futures::stream::BoxStream<'static, flotilla_messaging::InboxChange>, ResourceError> {
        MessagePrimitives::inbox_changes(self)
    }
    async fn end_questions(&self, namespace: &str, seats: &[String], reason: &str) -> Result<Vec<String>, String> {
        MessagePrimitives::end_questions(self, namespace, seats, reason).await
    }
    fn person_named(&self, name: &str) -> String {
        MessagePrimitives::person_named(self, name)
    }

    async fn awaited_people(&self, namespace: &str, seat: &str) -> Result<Vec<String>, String> {
        MessagePrimitives::awaited_people(self, namespace, seat).await
    }
    fn open_questions(&self) -> Result<Vec<flotilla_messaging::SessionQuestion>, String> {
        MessagePrimitives::open_questions(self)
    }
    fn outside_session(&self, session: &Address) -> Result<Option<flotilla_messaging::OutsideSession>, String> {
        MessagePrimitives::outside_session(self, session)
    }
    fn asked_session(&self, message: &Address) -> Result<flotilla_messaging::AskedSession, String> {
        MessagePrimitives::asked_session(self, message)
    }
    async fn listening(&self, message: &Address) -> bool {
        MessagePrimitives::listening(self, message).await
    }
    fn charter_notices(self: Arc<Self>, namespace: &str) -> Box<dyn flotilla_messaging::CharterNotices> {
        Box::new(EngineCharterNotices { primitives: self, namespace: namespace.to_owned() })
    }
}

/// Charter notifications admitted on the engine path, in one namespace.
pub struct EngineCharterNotices {
    pub primitives: Arc<MessagePrimitives>,
    pub namespace: String,
}

#[async_trait::async_trait]
impl flotilla_messaging::CharterNotices for EngineCharterNotices {
    fn namespace(&self) -> &str {
        &self.namespace
    }
    fn pass(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(&self.primitives.charter_pass)
    }
    async fn sender(&self) -> Result<Option<Address>, ResourceError> {
        let Ok(roles) = self.primitives.roles_or_wait(&self.namespace).await.map_err(ResourceError::other)? else { return Ok(None) };
        let sender = roles.address(FLEET_STORE.name).ok_or_else(|| ResourceError::invalid("the fleet-store role is not declared"))?;
        Ok(Some(sender))
    }
    async fn existing(&self, inbox: &Address, name: &str) -> Result<bool, ResourceError> {
        // The engine admits in the create: a stored message is admitted.
        Ok(self.primitives.locate_in(inbox, name).map_err(ResourceError::other)?.is_some())
    }
    async fn admit(&self, name: &str, intent: &flotilla_messaging::Intent) -> Result<(), ResourceError> {
        self.primitives.admit_succeeding(name, intent).await
    }
}

/// The inboxes one pass's followed Messages were written to, with the inbox of each sender whose
/// awaited reply was recorded or ended; every inbox once a home must be read again, or a name is
/// no message address.
fn inbox_change(
    followed: Vec<flotilla_engine_store::follow::Followed>,
    open: &awaiting::OpenAwaiting,
) -> Option<flotilla_messaging::InboxChange> {
    let mut touched = BTreeSet::new();
    for followed in followed {
        let inbox = match followed {
            flotilla_engine_store::follow::Followed::Changed(identity)
                if identity.kind == <Resource<flotilla_state_machines::machines::awaiting_reply::AwaitingReply> as StoredKind>::CODE =>
            {
                match open.awaiting_reply(&identity.home, &identity.name) {
                    Ok(None) => continue,
                    Ok(sender) => sender,
                    Err(error) => {
                        tracing::debug!(record = %identity.name, %error, "whose awaited reply changed does not read");
                        return Some(flotilla_messaging::InboxChange::Rescanned);
                    }
                }
            }
            flotilla_engine_store::follow::Followed::Changed(identity) => {
                identity.name.parse::<Address>().ok().filter(|name| name.kind() == AddressKind::Message).and_then(|name| name.parent())
            }
            flotilla_engine_store::follow::Followed::Rescan(_) => None,
        };
        match inbox {
            Some(inbox) => touched.insert(inbox),
            None => return Some(flotilla_messaging::InboxChange::Rescanned),
        };
    }
    (!touched.is_empty()).then_some(flotilla_messaging::InboxChange::Touched(touched))
}

/// Where a message created at `created` stands, read as in `seat`'s inbox, with what it `waits_for`.
fn standing(
    seat: String,
    home: &str,
    resource: &Resource<Message>,
    created: CreatedAt,
    waits_for: Option<String>,
) -> Option<flotilla_messaging::SeatMessage> {
    let Some(name) = record_name(resource.name()) else {
        tracing::debug!(message_name = resource.name(), "an engine message with no record name is not read at a seat");
        return None;
    };
    Some(flotilla_messaging::SeatMessage {
        seat,
        name,
        phase: view::old_phase(resource),
        reason: waits_for.or_else(|| view::old_reason(resource)),
        home: home.to_owned(),
        accepted_sequence: resource.spec().admitted_seq,
        created: created.to_datetime(),
        since: view::since(resource),
        delivered_at: view::delivered_at(resource),
    })
}

impl MessagePrimitives {
    /// A message read as in `seat`: where it stands, with its body and the message it supersedes.
    fn sent_message(
        &self,
        seat: String,
        home: &str,
        resource: &Resource<Message>,
        created: CreatedAt,
    ) -> Result<Option<flotilla_messaging::SentMessage>, ResourceError> {
        let read = self.read().map_err(|error| ResourceError::other(error.to_string()))?;
        let spec = resource.spec();
        let standing = standing(seat, home, resource, created, self.waits_for(&read, home, created, resource));
        Ok(standing.map(|standing| flotilla_messaging::SentMessage {
            standing,
            body: view::body_text(spec.body.value()),
            supersedes: spec.supersedes.as_ref().and_then(|older| record_name(&older.name)),
        }))
    }
}

fn named_inboxes<'a>(roles: &FleetRoles, named: &'a [(String, String)]) -> Vec<(Address, &'a str, &'a str)> {
    named
        .iter()
        .filter_map(|(receiver, record)| match roles.inbox(receiver) {
            Ok(inbox) => Some((inbox, receiver.as_str(), record.as_str())),
            Err(error) => {
                tracing::debug!(%receiver, %record, %error, "a receiver with no inbox holds no message");
                None
            }
        })
        .collect()
}

/// Whether `state` is a message delivered to `receiver`: awaiting or settled with it as receiver.
/// A receipt alone leaves a message pending with no receiver, and one dropped is not delivered.
fn delivered_to(state: &MessageState, receiver: &Receiver) -> bool {
    matches!(state, MessageState::Awaiting { receiver: delivered, .. } | MessageState::Settled { receiver: Some(delivered), .. } if delivered == receiver)
}

/// The Message document `intent` is admitted from at its receiver's home, named `name`.
pub fn message_document(namespace: &str, name: &str, intent: &flotilla_messaging::Intent) -> serde_json::Value {
    serde_json::json!({
        "apiVersion": "flotilla.work/v1", "kind": "Message",
        "metadata": { "name": name, "namespace": namespace }, "spec": intent
    })
}

#[cfg(test)]
mod tests {
    use flotilla_state_machines::machines::{consumer::ConsumerKind, message::DropReason};

    use super::*;

    // #4310: an acknowledgement whose own deliver was refused is taken only when the message was
    // delivered to the person; any other refusal stays an error.
    #[test]
    fn only_a_message_delivered_to_the_person_counts_as_taken() {
        let person = Receiver { kind: ConsumerKind::Person, id: "person".into(), host: "home".into() };
        let other = Receiver { kind: ConsumerKind::AgentSession, id: "session".into(), host: "home".into() };
        let by: Address = "project:standing/role:operator".parse().expect("address");
        let at = Timestamp(1);
        assert!(delivered_to(&MessageState::Settled { receiver: Some(person.clone()), delivered_at: Some(at) }, &person));
        assert!(delivered_to(&MessageState::Awaiting { receiver: person.clone(), delivered_at: at }, &person));
        assert!(!delivered_to(&MessageState::Pending, &person), "a receipt alone delivers nothing");
        assert!(!delivered_to(&MessageState::Settled { receiver: Some(other.clone()), delivered_at: Some(at) }, &person));
        assert!(!delivered_to(&MessageState::Settled { receiver: None, delivered_at: None }, &person));
        let withdrawn = DropReason::Withdrawn { by: by.clone(), authority: by };
        let dropped = MessageState::Dropped { reason: withdrawn, receiver: Some(person.clone()), delivered_at: Some(at), watermark: None };
        assert!(!delivered_to(&dropped, &person));
    }
}
