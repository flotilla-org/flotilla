//! Turns typed into Claude Code, against what the real harness recorded as prompts were typed into
//! it: its hooks reach the daemon through request dispatch, and its transcript's lines land in the
//! crew's home, each at its recorded pace on virtual time.

use std::{collections::VecDeque, io::Write as _};

use chrono::{DateTime, TimeDelta};
use serde_json::Value;

use super::*;
use crate::runtime::{primitives::delivery_rules, session_logs::AgentFiles};
use flotilla_engine_messages::MessagePrimitives;
use flotilla_environment::environment::{
    host_direct::HostVesselAgent,
    vessel_ops::{RunnerVesselAgent, UnavailableAgent},
    DirEntry, EntryKind, EnvironmentTool, FileFollow, VesselAgent, VesselError,
};
use flotilla_state_machines::{machines::message::MessageRef, Transport};

#[cfg(unix)]
mod containers;

pub(super) const HOLD: Duration = Duration::from_secs(5 * 60);

struct Event {
    at: DateTime<Utc>,
    /// A hook's event, a queue operation, or a line's type and, for a prompt, its source.
    what: String,
    hook: Option<Value>,
    line: Option<Value>,
}

/// A crew whose Claude Code, or other harness, plays back one recorded scenario.
pub(super) struct Playback {
    pub(super) crew: EngineCrew,
    harness: String,
    /// The harness session the scenario was recorded of.
    thread: String,
    /// Whether the harness's hooks are lost.
    pub(super) unheard: bool,
    pool: Arc<KeyedPool>,
    home: TempDir,
    agent: flotilla_resources::terminal_records::AgentLaunch,
    events: VecDeque<Event>,
    /// How far virtual time is from the recording's.
    shift: TimeDelta,
    /// How far the vessel's clock is behind the daemon's.
    behind: TimeDelta,
    /// When each prompt was queued, as recorded and as written: the line that takes it up repeats it.
    queued: BTreeMap<i64, i64>,
    /// Whether the lines are written as no version recorded writes them.
    reshaped: bool,
    /// The text of the next prompt Claude Code takes, where the recording's is another.
    prompt: Option<String>,
    /// The pool session Claude Code runs in.
    session: &'static str,
    hooks: flotilla_agent::SharedAgentStateStore,
    delivery: tokio::task::JoinHandle<()>,
}

impl Playback {
    async fn of(scenario: &str) -> Self {
        Self::of_version(scenario, None).await
    }

    /// Plays `scenario` as Claude Code `version` would, or the version it was recorded from.
    async fn of_version(scenario: &str, version: Option<&str>) -> Self {
        let fixture = [
            include_str!("../../../../../flotilla-connector-claude-code/tests/fixtures/prompts-2.1.354.json"),
            include_str!("../../../../../flotilla-connector-claude-code/tests/fixtures/untexted-prompts-2.1.354.json"),
        ]
        .into_iter()
        .map(|recording| serde_json::from_str::<Value>(recording).expect("a recording"))
        .find(|recording| recording["scenarios"].get(scenario).is_some())
        .expect("a recorded scenario");
        // The screen looks busy throughout, which is evidence of nothing.
        Self::of_recording(&fixture, scenario, version, AgentSight::Working).await
    }

    /// Plays `scenario` of recording `fixture`, over a screen that looks `screen` throughout.
    pub(super) async fn of_recording(fixture: &Value, scenario: &str, version: Option<&str>, screen: AgentSight) -> Self {
        let harness = fixture["harness"].as_str().expect("a harness").to_owned();
        let events: VecDeque<Event> = fixture["scenarios"][scenario]
            .as_array()
            .expect("a recorded scenario")
            .iter()
            .map(|event| {
                let (hook, line) = (event.get("hook").cloned(), event.get("line").cloned());
                let what = match (&hook, &line) {
                    (Some(hook), _) => hook["hook_event_name"].as_str().expect("a hook event").to_owned(),
                    (_, Some(line)) => {
                        let item = line["payload"]["item"]["type"].as_str().or(line["payload"]["type"].as_str());
                        let source = item.or(line["operation"].as_str()).or(line["promptSource"].as_str());
                        source.or(line["type"].as_str()).expect("a line's type").to_owned()
                    }
                    _ => panic!("neither a hook nor a line: {event}"),
                };
                Event { at: event["at"].as_str().expect("a time").parse().expect("a time"), what, hook, line }
            })
            .collect();
        let thread = events.iter().find_map(|event| event.hook.as_ref()?["session_id"].as_str()).expect("a session").to_owned();
        let pool = Arc::new(KeyedPool { inner: FakeTerminalPool::new(), accepted: Default::default() });
        let session = |name: &str| ProviderTerminalSession::builder().session_name(name.into()).status(TerminalStatus::Running).build();
        pool.inner.add_sessions(vec![session("agent"), session("next-agent")]).await;
        for name in ["agent", "next-agent"] {
            pool.inner.shown.show(name, SessionSight::of(screen));
        }
        let home = TempDir::new().expect("a harness home");
        let agent = flotilla_resources::terminal_records::AgentLaunch {
            home: Some(home.path().to_string_lossy().into_owned()),
            version: version.or(fixture["version"].as_str()).map(str::to_owned),
            ..agent_launch(&harness)
        };
        let crew = engine_crew_running(&agent, pool.clone()).await;
        crew.shown.show("agent", SessionSight::of(screen));
        let delivery = tokio::spawn(crew.delivery().run(Arc::default()));
        let shift = crew.now() - events[0].at;
        let hooks = flotilla_agent::shared_in_memory_agent_state_store();
        Self {
            crew,
            harness,
            thread,
            unheard: false,
            pool,
            home,
            agent,
            events,
            shift,
            behind: TimeDelta::zero(),
            queued: BTreeMap::new(),
            reshaped: false,
            prompt: None,
            session: "agent",
            hooks,
            delivery,
        }
    }

    /// Plays on through the next event that is `what`.
    pub(super) async fn play_through(&mut self, what: &str) {
        loop {
            let event = self.events.pop_front().unwrap_or_else(|| panic!("no {what} is left in the recording"));
            match (event.at + self.shift - self.crew.now()).to_std() {
                Ok(wait) => tokio::time::sleep(wait).await,
                Err(_) => self.shift = self.crew.now() - event.at,
            }
            if let Some(hook) = event.hook.as_ref().filter(|_| !self.unheard) {
                self.hook(hook).await;
            }
            if let Some(line) = &event.line {
                self.write(line);
            }
            if event.what == what {
                break;
            }
        }
        self.settle().await;
    }

    async fn hook(&self, payload: &Value) {
        let native = payload["hook_event_name"].as_str().expect("a hook event");
        let event: String =
            native.chars().flat_map(|c| c.is_uppercase().then_some('-').into_iter().chain(c.to_lowercase())).skip(1).collect();
        send_hook_from(&self.crew.daemon, &self.hooks, self.session, &self.harness, &event, payload).await;
    }

