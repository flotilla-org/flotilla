use std::sync::Arc;

use flotilla_config::ConfigStore;
use flotilla_protocol::{CommandAction, HostName, NodeId};
use flotilla_resources::{Convoy as ResourceConvoy, ConvoySpec};

use super::support::{designate_fleet, install_engine_messages, test_meta};
use crate::in_process::InProcessDaemon;
use crate::testkits::discovery::fake_discovery;

/// The inbox of the coder of launch `launch` in project `flotilla`.
fn coder_inbox(launch: &str) -> String {
    let convoy = flotilla_resources::convoy::engine::convoy_reference_address(launch, "flotilla").expect("launch address");
    convoy.child(flotilla_address::Kind::Role, "coder").expect("coder inbox").to_string()
}

// Message mutations use receiver-side admission, preserving idempotent IDs and
// superseding pending intent rather than appending independent terminal inputs.
#[tokio::test(start_paused = true)]
async fn resource_message_mutations_use_durable_inbox_admission() {
    use flotilla_state_machines::machines::message::{DropReason, MessageState};
    let temp = tempfile::tempdir().expect("config directory");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"message-test\"\n").expect("machine identity");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("test-host"))
            .await;
    let resources = daemon.resource_reads();
    designate_fleet(&resources).await;
    let primitives = install_engine_messages(&daemon);
    let mut document = serde_json::json!({
        "apiVersion": "flotilla.work/v1", "kind": "Message", "metadata": {"name": "first"},
        "spec": {"sender": "project:flotilla/role:checks", "inbox": "project:flotilla/convoy:convoy/role:coder", "relation": "system", "body": "checks settled"}
    });
    let first = daemon.apply_intent_document("flotilla", document.clone()).await.expect("admit");
    let retry = daemon.apply_intent_document("flotilla", document.clone()).await.expect("retry");
    assert_eq!(first.value, retry.value);
    document["metadata"]["name"] = "next".into();
    document["spec"]["supersedes"] = "first".into();
    daemon.apply_intent_document("flotilla", document).await.expect("successor");
    let inbox = primitives.inbox_for("flotilla", "flotilla/convoy/work/coder").await.expect("inbox");
    let (id, _) = primitives.locate_in(&inbox, "first").expect("locate").expect("read first");
    let first = primitives.message(&id).await.expect("load").expect("held");
    assert!(matches!(first.state(), MessageState::Dropped { reason: DropReason::Superseded { .. }, .. }), "{:?}", first.state());
}

// A receiver's admitted convoy supplies a home before its terminal is present;
// ordinary ResourceApply routing follows that origin rather than the sender or
// an explicitly requested unrelated node.
#[tokio::test(start_paused = true)]
async fn new_message_mutations_route_to_the_absent_receivers_home() {
    use crate::command_target::TargetHost;
    let temp = tempfile::tempdir().expect("config directory");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"message-test\"\n").expect("machine identity");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("sender"))
            .await;
    let resources = daemon.resource_reads();
    super::test_engine(&daemon);
    let remote = flotilla_engine_convoys_testkit::EngineHome::open("receiver");
    let launch = remote
        .admit(
            "convoy",
            ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        )
        .await;
    flotilla_provisioning_testkit::replicate_home(remote.service(), "receiver", &daemon.decided_store());
    let action = CommandAction::ResourceApply {
        namespace: "flotilla".into(),
        document: serde_json::json!({
            "apiVersion": "flotilla.work/v1", "kind": "Message", "metadata": {"name": "first"},
            "spec": {"sender": "project:flotilla/role:checks", "inbox": coder_inbox(&launch), "relation": "system", "body": "checks settled"}
        }),
    };
    let target = daemon.resolve_command_target(&action, Some(&NodeId::new("unrelated"))).await.expect("route");
    assert_eq!(target.host, TargetHost::Node(NodeId::new("receiver")));
    assert!(resources.listed::<flotilla_resources::Message>().local("flotilla").await.expect("sender messages").is_empty());
}

