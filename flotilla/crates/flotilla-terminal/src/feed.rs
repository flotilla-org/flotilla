//! What a pool sees of its sessions, told as it changes: [`TerminalPool::follow`]. Nothing is asked
//! while nothing changes.
//!
//! [`TerminalPool::follow`]: crate::TerminalPool::follow

use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

use cleat_client::{
    client::{Client, Observation},
    connection::Connection,
    transport::{ByteStream, Open, Socket},
};
use cleat_protocol::{
    packet::ObservedRole,
    program_status::{ProgramState, ProgramStatusSource},
    screen_activity::ScreenActivity,
};
use futures::future::BoxFuture;
use tokio::sync::{watch, Notify};

/// What the agent in a session appears to be doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentSight {
    Working,
    /// It waits at a prompt for a person.
    NeedsInput,
    /// It is between turns, at an empty composer.
    Idle,
    /// It cannot be told. [`SessionSight::obstruction`] may say why.
    Unknown,
}

/// What stands in the way of a session's agent, as its terminal shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SightObstruction {
    /// Its transcript is scrolled back, over its composer.
    ScrolledBack,
    /// Its composer holds this unsent text.
    Draft(String),
    /// It asks a person to review its hooks.
    HookReview,
    /// Its login expired: it can take no turn.
    LoginExpired,
}

/// What a pool sees of one session now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSight {
    pub agent: AgentSight,
    /// `agent` was read of the agent itself, not only of whether its screen changes.
    pub of_agent: bool,
    pub obstruction: Option<SightObstruction>,
    /// Someone holds the terminal's controller seat.
    pub occupied: bool,
    /// When its output last changed other than by animation, in Unix milliseconds, where the pool
    /// can tell.
    pub output_changed_at: Option<u64>,
    /// The harness whose recognizer reads its screen without an error.
    pub recognizer: Option<String>,
}

impl SessionSight {
    /// Of an agent that is `agent`, read of the agent itself, with nothing in its way.
    pub fn of(agent: AgentSight) -> Self {
        Self { agent, of_agent: true, obstruction: None, occupied: false, output_changed_at: None, recognizer: None }
    }
}

/// What a pool sees of its sessions now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PoolSight {
    /// It has not reached them yet.
    Connecting,
    /// It cannot see them, for this reason. What it saw before is not what is.
    Unseen(String),
    /// Every session it sees running. One not named has ended, never was, or is not told of yet.
    Seen(BTreeMap<String, SessionSight>),
}

/// What a pool sees of its sessions, and a wait for the next change. The pool stops following once
/// every copy is dropped.
pub type SessionFeed = watch::Receiver<PoolSight>;

/// The sessions a pool hosts in this process, told to whoever follows them.
#[derive(Debug)]
pub struct HostedSessions(watch::Sender<PoolSight>);

impl Default for HostedSessions {
    fn default() -> Self {
        Self(watch::Sender::new(PoolSight::Seen(BTreeMap::new())))
    }
}

impl HostedSessions {
    /// `session` runs, and shows `sight`.
    pub fn show(&self, session: &str, sight: SessionSight) {
        self.change(|sessions| {
            sessions.get(session) != Some(&sight) && {
                sessions.insert(session.to_owned(), sight);
                true
            }
        });
    }

    /// `session` runs no more.
    pub fn end(&self, session: &str) {
        self.change(|sessions| sessions.remove(session).is_some());
    }

    /// The pool can see nothing, for `reason`, until a session is told of again.
    pub fn hide(&self, reason: &str) {
        self.0.send_replace(PoolSight::Unseen(reason.to_owned()));
    }

    pub fn follow(&self) -> SessionFeed {
        self.0.subscribe()
    }

    fn change(&self, change: impl FnOnce(&mut BTreeMap<String, SessionSight>) -> bool) {
        self.0.send_if_modified(|held| match held {
            PoolSight::Seen(sessions) => change(sessions),
            PoolSight::Connecting | PoolSight::Unseen(_) => {
                let mut sessions = BTreeMap::new();
                change(&mut sessions);
                *held = PoolSight::Seen(sessions);
                true
            }
        });
    }
}

/// Finds the local socket that reaches the pool's daemon now. Asked at each try to connect.
pub type FindSocket = Arc<dyn Fn() -> BoxFuture<'static, Result<PathBuf, String>> + Send + Sync>;