    /// Appends `line` to its session's transcript, its times moved to virtual time.
    fn write(&mut self, line: &Value) {
        let mut line = line.clone();
        let moved = |at: DateTime<Utc>| at + self.shift - self.behind;
        if let Some(sent) = line["sentAtMs"].as_i64() {
            let at = || moved(DateTime::from_timestamp_millis(sent).expect("a time")).timestamp_millis();
            line["sentAtMs"] = self.queued.get(&sent).copied().unwrap_or_else(at).into();
        }
        if line["operation"] == "enqueue" {
            let at: DateTime<Utc> = line["timestamp"].as_str().expect("a time").parse().expect("a time");
            self.queued.insert(at.timestamp_millis(), moved(at).timestamp_millis());
        }
        for time in ["/timestamp", "/attachment/timestamp"] {
            if let Some(at) = line.pointer_mut(time) {
                let recorded: DateTime<Utc> = at.as_str().expect("a time").parse().expect("a time");
                *at = (recorded + self.shift - self.behind).to_rfc3339_opts(chrono::SecondsFormat::Millis, true).into();
            }
        }
        if let Some(prompt) = self.prompt.as_ref().filter(|_| line["promptSource"] == "typed") {
            line["message"]["content"] = prompt.as_str().into();
        }
        if self.reshaped {
            line["type"] = json!({ "kind": line["type"] });
        }
        let (directory, file) = match self.harness.as_str() {
            "codex" => ("sessions/2026/12/30", format!("rollout-2026-12-30T00-14-15-{}.jsonl", self.thread)),
            _ => ("projects/-workspace", format!("{}.jsonl", line["sessionId"].as_str().expect("a session"))),
        };
        let directory = self.home.path().join(directory);
        fs::create_dir_all(&directory).expect("the transcript's directory");
        let transcript = directory.join(file);
        let mut transcript = fs::File::options().create(true).append(true).open(transcript).expect("the transcript");
        writeln!(transcript, "{line}").expect("a transcript line");
    }

    /// Plays on through the prompt that has the crew read its brief, whose hook has yet to answer: a
    /// prompt typed now is queued by a line without its text.
    async fn brief(&mut self) {
        let before_queued = self.events.iter().take_while(|event| event.what != "enqueue");
        for _ in 0..before_queued.filter(|event| event.what == "UserPromptSubmit").count() {
            self.play_through("UserPromptSubmit").await;
        }
    }

    /// Lets what was just played reach delivery.
    pub(super) async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    pub(super) async fn typed(&self) -> Vec<String> {
        self.pool.inner.delivered.lock().await.iter().map(|(_, text, _)| text.clone()).collect()
    }

    /// The operator sends message `name`, and flotilla types it.
    pub(super) async fn send(&self, name: &str, body: &str) {
        let before = self.typed().await.len();
        self.crew.send(name, "person:operator", MessageRelation::Supervisor, body).await;
        self.settle().await;
        assert_eq!(
            self.typed().await[before..],
            [format!("[from the operator (supervisor) · until end]\n\n{body}\n\n[end]")],
            "{name} is typed once"
        );
    }

    /// Flotilla nudges the crew with message `name`, and types it.
    async fn nudge(&self, name: &str) {
        let before = self.typed().await.len();
        self.crew.send(name, "system:nudge", MessageRelation::System, name).await;
        self.settle().await;
        assert_eq!(self.typed().await.len(), before + 1, "{name} is typed once");
    }

    /// The daemon is killed: it settles nothing, what its hooks told is
    /// forgotten, and none is heard from here on.
    pub(super) async fn kill_daemon(&mut self) {
        self.delivery.abort();
        let _ = (&mut self.delivery).await;
        self.crew.daemon.crew_progress().forget(&self.crew.launch);
        self.unheard = true;
    }

    pub(super) async fn stop_daemon(&mut self) {
        assert!(self.crew.state.delivery_stop.settle(Duration::from_secs(10)).await, "delivery answers the stop");
        (&mut self.delivery).await.expect("delivery ends at the stop");
    }

    pub(super) async fn start_daemon(&mut self) {
        self.start(self.crew.restarted_delivery()).await;
    }

    async fn start(&mut self, delivery: MessageDelivery) {
        self.delivery = tokio::spawn(delivery.run(Arc::default()));
        self.settle().await;
    }

    /// Gives environment `environment`, as `state` reaches it, the agent `agent`.
    async fn vessel(&self, state: &ControllerRuntimeState, environment: &str, agent: Arc<dyn VesselAgent>) {
        let inner = TestInteriorEnvironment {
            id: EnvironmentId::new(environment),
            image: ImageId::new("test"),
            runner: self.runner(),
            env_vars: Default::default(),
            destroyed: Default::default(),
        };
        state.register_provisioned_environment(environment.to_owned(), Arc::new(Vessel { inner, agent })).await;
    }

    fn runner(&self) -> Arc<dyn CommandRunner> {
        self.crew.daemon.command_runner_for_environment_ref(&self.environment()).expect("the host's runner")
    }

    fn environment(&self) -> String {
        self.crew.profile.host_direct_environment_name()
    }

