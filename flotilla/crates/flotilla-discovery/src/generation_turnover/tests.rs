use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag};
use flotilla_environment::environment::{ObservationState, ProviderObservation, ProvisionedEnvironment, ProvisionedMount, VesselError};
use flotilla_protocol::{qualified_path::HostId, ImageId};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use flotilla_replay_testkit::testing::MockRunner;
use flotilla_terminal::generation::{DrainAttempt, SettledTarget};
use tokio::sync::Notify;

use super::*;

fn at() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_800_000_000, 0).expect("valid timestamp")
}

#[derive(Debug, Clone, PartialEq)]
struct Advanced {
    environment: String,
    contained: bool,
    endpoints: Vec<String>,
    vessels: Vec<String>,
}

#[derive(Debug, PartialEq)]
struct Assessed {
    host: String,
    environments: Vec<String>,
    errors: Vec<String>,
}

/// A backend with its own declaration, layout and condition, sharing nothing with Cleat.
#[derive(Default)]
struct Relay {
    advanced: Mutex<Vec<Advanced>>,
    incoming: Mutex<Option<IncomingBuild>>,
    assessed: Mutex<Vec<Assessed>>,
    fail: Option<String>,
    /// Each environment has nothing to hand over: settled, with no attempt.
    settle: bool,
    binary: &'static str,
    condition: &'static str,
}

impl Relay {
    fn new() -> Self {
        Self::named("relayd", "RelayGenerationSkew")
    }

    fn named(binary: &'static str, condition: &'static str) -> Self {
        Self { binary, condition, ..Default::default() }
    }
}

#[async_trait]
impl GenerationTurnover for Relay {
    fn condition_type(&self) -> &'static str {
        self.condition
    }

    fn declared(&self, bag: &EnvironmentBag) -> bool {
        bag.find_binary(self.binary).is_some()
    }

    async fn advance(&self, environments: &[TurnoverEnvironment], incoming: &IncomingBuild) -> Turnover {
        *self.incoming.lock().unwrap() = Some(incoming.clone());
        let mut turnover = Turnover::default();
        for environment in environments {
            self.advanced.lock().unwrap().push(Advanced {
                environment: environment.id.clone(),
                contained: environment.contained,
                endpoints: environment.endpoints.iter().map(|endpoint| endpoint.session.clone()).collect(),
                vessels: environment.vessels.clone(),
            });
            if self.settle {
                turnover.settled.push(SettledTarget {
                    environment: environment.id.clone(),
                    runtime_root: PathBuf::from("/run/relay"),
                    name: "relay.sock".into(),
                });
                continue;
            }
            turnover.attempts.push(
                DrainAttempt::builder()
                    .environment(environment.id.clone())
                    .runtime_root(PathBuf::from("/run/relay"))
                    .name("relay.sock".into())
                    .stdout(String::new())
                    .stderr(String::new())
                    .success(self.fail.is_none())
                    .maybe_error(self.fail.clone())
                    .build(),
            );
        }
        turnover
    }

    async fn assess(
        &self,
        host: &TurnoverEnvironment,
        environments: &[TurnoverEnvironment],
        _previous: Option<&RollReport>,
        errors: Vec<String>,
    ) -> Option<BuildAssessment> {
        self.assessed.lock().unwrap().push(Assessed {
            host: host.id.clone(),
            environments: environments.iter().map(|environment| environment.id.clone()).collect(),
            errors: errors.clone(),
        });
        Some(BuildAssessment { actionable: errors, information: vec!["relay serving its installed generation".into()] })
    }
}

fn session(pool: &str, environment: &str, vessel: &str, endpoint: Option<&str>) -> RecordedSession {
    RecordedSession {
        pool: pool.into(),
        environment: EnvironmentId::new(environment),
        vessel: vessel.into(),
        endpoint: endpoint.map(|session| CleatEndpoint {
            runtime_root: "/run/relay".into(),
            daemon: "relay".into(),
            session: session.into(),
        }),
    }
}

