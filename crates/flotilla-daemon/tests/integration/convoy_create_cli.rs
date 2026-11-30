//! Integration tests for the `ConvoyCreate` + `WorkflowTemplateApply` daemon actions
//! and the bundled WorkflowTemplates registered at startup.

use flotilla_store_memory::engine_home_backend;
use futures::StreamExt;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::runtime::{DaemonRuntime, RuntimeOptions};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_discovery_testkit::fake_discovery;
use flotilla_protocol::{Command, CommandAction, CommandValue, DaemonEvent, HostName, PrincipalRef};
use flotilla_resources::{
    single_agent_workflow_spec, Convoy, ConvoyPhase, CrewSource, FulfilmentKind, FulfilmentRealisation, WatchEvent, WatchStart,
    WorkflowTemplate, MANAGED_BY_LABEL, ROLE_LABEL,
};
use flotilla_store::ResourceBackend;

/// The project every convoy here is created in; scratch work needs no repository.
const PROJECT: &str = "flotilla";

/// What creation reports for `launch` in [`PROJECT`]: the launch's address.
fn created(launch: &str) -> CommandValue {
    let project = flotilla_address::Address::project(PROJECT).expect("project address");
    CommandValue::ConvoyCreated {
        name: flotilla_resources::convoy::engine::launch_address(&project, launch).expect("launch address").to_string(),
    }
}

async fn convoy_record_name(backend: &ResourceBackend, role: &str) -> String {
    backend
        .using::<Convoy>("flotilla")
        .list_matching_labels(&BTreeMap::from([(ROLE_LABEL.to_string(), role.to_string())]))
        .await
        .expect("list convoys by role")
        .items
        .into_iter()
        .next()
        .expect("convoy should exist")
        .metadata
        .name
}

fn test_config(dir: std::path::PathBuf) -> Arc<ConfigStore> {
    std::fs::create_dir_all(&dir).expect("create config dir");
    std::fs::write(dir.join("daemon.toml"), "machine_id = \"test-convoy-create-cli\"\n").expect("write daemon config");
    Arc::new(ConfigStore::with_base(dir))
}

async fn start_daemon() -> (Arc<InProcessDaemon>, ResourceBackend, Arc<ConfigStore>, DaemonRuntime, tempfile::TempDir) {
    start_daemon_with_backend(engine_home_backend()).await
}

async fn start_daemon_with_backend(
    backend: ResourceBackend,
) -> (Arc<InProcessDaemon>, ResourceBackend, Arc<ConfigStore>, DaemonRuntime, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    let daemon = InProcessDaemon::new_with_resource_backend(
        vec![],
        Arc::clone(&config),
        fake_discovery(false),
        HostName::new("local"),
        backend.clone(),
        std::sync::Arc::new(flotilla_discovery_testkit::HostPeerOverlay::default()),
    )
    .await;
    let options = RuntimeOptions {
        namespace: "flotilla".to_string(),
        heartbeat_interval: Duration::from_secs(300),
        controller_resync_interval: Duration::from_secs(300),
        start_controllers: false,
        ..RuntimeOptions::default()
    };
    let runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), Arc::clone(&config), None, options).await.expect("runtime start");
    flotilla_store_testkit::fixtures::project(&backend, "flotilla", PROJECT).await;
    (daemon, backend, config, runtime, tmp)
}

async fn start_sqlite_daemon(
    start_controllers: bool,
) -> (Arc<InProcessDaemon>, ResourceBackend, Arc<ConfigStore>, DaemonRuntime, tempfile::TempDir) {
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let config = test_config(tmp.path().join("config"));
    // The engine's decided store is the daemon's SQLite file in its state directory.
    let backend = engine_home_backend();
    let daemon = InProcessDaemon::new_with_resource_backend(
        vec![],
        Arc::clone(&config),
        fake_discovery(false),
        HostName::new("local"),
        backend.clone(),
        std::sync::Arc::new(flotilla_discovery_testkit::HostPeerOverlay::default()),
    )
    .await;
    let options = RuntimeOptions {
        namespace: "flotilla".to_string(),
        heartbeat_interval: Duration::from_secs(300),
        controller_resync_interval: Duration::from_millis(25),
        start_controllers,
        ..RuntimeOptions::default()
    };
    let runtime = DaemonRuntime::start_with_options(Arc::clone(&daemon), Arc::clone(&config), None, options).await.expect("runtime start");
    flotilla_store_testkit::fixtures::project(&backend, "flotilla", PROJECT).await;
    (daemon, backend, config, runtime, tmp)
}

