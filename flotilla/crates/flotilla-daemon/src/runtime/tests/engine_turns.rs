//! Crew turns on the engine's delivery path (#3108). A turn typed without a busy signal is held,
//! never retyped, until the crew's own record confirms the agent took it up: Claude Code's
//! transcript ([`claude_code_prompts`]), or for another harness, its AgentSession began working
//! after the submission, or this daemon saw a prompt submitted or a tool called after it.
//! A session's pending messages go in one turn;
//! an operator's turn supersedes held system turns; cleat's refusal leaves the turn queued; an
//! abandoned composer draft is set aside and typed back after the turn; and delivery
//! passes run on events, never on a timer.

use flotilla_engine_messages::MessagePrimitives;
use flotilla_resources::{MessagePhase, MessageRelation};
use flotilla_schema::Timestamp;
use flotilla_state_machines::machines::agent_session::Activity;
use flotilla_store::load_metrics::ControllerLoadMetrics;
use flotilla_terminal::feed::{AgentSight, HostedSessions, SessionSight, SightObstruction};

use super::{account_binding::end_convoy, *};
mod claude_code_prompts;
mod codex_prompts;
mod terminal_following;

use crate::runtime::primitives::MessageDelivery;
use crate::testkits::engine::{admit_convoy, engine};

/// A running crew session that holds role `coder` of convoy `turns`, typing through `pool`, with
/// the engine's Message path open, as the runtime always opens it, and its fleet designated.
struct EngineCrew {
    _temp: TempDir,
    daemon: Arc<InProcessDaemon>,
    state: Arc<ControllerRuntimeState>,
    primitives: Arc<MessagePrimitives>,
    /// The launch the crew's session runs as: its crew id.
    launch: String,
    /// The convoy's launch.
    convoy: String,
    /// What a restarted daemon's runtime state is made from.
    config: Arc<ConfigStore>,
    registry: Arc<ProviderRegistry>,
    profile: LocalProvisioningProfile,
    /// What its sessions show the daemon, and a restarted one.
    shown: HostedSessions,
}

async fn engine_crew(adapter: &str, pool: Arc<dyn TerminalPool>) -> EngineCrew {
    engine_crew_running(&agent_launch(adapter), pool).await
}

/// The launch of an agent under `adapter` that names no harness home or version.
fn agent_launch(adapter: &str) -> flotilla_resources::terminal_records::AgentLaunch {
    flotilla_resources::terminal_records::AgentLaunch {
        adapter: adapter.into(),
        model: None,
        stance: "trusted-implicit".into(),
        home: None,
        version: None,
    }
}

async fn engine_crew_running(agent: &flotilla_resources::terminal_records::AgentLaunch, pool: Arc<dyn TerminalPool>) -> EngineCrew {
    let temp = TempDir::new().expect("tempdir");
    fs::write(temp.path().join("daemon.toml"), "machine_id = \"engine-turn-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(temp.path()));
    let (daemon, _) = crew_daemon(config.clone()).await;
    let mut registry = probe_local_provider_registry(&daemon, &config, None).await.expect("registry").0;
    Arc::get_mut(&mut registry).expect("exclusive registry").terminal_pools.insert(
        "turn-probe",
        ProviderDescriptor::named(ProviderCategory::TerminalPool, "turn-probe"),
        pool,
    );
    let mut profile = build_local_profile(&daemon, &registry).await.expect("profile");
    // What its crews leave, they leave in the test's own directory.
    profile.repo_default_dir = temp.path().display().to_string();
    ensure_host_direct_environment_exists(engine_environments(&daemon).reads.clone(), &profile).await.expect("environment");
    let (convoy, launch) = launch_crew(&daemon, &profile, agent, "turns", "agent").await;
    designate_fleet(&daemon).await;
    let primitives = daemon.message_primitives();
    let (state, shown) = (runtime_state(&daemon, &config, &registry, &profile), HostedSessions::default());
    state.terminal_feeds.follow("agent", shown.follow());
    EngineCrew { _temp: temp, daemon, state, primitives, launch, convoy, config, registry, profile, shown }
}

/// Admits convoy `name` with a single `coder` crew and runs `agent` as pool
/// session `session` of the probe pool: the convoy's launch and the session's launch.
async fn launch_crew(
    daemon: &Arc<InProcessDaemon>,
    profile: &LocalProvisioningProfile,
    agent: &flotilla_resources::terminal_records::AgentLaunch,
    name: &str,
    session: &str,
) -> (String, String) {
    let convoy = admit_convoy(
        daemon,
        flotilla_engine_convoys_testkit::convoy(
            name,
            ConvoySpec::builder().workflow_ref("test".into()).project_ref(NAMESPACE.into()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        ),
    )
    .await;
    let launch = request_crew_session(daemon, profile, &agent.adapter, &convoy, session);
    run_crew_session(daemon, agent, &launch, session);
    (convoy, launch)
}

/// Requests the crew session of `convoy`'s `work` vessel, under pool session `session`: its launch.
fn request_crew_session(
    daemon: &Arc<InProcessDaemon>,
    profile: &LocalProvisioningProfile,
    adapter: &str,
    convoy: &str,
    session: &str,
) -> String {
    request_crew_session_in(daemon, profile, &profile.host_direct_environment_name(), adapter, convoy, session)
}

/// [`request_crew_session`], in environment `environment`.
fn request_crew_session_in(
    daemon: &Arc<InProcessDaemon>,
    profile: &LocalProvisioningProfile,
    environment: &str,
    adapter: &str,
    convoy: &str,
    session: &str,
) -> String {
    // The crew's vessel holds its session, which runs its agent under pool session `session`.
    let vessel = engine(daemon).vessels.request(convoy, "work", &profile.host_id);
    engine(daemon).terminals.request(&crew_request(vessel, environment, &profile.repo_default_dir, adapter, session))
}

/// The request for `vessel`'s coder under `adapter`, as pool session `session` in `cwd` of `environment`.
fn crew_request(
    vessel: String,
    environment: &str,
    cwd: &str,
    adapter: &str,
    session: &str,
) -> flotilla_resources::terminal_records::TerminalLaunchRequest {
    flotilla_resources::terminal_records::TerminalLaunchRequest {
        session: session.into(),
        environment: environment.into(),
        vessel: Some(vessel),
        role: "coder".into(),
        pool: "turn-probe".into(),
        cwd: cwd.into(),
        env: Default::default(),
        source: flotilla_resources::terminal_records::TerminalLaunchSource::Agent {
            capability: "code".into(),
            adapter: Some(adapter.into()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".into(),
                content: "Work on the issue".into(),
                copies: Vec::new(),
            },
        },
    }
}

/// Marks crew launch `launch` running its agent under pool session `session`, with its AgentSession
/// as its first hook creates it.
fn run_crew_session(daemon: &Arc<InProcessDaemon>, agent: &flotilla_resources::terminal_records::AgentLaunch, launch: &str, session: &str) {
    let reads = daemon.lifecycle_reads();
    let vessel = reads
        .terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH)
        .expect("terminals")
        .get(launch, None)
        .expect("read the launch")
        .expect("the launch")
        .vessel;
    let request = flotilla_engine_messages::session_request(reads.vessels().expect("vessels"), vessel.as_deref(), "coder");
    let now = Timestamp::from_datetime(&daemon.clock().now());
    daemon.message_primitives().sessions().ensure(launch, request.expect("its seat"), now).expect("the launch's session");
    engine(daemon).terminals.ready(
        launch,
        session,
        &flotilla_resources::terminal_records::TerminalLaunchFacts { agent: Some(agent.clone()), ..Default::default() },
    );
    daemon.crew_progress().working(launch);
}

fn runtime_state(
    daemon: &Arc<InProcessDaemon>,
    config: &Arc<ConfigStore>,
    registry: &Arc<ProviderRegistry>,
    profile: &LocalProvisioningProfile,
) -> Arc<ControllerRuntimeState> {
    Arc::new(ControllerRuntimeState::new(
        Arc::clone(daemon),
        Arc::clone(config),
        Arc::clone(registry),
        None,
        profile.host_id.clone(),
        profile.host_direct_environment_name(),
    ))
}

impl EngineCrew {
    /// Delivery as a daemon started over the same store has it: its runtime state, with no turn
    /// in flight or held, is new, and the pool remembers the turns it accepted.
    fn restarted_state(&self) -> Arc<ControllerRuntimeState> {
        let state = runtime_state(&self.daemon, &self.config, &self.registry, &self.profile);
        state.terminal_feeds.follow("agent", self.shown.follow());
        state
    }

    fn restarted_delivery(&self) -> MessageDelivery {
        MessageDelivery::new(self.restarted_state(), Arc::clone(&self.primitives), NAMESPACE.into(), RuntimeHealth::default())
    }

    fn delivery(&self) -> MessageDelivery {
        MessageDelivery::new(Arc::clone(&self.state), Arc::clone(&self.primitives), NAMESPACE.into(), RuntimeHealth::default())
    }

    /// The crew member turns are sent to.
    fn receiver(&self) -> String {
        flotilla_resources::crew_role_address(NAMESPACE, &self.convoy, "work", "coder")
    }

    /// Sends `body` to the crew from `sender`: a fleet role (`system:<role>`) or a person
    /// (`principal:<name>`), who sends as the role they hold in the convoy's project.
    async fn send(&self, name: &str, sender: &str, relation: MessageRelation, body: &str) {
        self.send_to(&self.convoy, name, sender, relation, body).await;
    }

    /// Whether message `name` to the crew of `convoy` is received.
    async fn delivered_to(&self, convoy: &str, name: &str) -> bool {
        let receiver = flotilla_resources::crew_role_address(NAMESPACE, convoy, "work", "coder");
        let message = self.primitives.view_to(NAMESPACE, &receiver, name).await.expect("message view");
        message.and_then(|message| message.object.status).is_some_and(|status| status.phase.has_delivery_evidence())
    }

    /// [`Self::send`] to the crew of `convoy`.
    async fn send_to(&self, convoy: &str, name: &str, sender: &str, relation: MessageRelation, body: &str) {
        let receiver = flotilla_resources::crew_role_address(NAMESPACE, convoy, "work", "coder");
        self.send_at(&receiver, name, sender, relation, body).await;
    }

    /// [`Self::send`] to the role address `receiver`.
    async fn send_at(&self, receiver: &str, name: &str, sender: &str, relation: MessageRelation, body: &str) {
        let intent = self.intent_at(receiver, sender, relation, body).await;
        self.daemon.publish_message(NAMESPACE, name, &intent).await.expect("send the turn");
    }

    async fn intent_to(&self, convoy: &str, sender: &str, relation: MessageRelation, body: &str) -> flotilla_messaging::Intent {
        self.intent_at(&flotilla_resources::crew_role_address(NAMESPACE, convoy, "work", "coder"), sender, relation, body).await
    }

    async fn intent_at(&self, receiver: &str, sender: &str, relation: MessageRelation, body: &str) -> flotilla_messaging::Intent {
        use flotilla_crew::leaf_engine::Party;
        let messages: &dyn flotilla_messaging::EngineMessages = self.primitives.as_ref();
        let party = match (sender.strip_prefix("system:"), sender.strip_prefix("principal:")) {
            (Some(role), _) => Party::fleet(role),
            (_, Some(principal)) => Party::Person(principal.to_owned()),
            _ => panic!("`{sender}` is no fleet role or person"),
        };
        let sender = party.inbox(messages, NAMESPACE, NAMESPACE).await.expect("the sender's inbox");
        let inbox = self.primitives.roles(NAMESPACE).await.expect("the fleet's roles").inbox(receiver).expect("the receiver's inbox");
        let mut intent = flotilla_messaging::Intent::new(sender, inbox, relation, body);
        intent.principal = party.principal();
        intent
    }

    async fn phase(&self, name: &str) -> Option<MessagePhase> {
        let message = self.primitives.view_to(NAMESPACE, &self.receiver(), name).await.expect("message view")?;
        message.object.status.as_ref().map(|status| status.phase)
    }

    async fn delivered(&self, name: &str) -> bool {
        self.phase(name).await.is_some_and(|phase| phase.has_delivery_evidence())
    }

    /// The crew's session as it reads here, with what this home observes of it.
    fn session(&self) -> CrewSession {
        let reads = self.daemon.lifecycle_reads();
        crew_sessions::get(reads.as_ref(), &self.launch).expect("read the session").expect("the session")
    }

    /// The time on the daemon's clock.
    fn now(&self) -> chrono::DateTime<Utc> {
        self.daemon.clock().now()
    }

    fn at(time: chrono::DateTime<Utc>) -> Timestamp {
        Timestamp::from_datetime(&time)
    }
}

/// A PTY that accepts the text but loses its reply: each turn is typed without confirmation.
fn lossy_pool() -> Arc<DeliveryProbePool> {
    let mut probe = DeliveryProbePool::new();
    probe.submission_error = true;
    Arc::new(probe)
}

/// Runs `count` delivery passes half a virtual second apart.
async fn passes(delivery: &mut MessageDelivery, count: usize) {
    for _ in 0..count {
        // A pass reads what the views hold: it reads every write made before it.
        delivery.state.daemon.views().caught_up().await;
        delivery.pass().await.expect("delivery pass");
        tokio::time::advance(Duration::from_millis(500)).await;
        tokio::task::yield_now().await;
    }
}

/// What the scenario reports after the turn is held.
enum Evidence {
    /// The agent's AgentSession goes from Idle to Working.
    Working,
    /// The agent was already Working before the turn; this daemon sees its prompt submitted.
    PromptSubmit,
}

#[tokio::test(start_paused = true)]
async fn a_held_turn_is_confirmed_when_the_agent_starts_working() {
    assert!(held_turn_confirmed("codex", Evidence::Working).await);
}

#[tokio::test(start_paused = true)]
async fn a_held_turn_of_an_agent_already_working_is_confirmed_by_its_prompt_submit() {
    assert!(held_turn_confirmed("codex", Evidence::PromptSubmit).await);
}

/// Holds one turn for crew `adapter`, reports `evidence`, and answers whether a delivery pass
/// then confirmed the turn. Before the evidence, passes leave it held and never retype it.
async fn held_turn_confirmed(adapter: &str, evidence: Evidence) -> bool {
    let pool = lossy_pool();
    let crew = engine_crew(adapter, pool.clone()).await;
    let agents = Arc::clone(crew.primitives.sessions());
    // Before the turn, the agent is Idle on its screen, or already Working.
    match evidence {
        Evidence::PromptSubmit => agents.observe(&crew.launch, Activity::Working, "UserPromptSubmit".into(), EngineCrew::at(crew.now())),
        Evidence::Working => agents.observe_screen(&crew.launch, Activity::Idle, EngineCrew::at(crew.now())),
    }
    .expect("activity before the turn");
    let mut delivery = crew.delivery();
    crew.send("held-turn", "system:turn-rules", MessageRelation::System, "wake").await;
    // Passes type the turn once, then hold it unconfirmed.
    passes(&mut delivery, 20).await;
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1, "a held turn is typed once");
    assert!(!crew.delivered("held-turn").await, "nothing yet confirms the held turn");
    // The session's view shows the held turn, so the crew reads as delivery unconfirmed.
    let held = crew.session();
    assert!(held.delivery().unconfirmed_since.is_some(), "the view shows the held turn");
    assert_eq!(held.attention(None), Some(flotilla_protocol::CrewAttention::DeliveryUnconfirmed));
    let after = crew.now() + chrono::Duration::milliseconds(1);
    match evidence {
        Evidence::Working => {
            agents.observe_screen(&crew.launch, Activity::Working, EngineCrew::at(after)).expect("working");
        }
        Evidence::PromptSubmit => crew.daemon.crew_progress().prompt_submit(&crew.launch, after, None),
    }
    delivery.state.daemon.views().caught_up().await;
    delivery.pass().await.expect("delivery pass");
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1, "a confirmed turn is never retyped");
    let confirmed = crew.delivered("held-turn").await;
    if confirmed {
        assert_eq!(crew.session().delivery().unconfirmed_since, None, "a confirmed turn is no longer shown held");
    }
    confirmed
}