    /// Messages `names` arrive while no daemon runs.
    async fn send_unseen(&self, names: &[&str]) {
        for name in names {
            self.crew.send(name, "person:operator", MessageRelation::Supervisor, name).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    /// `names` wait untouched: none typed, received or closed.
    async fn assert_waiting(&self, names: &[&str], case: &str) {
        assert_eq!(self.typed().await, Vec::<String>::new(), "{case}: nothing is typed");
        for name in names {
            assert_eq!(self.crew.phase(name).await, Some(MessagePhase::Deliverable), "{case}: {name} waits");
        }
    }

    /// `names` were typed as one turn, which Claude Code now takes: each is received, and typed once.
    async fn assert_taken_up(&mut self, names: &[&str], case: &str) {
        let typed = self.typed().await;
        assert_eq!(typed.len(), 1, "{case}: {typed:?}");
        assert!(names.iter().all(|name| typed[0].matches(name).count() == 1), "{case}: {typed:?}");
        self.prompt = Some(typed[0].clone());
        self.play_through("Stop").await;
        for name in names {
            assert!(self.crew.delivered(name).await, "{case}: {name} is received");
        }
        assert_eq!(self.typed().await.len(), 1, "{case}: typed once");
    }

    /// The crew's next launch, on the same host over the same home, in a pool session of its own.
    pub(super) fn relaunch(&self) -> String {
        self.launch_in(&self.environment(), "agent")
    }

    /// A launch of the crew in environment `environment`, as pool session `session`.
    fn launch_in(&self, environment: &str, session: &str) -> String {
        self.pool.accepted.lock().expect("keys").clear();
        let next = request_crew_session_in(&self.crew.daemon, &self.crew.profile, environment, &self.harness, &self.crew.convoy, session);
        run_crew_session(&self.crew.daemon, &self.agent, &next, session);
        next
    }

    /// What `away` has written reaches this home, and wakes delivery.
    fn hears(&self, away: &flotilla_engine_convoys_testkit::EngineHome) {
        flotilla_provisioning_testkit::replicate_home(away.service(), "away", &self.crew.daemon.decided_store());
    }

    /// A launch of the crew at `away`.
    fn launch_away(
        &self,
        away: &flotilla_engine_convoys_testkit::EngineHome,
        agent: &flotilla_resources::terminal_records::AgentLaunch,
    ) -> String {
        let vessel = away.engine.engine.vessels.request_for(&flotilla_resources::vessel_records::VesselLaunchRequest {
            convoy: self.crew.convoy.clone(),
            convoy_home: self.crew.primitives.home().to_owned(),
            work: "work".into(),
            host: "away".into(),
            realisation: None,
            cap: None,
            units: Default::default(),
        });
        let launch = away.engine.engine.terminals.request(&crew_request(
            vessel.clone(),
            "away-environment",
            "/workspace",
            "claude-code",
            "away-agent",
        ));
        let reads = away.engine.lifecycle();
        let seat = flotilla_engine_messages::session_request(reads.vessels().expect("vessels"), Some(&vessel), "coder");
        let now = Timestamp::from_datetime(&self.crew.now());
        away.messages.primitives().sessions().ensure(&launch, seat.expect("its seat"), now).expect("the launch's session");
        let facts = flotilla_resources::terminal_records::TerminalLaunchFacts { agent: Some(agent.clone()), ..Default::default() };
        away.engine.engine.terminals.ready(&launch, "away-agent", &facts);
        launch
    }

    /// The messages crew launch `launch` is due at the home of `messages`.
    async fn due(&self, messages: &MessagePrimitives, launch: &str) -> Vec<MessageRef> {
        let inbox = self.crew.intent_to(&self.crew.convoy, "person:operator", MessageRelation::Supervisor, "").await.inbox;
        let (consumer, none) = (messages.consumer(launch), BTreeSet::new());
        let due =
            messages.waiting_for(&consumer, &BTreeSet::from([inbox]), &delivery_rules(), &none, |_| false).await.expect("what is due");
        due.turns.into_iter().map(|waiting| waiting.message).collect()
    }

    /// Launch `launch` at `away` ends, and this home hears of it.
    async fn end_away(&self, away: &flotilla_engine_convoys_testkit::EngineHome, launch: &str) {
        away.engine.engine.terminals.exited(launch, "rolled");
        let ended = Timestamp::from_datetime(&self.crew.now());
        let reason = flotilla_state_machines::machines::agent_session::EndReason::Lost;
        away.messages.primitives().sessions().end(launch, reason, ended).expect("its session ends");
        self.hears(away);
        self.settle().await;
    }

    /// What waits for a person of messages a crew session could not confirm: the session, the messages
    /// named, and the text.
    async fn notices(&self) -> Vec<(String, Vec<String>, String)> {
        let notices = flotilla_engine_messages_testkit::person_messages(&self.crew.primitives, NAMESPACE).await;
        let read = |notice: &flotilla_state_machines::Resource<flotilla_state_machines::machines::message::Message>| {
            let spec = notice.spec();
            let named = spec.references.iter().filter(|reference| !reference.subject);
            let session = spec.subject().expect("the session").address.name().to_owned();
            (session, named.map(|reference| reference.address.name().to_owned()).collect(), format!("{:?}", spec.body.value()))
        };
        notices.iter().map(read).collect()
    }

    /// The launch `session` could not confirm messages `names`: each is closed, and one notice names
    /// them, saying `why`.
    async fn assert_told(&self, session: &str, names: &[&str], why: &str, case: &str) {
        for name in names {
            assert_eq!(self.crew.phase(name).await, Some(MessagePhase::DeadLettered), "{case}: {name}");
        }
        let notices = self.notices().await;
        let about: Vec<_> = notices.iter().filter(|(about, _, _)| about == session).collect();
        let [(_, named, text)] = about.as_slice() else { panic!("{case}: one notice of {session}: {notices:?}") };
        assert_eq!(named, names, "{case}");
        assert!(text.contains(why), "{case}: {text}");
    }

    /// Launch `launch` ends, as delivery sees.
    pub(super) async fn end(&self, launch: &str) {
        engine(&self.crew.daemon).terminals.exited(launch, "killed");
        self.settle().await;
    }

    pub(super) async fn received_by(&self, name: &str) -> Option<String> {
        let message = self.crew.primitives.view_to(NAMESPACE, &self.crew.receiver(), name).await.expect("message view")?;
        message.object.status?.resolved_receiver.map(|receiver| receiver.crew_id)
    }
}

/// Passes that each let the file reads they start end.
async fn settled_passes(crew: &Playback, delivery: &mut MessageDelivery) {
    for _ in 0..10 {
        passes(delivery, 1).await;
        crew.settle().await;
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.delivery.abort();
    }
}

// The first prompt creates the transcript; the second finds one that holds its text already. An SSH
// or cloud vessel's clock may be behind the daemon's.
#[tokio::test(start_paused = true)]
async fn a_message_to_an_idle_crew_is_received_at_once_by_its_own_prompt() {
    for behind in [TimeDelta::zero(), TimeDelta::hours(1)] {
        let mut crew = Playback::of("idle").await;
        crew.behind = behind;
        crew.play_through("SessionStart").await;
        for name in ["first", "same-text-again"] {
            crew.send(name, "Idle message 1.").await;
            assert!(!crew.crew.delivered(name).await, "{name}: nothing is recorded of it yet");
            assert_eq!(crew.crew.session().delivery().unconfirmed_since, None, "a turn just typed is not shown as unconfirmed");
            crew.play_through("UserPromptSubmit").await;
            assert!(crew.crew.delivered(name).await, "{name} is received, its vessel's clock {behind} behind");
            crew.play_through("Stop").await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_queued_behind_a_tool_call_is_received_only_as_it_enters_the_turn() {
    let mut crew = Playback::of("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("first", "Waiting message 1.").await;
    crew.play_through("enqueue").await;
    crew.send("second", "Waiting message 2.").await;
    crew.play_through("enqueue").await;
    crew.play_through("PostToolUse").await;
    for name in ["first", "second"] {
        assert!(!crew.crew.delivered(name).await, "{name}: its prompt submit, the turn's tool call and a busy screen prove nothing");
    }
    crew.play_through("attachment").await;
    assert_eq!((crew.crew.delivered("first").await, crew.crew.delivered("second").await), (true, false));
    crew.play_through("attachment").await;
    assert!(crew.crew.delivered("second").await);
    assert_eq!(crew.typed().await.len(), 2);
}

// A turn that calls no tool ends before it takes a message up. A long one outlives the hold, which
// bounds only a message the transcript does not show queued.
#[tokio::test(start_paused = true)]
async fn a_message_queued_until_the_turn_ends_is_received_as_it_gets_a_turn() {
    let mut crew = Playback::of("taken_up_at_turn_end").await;
    crew.play_through("UserPromptSubmit").await;
    crew.send("waiting", "Waiting message 3.").await;
    crew.play_through("enqueue").await;
    tokio::time::sleep(2 * HOLD).await;
    crew.play_through("Stop").await;
    assert!(!crew.crew.delivered("waiting").await, "the end of the turn it waits behind proves nothing");
    crew.play_through("queued").await;
    assert!(crew.crew.delivered("waiting").await);
    assert_eq!(crew.typed().await.len(), 1);
}

// The daemon was down as the turn ended and the message got one of its own: it hears no end of that
// turn, so as it reads the message taken up it has the crew at work, until a hook or the screen says otherwise.
#[tokio::test(start_paused = true)]
async fn a_message_given_a_turn_while_no_daemon_ran_has_the_crew_at_work() {
    let mut crew = Playback::of("taken_up_at_turn_end").await;
    crew.play_through("UserPromptSubmit").await;
    crew.send("waiting", "Waiting message 3.").await;
    crew.play_through("enqueue").await;
    crew.play_through("Stop").await;
    crew.kill_daemon().await;
    crew.play_through("queued").await;
    crew.start_daemon().await;
    crew.settle().await;
    assert!(crew.crew.delivered("waiting").await);
    let session = crew.crew.primitives.sessions().get(&crew.crew.launch).expect("a read").expect("the crew's session");
    let seen = session.state().observation().expect("its activity");
    assert_eq!(seen.activity, flotilla_state_machines::machines::agent_session::Activity::Working);
    crew.unheard = false;
    crew.play_through("Stop").await;
    let session = crew.crew.primitives.sessions().get(&crew.crew.launch).expect("a read").expect("the crew's session");
    let seen = session.state().observation().expect("its activity");
    assert_eq!(seen.activity, flotilla_state_machines::machines::agent_session::Activity::Idle);
}

// The launch ends with the message queued: killed with its daemon running, or in a roll that first
// stops the daemon.
#[tokio::test(start_paused = true)]
async fn a_message_never_taken_up_goes_to_the_next_launch() {
    for (roll, untexted) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut crew = if untexted {
            let mut crew = Playback::of("killed_before_its_hooks_then_resumed").await;
            crew.brief().await;
            crew.send("lost", "Waiting message 1.").await;
            crew
        } else {
            let mut crew = Playback::of("killed_while_queued_then_resumed").await;
            crew.play_through("PreToolUse").await;
            crew.send("lost", "Waiting message 8.").await;
            crew
        };
        crew.play_through("enqueue").await;
        if roll {
            crew.stop_daemon().await;
        }
        engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "killed");
        if roll {
            crew.start_daemon().await;
        }
        crew.settle().await;
        assert_eq!(crew.crew.phase("lost").await, Some(MessagePhase::Deliverable), "roll {roll}: it waits for a launch");
        assert_eq!(agent_session_live(&crew.crew.daemon, &crew.crew.launch), Some(false), "roll {roll}: the launch's session ends");
        let next = crew.relaunch();
        crew.play_through("SessionStart").await;
        assert_eq!(crew.typed().await.len(), 2, "roll {roll}: typed once more, to the next launch");
        assert!(!crew.crew.delivered("lost").await, "roll {roll}: the resumed transcript still shows only that it was queued");
        crew.play_through("typed").await;
        assert_eq!(crew.received_by("lost").await, Some(next), "roll {roll}");
        assert_eq!(crew.typed().await.len(), 2, "roll {roll}");
    }
}

// The transcript still holds the line that queued the first without its text in the launch before.
#[tokio::test(start_paused = true)]
async fn messages_typed_together_to_a_next_launch_are_typed_once_across_a_daemon_restart() {
    let mut crew = Playback::of("killed_before_its_hooks_then_resumed").await;
    crew.brief().await;
    crew.send("first", "first").await;
    crew.play_through("enqueue").await;
    crew.end(&crew.crew.launch).await;
    crew.send_unseen(&["second"]).await;
    crew.relaunch();
    crew.play_through("SessionStart").await;
    crew.stop_daemon().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    crew.start_daemon().await;
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 2, "{typed:?}");
    crew.prompt = Some(typed[1].clone());
    crew.play_through("typed").await;
    assert!(crew.crew.delivered("first").await && crew.crew.delivered("second").await);
}

// Each was typed as a turn of its own, which the next daemon must not take for one turn unseen.
#[tokio::test(start_paused = true)]
async fn messages_still_queued_across_a_daemon_restart_are_typed_once() {
    let mut crew = Playback::of("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("first", "Waiting message 1.").await;
    crew.play_through("enqueue").await;
    crew.send("second", "Waiting message 2.").await;
    crew.play_through("enqueue").await;
    crew.stop_daemon().await;
    assert!(!crew.crew.delivered("first").await, "a stop is no evidence");
    tokio::time::sleep(2 * HOLD).await;
    crew.crew.send("new", "person:operator", MessageRelation::Supervisor, "A message no daemon typed yet.").await;
    crew.start_daemon().await;
    crew.play_through("PostToolUse").await;
    assert!(!crew.crew.delivered("first").await && !crew.crew.delivered("second").await);
    crew.play_through("Stop").await;
    assert!(crew.crew.delivered("first").await && crew.crew.delivered("second").await);
    assert!(!crew.crew.delivered("new").await);
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 3, "{typed:?}");
    assert!(typed[2].ends_with("A message no daemon typed yet.\n\n[end]") && !typed[2].contains("Waiting"), "{typed:?}");
}

#[tokio::test(start_paused = true)]
async fn a_message_taken_up_while_no_daemon_ran_is_received_by_the_next() {
    let mut crew = Playback::of("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("waiting", "Waiting message 1.").await;
    crew.stop_daemon().await;
    crew.play_through("attachment").await;
    assert!(!crew.crew.delivered("waiting").await);
    crew.start_daemon().await;
    assert!(crew.crew.delivered("waiting").await);
    assert_eq!(crew.typed().await.len(), 1);
}

// The launch takes the message up and ends, all before the next daemon starts.
#[tokio::test(start_paused = true)]
async fn a_message_taken_up_by_a_launch_that_ended_while_no_daemon_ran_is_not_typed_to_the_next() {
    let mut crew = Playback::of("absorbed_mid_turn").await;
    crew.play_through("PreToolUse").await;
    crew.send("taken-up", "Waiting message 1.").await;
    crew.play_through("enqueue").await;
    crew.send("queued", "Waiting message 2.").await;
    crew.stop_daemon().await;
    crew.play_through("attachment").await;
    let first = crew.crew.launch.clone();
    engine(&crew.crew.daemon).terminals.exited(&first, "rolled");
    tokio::time::sleep(Duration::from_secs(1)).await;
    crew.start_daemon().await;
    assert_eq!(crew.received_by("taken-up").await, Some(first), "its transcript shows it taken up");
    crew.relaunch();
    crew.settle().await;
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 3, "{typed:?}");
    assert!(typed[2].contains("Waiting message 2.") && !typed[2].contains("Waiting message 1."), "{typed:?}");
}

// Delivery learns of the launch's end only once its vessel, and the transcript in it, are gone.
#[tokio::test(start_paused = true)]
async fn a_message_taken_up_as_its_vessel_went_is_received_from_the_shipped_log() {
    use flotilla_session_log_shipper::{spawn, Settings, Stream, VesselTranscript};

    let mut crew = Playback::of("absorbed_mid_turn").await;
    let store: Arc<dyn object_store::ObjectStore> = Arc::new(object_store::memory::InMemory::new());
    let _ = crew.crew.state.session_log_stores.set(vec![("memory".into(), Arc::clone(&store))]);
    crew.play_through("PreToolUse").await;
    crew.send("waiting", "Waiting message 1.").await;
    crew.play_through("enqueue").await;
    crew.delivery.abort();
    crew.play_through("attachment").await;

    let thread = crew.crew.primitives.sessions().get(&crew.crew.launch).expect("read").expect("its session");
    let thread = flotilla_agent_connector::ThreadId::new(thread.state().identity().expect("identified").1).expect("a thread");
    let log = flotilla_protocol::agent_choice::session_log("claude-code", "2.1.354").expect("its log");
    let files = Arc::new(AgentFiles(Arc::new(flotilla_environment::environment::host_direct::HostVesselAgent::new(Arc::new(
        ProcessCommandRunner,
    )))));
    let follow = VesselTranscript::new(files, crew.home.path(), log.files(), thread.clone());
    let key = flotilla_agent_connector::StreamKey::new("claude-code", thread).expect("a stream key");
    let stream = Stream::open(store, key, &crew.crew.launch, 1 << 16).await.expect("open the stream");
    spawn(stream, Arc::new(follow), Settings::default()).close().await.expect("ship the log");
    fs::remove_dir_all(crew.home.path().join("projects")).expect("the vessel goes");

    let mut delivery = crew.crew.delivery();
    settled_passes(&crew, &mut delivery).await;
    engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "its vessel went");
    settled_passes(&crew, &mut delivery).await;
    assert_eq!(crew.received_by("waiting").await, Some(crew.crew.launch.clone()));
    assert_eq!(crew.typed().await.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_message_taken_back_from_the_queue_is_typed_again_once_its_hold_runs_out() {
    for scenario in ["taken_back", "taken_back_before_its_hooks"] {
        let mut crew = Playback::of(scenario).await;
        if scenario == "taken_back" {
            crew.play_through("PreToolUse").await;
        } else {
            crew.brief().await;
        }
        crew.send("taken-back", "Taken back 1.").await;
        crew.play_through("popAll").await;
        crew.play_through("Stop").await;
        tokio::time::sleep(HOLD / 2).await;
        assert!(!crew.crew.delivered("taken-back").await, "{scenario}");
        assert_eq!(crew.typed().await.len(), 1, "{scenario}: held first");
        tokio::time::sleep(HOLD).await;
        assert_eq!(crew.typed().await.len(), 2, "{scenario}");
    }
}

// Behaviour (#5921): two typed as one turn, and one withdrawn before the next daemon finds the turn. It
// holds the turn as it was typed; taken back from the queue, the turn is lost, and the other is typed alone.
#[tokio::test(start_paused = true)]
async fn a_turn_typed_before_a_restart_and_then_lost_is_typed_without_the_message_that_ended() {
    let mut crew = Playback::of("taken_back_before_its_hooks").await;
    crew.brief().await;
    crew.stop_daemon().await;
    crew.send_unseen(&["kept", "ended"]).await;
    crew.start_daemon().await;
    assert_eq!(crew.typed().await.len(), 1, "typed as one turn");
    crew.play_through("enqueue").await;
    crew.kill_daemon().await;
    let coder = &crew.crew;
    coder.primitives.withdraw(NAMESPACE, &coder.receiver(), "ended", &coder.convoy).await.expect("withdrawn");
    crew.start_daemon().await;
    tokio::time::sleep(HOLD / 2).await;
    assert_eq!(crew.typed().await.len(), 1, "it is known, and held");
    crew.play_through("popAll").await;
    crew.play_through("Stop").await;
    tokio::time::sleep(HOLD).await;
    let typed = crew.typed().await;
    assert_eq!(typed.len(), 2, "{typed:?}");
    assert!(typed[0].contains("kept") && typed[0].contains("ended"), "{typed:?}");
    assert!(typed[1].contains("kept") && !typed[1].contains("ended"), "{typed:?}");
}

// Behaviour (#5561): a person told that a message was not seen taken up is told no more once it is,
// though the daemon learns that only as it stops: the next daemon holds no turn to withdraw it by.
#[tokio::test(start_paused = true)]
async fn a_stop_that_receives_a_message_withdraws_what_was_told_of_it() {
    let mut crew = Playback::of("idle").await;
    crew.play_through("SessionStart").await;
    crew.delivery.abort();
    let mut delivery = crew.crew.delivery();
    crew.crew.send("late", "person:operator", MessageRelation::Supervisor, "Idle message 1.").await;
    settled_passes(&crew, &mut delivery).await;
    tokio::time::sleep(2 * HOLD).await;
    settled_passes(&crew, &mut delivery).await;
    let told = crew.notices().await;
    assert!(matches!(told.as_slice(), [(_, _, text)] if text.contains("not seen taken up")), "{told:?}");

    crew.play_through("UserPromptSubmit").await;
    // This pass begins to follow the transcript, which shows the prompt once the pass is over.
    passes(&mut delivery, 1).await;
    crew.settle().await;
    assert!(!crew.crew.delivered("late").await, "no pass has seen it taken up");
    delivery.settle_turns().await;
    assert!(crew.crew.delivered("late").await, "the stop receives it");
    assert_eq!(crew.notices().await, [], "nothing is left to tell a person");
    assert_eq!(crew.typed().await.len(), 1);
}

// Their holds run out in one pass, which must not type them again as one turn, whether the
// transcript is gone or is there as no recorded version writes it.
#[tokio::test(start_paused = true)]
async fn messages_whose_transcript_cannot_be_read_are_neither_received_nor_typed_again() {
    for version in [None, Some(UNRECORDED)] {
        let mut crew = Playback::of_version("idle", version).await;
        crew.reshaped = version.is_some();
        crew.play_through("Stop").await;
        crew.delivery.abort();
        let mut delivery = crew.crew.delivery();
        for name in ["one", "another"] {
            crew.crew.send(name, "person:operator", MessageRelation::Supervisor, name).await;
            settled_passes(&crew, &mut delivery).await;
        }
        assert_eq!(crew.typed().await.len(), 2);
        if version.is_none() {
            let projects = crew.home.path().join("projects");
            fs::remove_dir_all(&projects).expect("the transcript goes");
            fs::write(&projects, "not a directory").expect("an unreadable home");
        }
        for event in std::mem::take(&mut crew.events).iter().filter_map(|event| event.hook.as_ref()) {
            crew.hook(event).await;
        }
        tokio::time::sleep(2 * HOLD).await;
        settled_passes(&crew, &mut delivery).await;
        assert!(!crew.crew.delivered("one").await && !crew.crew.delivered("another").await);
        assert_eq!(crew.typed().await.len(), 2, "version {version:?}");
        assert!(crew.crew.session().delivery().unconfirmed_since.is_some(), "their hold is shown");
    }
}

// The earlier one's take-up is read again by a daemon that starts after it, and is still to come
// as the later one is typed behind it.
#[tokio::test(start_paused = true)]
async fn a_message_is_not_received_by_an_earlier_ones_equal_prompt() {
    let mut crew = Playback::of("idle").await;
    crew.play_through("Stop").await;
    crew.send("again", "Idle message 1.").await;
    crew.stop_daemon().await;
    crew.start_daemon().await;
    assert!(!crew.crew.delivered("again").await);
    crew.play_through("typed").await;
    assert!(crew.crew.delivered("again").await);
    assert_eq!(crew.typed().await.len(), 1);

    // The earlier one is flotilla's own, or one this daemon knows nothing of.
    for known in [true, false] {
        let mut crew = Playback::of("absorbed_mid_turn").await;
        crew.play_through("PreToolUse").await;
        if known {
            crew.send("first", "Waiting message 1.").await;
        }
        crew.play_through("enqueue").await;
        crew.send("again", "Waiting message 1.").await;
        crew.play_through("attachment").await;
        assert!(!crew.crew.delivered("again").await, "known {known}");
        assert_eq!(crew.crew.delivered("first").await, known);
    }
}

// Behaviour (#5477): typed while the prompt before it had hooks still running, each is queued by a
// line without its text. It is held past its hold while its turn is to come, and received as it gets it.
#[tokio::test(start_paused = true)]
async fn a_message_queued_without_its_text_is_received_as_it_gets_a_turn() {
    let mut crew = Playback::of("queued_before_its_hooks").await;
    crew.brief().await;
    for (name, body) in [("first", "Waiting message 1."), ("second", "Waiting message 2.")] {
        crew.send(name, body).await;
        crew.play_through("enqueue").await;
    }
    tokio::time::sleep(2 * HOLD).await;
    crew.play_through("Stop").await;
    assert!(!crew.crew.delivered("first").await && !crew.crew.delivered("second").await, "both are still queued");
    crew.play_through("queued").await;
    assert_eq!((crew.crew.delivered("first").await, crew.crew.delivered("second").await), (true, false));
    crew.play_through("queued").await;
    assert!(crew.crew.delivered("second").await);
    assert_eq!(crew.typed().await.len(), 2);
}

/// When the daemon or the launch of [`a_message_queued_without_its_text_is_received_across_an_end`] goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
    /// The daemon restarts while both are queued.
    DaemonWhileQueued,
    /// The daemon is down while both are taken up.
    DaemonAsTakenUp,
    /// The launch ends after that, before the next daemon starts.
    Both,
    /// The launch ends before its daemon reads the lines that take them up.
    Launch,
}

// Each was typed as a turn of its own, which the next daemon must not take for one turn unseen.
#[tokio::test(start_paused = true)]
async fn a_message_queued_without_its_text_is_received_across_an_end() {
    for ends in [Ends::DaemonWhileQueued, Ends::DaemonAsTakenUp, Ends::Both, Ends::Launch] {
        let mut crew = Playback::of("queued_before_its_hooks").await;
        crew.brief().await;
        for (name, body) in [("first", "Waiting message 1."), ("second", "Waiting message 2.")] {
            crew.send(name, body).await;
            crew.play_through("enqueue").await;
        }
        let first = crew.crew.launch.clone();
        if ends == Ends::Launch {
            for event in std::mem::take(&mut crew.events) {
                event.line.iter().for_each(|line| crew.write(line));
            }
            crew.end(&first).await;
        } else {
            crew.stop_daemon().await;
            if ends == Ends::DaemonWhileQueued {
                tokio::time::sleep(2 * HOLD).await;
                crew.start_daemon().await;
                assert_eq!(crew.typed().await.len(), 2, "{ends:?}: neither is typed again");
                assert!(!crew.crew.delivered("first").await && !crew.crew.delivered("second").await, "{ends:?}");
            }
            crew.play_through("queued").await;
            crew.play_through("queued").await;
            if ends == Ends::Both {
                engine(&crew.crew.daemon).terminals.exited(&first, "rolled");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            if ends != Ends::DaemonWhileQueued {
                crew.start_daemon().await;
            }
        }
        crew.settle().await;
        for name in ["first", "second"] {
            assert_eq!(crew.received_by(name).await, Some(first.clone()), "{ends:?}: {name}");
        }
        if matches!(ends, Ends::Both | Ends::Launch) {
            crew.relaunch();
            crew.settle().await;
        }
        assert_eq!(crew.typed().await.len(), 2, "{ends:?}: each is typed once");
    }
}

// The first is queued without its text and the second with it, or, in a new session, both without it
// by lines written only after both were typed.
#[tokio::test(start_paused = true)]
async fn equal_messages_queued_together_are_each_received_by_their_own_turn() {
    for (scenario, restart) in [
        ("equal_prompts", false),
        ("equal_prompts", true),
        ("equal_prompts_in_a_new_session", false),
        ("equal_prompts_in_a_new_session", true),
    ] {
        let case = format!("{scenario}, restart {restart}");
        let mut crew = Playback::of(scenario).await;
        crew.brief().await;
        crew.send("first", "Waiting message 1.").await;
        if scenario == "equal_prompts" {
            crew.play_through("PreToolUse").await;
        } else {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        crew.send("second", "Waiting message 1.").await;
        crew.play_through("enqueue").await;
        if restart {
            crew.stop_daemon().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            crew.start_daemon().await;
        }
        crew.play_through("queued").await;
        assert_eq!((crew.crew.delivered("first").await, crew.crew.delivered("second").await), (true, false), "{case}");
        crew.play_through("queued").await;
        assert!(crew.crew.delivered("second").await, "{case}");
        assert_eq!(crew.typed().await.len(), 2, "{case}");
    }
}

// Both lines without a text are of prompts a person typed: this message may be one of them until the
// second is taken up, and is then held as one Claude Code has nothing of.
#[tokio::test(start_paused = true)]
async fn a_message_is_not_received_by_anothers_prompt_queued_without_its_text() {
    let mut crew = Playback::of("queued_before_its_hooks").await;
    crew.brief().await;
    crew.send("lost", "A message Claude Code never had.").await;
    crew.play_through("Stop").await;
    tokio::time::sleep(2 * HOLD).await;
    assert_eq!(crew.typed().await.len(), 1, "it may be queued");
    crew.play_through("queued").await;
    crew.play_through("queued").await;
    assert!(!crew.crew.delivered("lost").await);
    assert_eq!(crew.typed().await.len(), 1, "held first");
    tokio::time::sleep(HOLD).await;
    assert_eq!(crew.typed().await.len(), 2);
}

// The message taken back is not still queued: once the prompt typed after it is taken up, nothing is.
#[tokio::test(start_paused = true)]
async fn a_message_taken_back_is_not_held_by_a_later_prompt_queued_without_its_text() {
    let mut crew = Playback::of("taken_back_then_anothers_prompt").await;
    crew.brief().await;
    crew.send("taken-back", "Taken back 1.").await;
    crew.play_through("popAll").await;
    crew.play_through("queued").await;
    assert_eq!(crew.typed().await.len(), 1, "held first");
    tokio::time::sleep(HOLD + Duration::from_secs(1)).await;
    assert!(!crew.crew.delivered("taken-back").await);
    assert_eq!(crew.typed().await.len(), 2);
}

// The second's own take-up is its receipt. It is the first's too: a person who took that back and sent
// it again leaves the same lines.
#[tokio::test(start_paused = true)]
async fn a_message_is_received_though_an_equal_one_was_taken_back_before_it() {
    for restart in [false, true] {
        let mut crew = Playback::of("taken_back_then_an_equal_prompt").await;
        crew.play_through("PreToolUse").await;
        crew.send("first", "Taken back 1.").await;
        crew.play_through("popAll").await;
        crew.send("second", "Taken back 1.").await;
        crew.play_through("enqueue").await;
        if restart {
            crew.stop_daemon().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            crew.start_daemon().await;
        }
        crew.play_through("attachment").await;
        assert!(crew.crew.delivered("first").await && crew.crew.delivered("second").await, "restart {restart}");
        tokio::time::sleep(2 * HOLD).await;
        assert_eq!(crew.typed().await.len(), 2, "restart {restart}");
    }
}

const UNRECORDED: &str = "2.99.0";

#[tokio::test(start_paused = true)]
async fn an_unrecorded_version_whose_transcript_reads_as_the_latest_confirms_what_it_takes_up() {
    let mut crew = Playback::of_version("absorbed_mid_turn", Some(UNRECORDED)).await;
    crew.play_through("PreToolUse").await;
    crew.send("first", "Waiting message 1.").await;
    crew.play_through("enqueue").await;
    crew.send("second", "Waiting message 2.").await;
    crew.play_through("attachment").await;
    engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "killed");
    crew.settle().await;
    crew.relaunch();
    crew.settle().await;
    assert_eq!(crew.received_by("first").await, Some(crew.crew.launch.clone()));
    assert!(!crew.crew.delivered("second").await, "it was last seen queued");
    crew.assert_told(&crew.crew.launch, &["second"], UNRECORDED, "what was last seen queued").await;
    assert_eq!(crew.typed().await.len(), 2, "the next launch is typed neither");
}

// The launch takes both up. It ends with its daemon running, or in a roll that first stops the
// daemon, whose successor finds it running or ended.
#[tokio::test(start_paused = true)]
async fn an_unrecorded_version_whose_transcript_does_not_read_is_never_typed_a_message_again() {
    for (roll, ends_meanwhile) in [(false, false), (true, false), (true, true)] {
        let case = format!("roll {roll}, ends meanwhile {ends_meanwhile}");
        let mut crew = Playback::of_version("absorbed_mid_turn", Some(UNRECORDED)).await;
        crew.reshaped = true;
        crew.play_through("PreToolUse").await;
        crew.send("first", "Waiting message 1.").await;
        crew.play_through("enqueue").await;
        crew.send("second", "Waiting message 2.").await;
        crew.play_through("Stop").await;
        crew.nudge("nudge").await;
        tokio::time::sleep(2 * HOLD).await;
        assert_eq!(crew.typed().await.len(), 3, "{case}: not typed again while it runs");
        let held = crew.crew.session();
        assert!(held.delivery().unconfirmed_since.is_some(), "{case}");
        assert!(
            held.delivery().unconfirmable.as_ref().is_some_and(|message| message.contains(UNRECORDED)),
            "{case}: the hold names the version"
        );
        if roll {
            crew.stop_daemon().await;
        }
        if ends_meanwhile {
            engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "rolled");
        }
        if roll {
            tokio::time::sleep(Duration::from_secs(1)).await;
            crew.start_daemon().await;
        }
        if !ends_meanwhile {
            engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "killed");
        }
        crew.settle().await;
        crew.relaunch();
        crew.settle().await;
        crew.send("new", "A message sent since.").await;
        assert_eq!(crew.typed().await.len(), 4, "{case}: the next launch is typed only what it was never typed");
        assert_eq!(crew.crew.phase("nudge").await, Some(MessagePhase::DeadLettered), "{case}: flotilla's own is closed too");
        crew.assert_told(&crew.crew.launch, &["first", "second"], UNRECORDED, &case).await;
    }
}

// Behaviour (#5425): what an ended launch did not take up stays in the order it was sent, whichever
// turn's last look at the transcript is over first: typed to the next launch, or, where the launch
// cannot confirm it, named to a person.
#[tokio::test(start_paused = true)]
async fn turns_an_ended_launch_did_not_take_up_stay_in_order() {
    for version in [None, Some(UNRECORDED)] {
        for slow in [0, 1] {
            let case = format!("version {version:?}, look {slow} is slow");
            let mut crew = Playback::of_version("absorbed_mid_turn", version).await;
            let agent = Arc::new(TestAgent::new(HostVesselAgent::new(crew.runner())));
            crew.vessel(&crew.crew.state, &crew.environment(), agent.clone()).await;
            crew.play_through("PreToolUse").await;
            crew.send("first", "Waiting message 1.").await;
            crew.play_through("enqueue").await;
            crew.send("second", "Waiting message 2.").await;
            crew.play_through("enqueue").await;
            agent.slow_look(&crew.home.path().join("projects"), slow);
            engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "killed");
            crew.relaunch();
            tokio::time::sleep(2 * SLOW_LOOK).await;
            let after = crew.typed().await.split_off(2).join("\n\n");
            if version.is_some() {
                assert_eq!(after, "", "{case}: a message it cannot confirm is not typed again");
                crew.assert_told(&crew.crew.launch, &["first", "second"], UNRECORDED, &case).await;
            } else {
                let framed =
                    ["1", "2"].map(|body| format!("[from the operator (supervisor) · until end]\n\nWaiting message {body}.\n\n[end]"));
                assert_eq!(after, framed.join("\n\n"), "{case}");
            }
        }
    }
}

// One is closed as a daemon that forgot typing it starts, the other as the launch ends. A launch
// typed only flotilla's own nudge is told of to nobody.
#[tokio::test(start_paused = true)]
async fn each_launch_has_one_notice_of_the_messages_it_did_not_confirm() {
    let mut crew = Playback::of_version("idle", Some(UNRECORDED)).await;
    crew.reshaped = true;
    crew.play_through("SessionStart").await;
    let first = crew.crew.launch.clone();
    crew.send("one", "one").await;
    crew.stop_daemon().await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    crew.start_daemon().await;
    crew.assert_told(&first, &["one"], UNRECORDED, "a restart").await;
    crew.send("two", "two").await;
    crew.end(&first).await;
    crew.assert_told(&first, &["one", "two"], UNRECORDED, "the launch ended").await;

    let nudged = crew.relaunch();
    crew.settle().await;
    crew.nudge("nudge").await;
    crew.end(&nudged).await;
    assert_eq!(crew.crew.phase("nudge").await, Some(MessagePhase::DeadLettered));
    assert_eq!(crew.notices().await.len(), 1, "nobody is told of a nudge");

    let last = crew.relaunch();
    crew.settle().await;
    crew.send("three", "three").await;
    crew.end(&last).await;
    crew.assert_told(&last, &["three"], UNRECORDED, "another launch").await;
    crew.assert_told(&first, &["one", "two"], UNRECORDED, "the first launch's notice stays").await;
    assert_eq!(crew.typed().await.len(), 4, "each is typed once");
}

// The agent takes each up at once; its launch then ends, with its daemon running or after a restart.
#[tokio::test(start_paused = true)]
async fn a_vessel_whose_files_cannot_be_followed_is_never_typed_a_message_again() {
    for restart in [false, true] {
        let mut crew = Playback::of("idle").await;
        crew.vessel(&crew.crew.state, &crew.environment(), Arc::new(TestAgent::blind(RunnerVesselAgent(crew.runner())))).await;
        for name in ["first", "second"] {
            crew.send(name, name).await;
        }
        if restart {
            crew.stop_daemon().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            let delivery = crew.crew.restarted_delivery();
            crew.vessel(&delivery.state, &crew.environment(), Arc::new(TestAgent::blind(RunnerVesselAgent(crew.runner())))).await;
            crew.start(delivery).await;
        }
        engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "killed");
        crew.settle().await;
        crew.relaunch();
        crew.settle().await;
        assert_eq!(crew.typed().await.len(), 2, "restart {restart}: neither is typed again");
        crew.assert_told(&crew.crew.launch, &["first", "second"], "cannot follow the files", &format!("restart {restart}")).await;
    }
}

