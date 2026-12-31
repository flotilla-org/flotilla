//! What a crew's terminal shows reaches its records as its pool tells of it, and its end does
//! whether or not the pool was seen as it came; a terminal nothing happens in is not looked at.

use flotilla_discovery_testkit::cleat_connect::{crew, CleatConnect};
use flotilla_provisioning::engine::{
    controller::{Backing, BackingEvent},
    terminal_actuator::TerminalFollower,
};
use flotilla_resources::{
    terminal_records::{TerminalObservation, TerminalRecords as _},
    ScreenObstruction,
};
use tokio::sync::mpsc;
use tokio_util::task::AbortOnDropHandle;

use super::*;
use crate::runtime::terminal_following::follow_terminals;

/// A running crew whose terminals this home follows.
struct Followed {
    crew: EngineCrew,
    pool: Arc<FakeTerminalPool>,
    ended: mpsc::Receiver<BackingEvent>,
    _following: AbortOnDropHandle<()>,
}

impl Followed {
    async fn start(harness: &str) -> Self {
        let pool = Arc::new(FakeTerminalPool::new());
        pool.add_sessions(vec![ProviderTerminalSession::builder().session_name("agent".into()).status(TerminalStatus::Running).build()])
            .await;
        Self::through(harness, pool.clone(), pool).await
    }

    /// One whose sessions `terminals` runs; `pool` is what a test has a hand on.
    async fn through(harness: &str, terminals: Arc<dyn TerminalPool>, pool: Arc<FakeTerminalPool>) -> Self {
        let crew = engine_crew(harness, terminals).await;
        let (ended, following) = follow(&crew, &crew.state);
        Self { crew, pool, ended, _following: following }
    }

    fn observation(&self) -> Option<TerminalObservation> {
        engine(&self.crew.daemon).terminals.terminals.observations().get(&self.crew.launch)
    }

    fn attention(&self) -> Option<TerminalAttentionState> {
        Some(self.observation()?.attention?.state)
    }

    fn activity(&self) -> Option<Activity> {
        let session = self.crew.primitives.sessions().get(&self.crew.launch).expect("the log reads")?;
        Some(session.state().observation()?.activity)
    }

    /// Waits until what is observed of the crew's terminal is as `holds` says.
    async fn observed(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        let mut changes = engine(&self.crew.daemon).terminals.terminals.observations().subscribe();
        let wait = async {
            while !holds(self) {
                changes.recv().await.expect("observations go on");
            }
        };
        let seen = tokio::time::timeout(Duration::from_secs(200), wait).await.is_ok();
        assert!(seen, "{what}: {:?}, {:?}", self.observation(), self.activity());
    }

    /// Why the crew's launch ended, once it is told to have.
    async fn end(&mut self) -> Option<Backing> {
        let ended = tokio::time::timeout(Duration::from_secs(200), self.ended.recv()).await.ok()??;
        assert_eq!(ended.name, self.crew.launch);
        Some(ended.observed)
    }

    /// The crew's launch leaves `code` as its exit's receipt, in the test's own directory.
    fn leaves_receipt(&self, code: i32) {
        let cwd = engine(&self.crew.daemon).terminals.record(&self.crew.launch).cwd;
        assert!(cwd.starts_with(&self.crew.profile.repo_default_dir), "{cwd}");
        let receipt = std::path::Path::new(&cwd).join(flotilla_agent::process::exit_receipt(&self.crew.launch));
        fs::create_dir_all(receipt.parent().expect("a directory")).expect("receipts");
        fs::write(receipt, format!("{code}\n")).expect("receipt");
    }
}

fn follow(crew: &EngineCrew, state: &Arc<ControllerRuntimeState>) -> (mpsc::Receiver<BackingEvent>, AbortOnDropHandle<()>) {
    let runtime = Arc::new(TerminalControllerRuntime { state: Arc::clone(state) });
    let (backings, ended) = mpsc::channel(8);
    let follower = TerminalFollower::new(Arc::clone(&runtime), Arc::clone(&engine(&crew.daemon).terminals.terminals) as _, backings)
        .with_progress(crew.daemon.crew_progress());
    (ended, AbortOnDropHandle::new(tokio::spawn(follow_terminals(runtime, Arc::new(follower)))))
}