async fn await_command_result(rx: &mut tokio::sync::broadcast::Receiver<DaemonEvent>, command_id: u64) -> CommandValue {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv()).await.expect("timed out").expect("recv");
        if let DaemonEvent::CommandFinished { command_id: id, result, .. } = event {
            if id == command_id {
                return result;
            }
        }
    }
}

#[tokio::test(start_paused = true)]
async fn builtin_workflow_templates_are_readable_at_startup() {
    let (_daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let templates = backend.definitions::<WorkflowTemplate>("flotilla");
    let scratch = templates.get("scratch").await.expect("scratch template should be built in");
    assert_eq!(scratch.metadata.name, "scratch");
    assert_eq!(scratch.metadata.labels.get(MANAGED_BY_LABEL).map(String::as_str), Some("builtin"));
    assert_eq!(scratch.spec.vessels.len(), 1);
    assert_eq!(scratch.spec.vessels[0].name, "work");

    let single_agent = templates.get("single-agent").await.expect("single-agent template should be built in");
    assert_eq!(single_agent.spec.vessels.len(), 1);
    assert!(matches!(
        single_agent.spec.vessels[0].crew.as_slice(),
        [crew]
            if crew.role == "coder"
                && matches!(&crew.source, CrewSource::Agent { selector, .. } if selector.capability == "code")
    ));

    let interactive = templates.get("interactive-single").await.expect("interactive template should be built in");
    assert_eq!(interactive.spec.vessels.len(), 1);
    assert_eq!(interactive.spec.vessels[0].name, "work");
    assert!(matches!(
        interactive.spec.vessels[0].crew.as_slice(),
        [crew]
            if crew.role == "coder"
                && matches!(
                    &crew.source,
                    CrewSource::Agent {
                        selector,
                        brief_template: Some(brief_template),
                        ..
                    } if selector.capability == "code" && brief_template == "interactive-session"
                )
    ));
}

#[tokio::test(start_paused = true)]
async fn builtin_template_is_the_code_spec_at_dispatch() {
    let backend = engine_home_backend();
    let templates = backend.clone().definitions::<WorkflowTemplate>("flotilla");

    let (daemon, backend, _config, _runtime, _tmp) = start_daemon_with_backend(backend).await;
    let builtin = templates.get("single-agent").await.expect("builtin should be readable");
    assert_eq!(builtin.spec, single_agent_workflow_spec());

    let host_direct_kind = backend
        .using::<FulfilmentKind>("flotilla")
        .list()
        .await
        .expect("fulfilment kinds should list")
        .items
        .into_iter()
        .find(|kind| kind.spec.realisation == FulfilmentRealisation::HostDirect)
        .expect("host-direct kind should be seeded")
        .metadata
        .name;
    let mut rx = daemon.subscribe();
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "explicit-host-direct".into(),
                    workflow_ref: "single-agent".into(),
                    inputs: Vec::new(),
                    r#ref: None,
                    project_ref: PROJECT.into(),
                    placement_policy: Some(host_direct_kind.clone()),
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("execute");

    assert!(
        matches!(await_command_result(&mut rx, id).await, CommandValue::Error { message } if message.contains("agent adapter `codex`"))
    );
}

#[tokio::test(start_paused = true)]
async fn convoy_create_command_creates_convoy_resource() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;

    let mut rx = daemon.subscribe();
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "my-scratch".into(),
                    workflow_ref: "scratch".into(),
                    inputs: vec![("topic".into(), "first-convoy".into())],
                    r#ref: None,
                    project_ref: PROJECT.into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("execute");

    let result = await_command_result(&mut rx, id).await;
    let launch = convoy_record_name(&backend, "my-scratch").await;
    assert_eq!(result, created(&launch));

    let convoys = backend.using::<Convoy>("flotilla");
    let convoy = convoys.get(&launch).await.expect("convoy should exist");
    assert_eq!(convoy.spec.workflow_ref, "scratch");
    assert_eq!(convoy.spec.dispatching_principal_ref, PrincipalRef::implicit_for_namespace("flotilla"));
    assert_eq!(convoy.spec.inputs.len(), 1);
    assert!(convoy.spec.repositories.is_empty());
    assert!(
        convoy.spec.placement_policy.as_deref().is_some_and(|policy| policy.starts_with("host-direct-")),
        "convoy create should default to the seeded host-direct placement policy: {convoy:?}"
    );

    let invalid_id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "bad@role".into(),
                    workflow_ref: "scratch".into(),
                    inputs: Vec::new(),
                    r#ref: None,
                    project_ref: PROJECT.into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("execute invalid role");
    assert_eq!(
        await_command_result(&mut rx, invalid_id).await,
        CommandValue::Error { message: "convoy name `bad@role` must be a lowercase DNS label of at most 63 characters".into() }
    );
}