// What an earlier launch cannot tell, its vessel gone, does not close what is due to the next.
#[tokio::test(start_paused = true)]
async fn messages_due_after_a_launch_whose_vessel_is_gone_go_to_the_next() {
    let mut crew = Playback::of("idle").await;
    crew.play_through("SessionStart").await;
    crew.stop_daemon().await;
    crew.send_unseen(&["first", "second"]).await;
    engine(&crew.crew.daemon).terminals.exited(&crew.crew.launch, "its vessel went");
    let delivery = crew.crew.restarted_delivery();
    let state = Arc::clone(&delivery.state);
    crew.vessel(&state, &crew.environment(), Arc::new(UnavailableAgent("the vessel is gone".into()))).await;
    let live: Arc<dyn VesselAgent> = Arc::new(HostVesselAgent::new(crew.runner()));
    let inner = TestInteriorEnvironment {
        id: EnvironmentId::new("next-vessel"),
        image: ImageId::new("test"),
        runner: crew.runner(),
        env_vars: Default::default(),
        destroyed: Default::default(),
    };
    let next = Arc::new(Vessel { inner, agent: Arc::clone(&live) });
    let registry = Some(Arc::clone(&crew.crew.registry));
    crew.crew
        .daemon
        .register_provisioned_environment(EnvironmentId::new("next-vessel"), next, EnvironmentBag::new(), registry)
        .expect("the next vessel");
    crew.vessel(&state, "next-vessel", live).await;
    crew.session = "next-agent";
    crew.launch_in("next-vessel", crew.session);
    crew.start(delivery).await;
    crew.assert_taken_up(&["first", "second"], "the next launch").await;
}