// Behaviour (#6027): what the pool sees of a crew's agent is what its terminal and its AgentSession are
// recorded doing, as it changes, for each harness: a prompt that needs a person, which its hooks may
// not report (#3724), a view or draft that keeps it from a turn (#3460), and an interrupted turn's end,
// which no hook tells (#2560). What cannot be told is not taken for idle.
#[tokio::test(start_paused = true)]
async fn what_a_terminal_shows_is_what_its_crew_is_doing() {
    for harness in ["codex", "claude-code"] {
        let followed = Followed::start(harness).await;
        let sees = |agent, obstruction| SessionSight { obstruction, ..SessionSight::of(agent) };
        let draft = ScreenObstruction::ComposerText { reply: None, chars: 5 };
        for (sight, attention, activity, obstruction) in [
            (sees(AgentSight::Working, None), TerminalAttentionState::Working, Activity::Working, None),
            (sees(AgentSight::NeedsInput, None), TerminalAttentionState::NeedsInput, Activity::NeedsInput, None),
            (sees(AgentSight::Working, None), TerminalAttentionState::Working, Activity::Working, None),
            (sees(AgentSight::Idle, None), TerminalAttentionState::Idle, Activity::Idle, None),
            (
                sees(AgentSight::NeedsInput, Some(SightObstruction::HookReview)),
                TerminalAttentionState::NeedsInput,
                Activity::NeedsInput,
                Some(ScreenObstruction::HookReview),
            ),
            (sees(AgentSight::Idle, None), TerminalAttentionState::Idle, Activity::Idle, None),
            (
                sees(AgentSight::Unknown, Some(SightObstruction::Draft("a tho".into()))),
                TerminalAttentionState::Unobservable,
                Activity::Idle,
                Some(draft),
            ),
            (
                sees(AgentSight::Unknown, Some(SightObstruction::ScrolledBack)),
                TerminalAttentionState::Unobservable,
                Activity::Idle,
                Some(ScreenObstruction::ScrolledBack),
            ),
        ] {
            followed.pool.shown.show("agent", sight.clone());
            followed
                .observed(&format!("{harness}: {sight:?}"), |followed| {
                    followed.attention() == Some(attention)
                        && followed.activity() == Some(activity)
                        && followed.observation().expect("observed").screen_obstruction == obstruction
                })
                .await;
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

// Behaviour (#6027): a terminal nothing happens in is not looked at, listed or captured, however long,
// and what was last seen of it stays what it shows.
#[tokio::test(start_paused = true)]
async fn an_idle_terminal_is_not_asked_about() {
    let followed = Followed::start("codex").await;
    followed.pool.shown.show("agent", SessionSight::of(AgentSight::Idle));
    followed.observed("idle", |followed| followed.attention() == Some(TerminalAttentionState::Idle)).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let asked = || (followed.pool.listings.load(Ordering::Relaxed), followed.pool.captures.load(Ordering::Relaxed));
    let (before, mut changes) = (asked(), engine(&followed.crew.daemon).terminals.terminals.observations().subscribe());
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(asked(), before);
    assert!(changes.try_recv().is_err(), "nothing is recorded of it");
    assert!(followed.crew.session().at_turn_boundary(None, flotilla_resources::clock::now()), "it is known to be idle still");
}

// Behaviour: what the harness's hooks say stands over what its screen shows while it is fresh. When it
// is no longer, the screen's is taken, though it has not changed since: an interrupted turn, whose end
// no hook tells, does not leave its crew working for good.
#[tokio::test(start_paused = true)]
async fn a_screen_is_believed_once_a_hooks_word_is_old() {
    let followed = Followed::start("claude-code").await;
    followed.pool.shown.show("agent", SessionSight::of(AgentSight::Idle));
    followed.observed("idle", |followed| followed.attention() == Some(TerminalAttentionState::Idle)).await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    let terminals = Arc::clone(&engine(&followed.crew.daemon).terminals.terminals);
    let session = engine(&followed.crew.daemon).terminals.record(&followed.crew.launch).session_name().to_owned();
    crate::agent_attention::observe_hook_attention(&*terminals, &session, TerminalAttentionState::Working).expect("a hook");
    let now = EngineCrew::at(followed.crew.now());
    followed.crew.primitives.sessions().observe(&followed.crew.launch, Activity::Working, "UserPromptSubmit".into(), now).expect("a hook");
    tokio::time::sleep(Duration::from_secs(100)).await;
    assert_eq!((followed.attention(), followed.activity()), (Some(TerminalAttentionState::Working), Some(Activity::Working)));
    tokio::time::sleep(Duration::from_secs(30)).await;
    assert_eq!((followed.attention(), followed.activity()), (Some(TerminalAttentionState::Idle), Some(Activity::Idle)));
}

// Behaviour: a crew whose session ends is told to have, with its exit's code where it left one. So is
// one that ended while its pool could not be seen, or while no daemon ran here; meanwhile what was
// last seen of it is not read as what it shows. One whose login expired is failed while it runs.
#[tokio::test(start_paused = true)]
async fn no_end_is_lost() {
    let exited = |ended: Option<Backing>, code: &str| {
        assert!(matches!(&ended, Some(Backing::Absent { reason: Some(reason) }) if reason.contains(code)), "{ended:?}");
    };
    let mut followed = Followed::start("codex").await;
    followed.leaves_receipt(3);
    followed.pool.remove_session("agent").await;
    exited(followed.end().await, "code 3");
    // The controller may not have been able to record it: it is told until the launch reads ended.
    exited(followed.end().await, "code 3");

    let mut followed = Followed::start("codex").await;
    followed.pool.shown.show("agent", SessionSight::of(AgentSight::Idle));
    followed.observed("idle", |followed| followed.attention() == Some(TerminalAttentionState::Idle)).await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    followed.pool.shown.hide("the daemon went");
    followed.observed("unseen", |followed| followed.attention() == Some(TerminalAttentionState::Unobservable)).await;
    followed.pool.sessions.lock().await.clear();
    followed.leaves_receipt(4);
    exited(followed.end().await, "code 4");

    let Followed { crew, pool, _following, .. } = Followed::start("codex").await;
    drop(_following);
    pool.remove_session("agent").await;
    let state = crew.restarted_state();
    let (mut ended, _following) = follow(&crew, &state);
    exited(tokio::time::timeout(Duration::from_secs(60), ended.recv()).await.expect("told").map(|event| event.observed), "exited");

    let mut followed = Followed::start("claude-code").await;
    let expired = SessionSight { obstruction: Some(SightObstruction::LoginExpired), ..SessionSight::of(AgentSight::NeedsInput) };
    followed.pool.shown.show("agent", expired);
    let failed = followed.end().await;
    assert!(matches!(&failed, Some(Backing::Failed { reason }) if reason.contains("login expired")), "{failed:?}");
}

/// The `cleat` program of a daemon at `root`, which has the crew's session while `runs`.
struct Program {
    root: TempDir,
    runs: AtomicBool,
    commands: AtomicUsize,
}

#[async_trait]
impl CommandRunner for Program {
    async fn run(&self, _: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<String, String> {
        self.commands.fetch_add(1, Ordering::SeqCst);
        if args.contains(&"daemons") {
            return Ok(serde_json::json!([{ "name": "default", "runtime_root": self.root.path(), "alive": true }]).to_string());
        }
        if args.contains(&"list") {
            let sessions = self.runs.load(Ordering::SeqCst).then(|| serde_json::json!({ "id": "agent", "status": "Detached" }));
            return Ok(serde_json::Value::from_iter(sessions).to_string());
        }
        args.contains(&"recognizer").then(String::new).ok_or_else(|| format!("not asked for here: {args:?}"))
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        Ok(CommandOutput { stdout: self.run(cmd, args, cwd, label).await?, stderr: String::new(), exit_code: Some(0) })
    }

    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        true
    }
}

// Behaviour (#6027): a crew is followed over the socket of the Cleat daemon that has it, with no
// command run while it goes on: the daemon that takes the place of one that was killed, too. One from
// before observations is followed the same way, though what it cannot say reads unobservable, never
// idle. The connection is the kernel's, so this runs in real time.
#[tokio::test]
async fn a_crew_is_followed_through_its_cleat_daemon() {
    for older in [false, true] {
        let root = TempDir::new().expect("a runtime root");
        let socket = root.path().join("default/socket");
        fs::create_dir(root.path().join("default")).expect("the daemon's directory");
        let start = || if older { CleatConnect::older(&socket) } else { CleatConnect::listen(&socket) };
        let cleat = start();
        cleat.show(crew("agent", "claude-code", true));
        let program = Arc::new(Program { root, runs: AtomicBool::new(true), commands: AtomicUsize::new(0) });
        let pool = Arc::new(flotilla_terminal::cleat::CleatTerminalPool::new(program.clone(), "cleat", &EnvironmentBag::new()));
        let mut followed = Followed::through("claude-code", pool, Arc::new(FakeTerminalPool::new())).await;
        let reads = |state: TerminalAttentionState| move |followed: &Followed| followed.attention() == Some(state);
        followed.observed("working", reads(TerminalAttentionState::Working)).await;
        assert_eq!(followed.activity(), Some(Activity::Working));

        let commands = program.commands.load(Ordering::SeqCst);
        let idle = if older { TerminalAttentionState::Unobservable } else { TerminalAttentionState::Idle };
        cleat.show(crew("agent", "claude-code", false));
        followed.observed("at its composer", reads(idle)).await;
        cleat.show(crew("agent", "claude-code", true));
        followed.observed("at work again", reads(TerminalAttentionState::Working)).await;
        assert_eq!(program.commands.load(Ordering::SeqCst), commands, "what it does is told, not asked");

        drop(cleat);
        followed.observed("unseen", reads(TerminalAttentionState::Unobservable)).await;
        let cleat = start();
        cleat.show(crew("agent", "claude-code", true));
        followed.observed("seen again", reads(TerminalAttentionState::Working)).await;

        followed.leaves_receipt(5);
        program.runs.store(false, Ordering::SeqCst);
        cleat.exit("agent", 5);
        let ended = followed.end().await;
        assert!(matches!(&ended, Some(Backing::Absent { reason: Some(reason) }) if reason.contains("code 5")), "{ended:?}");

        engine(&followed.crew.daemon).terminals.exited(&followed.crew.launch, "it ended");
        let left = tokio::time::timeout(Duration::from_secs(60), cleat.left()).await;
        left.expect("the daemon whose last crew ended is connected to no more");
    }
}

// Behaviour (#6027): an exit is found though the crew's Cleat daemon was never seen: one that ended with
// its only session before it was reached, and one that takes the connection and says nothing.
#[tokio::test]
async fn an_exit_under_a_daemon_never_seen_is_found() {
    for answers in [false, true] {
        let root = TempDir::new().expect("a runtime root");
        fs::create_dir(root.path().join("default")).expect("the daemon's directory");
        let _silent = answers.then(|| std::os::unix::net::UnixListener::bind(root.path().join("default/socket")).expect("bind"));
        let program = Arc::new(Program { root, runs: AtomicBool::new(true), commands: AtomicUsize::new(0) });
        let pool = Arc::new(flotilla_terminal::cleat::CleatTerminalPool::new(program, "cleat", &EnvironmentBag::new()));
        let mut followed = Followed::through("codex", pool, Arc::new(FakeTerminalPool::new())).await;
        followed.leaves_receipt(6);
        let ended = followed.end().await;
        assert!(matches!(&ended, Some(Backing::Absent { reason: Some(reason) }) if reason.contains("code 6")), "{answers}: {ended:?}");
    }
}