fn manager() -> EnvironmentManager {
    let runner = Arc::new(MockRunner::with_outputs(vec![]));
    let manager = EnvironmentManager::from_local_state(
        EnvironmentId::new("local"),
        HostId::new("this-host"),
        runner.clone(),
        EnvironmentBag::new(),
        Arc::new(vec![]),
    );
    let declared = EnvironmentBag::new().with(EnvironmentAssertion::binary("relayd", "/usr/bin/relayd"));
    for (id, bag, host) in [
        ("declared", declared.clone(), "this-host"),
        ("recorded", EnvironmentBag::new(), "this-host"),
        ("bare", EnvironmentBag::new(), "this-host"),
        ("remote", declared, "other-host"),
    ] {
        manager.register_direct_environment(EnvironmentId::new(id), runner.clone(), bag, Some(HostId::new(host))).expect("environment");
    }
    manager
}

fn request<'a>(sessions: &'a RecordedSessions, tools_root: &'a Path) -> AdvanceRequest<'a> {
    AdvanceRequest {
        host: "host".into(),
        generation: "gen-2",
        incoming: Path::new("/release/bin/cleat"),
        tools_root,
        sessions,
        previous: None,
        released: &|_| false,
    }
}

#[tokio::test]
async fn each_pool_is_asked_for_its_own_local_environments_and_endpoints() {
    let manager = manager();
    let relay = Arc::new(Relay::new());
    let pools =
        [PoolTurnover { pool: "relay".into(), facility: Some(relay.clone()) }, PoolTurnover { pool: "plain".into(), facility: None }];
    let sessions = RecordedSessions {
        running: vec![
            session("relay", "recorded", "work", Some("coder")),
            session("relay", "remote", "far", Some("remote-coder")),
            session("plain", "recorded", "work", Some("shell")),
            session("plain", "bare", "other", None),
        ],
        ..Default::default()
    };
    let tools = tempfile::tempdir().expect("tools root");
    let report = GenerationTurnovers::new(&manager, &pools).advance(request(&sessions, tools.path())).await;
    assert_eq!(
        *relay.advanced.lock().unwrap(),
        vec![
            Advanced { environment: "declared".into(), contained: false, endpoints: vec![], vessels: vec![] },
            Advanced { environment: "local".into(), contained: false, endpoints: vec![], vessels: vec![] },
            Advanced { environment: "recorded".into(), contained: false, endpoints: vec!["coder".into()], vessels: vec!["work".into()] },
        ]
    );
    let incoming = relay.incoming.lock().unwrap().clone().expect("incoming build");
    assert_eq!(incoming.generation, "gen-2");
    assert_eq!(incoming.installed, Path::new("/release/bin/cleat"));
    assert!(!report.failed(), "{report:?}");
    assert_eq!(report.attempts.len(), 3);
    assert_eq!(
        report.information,
        [
            "bare: terminal pool plain offers no generation turnover; 1 running sessions keep their generation",
            "recorded: terminal pool plain offers no generation turnover; 1 running sessions keep their generation",
        ]
    );
}

#[tokio::test]
async fn a_pool_without_turnover_is_skipped_informationally() {
    let manager = manager();
    for pools in [vec![PoolTurnover { pool: "plain".into(), facility: None }], vec![]] {
        let sessions = RecordedSessions {
            running: vec![session("plain", "local", "work", None), session("plain", "remote", "far", None)],
            unavailable: vec![("plain".into(), "work: plain environment runner unavailable: gone".into())],
            ..Default::default()
        };
        let tools = tempfile::tempdir().expect("tools root");
        let report = GenerationTurnovers::new(&manager, &pools).advance(request(&sessions, tools.path())).await;
        assert!(!report.failed(), "{report:?}");
        assert!(report.attempts.is_empty());
        assert_eq!(
            report.information,
            ["local: terminal pool plain offers no generation turnover; 1 running sessions keep their generation"]
        );
        let conditions = GenerationTurnovers::new(&manager, &pools).conditions(&sessions, None, at()).await;
        assert!(conditions.is_empty());
    }
}