// This launch could take it up and never say so, and its home could not then tell it from one still due.
#[tokio::test(start_paused = true)]
async fn a_message_stored_on_another_host_waits_while_this_vessel_cannot_follow_files() {
    let crew = Playback::of("idle").await;
    crew.vessel(&crew.crew.state, &crew.environment(), Arc::new(TestAgent::blind(RunnerVesselAgent(crew.runner())))).await;
    let away = flotilla_engine_convoys_testkit::EngineHome::open_in("away", NAMESPACE);
    let intent = crew.crew.intent_to(&crew.crew.convoy, "person:operator", MessageRelation::Supervisor, "stored-away").await;
    away.messages.primitives().admit("stored-away", &intent).await.expect("admitted there");
    crew.hears(&away);
    crew.send("stored-here", "stored-here").await;
    let message = crew.crew.primitives.view_to(NAMESPACE, &crew.crew.receiver(), "stored-away").await.expect("message view");
    let status = message.expect("the message").object.status.expect("its status");
    assert_eq!(status.phase, MessagePhase::Deliverable);
    let reason = status.reason.expect("what it waits for");
    assert!(reason.contains("stored on host away") && reason.contains("cannot follow the files"), "{reason}");
}

// A launch on another host may have been typed what is stored here, and its record says that it
// could not confirm it: the message is closed here, as one typed into such a launch here is.
#[tokio::test(start_paused = true)]
async fn a_message_a_launch_on_another_host_could_not_confirm_is_closed_where_it_is_stored() {
    let mut crew = Playback::of("idle").await;
    crew.play_through("SessionStart").await;
    crew.end(&crew.crew.launch).await;
    crew.send_unseen(&["waiting"]).await;
    let away = flotilla_engine_convoys_testkit::EngineHome::open_in("away", NAMESPACE);
    flotilla_provisioning_testkit::replicate_home(&crew.crew.daemon.decided_store(), crew.crew.primitives.home(), away.service());
    let agent = flotilla_resources::terminal_records::AgentLaunch { version: Some(UNRECORDED.into()), ..crew.agent.clone() };
    let launch = crew.launch_away(&away, &agent);
    crew.hears(&away);
    crew.assert_waiting(&["waiting"], "while that launch runs").await;
    crew.end_away(&away, &launch).await;
    crew.assert_told(&launch, &["waiting"], UNRECORDED, "its launch ended").await;
    crew.relaunch();
    crew.settle().await;
    assert!(crew.typed().await.is_empty(), "the next launch here is not typed it");
}