// A session's pending messages are typed as one turn, each framed with its own header, in arrival
// order, and one confirmation records every receipt.
#[tokio::test(start_paused = true)]
async fn a_sessions_pending_messages_are_typed_as_one_turn() {
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    let agents = Arc::clone(crew.primitives.sessions());
    agents.observe_screen(&crew.launch, Activity::Idle, EngineCrew::at(crew.now())).expect("idle before the turn");
    let mut delivery = crew.delivery();
    let sent = [
        ("first", "system:turn-rules", MessageRelation::System, "Complete this turn."),
        ("second", "principal:alice", MessageRelation::Supervisor, "Continue the work."),
        ("third", "system:nudge", MessageRelation::System, "Please continue."),
    ];
    for (name, sender, relation, body) in sent {
        crew.send(name, sender, relation, body).await;
    }
    passes(&mut delivery, 20).await;
    let inputs = pool.inputs.lock().expect("typed inputs").clone();
    assert_eq!(inputs.len(), 1, "one turn: {inputs:?}");
    // Each message framed as the engine holds it: a person sends as the role they hold (#3938).
    let mut expected = Vec::new();
    for (name, ..) in &sent {
        let view = crew.primitives.view_to(NAMESPACE, &crew.receiver(), name).await.expect("message view").expect("admitted");
        expected.push(flotilla_messaging::frame_message(&view.object.spec));
    }
    assert_eq!(inputs[0], expected.join("\n\n"));
    agents
        .observe_screen(&crew.launch, Activity::Working, EngineCrew::at(crew.now() + chrono::Duration::milliseconds(1)))
        .expect("working");
    delivery.state.daemon.views().caught_up().await;
    delivery.pass().await.expect("delivery pass");
    for (name, ..) in sent {
        assert!(crew.delivered(name).await, "{name} is received with its turn");
    }
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
}