#[tokio::test]
async fn failed_turnover_is_reported_and_unavailable_runners_stay_with_their_pool() {
    let manager = manager();
    let relay = Arc::new(Relay { fail: Some("sessions stayed on the old generation".into()), ..Relay::new() });
    let pools = [PoolTurnover { pool: "relay".into(), facility: Some(relay.clone()) }];
    let sessions = RecordedSessions {
        unavailable: vec![
            ("relay".into(), "work: relay environment runner unavailable: gone".into()),
            ("plain".into(), "other: plain environment runner unavailable: gone".into()),
        ],
        errors: vec!["session inventory unavailable".into()],
        ..Default::default()
    };
    let tools = tempfile::tempdir().expect("tools root");
    let report = GenerationTurnovers::new(&manager, &pools).advance(request(&sessions, tools.path())).await;
    assert!(report.failed());
    assert_eq!(report.errors, ["session inventory unavailable", "work: relay environment runner unavailable: gone"]);
    assert!(report.attempts.iter().all(|attempt| attempt.error.as_deref() == Some("sessions stayed on the old generation")));

    let conditions = GenerationTurnovers::new(&manager, &pools).conditions(&sessions, Some(&report), at()).await;
    assert_eq!(conditions.len(), 1);
    assert_eq!(conditions[0].condition_type, "RelayGenerationSkew");
    assert_eq!(conditions[0].value, ConditionValue::False);
    assert!(!conditions[0].blocks_readiness());
    assert_eq!(
        *relay.assessed.lock().unwrap(),
        [Assessed {
            host: "local".into(),
            environments: vec!["declared".into()],
            errors: vec!["session inventory unavailable".into(), "work: relay environment runner unavailable: gone".into()],
        }]
    );
}