// Its launch here is still being torn down as a newer one starts on another host. Once that ends
// having received nothing, the crew's next launch here is due what waited.
#[tokio::test(start_paused = true)]
async fn a_launch_is_due_nothing_while_its_crew_has_a_newer_one_on_another_host() {
    let mut crew = Playback::of("idle").await;
    crew.play_through("SessionStart").await;
    crew.stop_daemon().await;
    crew.send_unseen(&["waiting"]).await;
    let away = flotilla_engine_convoys_testkit::EngineHome::open_in("away", NAMESPACE);
    flotilla_provisioning_testkit::replicate_home(&crew.crew.daemon.decided_store(), crew.crew.primitives.home(), away.service());
    assert_eq!(crew.due(&crew.crew.primitives, &crew.crew.launch).await.len(), 1, "it is due before");
    let newer = crew.launch_away(&away, &crew.agent);
    crew.hears(&away);
    assert_eq!(crew.due(&crew.crew.primitives, &crew.crew.launch).await, []);
    crew.end(&crew.crew.launch).await;
    crew.end_away(&away, &newer).await;
    let next = crew.relaunch();
    assert_eq!(crew.due(&crew.crew.primitives, &next).await.len(), 1, "it is due back here");
}

// Between two launches on another host the crew runs nowhere: a message that has waited here for
// longer than an inbox may go unbound is not undeliverable then, and the next launch takes it.
#[tokio::test(start_paused = true)]
async fn a_message_long_waiting_for_a_crew_on_another_host_outlives_a_launch_there() {
    let mut crew = Playback::of("idle").await;
    crew.play_through("SessionStart").await;
    crew.end(&crew.crew.launch).await;
    crew.send_unseen(&["waiting"]).await;
    let away = flotilla_engine_convoys_testkit::EngineHome::open_in("away", NAMESPACE);
    let here = crew.crew.daemon.decided_store();
    flotilla_provisioning_testkit::replicate_home(&here, crew.crew.primitives.home(), away.service());
    let launch = crew.launch_away(&away, &crew.agent);
    crew.hears(&away);
    tokio::time::sleep(Duration::from_secs(25 * 3600)).await;
    crew.hears(&away);
    crew.assert_waiting(&["waiting"], "while that launch runs").await;
    crew.end_away(&away, &launch).await;
    crew.assert_waiting(&["waiting"], "once that launch ended").await;

    let next = crew.launch_away(&away, &crew.agent);
    flotilla_provisioning_testkit::replicate_home(&here, crew.crew.primitives.home(), away.service());
    let there = away.messages.primitives();
    let due = crew.due(there, &next).await;
    let [waiting] = due.as_slice() else { panic!("the next launch is due it: {due:?}") };
    there.receive(&there.consumer(&next), waiting, Transport::Turn).await.expect("its receipt");
    assert_eq!(crew.due(there, &next).await, [], "it is due once");
    flotilla_provisioning_testkit::other_home::replicate_home_tail(away.service(), "away", &here);
    crew.settle().await;
    assert_eq!(crew.received_by("waiting").await, Some(next));
}