// Behaviour (#5425): a standing role's crew holds the role's inbox beside its seat's own, and is
// typed what waits in both in the order it was admitted, not one inbox after the other.
#[tokio::test(start_paused = true)]
async fn a_turn_from_two_inboxes_is_typed_in_admission_order() {
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    let spec = ConvoySpec::builder().workflow_ref("test".into()).project_ref(NAMESPACE.into()).role("coder".into()).build();
    let standing = flotilla_resources::StandingAdmission::builder().project_ref(NAMESPACE.into()).role("coder".into()).build();
    let mut generation = flotilla_engine_convoys_testkit::convoy("standing", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    generation.admission_mut().expect("started").standing = Some(standing);
    let convoy = admit_convoy(&crew.daemon, generation).await;
    let launch = request_crew_session(&crew.daemon, &crew.profile, "codex", &convoy, "standing-agent");
    run_crew_session(&crew.daemon, &agent_launch("codex"), &launch, "standing-agent");

    let seat = flotilla_resources::crew_role_address(NAMESPACE, &convoy, "work", "coder");
    let standing = format!("{NAMESPACE}/coder");
    let sent = [("one", &seat), ("two", &standing), ("three", &seat), ("four", &standing)];
    for (name, receiver) in sent {
        crew.send_at(receiver, name, "principal:operator", MessageRelation::Supervisor, name).await;
    }
    passes(&mut crew.delivery(), 20).await;
    let inputs = pool.inputs.lock().expect("typed inputs").clone();
    let framed = sent.map(|(name, _)| format!("[from the operator (supervisor) · until end]\n\n{name}\n\n[end]"));
    assert_eq!(inputs, [framed.join("\n\n")]);
}

/// The Message rows loaded and converted while `count` turns due to one session are typed as one.
async fn read_typing_turns(count: usize) -> (u64, u64) {
    let pool = lossy_pool();
    let crew = engine_crew("claude-code", pool.clone()).await;
    crew.primitives.sessions().observe_screen(&crew.launch, Activity::Idle, EngineCrew::at(crew.now())).expect("idle before the turn");
    let mut delivery = crew.delivery();
    for index in 0..count {
        let (sender, relation) = match index % 2 {
            0 => ("system:turn-rules", MessageRelation::System),
            _ => ("principal:alice", MessageRelation::Supervisor),
        };
        crew.send(&format!("turn-{index}"), sender, relation, "Continue the work.").await;
    }
    let ((), reads) = flotilla_store::load_metrics::measure(passes(&mut delivery, 20)).await;
    assert_eq!(pool.inputs.lock().expect("typed inputs").len(), 1, "the due turns are typed as one turn");
    reads.get("Message").map_or((0, 0), |counts| (counts.rows, counts.converted))
}

// Behaviour: typing a session's due turns loads each once and frames it as the engine holds it,
// converting none to the old shape, however many passes follow. Seven rows each: the pass that types
// it finds it in the inbox, resolves its key for the receipts its log holds, which the views do not,
// and reads it whole; the sweep that looks at it reads what it needs and resolves its key once more;
// and each of two passes while it is held finds its name in the inbox.
#[tokio::test(start_paused = true)]
async fn typing_a_turn_loads_each_due_message_once_and_converts_none() {
    assert_eq!(read_typing_turns(5).await, (35, 0), "five due turns");
    assert_eq!(read_typing_turns(60).await, (420, 0), "sixty due turns");
}

/// The store reads of the pass that types one turn to one crew, with `idle` crews running beside
/// it that were sent nothing.
async fn typing_pass_reads(idle: usize) -> flotilla_store::load_metrics::ReadCounts {
    let pool = lossy_pool();
    let crew = engine_crew("claude-code", pool.clone()).await;
    for n in 0..idle {
        launch_crew(&crew.daemon, &crew.profile, &agent_launch("claude-code"), &format!("idle-{n}"), &format!("idle-agent-{n}")).await;
    }
    let mut delivery = crew.delivery();
    passes(&mut delivery, 10).await;
    crew.send("one-turn", "system:turn-rules", MessageRelation::System, "Continue the work.").await;
    // The pass types the turn in a task of its own, which may still be running when the pass
    // returns: the measure ends once the pool has been handed the turn.
    delivery.state.daemon.views().caught_up().await;
    let (pass, reads) = flotilla_store::load_metrics::measure(async {
        let pass = delivery.pass().await;
        // On the paused clock this runs out as soon as nothing is left to type the turn.
        tokio::time::timeout(Duration::from_secs(60), pool.submission_attempted.notified()).await.expect("the pass types the turn");
        pass
    })
    .await;
    pass.expect("delivery pass");
    assert_eq!(pool.inputs.lock().expect("typed inputs").len(), 1, "the pass types the turn");
    reads
}

// Behaviour (d12, d13): a pass that types a turn to one crew costs the same however many idle
// crews run: it neither routes every session again nor reads every idle session's inboxes.
#[tokio::test(start_paused = true)]
async fn a_pass_reads_nothing_per_idle_session() {
    assert_eq!(typing_pass_reads(2).await, typing_pass_reads(12).await, "a typing pass's reads do not grow with idle sessions");
}

// Behaviour: a wake for a commit delivery needs nothing from does no store reads. With no message
// open and no turn held, a crew's screen read (an AgentSession write, whose receipts only an open
// message waits on) wakes a pass that reads nothing.
#[tokio::test(start_paused = true)]
async fn a_pass_woken_by_a_commit_it_needs_nothing_from_reads_nothing() {
    let crew = engine_crew("claude-code", lossy_pool()).await;
    let mut delivery = crew.delivery();
    passes(&mut delivery, 10).await;
    crew.primitives.sessions().observe_screen(&crew.launch, Activity::Working, EngineCrew::at(crew.now())).expect("a screen read");
    delivery.state.daemon.views().caught_up().await;
    let (pass, reads) = flotilla_store::load_metrics::measure(delivery.pass()).await;
    pass.expect("delivery pass");
    assert_eq!(reads, flotilla_store::load_metrics::ReadCounts::default(), "the pass reads nothing");
}

// Behaviour (d13): holdings follow the changes to the records routing reads, not a re-read every
// pass. A crew that starts after delivery settled takes its turn; once its launch ends its
// AgentSession is ended; its next launch takes the next turn as a consumer of its own.
#[tokio::test(start_paused = true)]
async fn holders_follow_changes_to_the_sessions() {
    /// Sends `name` to the crew of `convoy`, whose agent runs as launch `launch`, and
    /// passes until its turn is typed, the agent takes it up and it is received.
    async fn received(crew: &EngineCrew, delivery: &mut MessageDelivery, pool: &DeliveryProbePool, convoy: &str, launch: &str, name: &str) {
        let typed = pool.inputs.lock().expect("typed inputs").len();
        crew.send_to(convoy, name, "system:turn-rules", MessageRelation::System, name).await;
        for _ in 0..40 {
            passes(delivery, 1).await;
            if pool.inputs.lock().expect("typed inputs").len() > typed {
                break;
            }
        }
        assert_eq!(pool.inputs.lock().expect("typed inputs").len(), typed + 1, "{name}'s turn is typed once");
        crew.daemon.crew_progress().prompt_submit(launch, crew.now(), None);
        for _ in 0..40 {
            passes(delivery, 1).await;
            if crew.delivered_to(convoy, name).await {
                break;
            }
        }
        assert!(crew.delivered_to(convoy, name).await, "{name} is received by the crew's session");
    }
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    let mut delivery = crew.delivery();
    passes(&mut delivery, 5).await;

    // A crew started after delivery settled takes its turn.
    let (later, first) = launch_crew(&crew.daemon, &crew.profile, &agent_launch("codex"), "later", "later-agent").await;
    crew.daemon.crew_progress().prompt_submit(&first, crew.now(), None);
    crew.primitives.sessions().observe_screen(&first, Activity::Idle, EngineCrew::at(crew.now())).expect("idle after its brief");
    received(&crew, &mut delivery, &pool, &later, &first, "to-first").await;

    // Once its launch ends, its AgentSession is ended.
    engine(&crew.daemon).terminals.exited(&first, "the agent exited");
    let reads = crew.daemon.lifecycle_reads();
    let agents = reads.agent_sessions().expect("agent sessions");
    for _ in 0..40 {
        passes(&mut delivery, 1).await;
        if agents.read(&first, None).expect("read").is_some_and(|agent| agent.reading.ended.is_some()) {
            break;
        }
    }
    let ended = agents.read(&first, None).expect("read").expect("the first launch's AgentSession");
    assert!(ended.reading.ended.is_some(), "the ended launch's AgentSession is ended");

    // Its next launch takes the next turn, as a consumer of its own.
    let second = request_crew_session(&crew.daemon, &crew.profile, "codex", &later, "later-agent");
    assert_ne!(second, first, "a new launch of the session");
    run_crew_session(&crew.daemon, &agent_launch("codex"), &second, "later-agent");
    crew.daemon.crew_progress().prompt_submit(&second, crew.now(), None);
    crew.primitives.sessions().observe_screen(&second, Activity::Idle, EngineCrew::at(crew.now())).expect("idle after its brief");
    received(&crew, &mut delivery, &pool, &later, &second, "to-second").await;
    let receiver = agents.read(&second, None).expect("read").expect("the second launch's AgentSession");
    assert!(receiver.reading.ended.is_none(), "the next launch's AgentSession is live");
}

// Behaviour (#5457): a store that does not take a crew's AgentSession is no unreadable record: the
// pass fails while it does not, and the pass after it does creates the session, with no change to
// wake it.
#[tokio::test(start_paused = true)]
async fn a_store_that_refuses_a_session_fails_the_pass_until_it_takes_it() {
    let crew = engine_crew("claude-code", lossy_pool()).await;
    let mut delivery = crew.delivery();
    passes(&mut delivery, 5).await;
    let store = rusqlite::Connection::open(crew.config.base_path().as_path().join("engine.sqlite")).expect("open the engine's store");
    let refuse = "CREATE TRIGGER refuse BEFORE INSERT ON entry WHEN NEW.kind = 'as' BEGIN SELECT RAISE(ABORT, 'no answer'); END";

    store.execute_batch(refuse).expect("the store refuses");
    let convoy = admit_convoy(
        &crew.daemon,
        flotilla_engine_convoys_testkit::convoy(
            "later",
            ConvoySpec::builder().workflow_ref("test".into()).project_ref(NAMESPACE.into()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        ),
    )
    .await;
    let launch = request_crew_session(&crew.daemon, &crew.profile, "claude-code", &convoy, "later-agent");
    let facts =
        flotilla_resources::terminal_records::TerminalLaunchFacts { agent: Some(agent_launch("claude-code")), ..Default::default() };
    engine(&crew.daemon).terminals.ready(&launch, "later-agent", &facts);
    delivery.state.daemon.views().caught_up().await;
    for _ in 0..3 {
        delivery.pass().await.expect_err("a pass the store does not answer fails");
    }
    assert_eq!(agent_session_live(&crew.daemon, &launch), None);

    store.execute_batch("DROP TRIGGER refuse").expect("the store takes writes");
    delivery.pass().await.expect("the next pass");
    assert_eq!(agent_session_live(&crew.daemon, &launch), Some(true), "the session is made");
}

/// Launch `launch`'s record.
fn launch_record(daemon: &Arc<InProcessDaemon>, launch: &str) -> flotilla_resources::terminal_records::TerminalRecord {
    daemon
        .lifecycle_reads()
        .terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH)
        .expect("terminals")
        .get(launch, None)
        .expect("read the launch")
        .expect("the launch")
}

/// Whether launch `launch`'s AgentSession is Live, as the decided store holds it: None when it
/// has no record.
fn agent_session_live(daemon: &Arc<InProcessDaemon>, launch: &str) -> Option<bool> {
    let reads = daemon.lifecycle_reads();
    let agents = reads.agent_sessions().expect("agent sessions");
    agents.read(launch, None).expect("read the AgentSession").map(|agent| agent.reading.ended.is_none())
}

/// Passes until launch `launch`'s AgentSession is no longer Live, at most 40: whether it ended.
async fn passes_until_ended(daemon: &Arc<InProcessDaemon>, delivery: &mut MessageDelivery, launch: &str) -> bool {
    for _ in 0..40 {
        passes(delivery, 1).await;
        if agent_session_live(daemon, launch) == Some(false) {
            return true;
        }
    }
    false
}

// Behaviour (d15 finding 3): a session whose harness's hook created its AgentSession, and whose
// launch ended before any delivery pass looked at it, leaves no Live AgentSession, though
// delivery never routed it.
#[tokio::test(start_paused = true)]
async fn a_session_that_starts_and_ends_between_two_passes_leaves_no_live_agent_session() {
    let crew = engine_crew("claude-code", lossy_pool()).await;
    let mut delivery = crew.delivery();
    passes(&mut delivery, 5).await;

    let (_, launch) = launch_crew(&crew.daemon, &crew.profile, &agent_launch("claude-code"), "brief", "brief-agent").await;
    crate::agent_attention::record_agent_session(
        crew.daemon.lifecycle_reads(),
        &crew.primitives,
        &launch_record(&crew.daemon, &launch),
        Some((Activity::Working, "UserPromptSubmit")),
        None,
        None,
    )
    .await
    .expect("the hook records the agent's activity");
    assert_eq!(agent_session_live(&crew.daemon, &launch), Some(true), "the hook created the session's Live record");
    engine(&crew.daemon).terminals.exited(&launch, "the agent exited");

    assert!(passes_until_ended(&crew.daemon, &mut delivery, &launch).await, "the ended launch's AgentSession is ended");
}

// Behaviour: a session whose harness's first hook created its AgentSession before its launch
// reads running keeps a Live AgentSession, as its launch has not ended; it ends once the launch
// does, though the launch never ran and so never held a role.
#[tokio::test(start_paused = true)]
async fn a_session_made_before_its_launch_runs_stays_live_until_the_launch_ends() {
    let crew = engine_crew("claude-code", lossy_pool()).await;
    let mut delivery = crew.delivery();
    passes(&mut delivery, 5).await;

    let convoy = admit_convoy(
        &crew.daemon,
        flotilla_engine_convoys_testkit::convoy(
            "early",
            ConvoySpec::builder().workflow_ref("test".into()).project_ref(NAMESPACE.into()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        ),
    )
    .await;
    let launch = request_crew_session(&crew.daemon, &crew.profile, "claude-code", &convoy, "early-agent");
    crate::agent_attention::record_agent_session(
        crew.daemon.lifecycle_reads(),
        &crew.primitives,
        &launch_record(&crew.daemon, &launch),
        Some((Activity::Working, "UserPromptSubmit")),
        None,
        None,
    )
    .await
    .expect("the hook records the agent's activity");
    passes(&mut delivery, 5).await;
    assert_eq!(agent_session_live(&crew.daemon, &launch), Some(true), "a launch not yet running has not ended");

    engine(&crew.daemon).terminals.give_up(&launch, "the pool refused the session");
    assert!(passes_until_ended(&crew.daemon, &mut delivery, &launch).await, "the ended launch's AgentSession is ended");
}

// Behaviour (d15 finding 3): a session held before a restart, whose launch ends after it and
// before the restarted daemon's delivery routes it, leaves no Live AgentSession: the restarted
// daemon reads the Live records from its store, not from the stopped daemon's memory.
#[tokio::test(start_paused = true)]
async fn a_session_that_ends_after_a_restart_leaves_no_live_agent_session() {
    let crew = engine_crew("claude-code", lossy_pool()).await;
    let mut delivery = crew.delivery();
    passes(&mut delivery, 5).await;
    assert_eq!(agent_session_live(&crew.daemon, &crew.launch), Some(true), "delivery registered the crew's Live record");
    drop(delivery);

    // The restarted daemon opens the Message path over the same store.
    let service = crew.daemon.decided_store();
    let reopened = Arc::new(
        MessagePrimitives::open(
            crew.daemon.node_id().as_str(),
            service,
            flotilla_engine_messages_testkit::message_kinds(&crew.daemon.resource_reads()),
            crew.daemon.clock_for_scenarios(),
        )
        .expect("reopen the Message path"),
    );
    reopened.install_lifecycle_reads(crew.daemon.lifecycle_reads()).expect("lifecycle reads");
    engine(&crew.daemon).terminals.exited(&crew.launch, "the agent exited");
    let state = runtime_state(&crew.daemon, &crew.config, &crew.registry, &crew.profile);
    let mut restarted = MessageDelivery::new(state, reopened, NAMESPACE.into(), RuntimeHealth::default());

    assert!(passes_until_ended(&crew.daemon, &mut restarted, &crew.launch).await, "the ended launch's AgentSession is ended");
}

// Behaviour: turns to several crews start in one pass, and each crew's turn is typed once, its
// messages in the order they were sent.
#[tokio::test(start_paused = true)]
async fn turns_to_several_crews_are_typed_once_each_in_order() {
    let pool = lossy_pool();
    let crew = engine_crew("claude-code", pool.clone()).await;
    let mut convoys = vec![crew.convoy.clone()];
    for n in 0..5 {
        convoys.push(
            launch_crew(&crew.daemon, &crew.profile, &agent_launch("claude-code"), &format!("crew-{n}"), &format!("crew-agent-{n}"))
                .await
                .0,
        );
    }
    let mut delivery = crew.delivery();
    passes(&mut delivery, 5).await;
    for (n, convoy) in convoys.iter().enumerate() {
        for step in ["first", "second", "third"] {
            crew.send_to(convoy, &format!("c{n}-{step}"), "system:turn-rules", MessageRelation::System, &format!("crew {n} {step}")).await;
        }
    }
    passes(&mut delivery, 20).await;
    let inputs = pool.inputs.lock().expect("typed inputs").clone();
    assert_eq!(inputs.len(), convoys.len(), "one turn per crew: {inputs:?}");
    for n in 0..convoys.len() {
        let typed: Vec<_> = inputs.iter().filter(|input| input.contains(&format!("crew {n} first"))).collect();
        assert_eq!(typed.len(), 1, "crew {n}'s turn is typed once");
        let at = |step: &str| typed[0].find(&format!("crew {n} {step}")).unwrap_or_else(|| panic!("crew {n} {step} in its turn"));
        assert!(at("first") < at("second") && at("second") < at("third"), "crew {n}'s messages in the order sent");
    }
}

// Behaviour (#5189): only what the launch a turn was typed into reported confirms the turn, though
// the session's next launch reports under the same session name. When that launch ends, a turn it
// took up is received by it, never typed again, and its message no longer waits; a turn it did not
// take is typed once to the next launch, at once. Neither leaves a receipt retried on each pass.
#[tokio::test(start_paused = true)]
async fn a_turn_held_as_its_launch_ends_is_settled_by_that_launchs_own_reports() {
    for took_up in [true, false] {
        let (dispatch, logs) = json_logs();
        let _logs = tracing::dispatcher::set_default(&dispatch);
        let pool = lossy_pool();
        let crew = engine_crew("codex", pool.clone()).await;
        finish_brief(&crew.daemon, &crew.launch).await;
        let mut delivery = crew.delivery();
        crew.send("held-turn", "system:turn-rules", MessageRelation::System, "wake").await;
        passes(&mut delivery, 20).await;
        assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1, "a held turn is typed once");
        if took_up {
            crew.daemon.crew_progress().prompt_submit(&crew.launch, crew.now(), None);
        }
        engine(&crew.daemon).terminals.exited(&crew.launch, "the agent exited");
        let next = request_crew_session(&crew.daemon, &crew.profile, "codex", &crew.convoy, "agent");
        run_crew_session(&crew.daemon, &agent_launch("codex"), &next, "agent");
        // The next launch is prompted before anything is typed to it, as by its brief.
        crew.daemon.crew_progress().prompt_submit(&next, crew.now(), None);
        passes(&mut delivery, 20).await;
        assert_eq!(agent_session_live(&crew.daemon, &crew.launch), Some(false), "the ended launch's AgentSession is ended");
        assert_eq!(crew.delivered("held-turn").await, took_up, "received only by a launch that took it up");
        assert_eq!(pool.deliveries.load(Ordering::SeqCst), if took_up { 1 } else { 2 }, "typed again only when it was not taken");
        crew.daemon.crew_progress().prompt_submit(&next, crew.now(), None);
        passes(&mut delivery, 20).await;
        let message = crew.primitives.view_to(NAMESPACE, &crew.receiver(), "held-turn").await.expect("message view").expect("the message");
        let receiver = message.object.status.and_then(|status| status.resolved_receiver).expect("the message is received");
        assert_eq!(receiver.crew_id, if took_up { crew.launch.clone() } else { next }, "by the launch that took it up");
        assert_eq!(pool.deliveries.load(Ordering::SeqCst), if took_up { 1 } else { 2 }, "a received turn is not typed again");
        assert_eq!(warnings_about(&logs, "held-turn"), Vec::<serde_json::Value>::new(), "no receipt is refused");
    }
}

// Behaviour (#5481): a turn typed behind one that outlasts its hold is still to be taken up: it is not
// typed again, the tools that turn calls do not confirm it, and its own prompt does.
#[tokio::test(start_paused = true)]
async fn a_turn_behind_one_longer_than_its_hold_is_typed_once_and_confirmed_by_its_prompt() {
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    let store = flotilla_agent::shared_in_memory_agent_state_store();
    codex_hook(&crew.daemon, &store, "user-prompt-submit").await;
    let mut delivery = crew.delivery();
    crew.send("behind", "system:turn-rules", MessageRelation::System, "wake").await;
    passes(&mut delivery, 20).await;
    tokio::time::advance(flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("the hold")).await;
    codex_hook(&crew.daemon, &store, "pre-tool-use").await;
    passes(&mut delivery, 20).await;
    assert_eq!((pool.deliveries.load(Ordering::SeqCst), crew.delivered("behind").await), (1, false));
    codex_hook(&crew.daemon, &store, "user-prompt-submit").await;
    passes(&mut delivery, 2).await;
    assert_eq!((pool.deliveries.load(Ordering::SeqCst), crew.delivered("behind").await), (1, true));
}

// Behaviour (#5481): a turn typed into an idle agent whose screen never shows it busy is still ahead
// of the next one typed: its prompt confirms it alone.
#[tokio::test(start_paused = true)]
async fn a_turn_typed_after_one_held_unconfirmed_is_not_confirmed_by_that_ones_prompt() {
    let pool = Arc::new(DeliveryProbePool::new());
    let crew = engine_crew("codex", pool.clone()).await;
    let store = flotilla_agent::shared_in_memory_agent_state_store();
    codex_hook(&crew.daemon, &store, "user-prompt-submit").await;
    codex_hook(&crew.daemon, &store, "stop").await;
    let mut delivery = crew.delivery();
    for (typed, name) in ["first", "second"].into_iter().enumerate() {
        crew.send(name, "system:turn-rules", MessageRelation::System, name).await;
        passes(&mut delivery, 20).await;
        assert_eq!((pool.deliveries.load(Ordering::SeqCst), crew.delivered(name).await), (typed + 1, false));
    }
    for received in [(true, false), (true, true)] {
        codex_hook(&crew.daemon, &store, "user-prompt-submit").await;
        passes(&mut delivery, 2).await;
        assert_eq!((crew.delivered("first").await, crew.delivered("second").await), received);
    }
}

// Behaviour (#5481): of two turns typed into Codex, the first is dropped. The prompt of the second
// confirms it alone; the first is not typed again there, and is not received. Then a person's
// interrupt joins the next two into one prompt, which confirms both.
#[tokio::test(start_paused = true)]
async fn a_turn_codex_drops_is_not_confirmed_by_the_next_and_two_it_joins_are_both_confirmed() {
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    let store = flotilla_agent::shared_in_memory_agent_state_store();
    let prompt = |text: String| {
        let (daemon, store) = (&crew.daemon, &store);
        async move { codex_hook_of(daemon, store, "user-prompt-submit", Some(&text)).await }
    };
    prompt("Your brief.".into()).await;
    codex_hook(&crew.daemon, &store, "stop").await;
    let mut delivery = crew.delivery();
    for name in ["dropped", "second", "third", "fourth"] {
        crew.send(name, "system:turn-rules", MessageRelation::System, name).await;
        passes(&mut delivery, 20).await;
    }
    let typed = pool.inputs.lock().expect("inputs").clone();
    assert_eq!(typed.len(), 4, "{typed:?}");
    let received = async || [crew.delivered("dropped").await, crew.delivered("second").await, crew.delivered("third").await];
    prompt(typed[1].clone()).await;
    codex_hook(&crew.daemon, &store, "pre-tool-use").await;
    passes(&mut delivery, 2).await;
    assert_eq!(received().await, [false, true, false]);
    codex_hook(&crew.daemon, &store, "stop").await;
    tokio::time::advance(flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("the hold")).await;
    prompt([typed[2].as_str(), &typed[3]].join("\n")).await;
    passes(&mut delivery, 20).await;
    assert_eq!((received().await, crew.delivered("fourth").await), ([false, true, true], true));
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 4, "none is typed again");
}