#[tokio::test]
async fn independent_pools_receive_only_their_own_endpoints_and_inventory_errors_appear_once() {
    let manager = manager();
    let relay = Arc::new(Relay::new());
    let mux = Arc::new(Relay::named("muxd", "MuxGenerationSkew"));
    let pools = [
        PoolTurnover { pool: "relay".into(), facility: Some(relay.clone()) },
        PoolTurnover { pool: "mux".into(), facility: Some(mux.clone()) },
    ];
    let sessions = RecordedSessions {
        running: vec![session("relay", "recorded", "work", Some("coder")), session("mux", "bare", "other", Some("pane"))],
        unavailable: vec![("mux".into(), "gone: mux environment runner unavailable: gone".into())],
        errors: vec!["session inventory unavailable".into()],
        ..Default::default()
    };
    let tools = tempfile::tempdir().expect("tools root");
    let report = GenerationTurnovers::new(&manager, &pools).advance(request(&sessions, tools.path())).await;
    let endpoints = |facility: &Relay| {
        facility
            .advanced
            .lock()
            .unwrap()
            .iter()
            .filter(|advanced| !advanced.endpoints.is_empty())
            .map(|advanced| advanced.environment.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(endpoints(&relay), ["recorded"]);
    assert_eq!(endpoints(&mux), ["bare"]);
    assert_eq!(report.errors, ["session inventory unavailable", "gone: mux environment runner unavailable: gone"]);

    let conditions = GenerationTurnovers::new(&manager, &pools).conditions(&sessions, None, at()).await;
    assert_eq!(
        conditions.iter().map(|condition| condition.condition_type.as_str()).collect::<Vec<_>>(),
        ["RelayGenerationSkew", "MuxGenerationSkew"]
    );
    assert_eq!(relay.assessed.lock().unwrap()[0].errors, ["session inventory unavailable"]);
    assert_eq!(mux.assessed.lock().unwrap()[0].errors, ["session inventory unavailable", "gone: mux environment runner unavailable: gone"]);
}

#[hegel::test]
fn condition_degrades_only_on_actionable_skew(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let actionable = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
    let information = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
    let assessment = BuildAssessment {
        actionable: (0..actionable).map(|index| format!("skew {index}")).collect(),
        information: (0..information).map(|index| format!("note {index}")).collect(),
    };
    match condition(assessment, "AnyBuildSkew", at()) {
        None => assert_eq!(actionable + information, 0),
        Some(condition) => {
            assert_eq!(condition.condition_type, "AnyBuildSkew");
            assert_eq!(condition.value, if actionable > 0 { ConditionValue::False } else { ConditionValue::True });
            assert_eq!(condition.message.split("; ").count(), actionable + information);
            assert!(!condition.blocks_readiness());
        }
    }
}

// Unavailable registered targets retain their last failed evidence. A real
// attempt replaces it, including success; removed environments lose it.
#[hegel::test]
fn retry_evidence_changes_only_for_attempted_or_removed_targets(tc: hegel::TestCase) {
    use hegel::generators as gs;
    // Generate registered/removed, attempted/unavailable, and success/failure.
    let registered = tc.draw(gs::booleans());
    let attempted = tc.draw(gs::booleans());
    let successful = tc.draw(gs::booleans());
    let old = DrainAttempt::builder()
        .environment("crew".into())
        .runtime_root("/runtime".into())
        .name("default".into())
        .stdout("previous raw evidence".into())
        .stderr("failure".into())
        .success(false)
        .error("failed handover".into())
        .build();
    let previous = RollReport::builder().host("host".into()).generation("old".into()).attempts(vec![old.clone()]).errors(vec![]).build();
    let mut attempts = vec![];
    if attempted {
        let mut new = old;
        new.stdout = "new verified evidence".into();
        new.success = successful;
        new.error = (!successful).then(|| "retry failed".into());
        attempts.push(new);
    }
    let mut current = RollReport::builder().host("host".into()).generation("new".into()).attempts(attempts).errors(vec![]).build();
    let environments = if registered { BTreeSet::from(["crew".to_string()]) } else { BTreeSet::new() };
    retain_unattempted_failures(&previous, &mut current, &environments, &[]);
    assert_eq!(current.attempts.len(), usize::from(attempted || registered));
    if let Some(evidence) = current.attempts.first() {
        assert_eq!(evidence.stdout, if attempted { "new verified evidence" } else { "previous raw evidence" });
        assert_eq!(evidence.error.is_none(), attempted && successful);
    }
}

// A failed handover is retained until a later roll addresses its target. A roll that finds
// nothing there to hand over settles it: the failure is not carried into that roll's report.
#[tokio::test]
async fn a_target_with_nothing_to_hand_over_settles_its_earlier_failure() {
    let manager = manager();
    let sessions = RecordedSessions { running: vec![session("relay", "recorded", "work", Some("coder"))], ..Default::default() };
    let tools = tempfile::tempdir().expect("tools root");
    let failing = Arc::new(Relay { fail: Some("a session stayed on the old generation".into()), ..Relay::new() });
    let pools = [PoolTurnover { pool: "relay".into(), facility: Some(failing) }];
    let failed = GenerationTurnovers::new(&manager, &pools).advance(request(&sessions, tools.path())).await;
    assert!(failed.failed(), "{failed:?}");

    let settling = Arc::new(Relay { settle: true, ..Relay::new() });
    let pools = [PoolTurnover { pool: "relay".into(), facility: Some(settling) }];
    let roll = AdvanceRequest { previous: Some(&failed), ..request(&sessions, tools.path()) };
    let report = GenerationTurnovers::new(&manager, &pools).advance(roll).await;
    assert!(report.attempts.is_empty(), "a settled target's earlier failure was carried forward: {:?}", report.attempts);
    assert!(!report.failed(), "{report:?}");
}

/// A vessel whose commands answer, fail, or never return, saying when each starts.
struct Vessel {
    id: EnvironmentId,
    image: ImageId,
    answer: Option<Result<String, String>>,
    started: Arc<Notify>,
}

#[async_trait]
impl CommandRunner for Vessel {
    async fn run(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
        self.started.notify_one();
        match &self.answer {
            Some(answer) => answer.clone(),
            None => std::future::pending().await,
        }
    }
    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.run(cmd, args, cwd, label).await.map(|stdout| CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) })
    }
    async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
        true
    }
}