/// A vessel with an agent of the test's choosing.
struct Vessel {
    inner: TestInteriorEnvironment,
    agent: Arc<dyn VesselAgent>,
}

#[async_trait]
impl ProvisionedEnvironment for Vessel {
    flotilla_discovery_testkit::injected_environment_handle!(agent);
    fn agent(&self) -> Arc<dyn VesselAgent> {
        Arc::clone(&self.agent)
    }
    fn id(&self) -> &EnvironmentId {
        self.inner.id()
    }
    fn image(&self) -> &ImageId {
        self.inner.image()
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        self.inner.runner()
    }
    async fn observe(&self) -> flotilla_environment::environment::ProviderObservation {
        self.inner.observe().await
    }
    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        self.inner.env_vars().await
    }
    async fn destroy(&self) -> Result<(), String> {
        self.inner.destroy().await
    }
}

const SLOW_LOOK: Duration = Duration::from_secs(5);

/// A vessel's agent, but for how it shows the vessel's files.
struct TestAgent {
    inner: Arc<dyn VesselAgent>,
    blind: bool,
    /// A directory, and how many more listings of it come before the one that takes [`SLOW_LOOK`].
    slow: std::sync::Mutex<Option<(PathBuf, usize)>>,
}

impl TestAgent {
    fn new(inner: impl VesselAgent + 'static) -> Self {
        Self { inner: Arc::new(inner), blind: false, slow: std::sync::Mutex::default() }
    }