// Behaviour: a launch can report taking its turn up and end while a pass runs, after that pass
// confirmed what it had heard. Its end judges the turn again: received where its log closed, and
// due again where it never did, since the next launch may not find the turn there. In a convoy that
// ended no launch follows, so it is received either way.
#[tokio::test(start_paused = true)]
async fn a_turn_reported_taken_as_its_launch_ends_is_received_once_its_log_is_closed() {
    for (closed, convoy_ended) in [(true, false), (false, false), (true, true), (false, true)] {
        let pool = lossy_pool();
        let crew = engine_crew("codex", pool.clone()).await;
        finish_brief(&crew.daemon, &crew.launch).await;
        let mut delivery = crew.delivery();
        crew.send("late-report", "system:turn-rules", MessageRelation::System, "wake").await;
        passes(&mut delivery, 20).await;
        assert!(!crew.delivered("late-report").await, "the turn is held");
        crew.daemon.crew_progress().prompt_submit(&crew.launch, crew.now(), None);
        if !closed {
            delivery.logs.never_closes(&crew.launch);
        }
        if convoy_ended {
            end_convoy(&crew.daemon, &crew.convoy).await;
        }
        // The step a pass takes just before it ends the launch's session.
        let received = closed || convoy_ended;
        assert_eq!(delivery.settle_held(&crew.launch).await, !received, "closed {closed}, convoy ended {convoy_ended}: due again");
        delivery.state.daemon.views().caught_up().await;
        assert_eq!(crew.delivered("late-report").await, received, "closed {closed}, convoy ended {convoy_ended}: received");
    }
}