struct VesselHandle(Arc<Vessel>);

#[async_trait]
impl ProvisionedEnvironment for VesselHandle {
    flotilla_discovery_testkit::injected_environment_handle!();

    fn id(&self) -> &EnvironmentId {
        &self.0.id
    }
    fn image(&self) -> &ImageId {
        &self.0.image
    }
    fn container_name(&self) -> Option<&str> {
        None
    }
    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        vec![]
    }
    async fn observe(&self) -> ProviderObservation {
        ProviderObservation::new(ObservationState::Running)
    }
    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        Ok(HashMap::new())
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        self.0.clone()
    }
    async fn destroy(&self) -> Result<(), String> {
        Ok(())
    }
}

/// A backend whose handover is one command in the environment, with no deadline of its own.
struct Handover;

#[async_trait]
impl GenerationTurnover for Handover {
    fn condition_type(&self) -> &'static str {
        "HandoverSkew"
    }
    fn declared(&self, bag: &EnvironmentBag) -> bool {
        bag.find_binary("vesseld").is_some()
    }
    async fn advance(&self, environments: &[TurnoverEnvironment], _incoming: &IncomingBuild) -> Turnover {
        let mut turnover = Turnover::default();
        for environment in environments.iter().filter(|environment| environment.contained) {
            let answer = environment.runner.run("vesseld", &["handover"], Path::new("/"), &ChannelLabel::Default).await;
            turnover.attempts.push(
                DrainAttempt::builder()
                    .environment(environment.id.clone())
                    .runtime_root(PathBuf::from("/run/vessel"))
                    .name("default".into())
                    .stdout(String::new())
                    .stderr(String::new())
                    .success(answer.is_ok())
                    .maybe_error(answer.err())
                    .build(),
            );
        }
        turnover
    }
    async fn assess(
        &self,
        _host: &TurnoverEnvironment,
        _environments: &[TurnoverEnvironment],
        _previous: Option<&RollReport>,
        _errors: Vec<String>,
    ) -> Option<BuildAssessment> {
        None
    }
}

fn add_vessel(manager: &EnvironmentManager, name: &str, answer: Option<Result<String, String>>) -> Arc<Notify> {
    let id = EnvironmentId::new(name);
    let started = Arc::new(Notify::new());
    let vessel = Arc::new(Vessel { id: id.clone(), image: ImageId::new("crew"), answer, started: Arc::clone(&started) });
    let bag = EnvironmentBag::new().with(EnvironmentAssertion::binary("vesseld", "/usr/bin/vesseld"));
    manager.register_provisioned_environment(id, Arc::new(VesselHandle(vessel)), bag, None).expect("vessel");
    started
}

fn attempted(report: &RollReport) -> Vec<&str> {
    report.attempts.iter().map(|attempt| attempt.environment.as_str()).collect()
}

