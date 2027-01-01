//! Follows this home's running terminals: one connection to each Cleat daemon they run in, through
//! the socket it is published by ([`CleatSockets`]). What a daemon sees of a session is taken in as
//! it changes, so a terminal nothing happens in costs nothing here.
//!
//! While a session is not seen, as when its daemon cannot be reached, its screen reads unobservable,
//! and whether it still runs is asked of its exit receipt and its pool, at growing intervals. A
//! reading of the harness's own hooks stands over the screen's for a while; the screen's is taken in
//! again when that is over.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use chrono::Utc;
use flotilla_provisioning::engine::terminal_actuator::{ScreenReading, Taken, TerminalFollower, TerminalSight};
use flotilla_resources::{
    lifecycle_reads::{RecordChange, TerminalsOnly},
    looks_like_terminal_reply,
    terminal_records::TerminalRecord,
    ScreenObstruction, TerminalAttention, TerminalAttentionSource, TerminalAttentionState, TerminalOccupancy,
};
use flotilla_store::load_metrics::{attributed, caller};
use flotilla_terminal::{
    feed::{AgentSight, FindSocket, PoolSight, SessionFeed, SessionSight, SightObstruction},
    TerminalPool,
};
use tokio::{
    sync::{broadcast::error::RecvError, watch, Notify},
    time::Instant,
};
use tokio_util::task::AbortOnDropHandle;
use tracing::{debug, warn};

use super::{
    cleat_publications::{CarriedDaemon, CleatSockets, Endpoint},
    state::ControllerRuntimeState,
    terminal::TerminalControllerRuntime,
};

/// How long after a hook's reading gives way the screen's is taken in again: the reading is told to
/// the crew's AgentSession a little after its terminal, and stands there as long.
const HOOK_TOLD_WITHIN: chrono::TimeDelta = chrono::TimeDelta::seconds(1);

/// How soon a launch whose session is not seen is looked at again, at first and at most.
const LOOK_AGAIN: std::ops::RangeInclusive<Duration> = Duration::from_secs(1)..=Duration::from_secs(60);

/// The feed each followed session is told on, by the session's id in its pool, with the place whose
/// follower put it there. A feed kept here keeps its daemon connected.
#[derive(Default)]
pub(super) struct TerminalFeeds(Mutex<HashMap<String, (Arc<Notify>, SessionFeed)>>);

impl TerminalFeeds {
    pub(super) fn of(&self, session: &str) -> Option<SessionFeed> {
        self.lock().get(session).map(|(_, feed)| feed.clone())
    }

    pub(super) fn follow(&self, by: &Arc<Notify>, session: &str, feed: SessionFeed) {
        self.lock().insert(session.to_owned(), (Arc::clone(by), feed));
    }

    /// Forgets the sessions `by` follows but those that `runs` holds of. One that another place has
    /// taken over stays.
    fn keep(&self, by: &Arc<Notify>, runs: impl Fn(&str) -> bool) {
        self.lock().retain(|session, (follower, _)| !Arc::ptr_eq(follower, by) || runs(session));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Arc<Notify>, SessionFeed)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// One daemon's sessions: those in one pool of one environment, or of one vessel on an SSH host,
/// that name the same daemon.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Place {
    environment: String,
    vessel: Option<String>,
    pool: String,
    daemon: Option<(String, String)>,
}

/// The task following one place's daemon.
struct Following {
    launches: watch::Sender<Vec<TerminalRecord>>,
    /// Something that may bear on what was taken in has changed.
    look: Arc<Notify>,
    _task: AbortOnDropHandle<()>,
}