// Admission freezes the placement before it admits the launch; a launch refused after that
// releases what was frozen for it, since no convoy's teardown will.
#[tokio::test(start_paused = true)]
async fn a_refused_launch_releases_its_placement_snapshot() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;

    let mut rx = daemon.subscribe();
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "no-topic".into(),
                    workflow_ref: "scratch".into(),
                    inputs: Vec::new(),
                    r#ref: None,
                    project_ref: PROJECT.into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("execute");
    assert_eq!(
        await_command_result(&mut rx, id).await,
        CommandValue::Error { message: "workflow `scratch` input `topic` has no value".into() }
    );

    let snapshots: Vec<String> = backend
        .using::<FulfilmentKind>("flotilla")
        .list()
        .await
        .expect("fulfilment kinds should list")
        .items
        .into_iter()
        .map(|kind| kind.metadata.name)
        .filter(|name| name.starts_with("placement-snapshot-"))
        .collect();
    assert_eq!(snapshots, Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn workflow_template_apply_creates_then_updates() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let templates = backend.using::<WorkflowTemplate>("flotilla");

    let mut rx = daemon.subscribe();

    // First apply: creates a new template.
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::WorkflowTemplateApply {
                    name: "custom".into(),
                    spec_yaml: "vessels:\n  - name: only\n    crew:\n      - role: shell\n        command: 'echo first'\n".into(),
                })
                .build(),
        )
        .await
        .expect("execute create");
    assert_eq!(await_command_result(&mut rx, id).await, CommandValue::WorkflowTemplateApplied { name: "custom".into() });
    let v1 = templates.get("custom").await.expect("template should exist");
    let v1_command = match &v1.spec.vessels[0].crew[0].source {
        flotilla_resources::CrewSource::Tool { command } => command.clone(),
        _ => panic!("expected tool process"),
    };
    assert_eq!(v1_command, "echo first");

    // Second apply with the same name: updates the existing template.
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::WorkflowTemplateApply {
                    name: "custom".into(),
                    spec_yaml: "vessels:\n  - name: only\n    crew:\n      - role: shell\n        command: 'echo updated'\n".into(),
                })
                .build(),
        )
        .await
        .expect("execute update");
    assert_eq!(await_command_result(&mut rx, id).await, CommandValue::WorkflowTemplateApplied { name: "custom".into() });
    let v2 = templates.get("custom").await.expect("template should still exist");
    let v2_command = match &v2.spec.vessels[0].crew[0].source {
        flotilla_resources::CrewSource::Tool { command } => command.clone(),
        _ => panic!("expected tool process"),
    };
    assert_eq!(v2_command, "echo updated");
}