// A held turn whose message ends before its receipt (an operator withdraws it here; on b3 a newer
// turn superseded it) can never take the receipt: once the turn is confirmed it is released, not
// retried on every pass until its hold runs out.
#[tokio::test(start_paused = true)]
async fn a_confirmed_turn_whose_message_ended_is_not_retried() {
    let (dispatch, logs) = json_logs();
    let _logs = tracing::dispatcher::set_default(&dispatch);
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    crew.primitives.sessions().observe_screen(&crew.launch, Activity::Idle, EngineCrew::at(crew.now())).expect("idle before the turn");
    let mut delivery = crew.delivery();
    crew.send("ended-turn", "system:turn-rules", MessageRelation::System, "wake").await;
    passes(&mut delivery, 20).await;
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1, "a held turn is typed once");
    crew.primitives.withdraw(NAMESPACE, &crew.receiver(), "ended-turn", &crew.convoy).await.expect("withdraw the held turn");
    // This daemon saw the agent take the turn up: the turn is confirmed.
    crew.daemon.crew_progress().prompt_submit(&crew.launch, crew.now() + chrono::Duration::milliseconds(1), None);
    passes(&mut delivery, 20).await;
    assert_eq!(crew.phase("ended-turn").await, Some(MessagePhase::Expired), "withdrawn reads as expired");
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1, "a confirmed turn is never retyped");
    assert_eq!(warnings_about(&logs, "ended-turn"), Vec::<serde_json::Value>::new(), "an ended message's receipt is not retried");
}

/// A capture of this test's logs as the daemon writes its jsonl.
fn json_logs() -> (tracing::Dispatch, flotilla_log_testkit::Logs) {
    let logs = flotilla_log_testkit::Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt().json().with_ansi(false).with_writer(move || writer.clone()).finish();
    (flotilla_log_testkit::dispatch(subscriber), logs)
}

/// The captured WARN lines whose own fields name message record `record` (not merely their span).
fn warnings_about(logs: &flotilla_log_testkit::Logs, record: &str) -> Vec<serde_json::Value> {
    logs.lines()
        .iter()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("a JSON log line"))
        .filter(|line| line["level"] == "WARN" && line["fields"].to_string().contains(record))
        .collect()
}