/// Follows every running launch here until the launches' changes close.
pub(super) async fn follow_terminals(provider: Arc<TerminalControllerRuntime>, follower: Arc<TerminalFollower<TerminalControllerRuntime>>) {
    let state = Arc::clone(&provider.state);
    let reads = state.daemon.lifecycle_reads();
    let (mut changes, mut observed, home) = match reads.terminals(TerminalsOnly::FOLLOWING) {
        Ok(terminals) => (terminals.changes(), terminals.observations().subscribe(), terminals.home().to_owned()),
        Err(error) => return warn!(%error, "the terminals here cannot be followed"),
    };
    let mut registered = state.environment_registered.subscribe();
    let mut answering = state.agents_answering.subscribe();
    let mut followed = HashMap::<Place, Following>::new();
    loop {
        match reads.terminals(TerminalsOnly::FOLLOWING).and_then(|terminals| terminals.live()) {
            Ok(live) => {
                let mut places = HashMap::<Place, Vec<TerminalRecord>>::new();
                for record in live.into_iter().filter(TerminalRecord::is_running) {
                    places.entry(place(&state, &record)).or_default().push(record);
                }
                followed.retain(|place, _| places.contains_key(place));
                for (place, records) in places {
                    match followed.get(&place) {
                        Some(following) => {
                            following.launches.send_if_modified(|held| {
                                let changed = *held != records;
                                *held = records;
                                changed
                            });
                        }
                        None => {
                            let following = follow(&provider, &follower, place.clone(), records);
                            followed.insert(place, following);
                        }
                    }
                }
            }
            Err(error) => warn!(%error, "the running terminals could not be read; those followed stay followed until the next change"),
        }
        // Until the launches change; the rest is for whoever follows the launch or place it names.
        loop {
            tokio::select! {
                change = changes.recv() => match change {
                    Ok(RecordChange::Changed { home: changed, .. }) if changed != home => {}
                    Ok(_) | Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => return,
                },
                name = observed.recv() => match name {
                    Ok(name) => {
                        let holds = |following: &&Following| following.launches.borrow().iter().any(|launch| launch.name == name);
                        followed.values().filter(holds).for_each(|following| following.look.notify_one());
                    }
                    Err(RecvError::Lagged(_)) => followed.values().for_each(|following| following.look.notify_one()),
                    Err(RecvError::Closed) => return,
                },
                Ok(()) = registered.changed() => followed.values().for_each(|following| following.look.notify_one()),
                environment = answering.recv() => {
                    let answers = |place: &Place| environment.as_ref().map_or(true, |answers| answers.as_str() == place.environment);
                    followed.iter().filter(|(place, _)| answers(place)).for_each(|(_, following)| following.look.notify_one());
                }
            }
        }
    }
}

fn place(state: &ControllerRuntimeState, record: &TerminalRecord) -> Place {
    Place {
        environment: record.environment.clone(),
        vessel: state.ssh_host.contains_key(&record.environment).then(|| record.vessel.clone()).flatten(),
        pool: record.pool.clone(),
        daemon: record.cleat_endpoint().map(|endpoint| (endpoint.runtime_root, endpoint.daemon)),
    }
}

fn follow(
    provider: &Arc<TerminalControllerRuntime>,
    follower: &Arc<TerminalFollower<TerminalControllerRuntime>>,
    place: Place,
    records: Vec<TerminalRecord>,
) -> Following {
    let (launches, told) = watch::channel(records);
    let look = Arc::new(Notify::new());
    let eyes = Eyes {
        provider: Arc::clone(provider),
        follower: Arc::clone(follower),
        place,
        look: Arc::clone(&look),
        feed: None,
        taken: HashMap::new(),
        look_again: None,
    };
    let task = tokio::spawn(attributed(caller("terminal following"), eyes.follow(told)));
    Following { launches, look, _task: AbortOnDropHandle::new(task) }
}

/// What was last taken in of a launch.
struct Last {
    sight: PoolSightOf,
    /// It is to be looked at again: its session is not seen.
    again: bool,
    /// Its harness's recognizer was asked for on this connection.
    recognizer_set: bool,
}

/// What a feed says of one session.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PoolSightOf {
    /// The pool is being reached for the first time.
    Connecting,
    Unseen,
    /// The pool is seen, and does not show the session running.
    Gone,
    Seen(SessionSight),
}

struct Eyes {
    provider: Arc<TerminalControllerRuntime>,
    follower: Arc<TerminalFollower<TerminalControllerRuntime>>,
    place: Place,
    look: Arc<Notify>,
    /// None while the place's pool cannot be reached.
    feed: Option<SessionFeed>,
    /// By launch.
    taken: HashMap<String, Last>,
    /// When, and how long after the last time, the launches not seen are looked at again.
    look_again: Option<(Instant, Duration)>,
}

/// Its last launch has ended, or is followed elsewhere: its task is dropped where it waits.
impl Drop for Eyes {
    fn drop(&mut self) {
        self.provider.state.terminal_feeds.keep(&self.look, |_| false);
    }
}