struct Route {
    find: FindSocket,
    runtime: tokio::runtime::Handle,
}

impl Open for Route {
    fn kind(&self) -> &'static str {
        "vessel"
    }

    /// On the connection's own thread, which is none of the runtime's.
    fn open(&self) -> Result<ByteStream, String> {
        Socket(self.runtime.block_on((self.find)())?).open()
    }
}

/// Follows the sessions of the Cleat daemon `find` reaches, over one connection.
pub(crate) fn follow_cleat(find: FindSocket) -> SessionFeed {
    let (told, feed) = watch::channel(PoolSight::Connecting);
    let woken = Arc::new(Notify::new());
    let wake = Arc::clone(&woken);
    let route = Route { find, runtime: tokio::runtime::Handle::current() };
    let connection = Connection::open_observing(Box::new(route), Vec::new(), Arc::new(move || wake.notify_one()));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = woken.notified() => {}
                () = told.closed() => break,
            }
            let sight = connection.update(|client| {
                let _ = client.take_changed();
                // A session told to have exited is observed no more, which says it.
                client.take_exits();
                see(client)
            });
            told.send_if_modified(|held| {
                let changed = *held != sight && !(sight == PoolSight::Connecting && matches!(held, PoolSight::Unseen(_)));
                if changed {
                    *held = match sight {
                        PoolSight::Connecting => PoolSight::Unseen("the connection ended".into()),
                        sight => sight,
                    };
                }
                changed
            });
        }
        // It joins the connection's thread.
        let _ = tokio::task::spawn_blocking(move || connection.shutdown()).await;
    });
    feed
}

/// What `client` sees.
fn see(client: &Client) -> PoolSight {
    let status = client.status();
    if !status.connected {
        return status.error.clone().map_or(PoolSight::Connecting, PoolSight::Unseen);
    }
    let observations = client.observations();
    if let Some(refused) = &observations.refused {
        return PoolSight::Unseen(refused.clone());
    }
    let running = client.directory().entries.values().filter_map(|entry| {
        let observed = observations.sessions.get(&entry.session_id)?;
        Some((entry.session_id.clone(), sight(observed, entry.controller_count > 0)))
    });
    PoolSight::Seen(running.collect())
}

/// What is observed of a session's agent.
fn sight(Observation { session, whole }: &Observation, occupied: bool) -> SessionSight {
    let mut sight = SessionSight {
        agent: AgentSight::Unknown,
        of_agent: false,
        obstruction: None,
        occupied,
        output_changed_at: session.output_changed_at_unix_ms,
        recognizer: None,
    };
    let Some(recognizer) = &session.recognizer else {
        if session.program_status.is_empty() {
            sight.agent = match session.activity {
                ScreenActivity::Active => AgentSight::Working,
                ScreenActivity::Stable => AgentSight::Idle,
            };
            return sight;
        }
        (sight.agent, sight.of_agent) = (at(session.program_status.iter().map(|record| record.state)), true);
        return sight;
    };
    sight.recognizer = recognizer.error.is_none().then(|| recognizer.id.clone());
    sight.of_agent = true;
    let role = |name: &str| recognizer.roles.iter().find(|role| role.role == name).map(|role: &ObservedRole| role.value.as_str());
    // The harness may call itself idle with one of these open, so they come first.
    if let Some(value) = role("login") {
        sight.obstruction = (value == "expired").then_some(SightObstruction::LoginExpired);
        sight.agent = AgentSight::NeedsInput;
        return sight;
    }
    if let Some(value) = role("dialog") {
        sight.obstruction = (value == "hooks").then_some(SightObstruction::HookReview);
        sight.agent = AgentSight::NeedsInput;
        return sight;
    }
    // Rules from before streaming was recognized call an agent that streams idle.
    let believed = |record: &&cleat_protocol::program_status::ProgramStatusRecord| {
        *whole || record.source == ProgramStatusSource::Osc7501 || matches!(record.state, ProgramState::Working | ProgramState::Blocked)
    };
    sight.agent = at(session.program_status.iter().filter(believed).map(|record| record.state));
    if matches!(sight.agent, AgentSight::Working | AgentSight::NeedsInput) {
        return sight;
    }
    match role("composer") {
        Some("") => {
            // A view scrolled back over an empty composer still takes a turn (#2927).
            if role("scrolled-back").is_some() {
                sight.agent = AgentSight::Idle;
            }
        }
        Some(draft) => {
            sight.agent = AgentSight::Unknown;
            sight.obstruction = Some(SightObstruction::Draft(draft.to_owned()));
        }
        None => {
            sight.agent = AgentSight::Unknown;
            sight.obstruction = role("scrolled-back").map(|_| SightObstruction::ScrolledBack);
        }
    }
    sight
}