// #3455: an operator's turn to a session holding an unconfirmed system turn drops that turn as
// superseded, rather than typing it again once its hold runs out, and is typed on its own.
#[tokio::test(start_paused = true)]
async fn an_operator_turn_supersedes_the_sessions_held_system_turns() {
    let pool = lossy_pool();
    let crew = engine_crew("claude-code", pool.clone()).await;
    crew.primitives.sessions().observe_screen(&crew.launch, Activity::Idle, EngineCrew::at(crew.now())).expect("idle before the turn");
    let mut delivery = crew.delivery();
    crew.send("rule-turn", "system:turn-rules", MessageRelation::System, "Complete this turn.").await;
    passes(&mut delivery, 20).await;
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
    assert!(!crew.delivered("rule-turn").await, "the system turn is held");
    crew.send("operator-turn", "principal:alice", MessageRelation::Supervisor, "Stop and rebase.").await;
    passes(&mut delivery, 20).await;
    assert_eq!(crew.phase("rule-turn").await, Some(MessagePhase::Superseded), "the held system turn is dropped");
    let inputs = pool.inputs.lock().expect("typed inputs").clone();
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    assert!(inputs[1].contains("Stop and rebase.") && !inputs[1].contains("Complete this turn."), "{}", inputs[1]);
}

// A native-hook Codex crew: a session start, a child agent's stop and a stop before the turn is
// taken up do not confirm a held turn (#3028); its prompt submit does, and so does a tool call.
#[tokio::test(start_paused = true)]
async fn native_codex_hooks_confirm_a_held_turn_only_once_the_agent_takes_it_up() {
    for taken_up_by in [&["user-prompt-submit"][..], &["pre-tool-use", "post-tool-use"]] {
        let pool = lossy_pool();
        let crew = engine_crew("codex", pool.clone()).await;
        finish_brief(&crew.daemon, &crew.launch).await;
        let mut delivery = crew.delivery();
        crew.send("held-turn", "system:turn-rules", MessageRelation::System, "wake").await;
        passes(&mut delivery, 20).await;
        assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
        let store = flotilla_agent::shared_in_memory_agent_state_store();
        for event in ["session-start", "subagent-stop", "stop"] {
            codex_hook(&crew.daemon, &store, event).await;
            delivery.state.daemon.views().caught_up().await;
            delivery.pass().await.expect("delivery pass");
            assert!(!crew.delivered("held-turn").await, "{event} leaves the turn held");
        }
        for event in taken_up_by {
            codex_hook(&crew.daemon, &store, event).await;
        }
        delivery.state.daemon.views().caught_up().await;
        delivery.pass().await.expect("delivery pass");
        assert!(crew.delivered("held-turn").await, "{taken_up_by:?} confirms the held turn");
        assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1, "a confirmed turn is never retyped");
        assert_eq!(pool.retries.load(Ordering::SeqCst), 0);
    }
}

/// Crew launch `launch`'s agent takes up its brief and finishes it, as its hooks report: it is idle, and
/// the next prompt submitted to it is that of the next turn typed.
pub(super) async fn finish_brief(daemon: &Arc<InProcessDaemon>, launch: &str) {
    daemon.crew_progress().prompt_submit(launch, daemon.clock().now(), None);
    tokio::time::advance(Duration::from_millis(1)).await;
    let now = EngineCrew::at(daemon.clock().now());
    daemon.message_primitives().sessions().observe(launch, Activity::Idle, "Stop".into(), now).expect("idle after the brief");
}

/// Sends one native Codex hook for session `agent` through the daemon's request dispatch.
async fn codex_hook(daemon: &Arc<InProcessDaemon>, store: &flotilla_agent::SharedAgentStateStore, event: &str) {
    codex_hook_of(daemon, store, event, None).await;
}

/// [`codex_hook`], of the prompt `prompt` where it says one.
async fn codex_hook_of(daemon: &Arc<InProcessDaemon>, store: &flotilla_agent::SharedAgentStateStore, event: &str, prompt: Option<&str>) {
    let native = match event {
        "session-start" => "SessionStart",
        "subagent-stop" => "SubagentStop",
        "stop" => "Stop",
        "user-prompt-submit" => "UserPromptSubmit",
        "pre-tool-use" => "PreToolUse",
        "post-tool-use" => "PostToolUse",
        other => panic!("unexpected hook {other}"),
    };
    let mut payload = serde_json::json!({"session_id":"held-thread","turn_id":"turn-1","cwd":"/workspace",
        "hook_event_name":native,"transcript_path":"/workspace/transcript.jsonl","stop_hook_active":false,"last_assistant_message":null});
    if let Some(prompt) = prompt {
        payload["prompt"] = prompt.into();
    }
    if event == "subagent-stop" {
        payload["agent_id"] = "child".into();
        payload["agent_type"] = "worker".into();
    }
    send_hook(daemon, store, "codex", event, &payload).await;
}

/// Sends hook `event` of `harness`, with its `payload`, for session `agent` through the daemon's
/// request dispatch.
async fn send_hook(
    daemon: &Arc<InProcessDaemon>,
    store: &flotilla_agent::SharedAgentStateStore,
    harness: &str,
    event: &str,
    payload: &serde_json::Value,
) {
    send_hook_from(daemon, store, "agent", harness, event, payload).await;
}

/// [`send_hook`], from pool session `session`.
async fn send_hook_from(
    daemon: &Arc<InProcessDaemon>,
    store: &flotilla_agent::SharedAgentStateStore,
    session: &str,
    harness: &str,
    event: &str,
    payload: &serde_json::Value,
) {
    let terminal = flotilla_protocol::AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: session.into() };
    let payload = serde_json::to_vec(payload).expect("payload");
    let hook = flotilla_agent::hooks::hook_event(harness, event, &payload, Some(terminal), None).expect("hook");
    tokio::time::advance(Duration::from_millis(1)).await;
    let response =
        crate::server::dispatch_request_with_state(daemon, store, 3028, flotilla_protocol::Request::AgentHook { event: hook }).await;
    let flotilla_protocol::Message::Response { response, .. } = response else { panic!("hook response") };
    assert!(matches!(*response, flotilla_protocol::ResponseResult::Ok { .. }), "{event}: {response:?}");
}

// Cleat refuses the guarded write while the operator's controller is attached or typing: no input
// is sent and the turn stays queued. Once the controller detaches, a later pass types it once,
// with no relaunch or restart. A draft the person abandoned in the composer is set aside
// as it is cleared under the guard, and typed back unsubmitted after the turn.
#[tokio::test(start_paused = true)]
async fn a_turn_cleat_refuses_for_controller_input_is_typed_once_the_controller_is_idle() {
    const DRAFT: &str = "--half a thought\nwith 'quotes' and \\";
    for (attached, abandoned) in [(false, false), (true, false), (false, true), (true, true)] {
        let probe = DeliveryProbePool::new();
        probe.recent_controller_input.store(true, Ordering::SeqCst);
        probe.controller_attached.store(attached, Ordering::SeqCst);
        if abandoned {
            *probe.draft.lock().expect("composer") = Some(DRAFT.into());
        }
        let probe = Arc::new(probe);
        let runner = Arc::new(ControllerCleatRunner::new(probe.clone()));
        let cleat = Arc::new(flotilla_terminal::cleat::CleatTerminalPool::new(runner, "cleat", &EnvironmentBag::new()));
        let crew = engine_crew("codex", cleat).await;
        // Whoever follows the session gives it its harness's recognizer.
        let runtime = TerminalControllerRuntime { state: Arc::clone(&crew.state) };
        look_after(&runtime, "agent", SessionSight::of(AgentSight::Idle), true).await;
        let mut delivery = crew.delivery();
        crew.send("queued-turn", "system:turn-rules", MessageRelation::System, "recover this turn").await;
        passes(&mut delivery, 4).await;
        assert!(probe.inputs.lock().expect("typed inputs").is_empty(), "a refusal writes no input");
        assert!(probe.submission_attempts.load(Ordering::SeqCst) > 0, "cleat was asked");
        assert!(!crew.delivered("queued-turn").await);
        crew.shown.show("agent", SessionSight::of(AgentSight::Working));
        probe.recent_controller_input.store(false, Ordering::SeqCst);
        probe.controller_attached.store(false, Ordering::SeqCst);
        for _ in 0..40 {
            passes(&mut delivery, 1).await;
            if crew.delivered("queued-turn").await {
                break;
            }
        }
        assert!(crew.delivered("queued-turn").await, "attached={attached}: typed once the controller is idle");
        assert_eq!(probe.inputs.lock().expect("typed inputs").len(), 1);
        assert_eq!(probe.lifecycle_changes.load(Ordering::SeqCst), 0, "no child launch or termination");
        assert_eq!(probe.retries.load(Ordering::SeqCst), 0, "no harness restart");
        assert_eq!(probe.draft.lock().expect("composer").as_deref(), abandoned.then_some(DRAFT), "the draft is typed back");
        assert!(crew.state.composer_drafts.held("agent").is_empty(), "nothing left held in memory");
        assert_eq!(crew.session().launch().name(), crew.launch);
    }
}