// Resource admission answers with the intent it admitted, and returns the canonical
// delivered predecessor without creating the suppressed ID.
#[tokio::test(start_paused = true)]
async fn message_admission_exposes_canonical_suppression() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"message-review-test\"\n").unwrap();
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
            .await;
    let resources = daemon.resource_reads();
    let mut document = serde_json::json!({
        "apiVersion":"flotilla.work/v1", "kind":"Message", "metadata":{"name":"first"},
        "spec":{"sender":"project:flotilla/convoy:convoy/role:reviewer","inbox":"project:flotilla/convoy:convoy/role:coder","relation":"peer","body":"reply please","expectation":{"kind":"reply"},"references":[{"address":"forge:github/repo:owner%2Frepo/cr:1","revision":"head","subject":true}]}
    });
    designate_fleet(&resources).await;
    let primitives = install_engine_messages(&daemon);
    let first = daemon.apply_intent_document("flotilla", document.clone()).await.unwrap();
    assert_eq!(first.value.pointer("/spec/inbox").and_then(serde_json::Value::as_str), Some("project:flotilla/convoy:convoy/role:coder"));
    flotilla_engine_messages_testkit::deliver_turn(
        &primitives,
        "flotilla",
        "flotilla/convoy/work/coder",
        "first",
        "session",
        flotilla_resources::clock::now(),
    )
    .await;
    document["metadata"]["name"] = "next".into();
    let canonical = daemon.apply_intent_document("flotilla", document).await.unwrap();
    assert_eq!(canonical.value.pointer("/metadata/name").and_then(serde_json::Value::as_str), Some("first"));
    let inbox = primitives.inbox_for("flotilla", "flotilla/convoy/work/coder").await.expect("inbox");
    assert!(primitives.locate_in(&inbox, "next").expect("locate").is_none(), "the suppressed name is not admitted");
}

// Unknown homes cannot fall through to the caller's requested host. A finished
// convoy and an undeclared vessel are explicit refusals before holder lookup.
#[tokio::test(start_paused = true)]
async fn message_routing_refuses_unknown_homes_and_finished_convoys() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"message-review-test\"\n").unwrap();
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
            .await;
    let resources = daemon.resource_reads();
    super::test_engine(&daemon);
    let document =
        |inbox: &str| serde_json::json!({"spec":{"sender":"project:flotilla/role:checks","inbox":inbox,"relation":"system","body":"wake"}});
    assert!(daemon
        .message_creation_origin("flotilla", &document("project:flotilla/role:undeclared"))
        .await
        .unwrap_err()
        .contains("no declared home"));
    assert!(daemon
        .message_creation_origin("flotilla", &document("project:flotilla/convoy:missing/role:coder"))
        .await
        .unwrap_err()
        .contains("no admitted convoy"));
    let declarations = resources.listed::<flotilla_resources::ConvoyEnsure>();
    declarations
        .create(
            "flotilla",
            &test_meta("waiting-governor"),
            flotilla_resources::ConvoyEnsureSpec::builder()
                .project_ref("flotilla".into())
                .role("governor".into())
                .repositories(Vec::new())
                .build(),
        )
        .await
        .expect("declared role before admission");
    assert_eq!(
        daemon
            .message_creation_origin("flotilla", &document("project:flotilla/role:governor"))
            .await
            .expect("declared absent holder must wait"),
        Some(daemon.node_id().clone())
    );
    // The reviewer is declared at another home and reaches this daemon through that home's log.
    let decided = daemon.decided_store();
    let remote = flotilla_provisioning_testkit::other_home_for(&decided, "remote-holder-home");
    let reviewer = flotilla_resources::ConvoyEnsureSpec::builder()
        .project_ref("flotilla".into())
        .role("reviewer".into())
        .repositories(Vec::new())
        .build();
    remote.definition::<flotilla_resources::ConvoyEnsure>("waiting-reviewer", &reviewer).await;
    remote.replicate_to(&decided);
    assert_eq!(
        daemon
            .message_creation_origin("flotilla", &document("project:flotilla/role:reviewer"))
            .await
            .expect("remote declared absent holder"),
        Some(NodeId::new("remote-holder-home"))
    );
    // A system producer sends as its fleet role, to the crew that replies.
    let original = flotilla_engine_messages_testkit::intent(
        "system:turn-rules",
        "flotilla/c/work/coder",
        flotilla_resources::MessageRelation::System,
        "request",
    );
    designate_fleet(&resources).await;
    install_engine_messages(&daemon).admit("system-request", &original).await.expect("original system request");
    let reply = serde_json::json!({"spec":{"sender":"project:flotilla/convoy:c/role:coder","inbox":"fleet:lab/role:turn-rules","relation":"peer","body":"answer","in_reply_to":"system-request"}});
    assert_eq!(daemon.message_creation_origin("flotilla", &reply).await.expect("system reply home"), Some(daemon.node_id().clone()));
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let finished = super::support::admit(&daemon, "finished", spec.clone(), flotilla_engine_convoys_testkit::single_agent("coder")).await;
    let convoy = resources.keyed::<ResourceConvoy>().get("flotilla", &finished).await.unwrap();
    flotilla_engine_convoys_testkit::land(&daemon.convoy_engine_path(), &convoy).await;
    assert!(daemon.message_creation_origin("flotilla", &document(&coder_inbox(&finished))).await.unwrap_err().contains("terminal convoy"));
    // Its next launch is live, and crews no coder.
    let next = super::support::admit(&daemon, "finished", spec, flotilla_engine_convoys_testkit::single_agent("reviewer")).await;
    assert!(daemon.message_creation_origin("flotilla", &document(&coder_inbox(&next))).await.unwrap_err().contains("undeclared vessel"));
}