/// Turns over a vessel whose command never returns and more others than are turned over at once,
/// and removes that vessel once every command has started. The records call it released or not.
async fn remove_while_held(release: bool) -> RollReport {
    let manager = manager();
    let held = add_vessel(&manager, "vessel-00", None);
    let names: Vec<_> = (1..=2 * TURNOVERS_AT_ONCE).map(|index| format!("vessel-{index:02}")).collect();
    let others: Vec<_> = names.iter().map(|name| add_vessel(&manager, name, Some(Ok("moved".into())))).collect();
    let pools = [PoolTurnover { pool: "cleat".into(), facility: Some(Arc::new(Handover)) }];
    let sessions =
        RecordedSessions { running: vec![session("cleat", "vessel-00", "governor-work", Some("governor"))], ..Default::default() };
    let tools = tempfile::tempdir().expect("tools root");
    let turnovers = GenerationTurnovers::new(&manager, &pools);
    let removed = std::sync::atomic::AtomicBool::new(false);
    let released = |id: &EnvironmentId| release && id.as_str() == "vessel-00" && removed.load(std::sync::atomic::Ordering::SeqCst);
    let advance = turnovers.advance(AdvanceRequest { released: &released, ..request(&sessions, tools.path()) });
    let remove = async {
        held.notified().await;
        for other in &others {
            other.notified().await;
        }
        removed.store(true, std::sync::atomic::Ordering::SeqCst);
        manager.remove_provisioned_environment(&EnvironmentId::new("vessel-00")).expect("registered vessel");
    };
    let (report, ()) = tokio::time::timeout(std::time::Duration::from_secs(3600), async { tokio::join!(advance, remove) })
        .await
        .expect("the held vessel held up the turnover");
    assert_eq!(attempted(&report), names);
    assert!(report.attempts.iter().all(|attempt| attempt.error.is_none()));
    report
}

/// The report's errors but the fixture's own: it has no release to publish vessel tools from.
fn errors(report: &RollReport) -> Vec<&str> {
    report.errors.iter().map(String::as_str).filter(|error| !error.starts_with("publish vessel tools:")).collect()
}

// A vessel released while its command is held open is gone, not failed, and holds up no other.
#[tokio::test(start_paused = true)]
async fn a_vessel_released_while_its_command_is_held_open_is_gone_and_holds_up_no_other() {
    let report = remove_while_held(true).await;
    assert!(errors(&report).is_empty(), "{:?}", report.errors);
    assert_eq!(report.information, ["governor-work: vessel gone, released during the turnover"]);
}

// One whose backing vanished holds up no other either, but its sessions are lost: that is a failure.
#[tokio::test(start_paused = true)]
async fn a_vessel_lost_while_its_command_is_held_open_is_an_error_and_holds_up_no_other() {
    let report = remove_while_held(false).await;
    assert_eq!(errors(&report), ["governor-work: vessel lost during the turnover"]);
    assert!(report.information.is_empty(), "{:?}", report.information);
}

// A vessel's command fails as its backing is taken down, before its registration goes. The
// records say it is released, so that is no failed hand-over, and an earlier one is not kept.
#[tokio::test(start_paused = true)]
async fn a_failure_in_a_vessel_being_released_is_no_failed_hand_over() {
    let manager = manager();
    let _started = add_vessel(&manager, "vessel", Some(Err("container is not running".into())));
    let pools = [PoolTurnover { pool: "cleat".into(), facility: Some(Arc::new(Handover)) }];
    let sessions = RecordedSessions::default();
    let tools = tempfile::tempdir().expect("tools root");
    let turnovers = GenerationTurnovers::new(&manager, &pools);
    let failed = turnovers.advance(request(&sessions, tools.path())).await;
    assert_eq!(attempted(&failed), ["vessel"]);
    assert!(failed.failed());

    // Released only once its command has started: the first look finds it live.
    let looks = std::sync::atomic::AtomicUsize::new(0);
    let released = |id: &EnvironmentId| id.as_str() == "vessel" && looks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0;
    let roll = AdvanceRequest { previous: Some(&failed), released: &released, ..request(&sessions, tools.path()) };
    let report = turnovers.advance(roll).await;
    assert!(report.attempts.is_empty(), "{:?}", report.attempts);
    assert_eq!(report.information, ["vessel: vessel gone, released during the turnover"]);
}