// Behaviour (#6013): the daemon stops after it cleared a person's draft for a turn and before it typed
// it back. The daemon that starts again types it back as it looks at the session: once, and not
// submitted. While the person types something else it waits, and leaves what they typed alone.
#[tokio::test(start_paused = true)]
async fn a_draft_cleared_for_a_turn_is_typed_back_by_the_daemon_that_starts_again() {
    const DRAFT: &str = "half a thought";
    let probe = DeliveryProbePool::new();
    *probe.draft.lock().expect("composer") = Some(DRAFT.into());
    let probe = Arc::new(probe);
    let runner = Arc::new(ControllerCleatRunner::new(probe.clone()));
    let cleat = Arc::new(flotilla_terminal::cleat::CleatTerminalPool::new(runner.clone(), "cleat", &EnvironmentBag::new()));
    let crew = engine_crew("codex", cleat).await;
    let runtime = TerminalControllerRuntime { state: Arc::clone(&crew.state) };
    look_after(&runtime, "agent", SessionSight::of(AgentSight::Idle), true).await;
    runner.stopped_before_submission.store(true, Ordering::SeqCst);
    let mut delivery = crew.delivery();
    crew.send("queued-turn", "system:turn-rules", MessageRelation::System, "recover this turn").await;
    passes(&mut delivery, 4).await;
    assert_eq!(probe.submission_attempts.load(Ordering::SeqCst), 1, "the turn is being typed");
    assert_eq!(probe.draft.lock().expect("composer").as_deref(), None, "the draft is cleared for it");
    drop(delivery);

    let state = crew.restarted_state();
    let restarted = TerminalControllerRuntime { state: Arc::clone(&state) };
    runner.stopped_before_submission.store(false, Ordering::SeqCst);
    *probe.draft.lock().expect("composer") = Some("something else".into());
    let typing = Some(SightObstruction::Draft("something else".into()));
    look_after(&restarted, "agent", SessionSight { obstruction: typing, ..SessionSight::of(AgentSight::Unknown) }, true).await;
    assert_eq!(probe.draft.lock().expect("composer").as_deref(), Some("something else"), "what the person types is left alone");
    *probe.draft.lock().expect("composer") = None;
    for _ in 0..2 {
        look_after(&restarted, "agent", SessionSight::of(AgentSight::Idle), false).await;
        assert_eq!(probe.draft.lock().expect("composer").as_deref(), Some(DRAFT), "the draft is typed back once");
    }
    assert!(probe.inputs.lock().expect("typed inputs").is_empty(), "and not submitted");

    crew.shown.show("agent", SessionSight::of(AgentSight::Working));
    let mut delivery = MessageDelivery::new(state, Arc::clone(&crew.primitives), NAMESPACE.into(), RuntimeHealth::default());
    for _ in 0..40 {
        passes(&mut delivery, 1).await;
        if crew.delivered("queued-turn").await {
            break;
        }
    }
    assert!(crew.delivered("queued-turn").await, "the turn is typed after the restart");
    assert_eq!(probe.inputs.lock().expect("typed inputs").len(), 1);
    assert_eq!(probe.draft.lock().expect("composer").as_deref(), Some(DRAFT), "and the draft typed back after it");
}

// Behaviour (#6013): a cleat that cannot keep a draft is asked only to clear it, and the draft is typed
// back from memory.
#[tokio::test(start_paused = true)]
async fn a_draft_an_older_cleat_cannot_keep_is_typed_back_from_memory() {
    const DRAFT: &str = "half a thought";
    let probe = DeliveryProbePool::new();
    *probe.draft.lock().expect("composer") = Some(DRAFT.into());
    let probe = Arc::new(probe);
    let runner = Arc::new(ControllerCleatRunner { set_aside: None, ..ControllerCleatRunner::new(probe.clone()) });
    let cleat = Arc::new(flotilla_terminal::cleat::CleatTerminalPool::new(runner, "cleat", &EnvironmentBag::new()));
    let crew = engine_crew("codex", cleat).await;
    look_after(&TerminalControllerRuntime { state: Arc::clone(&crew.state) }, "agent", SessionSight::of(AgentSight::Unknown), true).await;
    let mut delivery = crew.delivery();
    crew.send("queued-turn", "system:turn-rules", MessageRelation::System, "recover this turn").await;
    passes(&mut delivery, 20).await;
    assert_eq!(probe.inputs.lock().expect("typed inputs").len(), 1, "the turn is typed");
    assert_eq!(probe.draft.lock().expect("composer").as_deref(), Some(DRAFT), "the draft is typed back");
    assert!(crew.state.composer_drafts.held("agent").is_empty(), "nothing left held in memory");
}