// A standing launch (`project:P/convoy:R#n`) is explained with the messages sent to its crew's
// seats, as the crew address spells them.
#[tokio::test(start_paused = true)]
async fn explaining_a_standing_launch_lists_its_crews_messages() {
    let temp = tempfile::tempdir().expect("config directory");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"standing-explain-test\"\n").expect("machine identity");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
            .await;
    let resources = daemon.resource_reads();
    super::test_engine(&daemon);
    designate_fleet(&resources).await;
    let snapshot = flotilla_engine_convoys_testkit::single_agent("coder").workflow_snapshot.expect("workflow");
    let launch = super::support::admit_standing(&daemon, "flotilla", "guide", snapshot).await;
    assert!(flotilla_resources::convoy::engine::split_launch(&launch).is_some(), "{launch} is a numbered launch");
    let seat = flotilla_resources::crew_role_address("flotilla", &launch, "work", "coder");
    let intent = flotilla_engine_messages_testkit::intent("system:turn-rules", &seat, flotilla_resources::MessageRelation::System, "work");
    install_engine_messages(&daemon).admit("to-the-seat", &intent).await.expect("admit");
    let explained = daemon.explain_convoy_internal(Some("flotilla"), &launch).await.expect("explain");
    assert_eq!(explained.messages.iter().map(|message| message.name.as_str()).collect::<Vec<_>>(), ["to-the-seat"]);
}

// A finite launch's seat is spelled from its convoy's snapshot alone: the standing record its
// address might also name is missed by key, and no session is searched for by its labels.
#[tokio::test(start_paused = true)]
async fn a_finite_launchs_seat_is_spelled_without_a_label_search() {
    use flotilla_store::load_metrics::measure;
    let temp = tempfile::tempdir().expect("config directory");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"finite-seat-test\"\n").expect("machine identity");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
            .await;
    let resources = daemon.resource_reads();
    super::test_engine(&daemon);
    designate_fleet(&resources).await;
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let launch = super::support::admit(&daemon, "finite", spec, flotilla_engine_convoys_testkit::single_agent("coder")).await;
    let seat = flotilla_resources::crew_role_address("flotilla", &launch, "work", "coder");
    let intent = flotilla_engine_messages_testkit::intent("system:turn-rules", &seat, flotilla_resources::MessageRelation::System, "work");
    let primitives = install_engine_messages(&daemon);
    primitives.admit("to-the-seat", &intent).await.expect("admit");
    let (spelled, reads) = measure(primitives.seat_messages("flotilla", std::slice::from_ref(&seat), &[])).await;
    let spelled = spelled.expect("seat messages");
    assert_eq!(spelled.iter().map(|read| read.object.spec.receiver.as_str()).collect::<Vec<_>>(), [seat.as_str()]);
    assert_eq!(reads.get("TerminalSession port").map_or(0, |counts| counts.index), 0, "no session label search: {reads:?}");
}