impl Eyes {
    async fn follow(mut self, mut launches: watch::Receiver<Vec<TerminalRecord>>) {
        loop {
            let records = launches.borrow_and_update().clone();
            self.taken.retain(|launch, _| records.iter().any(|record| record.name == *launch));
            let runs = |session: &str| records.iter().any(|record| record.session_id() == Some(session));
            self.provider.state.terminal_feeds.keep(&self.look, runs);
            if self.feed.is_none() {
                self.reach(&records).await;
            }
            let sight = self.feed.as_mut().map(|feed| feed.borrow_and_update().clone());
            let waits_until = match self.take(&records, sight).await {
                Some(waits_until) => waits_until,
                None => return,
            };
            let again = self.look_again.map(|(at, _)| at);
            let wake = again.into_iter().chain(waits_until).min();
            tokio::select! {
                changed = launches.changed() => if changed.is_err() { return },
                changed = changed(self.feed.as_mut()) => if changed.is_err() { self.feed = None },
                () = self.look.notified() => self.look_now(),
                () = until(wake) => if again.is_some_and(|at| at <= Instant::now()) { self.look_now() },
            }
        }
    }

    /// Takes the unseen launches in again at the next pass.
    fn look_now(&mut self) {
        for last in self.taken.values_mut() {
            last.again |= !matches!(last.sight, PoolSightOf::Seen(_));
        }
        if let Some((at, _)) = &mut self.look_again {
            *at = Instant::now();
        }
    }

    /// Follows the pool the launches run in, if it can be reached now.
    async fn reach(&mut self, records: &[TerminalRecord]) {
        let Some(record) = records.first() else { return };
        let pool = match self.provider.pool_for_launch(record).await {
            Ok(pool) => pool,
            Err(error) => {
                debug!(environment = self.place.environment, %error, "a terminal pool cannot be followed yet");
                return;
            }
        };
        self.feed = Some(pool.follow(self.find(record.clone(), Arc::clone(&pool))).await);
    }

    fn find(&self, record: TerminalRecord, pool: Arc<dyn TerminalPool>) -> FindSocket {
        let state = Arc::clone(&self.provider.state);
        Arc::new(move || {
            let (state, record, pool) = (Arc::clone(&state), record.clone(), Arc::clone(&pool));
            Box::pin(async move {
                let endpoint = match (record.cleat_endpoint(), record.session_id()) {
                    (Some(endpoint), _) => endpoint,
                    (None, Some(session)) => pool.cleat_endpoint(session).await?.ok_or("the session's Cleat daemon is not known")?,
                    (None, None) => return Err("the launch has no session".to_owned()),
                };
                let daemon = CarriedDaemon {
                    vessel: record.vessel.clone(),
                    name: endpoint.daemon.clone(),
                    display: String::new(),
                    endpoint: Endpoint::Cleat(endpoint),
                    environment: record.environment.clone(),
                };
                state.socket(&daemon).await
            })
        })
    }