/// Where the records leave the agent: what needs a person first, then what works.
fn at(states: impl Iterator<Item = ProgramState>) -> AgentSight {
    states.fold(AgentSight::Unknown, |held, state| match (held, state) {
        (_, ProgramState::Blocked) | (AgentSight::NeedsInput, _) => AgentSight::NeedsInput,
        (_, ProgramState::Working) | (AgentSight::Working, _) => AgentSight::Working,
        (_, ProgramState::Idle | ProgramState::Done | ProgramState::Error) => AgentSight::Idle,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use cleat_protocol::{
        packet::{RecognizerObservation, SessionObservation},
        program_status::ProgramStatusRecord,
    };
    use flotilla_discovery_testkit::cleat_connect::{observation, CleatConnect};

    use super::*;

    fn follow(socket: PathBuf) -> SessionFeed {
        follow_cleat(Arc::new(move || {
            let socket = socket.clone();
            Box::pin(async move { Ok(socket) })
        }))
    }

    /// The feed's sight of `agent` once it is `wanted`.
    async fn shows(feed: &mut SessionFeed, wanted: SessionSight) {
        let shown = |sight: &PoolSight| matches!(sight, PoolSight::Seen(sessions) if sessions.get("agent") == Some(&wanted));
        let told = tokio::time::timeout(std::time::Duration::from_secs(20), feed.wait_for(shown)).await.is_ok();
        assert!(told, "wanted {wanted:?}, shown {:?}", *feed.borrow());
    }

    fn record(source: ProgramStatusSource, state: ProgramState) -> ProgramStatusRecord {
        ProgramStatusRecord {
            id: String::new(),
            source,
            state,
            kind: None,
            progress: None,
            app: String::new(),
            msg: String::new(),
            title: String::new(),
            since: 0,
        }
    }

    /// Codex as its recognizer reads it: `state`, and these roles.
    fn codex(state: Option<ProgramState>, roles: &[(&str, &str)]) -> SessionObservation {
        let role = |(role, value): &(&str, &str)| ObservedRole { role: (*role).into(), value: (*value).into(), state: None, kind: None };
        SessionObservation {
            program_status: state.map(|state| record(ProgramStatusSource::Recognizer, state)).into_iter().collect(),
            recognizer: Some(RecognizerObservation {
                id: "codex".into(),
                revision: 1,
                error: None,
                roles: roles.iter().map(role).collect(),
            }),
            ..observation("agent")
        }
    }

    fn sees(agent: AgentSight, obstruction: Option<SightObstruction>) -> SessionSight {
        SessionSight { obstruction, recognizer: Some("codex".into()), ..SessionSight::of(agent) }
    }

    // Behaviour (#6027): that a daemon cannot be reached is told though none ever was, as when it ended with
    // its only session before anyone connected.
    #[tokio::test]
    async fn a_daemon_that_was_never_reached_is_told_as_unseen() {
        let root = tempfile::tempdir().expect("a runtime root");
        let mut feed = follow(root.path().join("socket"));
        let unseen = feed.wait_for(|sight| matches!(sight, PoolSight::Unseen(_)));
        assert!(tokio::time::timeout(std::time::Duration::from_secs(20), unseen).await.is_ok(), "{:?}", *feed.borrow());
    }

    // Behaviour: each thing a daemon observes of a session is told as what the agent is doing and what
    // stands in its way, whatever the harness says of itself: an open dialog needs a person though it
    // calls itself idle, a scrolled-back view over an empty composer still takes a turn (#2927), and
    // over a hidden one, or a draft, it does not.
    #[tokio::test]
    async fn what_a_daemon_observes_is_told_as_it_changes() {
        let directory = tempfile::tempdir().expect("directory");
        let socket = directory.path().join("socket");
        let cleat = CleatConnect::listen(&socket);
        let mut feed = follow(socket);
        let idle = Some(ProgramState::Idle);
        let draft = |text: &str| Some(SightObstruction::Draft(text.into()));
        for (state, roles, agent, obstruction) in [
            (Some(ProgramState::Working), &[("composer", "")][..], AgentSight::Working, None),
            (Some(ProgramState::Working), &[("composer", "next")], AgentSight::Working, None),
            (Some(ProgramState::Blocked), &[], AgentSight::NeedsInput, None),
            (idle, &[("composer", "")], AgentSight::Idle, None),
            (idle, &[("dialog", "hooks")], AgentSight::NeedsInput, Some(SightObstruction::HookReview)),
            (idle, &[("dialog", "model")], AgentSight::NeedsInput, None),
            (idle, &[("composer", "ls -l")], AgentSight::Unknown, draft("ls -l")),
            (idle, &[("composer", ""), ("scrolled-back", "")], AgentSight::Idle, None),
            (idle, &[("scrolled-back", "")], AgentSight::Unknown, Some(SightObstruction::ScrolledBack)),
            (idle, &[("login", "expired")], AgentSight::NeedsInput, Some(SightObstruction::LoginExpired)),
            (None, &[], AgentSight::Unknown, None),
        ] {
            cleat.show(codex(state, roles));
            shows(&mut feed, sees(agent, obstruction)).await;
        }

        let mut unread = codex(idle, &[("composer", "")]);
        unread.recognizer.as_mut().expect("a recognizer").error = Some("rules lost".into());
        cleat.show(unread);
        shows(&mut feed, SessionSight { recognizer: None, ..sees(AgentSight::Idle, None) }).await;

        cleat.occupied(SessionObservation { output_changed_at_unix_ms: Some(7), ..observation("agent") }, 1);
        let shell = SessionSight { of_agent: false, occupied: true, output_changed_at: Some(7), ..SessionSight::of(AgentSight::Idle) };
        shows(&mut feed, shell).await;
    }

    // Behaviour: a session whose program ended is seen no more though its daemon keeps it, by who
    // connects afterwards too. When the daemon goes, what was seen is not told as what is; the one
    // that takes its place is followed over the same feed, and told afresh.
    #[tokio::test]
    async fn an_ended_session_and_a_lost_daemon_are_seen_no_more() {
        for older in [false, true] {
            let directory = tempfile::tempdir().expect("directory");
            let socket = directory.path().join("socket");
            let start = || if older { CleatConnect::older(&socket) } else { CleatConnect::listen(&socket) };
            let cleat = start();
            let mut feed = follow(socket.clone());
            let working = codex(Some(ProgramState::Working), &[]);
            cleat.show(SessionObservation { session_id: "other".into(), ..working.clone() });
            cleat.show(working.clone());
            shows(&mut feed, sees(AgentSight::Working, None)).await;
            cleat.exit("agent", 7);
            let only_other = |sight: &PoolSight| matches!(sight, PoolSight::Seen(sessions) if sessions.keys().eq(["other"]));
            feed.wait_for(only_other).await.expect("the exit is seen");
            follow(socket.clone()).wait_for(only_other).await.expect("a later connection does not see it either");

            drop(cleat);
            feed.wait_for(|sight| matches!(sight, PoolSight::Unseen(_))).await.expect("the loss is told");
            let cleat = start();
            cleat.show(working);
            let only_agent = |sight: &PoolSight| matches!(sight, PoolSight::Seen(sessions) if sessions.keys().eq(["agent"]));
            feed.wait_for(only_agent).await.expect("the next daemon is followed");
        }
    }

    // Behaviour: a daemon from before observations is followed too. Its rules may call an agent that
    // streams idle, so an idle that was read from the screen is unknown, and one the harness reported
    // itself is believed. When output changed it cannot say.
    #[tokio::test]
    async fn an_older_daemons_idle_is_unknown_unless_its_harness_said_so() {
        let directory = tempfile::tempdir().expect("directory");
        let socket = directory.path().join("socket");
        let cleat = CleatConnect::older(&socket);
        let mut feed = follow(socket);
        let composer = &[("composer", "")][..];
        cleat.show(codex(Some(ProgramState::Working), composer));
        shows(&mut feed, sees(AgentSight::Working, None)).await;
        cleat.show(codex(Some(ProgramState::Idle), composer));
        shows(&mut feed, sees(AgentSight::Unknown, None)).await;
        let reported = vec![record(ProgramStatusSource::Osc7501, ProgramState::Idle)];
        cleat.show(SessionObservation { program_status: reported, ..codex(None, composer) });
        shows(&mut feed, sees(AgentSight::Idle, None)).await;
    }
}