// #3045: sending a message is an interactive request: routing it to the
// receiver's home and admitting it at that home read the same objects however
// many unrelated convoys, holders and messages share the namespace. Daemon
// background tasks share the counted store, so only the request's own task
// is measured. Routing reads an admitted message by its inbox and name, never
// the Message table.
#[tokio::test(start_paused = true)]
async fn message_send_reads_ignore_unrelated_history() {
    use flotilla_resources::MessageRelation;
    use flotilla_store::load_metrics::{measure, ReadCounts};
    async fn send_reads(unrelated: usize) -> (ReadCounts, ReadCounts) {
        let temp = tempfile::tempdir().expect("config directory");
        std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"message-budget-test\"\n").expect("machine identity");
        let daemon =
            InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("local"))
                .await;
        let resources = daemon.resource_reads();
        super::test_engine(&daemon);
        designate_fleet(&resources).await;
        let primitives = install_engine_messages(&daemon);
        let mut receiver = String::new();
        for index in 0..=unrelated {
            let name = if index == 0 { "convoy".to_string() } else { format!("unrelated-{index}") };
            let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
            let launch = super::support::admit(&daemon, &name, spec, flotilla_engine_convoys_testkit::single_agent("coder")).await;
            if index == 0 {
                receiver = launch;
            } else {
                let unrelated = flotilla_engine_messages_testkit::intent(
                    "flotilla/checks",
                    &flotilla_resources::crew_role_address("flotilla", &launch, "work", "coder"),
                    MessageRelation::System,
                    "unrelated",
                );
                primitives.admit(&format!("history-{index}"), &unrelated).await.expect("unrelated message");
            }
        }
        let document = serde_json::json!({
            "apiVersion": "flotilla.work/v1", "kind": "Message", "metadata": {"name": "send"},
            "spec": {"sender": "project:flotilla/role:checks", "inbox": coder_inbox(&receiver), "relation": "system", "body": "checks settled"}
        });
        let action = CommandAction::ResourceApply { namespace: "flotilla".into(), document: document.clone() };
        let (target, routing) = measure(daemon.resolve_command_target(&action, None)).await;
        target.expect("route to the receiver's home");
        let (admitted, admission) = measure(daemon.apply_intent_document("flotilla", document)).await;
        admitted.expect("admit");
        (routing, admission)
    }
    // Routing resolves the receiver's convoy and holder by name and index; admission checks the
    // receiver's pending history and answers with the admitted message's view. Neither reads
    // more for unrelated convoys and their messages.
    let (routing, admission) = send_reads(0).await;
    assert!(!routing.is_empty(), "routing reads the receiver's convoy");
    assert!(routing.values().all(|counts| counts.whole_kind == 0), "routing lists no kind: {routing:?}");
    assert_eq!(admission.get("Message").map_or(0, |counts| counts.whole_kind), 0, "admission lists no messages: {admission:?}");
    assert_eq!(send_reads(40).await, (routing, admission), "reads grow with unrelated history");
}

// #3938: a person sends as the role they hold, so the record names the role; who acted is audit,
// and the admission trace names the principal as given, or that none was named.
#[tokio::test(start_paused = true)]
async fn a_persons_message_traces_its_principal_and_records_its_role() {
    let (logging, lines) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _subscriber = tracing::dispatcher::set_default(&logging);
    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"principal-trace-test\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("test-host"))
            .await;
    let resources = daemon.resource_reads();
    let primitives = install_engine_messages(&daemon);
    designate_fleet(&resources).await;
    // With no project in the message's context, a person sends as the fleet's operator role.
    for (name, principal, traced) in [("from-nobody", "implicit", "none named"), ("from-alice", "alice", "alice")] {
        let mut intent = flotilla_engine_messages_testkit::intent(
            "fleet:lab/role:operator",
            "system:turn-rules",
            flotilla_resources::MessageRelation::Peer,
            "ruling",
        );
        intent.principal = Some(principal.into());
        primitives.admit(name, &intent).await.expect("admitted");
        assert_eq!(stored_sender(&primitives, "system:turn-rules", name).await, "fleet:lab/role:operator", "the record names the role");
        let logged = lines.text();
        assert!(logged.contains(&format!("message.principal=\"{traced}\"")), "{logged}");
    }
}