// Behaviour (#3824 layer 2a): applying a template under a built-in's name is refused with the
// reason, and the built-in reads unchanged: nothing is stored for the built-in to shadow.
#[tokio::test(start_paused = true)]
async fn workflow_template_apply_refuses_a_built_in_name() {
    let (daemon, backend, _config, _runtime, _tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::WorkflowTemplateApply {
                    name: "single-agent".into(),
                    spec_yaml: "vessels:\n  - name: only\n    crew:\n      - role: shell\n        command: 'echo mine'\n".into(),
                })
                .build(),
        )
        .await
        .expect("execute");
    let result = await_command_result(&mut rx, id).await;
    assert!(
        matches!(&result, CommandValue::Error { message } if message.contains("built in and read-only")),
        "expected the built-in refusal, got {result:?}"
    );
    let read = backend.definitions::<WorkflowTemplate>("flotilla").get("single-agent").await.expect("built-in");
    assert_eq!(read.spec, flotilla_resources::single_agent_workflow_spec());
}

#[tokio::test(start_paused = true)]
async fn workflow_template_apply_rejects_invalid_yaml() {
    let (daemon, _backend, _config, _runtime, _tmp) = start_daemon().await;
    let mut rx = daemon.subscribe();
    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::WorkflowTemplateApply {
                    name: "broken".into(),
                    spec_yaml: "this is not: {valid yaml structure for: a workflow".into(),
                })
                .build(),
        )
        .await
        .expect("execute");
    let result = await_command_result(&mut rx, id).await;
    assert!(matches!(result, CommandValue::Error { .. }), "expected Error, got {result:?}");
}

#[tokio::test(start_paused = true)]
async fn sqlite_backed_runtime_reconciles_convoy_create_into_namespace_view() {
    let (daemon, backend, _config, _runtime, _tmp) = start_sqlite_daemon(true).await;
    let mut rx = daemon.subscribe();
    let mut convoy_watch = backend.using::<Convoy>("flotilla").watch(WatchStart::Now).await.expect("watch convoys");

    let id = daemon
        .execute(
            Command::builder()
                .action(CommandAction::ConvoyCreate {
                    name: "sqlite-scratch".into(),
                    workflow_ref: "scratch".into(),
                    inputs: vec![("topic".into(), "embedded".into())],
                    r#ref: None,
                    project_ref: PROJECT.into(),
                    placement_policy: None,
                    adopted_checkout: None,
                })
                .build(),
        )
        .await
        .expect("execute");
    let result = await_command_result(&mut rx, id).await;
    assert_eq!(result, created(&convoy_record_name(&backend, "sqlite-scratch").await));

    // Admission must publish the placement decision with the convoy. Controllers
    // can act on Added immediately; a later status patch races their writes.
    let added = tokio::time::timeout(Duration::from_secs(5), convoy_watch.next())
        .await
        .expect("Added deadline")
        .expect("Added event")
        .expect("watch succeeds");
    let WatchEvent::Added(added) = added else { panic!("first event must be Added") };
    assert!(
        added.status.as_ref().and_then(|status| status.placement_decision.as_ref()).is_some(),
        "convoy was published before its admission placement decision: {added:?}"
    );

    let convoys = backend.using::<Convoy>("flotilla");
    let record_name = convoy_record_name(&backend, "sqlite-scratch").await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let convoy = convoys.get(&record_name).await.expect("convoy should exist");
        if matches!(
            convoy.status.as_ref(),
            Some(status) if status.phase == ConvoyPhase::Active && status.observed_workflow_ref.as_deref() == Some("scratch")
        ) {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for sqlite-backed convoy reconcile: {convoy:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let event = tokio::time::timeout(remaining, rx.recv()).await.expect("timed out waiting for result-set event").expect("recv");
        match event {
            DaemonEvent::ResultSet(result_set)
                if result_set.rows.as_convoys().is_some_and(|rows| rows.iter().any(sqlite_scratch_ready)) =>
            {
                break;
            }
            DaemonEvent::ResultDelta(delta) if delta.changes.as_convoys().is_some_and(|rows| rows.iter().any(sqlite_scratch_ready)) => {
                break;
            }
            _ => {}
        }
    }
}

fn sqlite_scratch_ready(row: &flotilla_protocol::result_set::ConvoyRow) -> bool {
    row.name == "sqlite-scratch" && !row.initializing
}