    /// One whose files cannot be followed, as a Windows host's cannot.
    fn blind(inner: impl VesselAgent + 'static) -> Self {
        Self { blind: true, ..Self::new(inner) }
    }

    /// Of the next listings of `directory`, the one after `before` others is slow.
    fn slow_look(&self, directory: &Path, before: usize) {
        *self.slow.lock().expect("the slow listing") = Some((directory.to_owned(), before));
    }

    fn is_slow(&self, path: &Path) -> bool {
        let mut slow = self.slow.lock().expect("the slow listing");
        match &mut *slow {
            Some((directory, before)) if directory == path && *before > 0 => *before -= 1,
            Some((directory, _)) if directory == path => return slow.take().is_some(),
            _ => {}
        }
        false
    }
}

#[async_trait]
impl VesselAgent for TestAgent {
    fn follows_files(&self) -> Result<bool, String> {
        Ok(!self.blind && self.inner.follows_files()?)
    }
    async fn list_dir(&self, path: &Path) -> Result<Option<Vec<DirEntry>>, VesselError> {
        if self.is_slow(path) {
            tokio::time::sleep(SLOW_LOOK).await;
        }
        self.inner.list_dir(path).await
    }
    async fn entry(&self, path: &Path) -> Result<Option<DirEntry>, VesselError> {
        self.inner.entry(path).await
    }
    async fn read_range(&self, path: &Path, start: u64, len: usize) -> Result<Vec<u8>, VesselError> {
        self.inner.read_range(path, start, len).await
    }
    async fn follow_file(&self, path: &Path, start: u64) -> Result<FileFollow, VesselError> {
        self.inner.follow_file(path, start).await
    }
    async fn ready(&self) -> Result<(), VesselError> {
        self.inner.ready().await
    }
    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.inner.forward_socket(guest).await
    }
    async fn push_tools(&self, tools: &[EnvironmentTool]) -> Result<(), VesselError> {
        self.inner.push_tools(tools).await
    }
    fn commands(&self) -> Arc<dyn CommandRunner> {
        self.inner.commands()
    }
    async fn writable_base(&self) -> Result<PathBuf, VesselError> {
        self.inner.writable_base().await
    }
    async fn stat(&self, path: &Path) -> Result<Option<EntryKind>, VesselError> {
        self.inner.stat(path).await
    }
    async fn create_dir(&self, path: &Path, mode: u32) -> Result<(), VesselError> {
        self.inner.create_dir(path, mode).await
    }
    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        self.inner.read(path, limit).await
    }
    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        self.inner.write(path, bytes, mode).await
    }
    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError> {
        self.inner.symlink(path, target).await
    }
}