// A principal the project's charter declares keeps its name: the record names
// the role it holds there, and the crew's view reads that role back as the principal.
#[tokio::test(start_paused = true)]
async fn a_declared_principal_reads_back_under_its_own_name() {
    use flotilla_resources::{MessageRelation, Project, ProjectSpec, RoleDefinition};
    use std::collections::BTreeMap;

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"declared-principal-test\"\n").expect("daemon config");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("test-host"))
            .await;
    let resources = daemon.resource_reads();
    let primitives = install_engine_messages(&daemon);
    designate_fleet(&resources).await;
    let owner = RoleDefinition { principal: Some("principal:alice".into()), ..Default::default() };
    let charter =
        ProjectSpec::builder().display_name("Flotilla".into()).role_definitions(BTreeMap::from([("owner".into(), owner)])).build();
    resources
        .keyed::<Project>()
        .apply("flotilla", flotilla_store::kind_ports::ApplyMeta::of(&test_meta("flotilla")), charter)
        .await
        .expect("project");
    // Alice holds the owner role the charter declares for her in the receiver's project.
    let mut intent =
        flotilla_engine_messages_testkit::intent("project:flotilla/role:owner", "flotilla/gui-approver", MessageRelation::Peer, "approved");
    intent.principal = Some("alice".into());
    primitives.admit("from-alice", &intent).await.expect("admitted");
    assert_eq!(
        stored_sender(&primitives, "flotilla/gui-approver", "from-alice").await,
        "project:flotilla/role:owner",
        "the record names the role"
    );
    let viewed = primitives.view_to("flotilla", "flotilla/gui-approver", "from-alice").await.expect("crew view").expect("the crew's view");
    assert_eq!(viewed.object.spec.sender, "principal:alice");
}

/// The sender the engine record of `record`, admitted to `receiver` and still pending, names.
async fn stored_sender(primitives: &flotilla_engine_messages::MessagePrimitives, receiver: &str, record: &str) -> String {
    let inbox = primitives.inbox_for("flotilla", receiver).await.expect("the receiver's inbox");
    let (id, _) = primitives.locate_in(&inbox, record).expect("locate").expect("stored");
    let pending = primitives.pending_in(&inbox).expect("pending");
    let (_, stored) = pending.into_iter().find(|(_, message)| message.name() == id).expect("pending");
    stored.spec().sender.to_string()
}

// A gate on the engine path reads this home's observed issue as fresh: its values are confirmed
// when read, so the condition holds. It judges freshness by the issue observer's window.
#[tokio::test(start_paused = true)]
async fn engine_conditions_read_this_homes_observations_as_fresh() {
    use flotilla_resources::{Issue, IssueSpec, IssueStatus, Observation, ObservedIssueState, ThreeValue};
    let temp = tempfile::tempdir().expect("config directory");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"condition-test\"\n").expect("machine identity");
    let daemon =
        InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new("test-host"))
            .await;
    let resources = daemon.resource_reads();
    let primitives = install_engine_messages(&daemon);
    let address = flotilla_resources::address::stored_issue_address("github.com", "team/repo", 1, &[]).expect("issue address");
    let name = flotilla_resources::address::record_name(&address).expect("record name");
    let issues = resources.listed::<Issue>();
    let issue = issues
        .create(
            "flotilla",
            &test_meta(&name),
            IssueSpec::builder()
                .service("github.com".into())
                .scope("team/repo".into())
                .number(1)
                .observing_authority("test-host".into())
                .build(),
        )
        .await
        .expect("issue");
    let condition = flotilla_address::Condition::resolve(&format!("{address} .state == \"closed\""), &flotilla_address::BuiltinForges)
        .expect("condition");
    let observed = flotilla_resources::clock::now();
    let status = IssueStatus {
        title: Default::default(),
        assignees: Default::default(),
        state: Observation::known(ObservedIssueState::Closed, observed),
        labels: Observation::known(Vec::new(), observed),
        updated_at: Observation::known(observed, observed),
    };
    issues.set_status("flotilla", &name, &issue.metadata.resource_version, &status).await.expect("observed");
    assert_eq!(primitives.conditions().value("flotilla", &condition).await.expect("value"), ThreeValue::True);
    assert_eq!(primitives.observation_staleness(), daemon.crew.message_observation_staleness(), "the observers' windows");
}

