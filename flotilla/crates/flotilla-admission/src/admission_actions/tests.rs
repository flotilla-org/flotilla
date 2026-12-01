use super::super::convoy_admission::HandlerContractFixture;
use super::*;
use flotilla_daemon_api::action_events::ActionEvents;
use flotilla_daemon_api::event_sink::EventSink;
use flotilla_protocol::{ConvoyStartIntent, NodeId};
use flotilla_protocol_testkit::event_sink::RecordingEventSink;
use flotilla_provisioning_testkit::EngineReads;
use flotilla_resources::{Convoy, CrewSource, CrewSpec, InputMeta, VesselRequirement, WorkflowTemplate, WorkflowTemplateSpec};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::test_support::TestProjectOperations as Worker;

fn handlers<'a>(
    worker: &'a Worker,
    owner: &'a ConvoyAdmission,
    events: ActionEvents<'a>,
    namespace: &'a std::sync::RwLock<String>,
) -> AdmissionActions<'a> {
    AdmissionActions { port: worker, admission: owner, namespace, events }
}

/// Project `project` on `repository`, written through the engine's keyed ports.
async fn project_on_repository(engine: &EngineReads, project: &str, repository: &flotilla_resources::RepositorySpec) {
    let (projects, repositories) = (engine.keyed::<flotilla_resources::Project>(), engine.keyed::<flotilla_resources::Repository>());
    flotilla_store_testkit::fixtures::project_on_repository((&*projects, &*repositories), "flotilla", project, repository, "main").await;
}

async fn create_work_template(engine: &EngineReads) {
    let workflow = WorkflowTemplateSpec::builder()
        .vessels(vec![VesselRequirement::builder()
            .name("work".into())
            .crew(vec![CrewSpec::builder()
                .role("coder".into())
                // A convoy owes something: the engine admits none that owes nothing.
                .promises(vec![flotilla_resources::TemplatePromise::decision_ledger("coder")])
                .source(CrewSource::Tool { command: "true".into() })
                .build()])
            .build()])
        .build();
    engine.keyed::<WorkflowTemplate>().create("flotilla", &InputMeta::builder().name("work".into()).build(), workflow).await.unwrap();
}