    /// Takes in what is new of `records` in `sight`, none where their pool cannot be reached. Gives
    /// when a hook's reading next stops standing over a screen's, and none once the controller has
    /// stopped.
    async fn take(&mut self, records: &[TerminalRecord], sight: Option<PoolSight>) -> Option<Option<Instant>> {
        let mut waits_until: Option<Instant> = None;
        let due = self.look_again.is_none_or(|(at, _)| at <= Instant::now());
        for record in records {
            let Some(session) = record.session_id() else { continue };
            if let Some(feed) = &self.feed {
                self.provider.state.terminal_feeds.follow(&self.look, session, feed.clone());
            }
            let seen = match &sight {
                Some(PoolSight::Connecting) => PoolSightOf::Connecting,
                None | Some(PoolSight::Unseen(_)) => PoolSightOf::Unseen,
                Some(PoolSight::Seen(sessions)) => {
                    sessions.get(session).map_or(PoolSightOf::Gone, |sight| PoolSightOf::Seen(of_program(record, sight)))
                }
            };
            let reads = self.provider.state.daemon.lifecycle_reads();
            let stands = || {
                let observed = reads.terminals(TerminalsOnly::FOLLOWING).ok()?.observations().get(&record.name)?;
                Some(observed.screen_waits_until()? + HOOK_TOLD_WITHIN)
            };
            let last = self.taken.get(&record.name);
            let connected = !matches!(last, Some(Last { sight: PoolSightOf::Gone | PoolSightOf::Seen(_), .. }));
            let recognizer_set = !connected && last.is_some_and(|last| last.recognizer_set);
            let overdue = matches!(seen, PoolSightOf::Seen(_)) && stands().is_some_and(|at| at <= flotilla_resources::clock::now());
            let mut again = last.is_some_and(|last| last.again);
            let mut set = recognizer_set;
            let new = last.is_none_or(|last| last.sight != seen);
            if new && seen == PoolSightOf::Connecting {
                // It is likely to be seen in a moment, and is looked at without being seen if it is not.
                again = true;
            } else if overdue || new || again && due {
                again = false;
                let sight = match &seen {
                    PoolSightOf::Connecting | PoolSightOf::Unseen | PoolSightOf::Gone => TerminalSight::Unseen,
                    PoolSightOf::Seen(sight) => {
                        set |= self.provider.look_after(record, session, sight, connected, recognizer_set).await;
                        TerminalSight::Seen(reading(record, sight))
                    }
                };
                match self.follower.take(record, sight).await {
                    Taken::Settled => {}
                    Taken::Again => again = true,
                    Taken::Stopped => return None,
                }
            }
            let last = Last { sight: seen, again, recognizer_set: set };
            self.taken.insert(record.name.clone(), last);
            if let Some(at) = stands() {
                let left = (at - flotilla_resources::clock::now()).to_std().unwrap_or_default();
                let at = Instant::now() + left;
                waits_until = Some(waits_until.map_or(at, |held| held.min(at)));
            }
        }
        self.look_again = match self.look_again {
            _ if !self.taken.values().any(|last| last.again) => None,
            Some(waiting) if !due => Some(waiting),
            held => {
                let after = held.map_or(*LOOK_AGAIN.start(), |(_, after)| (after * 2).min(*LOOK_AGAIN.end()));
                Some((Instant::now() + after, after))
            }
        };
        Some(waits_until)
    }
}

async fn changed(feed: Option<&mut SessionFeed>) -> Result<(), watch::error::RecvError> {
    match feed {
        Some(feed) => feed.changed().await,
        None => std::future::pending().await,
    }
}

async fn until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// `sight` less what says nothing of `record`'s program. Whether a tool's screen changes is not
/// read by anyone: one that prints is not an agent at work, nor one that is quiet an agent between
/// turns. So what it prints is no change (#6148).
fn of_program(record: &TerminalRecord, sight: &SessionSight) -> SessionSight {
    match record.is_agent() || sight.of_agent {
        true => sight.clone(),
        false => SessionSight { agent: AgentSight::Unknown, output_changed_at: None, ..sight.clone() },
    }
}

/// `sight` as the launch's record is told of it.
fn reading(record: &TerminalRecord, sight: &SessionSight) -> ScreenReading {
    let state = attention(sight.agent);
    let obstruction = match &sight.obstruction {
        Some(SightObstruction::ScrolledBack) => Some(ScreenObstruction::ScrolledBack),
        Some(SightObstruction::HookReview) => Some(ScreenObstruction::HookReview),
        Some(SightObstruction::Draft(draft)) => Some(ScreenObstruction::ComposerText {
            reply: looks_like_terminal_reply(draft).then(|| draft.clone()),
            chars: draft.chars().count(),
        }),
        Some(SightObstruction::LoginExpired) | None => None,
    };
    let harness = record.agent().map_or("agent", |agent| agent.adapter.as_str());
    let failure = (sight.obstruction == Some(SightObstruction::LoginExpired)).then(|| {
        format!("{harness} authentication failed for the selected credential in environment {}: login expired", record.environment)
    });
    ScreenReading {
        attention: Some(TerminalAttention { state, as_of: flotilla_resources::clock::now(), source: TerminalAttentionSource::Screen }),
        obstruction,
        occupancy: if sight.occupied { TerminalOccupancy::Occupied } else { TerminalOccupancy::Vacant },
        output_changed_at: sight.output_changed_at.and_then(|at| chrono::DateTime::<Utc>::from_timestamp_millis(at.try_into().ok()?)),
        failure,
    }
}

pub(super) fn attention(agent: AgentSight) -> TerminalAttentionState {
    match agent {
        AgentSight::Working => TerminalAttentionState::Working,
        AgentSight::NeedsInput => TerminalAttentionState::NeedsInput,
        AgentSight::Idle => TerminalAttentionState::Idle,
        AgentSight::Unknown => TerminalAttentionState::Unobservable,
    }
}