// Delivery passes run on events, never on a timer: an idle adapter runs no pass however long it
// waits, a held turn waits for evidence rather than a tick, and an admission and a prompt submit
// each wake it.
#[tokio::test(start_paused = true)]
async fn message_delivery_runs_on_events_not_a_timer() {
    async fn wait_until(what: &str, mut done: impl AsyncFnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(1), async {
            // Paused time advances only once runnable tasks drain, so this also lets the
            // adapter's follow-up writes and wakes reach quiescence.
            while !done().await {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{what} within one virtual second"));
    }
    async fn idle_passes(metrics: &ControllerLoadMetrics, wait: Duration) -> u64 {
        let before = metrics.snapshot().reconcile.count();
        tokio::time::advance(wait).await;
        tokio::time::timeout(Duration::from_secs(1), std::future::pending::<()>()).await.ok();
        metrics.snapshot().reconcile.count() - before
    }
    /// Lets the adapter's follow-up wakes run out: a short span passes with no pass.
    async fn settle(metrics: &ControllerLoadMetrics) {
        for _ in 0..10 {
            if idle_passes(metrics, Duration::from_millis(10)).await == 0 {
                return;
            }
        }
        panic!("delivery keeps running passes with nothing to wake it");
    }
    let pool = lossy_pool();
    let crew = engine_crew("codex", pool.clone()).await;
    finish_brief(&crew.daemon, &crew.launch).await;
    let metrics = Arc::new(ControllerLoadMetrics::default());
    let task = tokio::spawn(crew.delivery().run(Arc::clone(&metrics)));
    wait_until("the first pass", async || metrics.snapshot().reconcile.count() >= 1).await;
    settle(&metrics).await;
    assert_eq!(idle_passes(&metrics, Duration::from_secs(60)).await, 0, "an idle adapter runs no pass");
    crew.send("held-turn", "system:turn-rules", MessageRelation::System, "wake").await;
    wait_until("the admission wakes a pass that types the turn", async || pool.deliveries.load(Ordering::SeqCst) == 1).await;
    settle(&metrics).await;
    let hold = flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("hold");
    assert_eq!(idle_passes(&metrics, hold / 2).await, 0, "a held turn waits for evidence, not a tick");
    crew.daemon.crew_progress().prompt_submit(&crew.launch, crew.now(), None);
    wait_until("the prompt submit wakes a pass that confirms the turn", async || crew.delivered("held-turn").await).await;
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
    assert!(!task.is_finished(), "delivery stays live");
    task.abort();
}

// A launch in an environment this daemon has not registered (as after a restart, before the
// environment's adoption) waits for it: its try is retried once the registration returns, rather
// than giving up and leaving an ended session beside the vessel's next launch.
#[tokio::test(start_paused = true)]
async fn a_launch_waits_for_its_environments_registration() {
    use flotilla_provisioning::engine::terminal_actuator::{LaunchFailure, TerminalProvider};

    let crew = engine_crew("codex", lossy_pool()).await;
    let runtime = TerminalControllerRuntime { state: Arc::clone(&crew.state) };
    let reads = crew.daemon.lifecycle_reads();
    let record = |launch: &str| {
        reads
            .terminals(flotilla_resources::lifecycle_reads::TerminalsOnly::LAUNCH)
            .expect("terminals")
            .get(launch, None)
            .expect("read launch")
            .expect("launch held")
    };
    assert_eq!(runtime.launch_waits_for(&record(&crew.launch)).await, Ok(None), "the host's own environment is registered");

    let held = record(&crew.launch);
    let unadopted = engine(&crew.daemon).terminals.request(&flotilla_resources::terminal_records::TerminalLaunchRequest {
        session: "unadopted".into(),
        environment: "env-unadopted".into(),
        vessel: held.vessel.clone(),
        role: "coder".into(),
        pool: "turn-probe".into(),
        cwd: "/workspace".into(),
        env: Default::default(),
        source: flotilla_resources::terminal_records::TerminalLaunchSource::Tool { command: "sleep infinity".into() },
    });
    let waits = runtime.launch_waits_for(&record(&unadopted)).await.expect("readiness");
    assert_eq!(waits.as_deref(), Some("environment env-unadopted is not registered on this host yet"));
    // A launch that reaches its pool before the registration fails as waiting, not refused.
    let Err(failure) = runtime.launch(&record(&unadopted)).await else { panic!("no environment to launch in") };
    assert_eq!(failure, LaunchFailure::waits("environment env-unadopted is not registered on this host yet"));
}

// #5385: a crew whose harness exits before it does anything is given up at its third launch in a
// row, though message delivery saw none of its launches running (here delivery never runs). A
// launch whose agent did something starts the count again.
#[tokio::test(start_paused = true)]
async fn a_harness_that_exits_before_delivery_sees_it_is_given_up_at_its_third_launch() {
    use flotilla_provisioning::engine::terminal_actuator::TerminalProvider;

    let crew = engine_crew("codex", lossy_pool()).await;
    let cwd = TempDir::new().expect("the crew's directory");
    assert!(ProcessCommand::new("git").args(["init", "-q"]).current_dir(cwd.path()).status().expect("git init").success());
    let mut registry = ProviderRegistry::new();
    registry.agent_adapters = AgentAdapterRegistry::discover(
        &EnvironmentBag::new().with(EnvironmentAssertion::env_var("FLOTILLA_FLEET_CANARY", "1")),
        Arc::new(ProcessCommandRunner),
    );
    registry.terminal_pools.insert(
        "exiting",
        ProviderDescriptor::named(ProviderCategory::TerminalPool, "exiting"),
        Arc::new(FakeTerminalPool::new()),
    );
    let runtime = TerminalControllerRuntime { state: runtime_state(&crew.daemon, &crew.config, &Arc::new(registry), &crew.profile) };
    let terminals = &engine(&crew.daemon).terminals;
    let request = flotilla_resources::terminal_records::TerminalLaunchRequest {
        session: "exiting-crew".into(),
        pool: "exiting".into(),
        cwd: cwd.path().display().to_string(),
        source: flotilla_resources::terminal_records::TerminalLaunchSource::Agent {
            capability: "code".into(),
            adapter: Some("fleet-canary".into()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".into(),
                content: "Work on the issue".into(),
                copies: Vec::new(),
            },
        },
        environment: crew.profile.host_direct_environment_name(),
        vessel: terminals.record(&crew.launch).vessel,
        role: "coder".into(),
        env: Default::default(),
    };

    let mut given_up = Vec::new();
    for number in 1..=6 {
        let launch = terminals.request(&request);
        let launched = runtime.launch(&terminals.record(&launch)).await.expect("the harness starts");
        terminals.ready(&launch, &launched.session_id, &launched.facts);
        if number == 3 {
            let agents = crew.primitives.sessions();
            agents.observe(&launch, Activity::Working, "UserPromptSubmit".into(), EngineCrew::at(crew.now())).expect("it takes its brief");
        }
        let failure = runtime.exit_failure(&terminals.record(&launch), &launched.session_id, 1).await.expect("its exit is judged");
        given_up.push(failure.is_some());
        terminals.exited(&launch, "agent exited with code 1");
    }
    assert_eq!(given_up, [false, false, false, false, false, true], "given up once three in a row did nothing, after the third worked");
}

// Behaviour (#5496): what an agent with prompt hooks and no rollout to read is recorded as doing since a
// turn was typed may be of another turn, so after a restart it neither confirms the turn nor has it typed
// again, however long ago it was typed. The turn shows as unconfirmed until its own prompt is heard.
#[tokio::test(start_paused = true)]
async fn a_turn_typed_before_a_restart_is_confirmed_by_its_own_prompt_alone() {
    let hold = flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("the hold");
    let since = [(Activity::Idle, Some("Stop")), (Activity::Working, Some("UserPromptSubmit")), (Activity::NeedsInput, None)];
    for ((activity, hook), down) in since.into_iter().flat_map(|since| [(since, Duration::from_secs(1)), (since, 2 * hold)]) {
        let case = format!("{activity:?} by {hook:?}, down for {down:?}");
        let pool = Arc::new(KeyedPool { inner: FakeTerminalPool::new(), accepted: Default::default() });
        pool.inner
            .add_sessions(vec![ProviderTerminalSession::builder().session_name("agent".into()).status(TerminalStatus::Running).build()])
            .await;
        pool.inner.shown.show("agent", SessionSight::of(AgentSight::Idle));
        let crew = engine_crew("codex", pool.clone()).await;
        finish_brief(&crew.daemon, &crew.launch).await;
        let mut delivery = crew.delivery();
        crew.send("restart-turn", "system:turn-rules", MessageRelation::System, "wake").await;
        passes(&mut delivery, 20).await;
        let typed = pool.inner.delivered.lock().await.iter().map(|(_, text, _)| text.clone()).collect::<Vec<_>>();
        assert_eq!(typed.len(), 1, "{case}");
        delivery.settle_turns().await;
        drop(delivery);
        crew.daemon.crew_progress().forget(&crew.launch);
        let (agents, now) = (crew.primitives.sessions(), EngineCrew::at(crew.now()));
        match hook {
            Some(hook) => agents.observe(&crew.launch, activity, hook.into(), now).expect("a hook's activity"),
            None => agents.observe_screen(&crew.launch, activity, now).expect("a screen's activity"),
        };
        tokio::time::advance(down).await;

        let mut restarted = crew.restarted_delivery();
        for _ in 0..3 {
            passes(&mut restarted, 20).await;
            tokio::time::advance(hold).await;
        }
        assert_eq!(pool.inner.delivered.lock().await.len(), 1, "{case}: it is not typed again");
        assert!(!crew.delivered("restart-turn").await, "{case}: nothing shows it taken up");
        assert!(crew.session().delivery().unconfirmed_since.is_some(), "{case}: it shows as unconfirmed");
        crew.daemon.crew_progress().prompt_submit(&crew.launch, crew.now(), Some("A person's."));
        passes(&mut restarted, 2).await;
        assert!(!crew.delivered("restart-turn").await, "{case}: another's prompt");
        crew.daemon.crew_progress().prompt_submit(&crew.launch, crew.now(), Some(&typed[0]));
        passes(&mut restarted, 2).await;
        assert!(crew.delivered("restart-turn").await, "{case}: its own prompt");
        assert_eq!(pool.inner.delivered.lock().await.len(), 1, "{case}");
    }
}

// Behaviour (d8): a graceful stop settles the turn being typed and records its receipt before
// delivery ends, rather than leaving the turn to a restarted daemon's hold.
#[tokio::test(start_paused = true)]
async fn a_graceful_stop_records_the_receipt_of_a_turn_in_flight() {
    let pool = Arc::new(DeliveryProbePool::new());
    let crew = engine_crew("codex", pool.clone()).await;
    // Its agent works once the turn is typed, which confirms it a second later.
    crew.shown.show("agent", SessionSight::of(AgentSight::Working));
    crew.primitives.sessions().observe_screen(&crew.launch, Activity::Idle, EngineCrew::at(crew.now())).expect("idle before the turn");
    let task = tokio::spawn(crew.delivery().run(Arc::new(ControllerLoadMetrics::default())));
    crew.send("stop-turn", "system:turn-rules", MessageRelation::System, "wake").await;
    // Waits for the turn to be typed without letting virtual time run: its confirmation is still
    // under way when the stop is asked for.
    pool.submission_attempted.notified().await;
    assert!(!crew.delivered("stop-turn").await, "the turn is in flight");

    assert!(crew.state.delivery_stop.settle(Duration::from_secs(10)).await, "delivery answers the stop");
    assert!(crew.delivered("stop-turn").await, "the stop recorded the turn's receipt");
    assert_eq!(pool.deliveries.load(Ordering::SeqCst), 1);
    tokio::time::timeout(Duration::from_secs(1), task).await.expect("delivery ends at the stop").expect("delivery task");
}

// Behaviour: a message that waits for another crew's phase settles once the crew reaches it,
// though no commit writes a phase: one is reached as the crew's session starts to run, the other
// by a note its home holds only in memory.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_on_a_crews_phase_settles_when_its_session_or_its_notes_reach_it() {
    use flotilla_crew::leaf_engine::Party;
    use flotilla_protocol::{Leaf, LeafAddress, LeafOperator};
    let crew = engine_crew("claude-code", lossy_pool()).await;
    let watched = admit_convoy(
        &crew.daemon,
        flotilla_engine_convoys_testkit::convoy(
            "watched",
            ConvoySpec::builder().workflow_ref("test".into()).project_ref(NAMESPACE.into()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        ),
    )
    .await;
    let session = request_crew_session(&crew.daemon, &crew.profile, "claude-code", &watched, "watched-agent");
    let reaches = |phase: &str| Leaf {
        address: LeafAddress::Work { convoy: watched.clone(), work: "work".into() },
        field_path: ".crew.coder.phase".into(),
        operator: LeafOperator::Equal,
        literal: phase.into(),
    };
    let messages: &dyn flotilla_messaging::EngineMessages = crew.primitives.as_ref();
    let sender = Party::fleet("turn-rules").inbox(messages, NAMESPACE, NAMESPACE).await.expect("the sender's inbox");
    let person = Party::Person("alice".into()).inbox(messages, NAMESPACE, NAMESPACE).await.expect("a person's inbox");
    for phase in ["Working", "Stalled"] {
        let mut intent = flotilla_messaging::Intent::new(sender.clone(), person.clone(), MessageRelation::System, phase);
        let condition = flotilla_resources::address::leaf_condition(&reaches(phase), Some(NAMESPACE), &[]).expect("a condition");
        intent.expectation = flotilla_messaging::IntentExpectation::Outcome { condition };
        crew.daemon.publish_message(NAMESPACE, phase, &intent).await.expect("send");
    }
    let settled = async || {
        // Long enough for every pass a change wakes; nothing here waits on time.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let mut settled = Vec::new();
        for name in ["Working", "Stalled"] {
            let message = crew.primitives.view_for_person(NAMESPACE, name).await.expect("message view");
            if message.object.status.is_some_and(|status| status.phase == MessagePhase::OutcomeMet) {
                settled.push(name);
            }
        }
        settled
    };
    let delivery = tokio::spawn(crew.delivery().run(Arc::new(ControllerLoadMetrics::default())));
    assert!(settled().await.is_empty(), "the crew has not started");

    run_crew_session(&crew.daemon, &agent_launch("claude-code"), &session, "watched-agent");
    assert_eq!(settled().await, ["Working"], "its session runs");

    let stall = flotilla_resources::StalledCondition {
        leaves: vec![reaches("Done")],
        maker: None,
        evidence: "stopped".into(),
        source: flotilla_resources::StallEvidenceSource::Crew,
        cause: None,
        began_at: crew.now(),
        rung: flotilla_resources::StallRung::Operator,
        supervisor: None,
        supervision_message: None,
        supervision_index: None,
        supervision_exhausted: false,
        reason: None,
        proposed_disposition: None,
        nudge_history: Vec::new(),
    };
    let reads = crew.daemon.lifecycle_reads();
    reads.convoys().expect("convoys").memory().update(&watched, |notes| notes.stalls.set(stall));
    assert_eq!(settled().await, ["Working", "Stalled"], "its home notes the stall");
    delivery.abort();
}
