use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use flotilla_config::ConfigStore;
use flotilla_protocol::HostName;
use flotilla_resources::{ConvoySpec, Project, ProjectSpec};

use super::support::{test_meta, SuspendedBoardProvider};
use crate::in_process::InProcessDaemon;
use crate::testkits::discovery::{fake_discovery_with_provider_set, FakeDiscoveryProviders};

// Tracker boundary: deliberately suspend native forge observations so the board
// scenario can prove interactive reads never wait for remote work.
#[tokio::test(start_paused = true)]
async fn dispatch_board_reads_projection_without_waiting_for_forge() {
    use flotilla_resources::{DispatchQueueEntry, ProjectStatus};
    let temp = tempfile::tempdir().expect("config");
    std::fs::write(temp.path().join("daemon.toml"), "machine_id = \"dispatch-board-test\"\n").expect("daemon config");
    let source = flotilla_protocol::IssueSource { service: "https://github.com".into(), scope: "org/large".into() };
    let provider = Arc::new(SuspendedBoardProvider {
        calls: AtomicUsize::new(0),
        issue_calls: AtomicUsize::new(0),
        release: tokio::sync::Semaphore::new(0),
    });
    let daemon = InProcessDaemon::new(
        Vec::new(),
        Arc::new(ConfigStore::with_base(temp.path())),
        fake_discovery_with_provider_set(FakeDiscoveryProviders::default().with_issue_tracker(provider.clone())),
        HostName::new("test-host"),
    )
    .await;
    let resources = daemon.resource_reads();
    // The engine's readings, which a running daemon always has.
    super::test_engine(&daemon);
    let projects = resources.listed::<Project>();
    let mut binding = flotilla_resources::IssueSourceBindingSpec::from(source.clone());
    binding.alias = Some("large".into());
    let now = flotilla_resources::clock::now();
    for name in ["large", "shared"] {
        projects
            .create(
                "flotilla",
                &test_meta(name),
                ProjectSpec::builder()
                    .display_name(name.to_string())
                    .issue_source_bindings(vec![binding.clone()])
                    .dispatch_policy(
                        flotilla_resources::DispatchPolicy::builder()
                            .missions(vec![flotilla_resources::DispatchMission::builder()
                                .name("routine".into())
                                .attributes(flotilla_protocol::MissionAttributes {
                                    priority: flotilla_protocol::Priority::Low,
                                    weight: 2.0.try_into().expect("weight"),
                                })
                                .build()])
                            .build(),
                    )
                    .build(),
            )
            .await
            .expect("project");
        let project = projects.get("flotilla", name).await.expect("current project");
        projects
            .set_status(
                "flotilla",
                name,
                &project.metadata.resource_version,
                &ProjectStatus {
                    dispatch_queue: (0..3)
                        .map(|id| DispatchQueueEntry {
                            score: None,
                            issue: flotilla_protocol::IssueRef { source: source.clone(), id: id.to_string() },
                            title: format!("Issue {id}"),
                            issue_as_of: now,
                            ready_observed_at: now,
                            observed_at: now,
                            provenance: "test".into(),
                        })
                        .collect(),
                    ..Default::default()
                },
            )
            .await
            .expect("readiness projection");
    }
    for id in 0..3 {
        super::support::admit(
            &daemon,
            &format!("convoy-{id}"),
            ConvoySpec::builder().workflow_ref("workflow".to_string()).project_ref("large".to_string()).build(),
            flotilla_engine_convoys_testkit::single_agent("coder"),
        )
        .await;
    }
    let cold =
        tokio::time::timeout(Duration::from_secs(1), daemon.dispatch_board_projection().await.dispatch_board_internal(Some("large")))
            .await
            .expect("interactive read must not wait for forge");
    assert!(cold.expect_err("cold facts fail closed").contains("initial observation"));
    // Background warming and another Project must share the same source flight.
    assert!(daemon.refresh_dispatch_boards_internal().await.is_err());
    tokio::time::timeout(Duration::from_secs(1), async {
        while provider.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("background fetch started");
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    provider.release.add_permits(1);
    let board = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            if let Ok(board) = daemon.dispatch_board_projection().await.dispatch_board_internal(Some("large")).await {
                break board;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("observation published");
    assert_eq!(board.readiness.entries.len(), 3);
    assert_eq!(board.repositories.len(), 1);
    assert_eq!(board.repositories[0].issues.len(), 3);
    assert_eq!(board.repositories[0].pull_requests.len(), 3);
    assert_eq!(
        daemon.dispatch_board_projection().await.dispatch_board_internal(None).await.expect("shared board").readiness.entries.len(),
        6
    );
    assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
    // A complete board never silently omits a selected cold source, while a
    // healthy Project remains available independently of that other source.
    let mut cold_binding = binding;
    cold_binding.source.scope = "org/cold".into();
    cold_binding.alias = Some("cold".into());
    projects
        .create(
            "flotilla",
            &test_meta("cold"),
            ProjectSpec::builder().display_name("Cold".to_string()).issue_source_bindings(vec![cold_binding]).build(),
        )
        .await
        .expect("cold project");
    assert!(daemon
        .dispatch_board_projection()
        .await
        .dispatch_board_internal(None)
        .await
        .expect_err("complete source board")
        .contains("initial observation"));
    assert_eq!(
        daemon.dispatch_board_projection().await.dispatch_board_internal(Some("large")).await.expect("healthy project").repositories[0]
            .issues
            .len(),
        3
    );
    // #2842: every board read above is served from the one bulk observation,
    // never from per-issue forge calls.
    assert_eq!(provider.issue_calls.load(Ordering::SeqCst), 0, "board reads must not make per-issue forge calls");
    // #2860: overlapping Projects read each cached source once per pass,
    // share the immutable observation, and isolate cold/broken bindings.
    let shared_spec = projects.get("flotilla", "large").await.expect("large project").spec;
    for id in 0..20 {
        projects.create("flotilla", &test_meta(&format!("overlap-{id}")), shared_spec.clone()).await.expect("overlap");
    }
    let mut broken = shared_spec.clone();
    broken.repositories = vec![flotilla_resources::ProjectRepositorySpec {
        charter_store: None,
        repo: flotilla_resources::RepositoryKey("missing".into()),
        alias: None,
        roles: Default::default(),
        subpath: None,
        subpaths: Vec::new(),
        default_branch: None,
    }];
    projects.create("flotilla", &test_meta("broken"), broken).await.expect("broken binding");
    let inventory = projects.local("flotilla").await.expect("projects");
    let running = daemon.dispatch_board_projection().await.running_issues(&inventory).await.expect("running issues");
    let inputs = daemon.collect_dispatch_board_inputs(&inventory, running).await.expect("pass inputs");
    assert!(inputs["cold"].is_err());
    assert!(inputs["broken"].is_err());
    let shared = &inputs["large"].as_ref().expect("large scope").1[0].1;
    for id in 0..20 {
        let overlapping = &inputs[&format!("overlap-{id}")].as_ref().expect("overlap scope").1[0].1;
        assert!(Arc::ptr_eq(shared, overlapping));
    }
    // #3313: convoy explain uses the shared warm board and live accounting,
    // exposes a ticket override, and never waits on a remote observation.
    let explained = super::support::admit(
        &daemon,
        "convoy-explained",
        ConvoySpec::builder()
            .workflow_ref("workflow".into())
            .project_ref("large".into())
            .role("explained".into())
            .build()
            .with_subjects(
                vec![flotilla_resources::ConvoyIssue {
                    reference: flotilla_protocol::IssueRef { source: source.clone(), id: "0".into() },
                    repository_ref: None,
                    snapshot: flotilla_resources::IssueSnapshot {
                        title: "Urgent".into(),
                        body: None,
                        state: flotilla_protocol::IssueState::Open,
                        labels: vec!["priority:urgent".into()],
                        as_of: now,
                    },
                }],
                None,
            )
            .expect("subjects"),
        flotilla_engine_convoys_testkit::single_agent("coder"),
    )
    .await;
    // A live convoy's score is independent of whether its address is a record name or its role
    // under its project.
    for address in [explained.as_str(), "explained@large"] {
        let explanation = tokio::time::timeout(Duration::from_secs(1), daemon.explain_convoy_internal(Some("flotilla"), address))
            .await
            .expect("explain stays local")
            .expect("explanation");
        assert_eq!(explanation.convoy, address);
        assert_eq!(explanation.dispatch_score_error, None);
        let score = &explanation.dispatch_scores["https://github.com/org/large#0"];
        assert_eq!(score.attributes.priority, flotilla_protocol::Priority::Urgent);
        assert_eq!(score.attribute_sources["priority"], "ticket_label");
        assert_eq!(f64::from(score.attributes.weight), 2.0);
        assert_eq!(score.mission_active_crews, 1);
        assert_eq!(score.project_active_crews, 4);
    }
}