/// A daemon over a fresh config directory, with its machine identity named `machine`.
async fn named_daemon(temp: &tempfile::TempDir, machine: &str) -> Arc<InProcessDaemon> {
    std::fs::write(temp.path().join("daemon.toml"), format!("machine_id = \"{machine}\"\n")).expect("machine identity");
    InProcessDaemon::new(Vec::new(), Arc::new(ConfigStore::with_base(temp.path())), fake_discovery(false), HostName::new(machine)).await
}

/// A convoy start with no starter.
fn start() -> flotilla_protocol::Command {
    let intent = flotilla_protocol::ConvoyStartIntent::builder()
        .project_ref("flotilla".into())
        .name("child".into())
        .branch("test/child".into())
        .placement_policy("anywhere".into())
        .build();
    flotilla_protocol::Command::builder().action(CommandAction::ConvoyStart { intent: Box::new(intent) }).build()
}

fn started_by(command: &flotilla_protocol::Command) -> Option<flotilla_protocol::StartedBy> {
    let CommandAction::ConvoyStart { intent } = &command.action else { panic!("a start: {command:?}") };
    intent.started_by.clone()
}

// Behaviour (#4959): a start a crew asks for on one host and the host forwards whole to the
// project's home, as the verb route forwards `convoy.start`, records the crew's session there,
// though the home does not hold it. The calling host reads the crew's session into the caller
// it forwards; the home takes that starter only from a host. A crew calling the home itself
// cannot name its own, and a crew whose session the calling host does not hold records none.
#[tokio::test(start_paused = true)]
async fn a_forwarded_crew_caller_carries_the_starter_its_host_read() {
    use flotilla_protocol::{CallerCrew, CallerHost, CommandCaller, PrincipalRef};
    let (calling_dir, home_dir) = (tempfile::tempdir().expect("config"), tempfile::tempdir().expect("config"));
    let (calling, home) = (named_daemon(&calling_dir, "calling").await, named_daemon(&home_dir, "home").await);
    let primitives = calling.message_primitives();
    let sessions = primitives.sessions();
    let at = flotilla_schema::Timestamp(0);
    sessions.ensure("governor#1", flotilla_engine_messages_testkit::agent_session_request(), at).expect("the crew's session");
    sessions.identify("governor#1", "claude-code", "thread-1", at).expect("identified");
    let crew = |crew_id: &str| CommandCaller {
        principal_ref: PrincipalRef { namespace: "flotilla".into(), name: "crew".into() },
        process: None,
        crew: Some(
            CallerCrew::builder()
                .namespace("flotilla".into())
                .convoy("governor".into())
                .vessel("work".into())
                .role("governor".into())
                .crew_id(crew_id.into())
                .build(),
        ),
        host: None,
        via: None,
        session: None,
    };
    let forwarded = |caller: CommandCaller| CommandCaller {
        host: Some(CallerHost { name: "calling".into(), instance: "calling-instance".into() }),
        ..caller
    };

    let on_behalf_of = calling.on_behalf_of(&crew("governor#1")).await;
    let read = on_behalf_of.crew.as_ref().and_then(|crew| crew.started_by.clone()).expect("the calling host read the crew's session");
    assert_eq!((read.harness.as_str(), read.thread.as_str()), ("claude-code", "thread-1"));
    let recorded = home.with_starter(start(), Some(&forwarded(on_behalf_of.clone()))).await;
    assert_eq!(started_by(&recorded), Some(read.clone()), "the home records the starter the calling host read");

    assert_eq!(started_by(&home.with_starter(start(), Some(&on_behalf_of)).await), None, "a crew's own claim is not taken");
    let unheld = calling.on_behalf_of(&crew("unknown#1")).await;
    assert_eq!(started_by(&home.with_starter(start(), Some(&forwarded(unheld))).await), None, "no session held, no starter");
    // A host's caller, forwarded on, keeps what that host read: this host does not hold its session.
    let mut relayed = forwarded(crew("unknown#1"));
    relayed.crew.as_mut().expect("crew").started_by = Some(read.clone());
    let relayed = calling.on_behalf_of(&relayed).await;
    assert_eq!(relayed.crew.and_then(|crew| crew.started_by), Some(read), "a host's read is kept");
}