// #2975: admission emits Started before Finished, freezes inputs and principal,
// and serializes competing admissions so the duplicate creates no resources.
#[tokio::test]
async fn direct_admission_contract_success_and_duplicate() {
    let HandlerContractFixture { owner, namespace, temp, engine } = super::super::convoy_admission::handler_contract_fixture().await;
    super::super::convoy_admission::register_host_direct_kind(&engine.engine, "host").await;
    let remote = "https://github.com/example/project";
    let repository = flotilla_resources::RepositorySpec::remote(remote).unwrap();
    project_on_repository(&engine.engine, "contract-project", &repository).await;
    let worker = Worker { checkout_remote: Some(remote.into()), ..Worker::default() };
    let recording = Arc::new(RecordingEventSink::default());
    let sink: Arc<dyn EventSink> = recording.clone();
    let node = NodeId::new("handler");
    let actions = handlers(&worker, &owner, ActionEvents { sink: &sink, node_id: &node }, &namespace);
    create_work_template(&engine.engine).await;
    let command = Command::builder()
        .action(CommandAction::ConvoyCreate {
            name: "contract".into(),
            workflow_ref: "work".into(),
            inputs: vec![("task".into(), "preserve me".into())],
            r#ref: Some("feature/contract".into()),
            project_ref: "contract-project".into(),
            placement_policy: None,
            adopted_checkout: Some(Box::new(temp.path().to_path_buf())),
        })
        .build();
    let principal = Some(PrincipalRef { namespace: "flotilla".into(), name: "operator".into() });
    let (first, duplicate) = tokio::join!(
        actions.execute_action_convoy_create(1, &command, &principal),
        actions.execute_action_convoy_create(2, &command, &principal)
    );
    assert_eq!(first.unwrap(), 1);
    assert_eq!(duplicate.unwrap(), 2);
    let events = recording.events();
    for id in [1, 2] {
        let own: Vec<_> = events.iter().filter(|e| matches!(e, DaemonEvent::CommandStarted { command_id, .. } | DaemonEvent::CommandFinished { command_id, .. } if *command_id == id)).collect();
        assert!(
            matches!(own.as_slice(), [DaemonEvent::CommandStarted { node_id, .. }, DaemonEvent::CommandFinished { .. }] if node_id == &node)
        );
    }
    assert_eq!(
        events.iter().filter(|e| matches!(e, DaemonEvent::CommandFinished { result: CommandValue::ConvoyCreated { .. }, .. })).count(),
        1
    );
    assert_eq!(events.iter().filter(|e| matches!(e, DaemonEvent::CommandFinished { result: CommandValue::Error { message }, .. } if message.contains("already exists"))).count(), 1);
    let convoys = engine.reads().listed::<Convoy>().local("flotilla").await.unwrap();
    assert_eq!(convoys.len(), 1);
    assert_eq!(Some(convoys[0].spec.dispatching_principal_ref.clone()), principal);
    assert_eq!(convoys[0].spec.inputs["task"], flotilla_resources::InputValue::String("preserve me".into()));
    assert_eq!(convoys[0].spec.role, "contract");
    assert_eq!(worker.inspections.load(Ordering::SeqCst), 1, "duplicate must refuse before checkout inspection");
    // The adopted checkout is recorded on the one convoy for its vessel to request (#3108).
    let adopted = flotilla_resources::convoy::adopted_checkout(&convoys[0]).unwrap().expect("adopted checkout recorded");
    let flotilla_resources::CheckoutSpec::Observed(adopted) = adopted else { panic!("adopted checkout is observed") };
    assert_eq!(adopted.r#ref, "feature/contract");
    assert_eq!(convoys[0].spec.adopted_checkout_refs.len(), 1);
}

// #3108: a convoy names its project. Admission infers none and writes nothing.
#[tokio::test]
async fn convoy_create_naming_no_project_is_refused_and_writes_nothing() {
    let HandlerContractFixture { owner, namespace, temp, engine } = super::super::convoy_admission::handler_contract_fixture().await;
    let worker = Worker { checkout_remote: Some("https://github.com/example/project".into()), ..Worker::default() };
    let recording = Arc::new(RecordingEventSink::default());
    let sink: Arc<dyn EventSink> = recording.clone();
    let node = NodeId::new("handler");
    let actions = handlers(&worker, &owner, ActionEvents { sink: &sink, node_id: &node }, &namespace);
    let command = Command::builder()
        .action(CommandAction::ConvoyCreate {
            name: "unhomed".into(),
            workflow_ref: "work".into(),
            inputs: Vec::new(),
            r#ref: Some("feature/unhomed".into()),
            project_ref: " ".into(),
            placement_policy: None,
            adopted_checkout: Some(Box::new(temp.path().to_path_buf())),
        })
        .build();
    actions.execute_action_convoy_create(1, &command, &None).await.unwrap();
    let events = recording.events();
    assert!(
        matches!(events.last(), Some(DaemonEvent::CommandFinished { command_id: 1, result: CommandValue::Error { message }, .. }) if message == "convoy `unhomed` names no project: pass --project <name>"),
        "{events:?}"
    );
    assert!(engine.reads().listed::<Convoy>().local("flotilla").await.unwrap().is_empty());
    assert_eq!(worker.inspections.load(Ordering::SeqCst), 0, "a refused create inspects no checkout");
}

// #3108: an adopted checkout of a repository outside the project is refused
// before its repository is recorded.
#[tokio::test]
async fn adopting_a_checkout_outside_the_project_is_refused_and_writes_nothing() {
    let HandlerContractFixture { owner, namespace, temp, engine } = super::super::convoy_admission::handler_contract_fixture().await;
    let repository = flotilla_resources::RepositorySpec::remote("https://github.com/example/project").unwrap();
    project_on_repository(&engine.engine, "contract-project", &repository).await;
    let outsider = "https://github.com/example/elsewhere";
    let worker = Worker { checkout_remote: Some(outsider.into()), ..Worker::default() };
    let recording = Arc::new(RecordingEventSink::default());
    let sink: Arc<dyn EventSink> = recording.clone();
    let node = NodeId::new("handler");
    let actions = handlers(&worker, &owner, ActionEvents { sink: &sink, node_id: &node }, &namespace);
    create_work_template(&engine.engine).await;
    let command = Command::builder()
        .action(CommandAction::ConvoyCreate {
            name: "stray".into(),
            workflow_ref: "work".into(),
            inputs: Vec::new(),
            r#ref: None,
            project_ref: "contract-project".into(),
            placement_policy: None,
            adopted_checkout: Some(Box::new(temp.path().to_path_buf())),
        })
        .build();
    actions.execute_action_convoy_create(1, &command, &None).await.unwrap();
    let events = recording.events();
    let outsider_key = flotilla_resources::RepositorySpec::remote(outsider).unwrap().key();
    assert!(
        matches!(events.last(), Some(DaemonEvent::CommandFinished { command_id: 1, result: CommandValue::Error { message }, .. }) if message == &format!("adopted checkout repository {outsider_key} is not part of project contract-project")),
        "{events:?}"
    );
    assert!(engine.reads().listed::<Convoy>().local("flotilla").await.unwrap().is_empty());
    assert!(engine.reads().keyed::<flotilla_resources::Repository>().get("flotilla", &outsider_key.to_string()).await.is_err());
}

// #2975: failed worker submission clears the pending key; a queued duplicate
// refuses without submission, and owner cleanup allows the next attempt.
#[tokio::test]
async fn direct_admission_contract_worker_cleanup_and_duplicate() {
    let HandlerContractFixture { owner, namespace, temp: _temp, engine: _engine } =
        super::super::convoy_admission::handler_contract_fixture().await;
    let worker = Worker::default();
    let recording = Arc::new(RecordingEventSink::default());
    let sink: Arc<dyn EventSink> = recording.clone();
    let node = NodeId::new("handler");
    let actions = handlers(&worker, &owner, ActionEvents { sink: &sink, node_id: &node }, &namespace);
    let intent = ConvoyStartIntent::builder().project_ref("project".into()).name("unit".into()).build();
    let command = Command::builder().action(CommandAction::ConvoyStart { intent: Box::new(intent.clone()) }).build();
    actions.execute_action_convoy_start(1, &command, &None).await.unwrap();
    assert!(
        matches!(&recording.events()[1], DaemonEvent::CommandFinished { result: CommandValue::Error { message }, .. } if message == "convoy start worker is unavailable")
    );
    worker.available.store(true, Ordering::SeqCst);
    let principal = Some(PrincipalRef { namespace: "flotilla".into(), name: "operator".into() });
    actions.execute_action_convoy_start(2, &command, &principal).await.unwrap();
    actions.execute_action_convoy_start(3, &command, &None).await.unwrap();
    {
        let tasks = worker.tasks.lock().unwrap();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].command_id, 2);
        assert_eq!(Some(tasks[0].dispatching_principal_ref.clone()), principal);
    }
    assert!(
        matches!(recording.events().last().unwrap(), DaemonEvent::CommandFinished { command_id: 3, result: CommandValue::Error { message }, .. } if message.contains("already in progress"))
    );
    owner.clear_pending(&ConvoyStartKey::new("flotilla".into(), &intent)).await;
    actions.execute_action_convoy_start(4, &command, &None).await.unwrap();
    assert_eq!(worker.tasks.lock().unwrap().len(), 2);
    assert_eq!(worker.tasks.lock().unwrap()[1].dispatching_principal_ref, PrincipalRef::implicit_for_namespace("flotilla"));
}
