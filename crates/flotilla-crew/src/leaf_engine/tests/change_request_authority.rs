use std::collections::BTreeSet;

use flotilla_change_request::observation;
use flotilla_resources::Forge;

use super::*;

#[tokio::test(start_paused = true)]
async fn authority_reconciler_wakes_from_replicated_checkout_and_change_request() {
    let home = EngineHome::open("flotilla", "authority-root");
    let remote = EngineHome::open("flotilla", "remote-root");
    let repo_ref = RepositoryKey("repo".to_string());
    let spec = ConvoySpec::builder()
        .project_ref("flotilla".into())
        .workflow_ref("workflow".to_string())
        .r#ref("feature/reconciler-wake".to_string())
        .repositories(vec![ConvoyRepositorySpec::builder()
            .url("https://github.com/flotilla-org/flotilla".to_string())
            .repo_ref(repo_ref.clone())
            .source_ref("feature/reconciler-wake".to_string())
            .target_ref("main".to_string())
            .workspace_slug("flotilla".to_string())
            .subpaths(Vec::new())
            .build()])
        // A view's works carry no placement, so the checkout a convoy expects is one it adopts.
        .adopted_checkout_refs(BTreeMap::from([(repo_ref.clone(), "remote-checkout".to_string())]))
        .build();
    // The authority's launch, its work done: Landing.
    let cross_host = landing_launch(&home, "cross-host", spec, ExitDeclaration::standard_table()).await;
    let convoys = home.listed::<Convoy>();

    // The remote host's checkout, which it holds for the authority's launch, inspected there: not
    // landed, its branch associated with change request 1364. The remote's log reaches the
    // authority as a peer's does (#3108).
    flotilla_provisioning_testkit::replicate_home(home.service(), "authority-root", remote.service());
    let remote_checkouts = &remote.fixture().checkouts;
    let launch = remote_checkouts.put_ready(
        "remote-checkout",
        &CheckoutSpec::Observed(ObservedCheckoutSpec {
            r#ref: "feature/reconciler-wake".to_string(),
            path: "/remote/checkout".to_string(),
            repo_ref,
            host_ref: "remote".to_string(),
            is_main: false,
        }),
        Some(&flotilla_resources::checkout_records::CheckoutHolder::Convoy(cross_host.clone())),
    );
    let inspection =
        flotilla_resources::checkout_records::Inspection { landed: Some(false), change_request: Some(1364), ..Default::default() };
    use flotilla_resources::checkout_records::CheckoutRecords as _;
    remote_checkouts.checkouts.inspected(&launch, inspection).expect("record remote checkout CR evidence");
    flotilla_provisioning_testkit::replicate_home(remote.service(), "remote-root", home.service());

    let remote_records = remote.keyed::<ChangeRequest>();
    let record_name = cr_name("github.com", "flotilla-org/flotilla", 1364);
    let record = remote_records
        .create(
            "flotilla",
            &InputMeta::builder().name(record_name).build(),
            flotilla_resources::ChangeRequestSpec::builder()
                .service("github.com".to_string())
                .scope("flotilla-org/flotilla".to_string())
                .number(1364)
                .observing_authority("remote-root".to_string())
                .build(),
        )
        .await
        .expect("create remote CR record");
    // The remote host observes the change request, open while the checkout works on it and then
    // merged, and replicates each observation to the authority.
    let publish = |state: flotilla_resources::ObservedChangeRequestState| {
        let (remote_records, remote, home, name) = (remote_records.clone(), &remote, &home, record.metadata.name.clone());
        async move {
            let observed_at = flotilla_resources::clock::now();
            let current = remote_records.get("flotilla", &name).await.expect("remote CR");
            remote_records
                .set_status(
                    "flotilla",
                    &name,
                    &current.metadata.resource_version,
                    &flotilla_resources::ChangeRequestStatus {
                        failing_checks: Vec::new(),
                        web_url: Default::default(),
                        title: Default::default(),
                        author: Default::default(),
                        review_decision: Default::default(),
                        review_requested_from_owner: Default::default(),
                        state: flotilla_resources::Observation::known(state, observed_at),
                        head_sha: flotilla_resources::Observation::known("abc".to_string(), observed_at),
                        checks: flotilla_resources::Observation::known(flotilla_resources::ObservedChecks::Pass, observed_at),
                        review: flotilla_resources::ChangeRequestReviewObservation {
                            actionable_at_head: flotilla_resources::Observation::known(false, observed_at),
                        },
                        mergeable: flotilla_resources::Observation::known(flotilla_resources::ObservedMergeability::Mergeable, observed_at),
                    },
                )
                .await
                .expect("publish remote CR state");
            flotilla_provisioning_testkit::replicate_home(remote.service(), "remote-root", home.service());
        }
    };
    publish(flotilla_resources::ObservedChangeRequestState::Open).await;

    let (event_tx, _) = broadcast::channel(16);
    let cadence = flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default();
    let refresher = refresher_at(&home, Arc::new(UnavailableChangeRequests), cadence);
    let table = engine_table(&home, broadcast_test_sink(event_tx), refresher);
    let controller = convoy_controller(&home, &table, Some(cadence.stale_after));
    // The checkout's inspection names the open change request: the convoy produces it.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let status = convoys.get("flotilla", &cross_host).await.expect("convoy").status.expect("status");
            if status.produces_any(|subject| subject.id == "1364") {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("authority engine must discover the change request from the checkout's inspection");
    publish(flotilla_resources::ObservedChangeRequestState::Merged).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if convoys.get("flotilla", &cross_host).await.expect("convoy").status.expect("status").phase == ConvoyPhase::Landed {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("authority engine must land from replicated checkout and CR evidence");
    controller.abort();
}

#[tokio::test(start_paused = true)]
async fn replayed_real_merge_observation_unblocks_wait_and_releases_demand() {
    let (_, home) = engine_backend().await;
    let (event_tx, _) = broadcast::channel(16);
    // The recording drives the extracted GitHub observation source through the leaf engine.
    let fixture = format!("{}/src/leaf_engine/fixtures/cr_observation_merge.yaml", env!("CARGO_MANIFEST_DIR"));
    let session = Session::replaying(fixture, Masks::new());
    let source = Arc::new(observation::GhChangeRequestObservationSource::new(test_runner(&session)));
    let cadence = flotilla_observation::change_request_observer::ChangeRequestRefreshCadence {
        state: Duration::from_secs(60),
        checks_pending: Duration::from_secs(5),
        freshness_demanded: Duration::from_secs(2),
        stale_after: Duration::from_secs(120),
    };
    let refresher = refresher_at(&home, source, cadence);
    let table = served_table(&home, broadcast_test_sink(event_tx.clone()), refresher.clone());
    let connection_id = uuid::Uuid::new_v4();
    let mut events = event_tx.subscribe();
    let request = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![leaf(
            LeafAddress::ChangeRequest { service: "github.com".to_string(), scope: "flotilla-org/flotilla".to_string(), number: 1363 },
            ".state",
            "merged",
        )],
        freshness_demand: None,
    };
    let subscription_id = table.subscribe_wait(connection_id, request).await.expect("subscribe CR wait");
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    tokio::time::advance(Duration::from_secs(60)).await;
    let fire = receive_fire(&mut events, subscription_id).await;
    assert_eq!(fire.value, "merged");
    assert_eq!(refresher.active_demands().await, 0, "fired wait must stop polling");
    session.finish();
}

#[tokio::test(start_paused = true)]
async fn unsubscribe_stops_change_request_observation_and_freshness_tightens_cadence() {
    let (surface, home) = engine_backend().await;
    let (event_tx, _) = broadcast::channel(16);
    let calls = Arc::new(AtomicUsize::new(0));
    let source = Arc::new(CountingChangeRequests { calls: Arc::clone(&calls) });
    let cadence = flotilla_observation::change_request_observer::ChangeRequestRefreshCadence {
        state: Duration::from_secs(60),
        checks_pending: Duration::from_secs(20),
        freshness_demanded: Duration::from_secs(5),
        stale_after: Duration::from_secs(120),
    };
    let refresher = refresher_at(&home, source, cadence);
    let table = served_table(&home, broadcast_test_sink(event_tx), refresher.clone());
    let connection_id = uuid::Uuid::new_v4();
    let request = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![leaf(
            LeafAddress::ChangeRequest { service: "github.com".to_string(), scope: "flotilla-org/flotilla".to_string(), number: 1364 },
            ".state",
            "merged",
        )],
        freshness_demand: Some(flotilla_resources::clock::now()),
    };
    table.subscribe_wait(connection_id, request).await.expect("subscribe CR wait");
    until("the observer reads the forge", async || calls.load(Ordering::SeqCst) >= 1).await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        surface.listed::<ChangeRequest>().local("flotilla").await.expect("list demanded CR").len(),
        1,
        "subscription must materialize its individually bound subject"
    );
    tokio::time::advance(Duration::from_secs(5)).await;
    until("the freshness demand reads again", async || calls.load(Ordering::SeqCst) >= 2).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2, "freshness demand must use tighter cadence");

    table.unsubscribe_connection(connection_id).await;
    assert_eq!(refresher.active_demands().await, 0);
    assert!(
        surface.listed::<ChangeRequest>().local("flotilla").await.expect("list released CRs").is_empty(),
        "last unsubscribe must garbage collect the observed record"
    );
    let stopped_at = calls.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_secs(300)).await;
    tokio::task::yield_now().await;
    assert_eq!(calls.load(Ordering::SeqCst), stopped_at, "no subscribers means no polling");
}

#[tokio::test(start_paused = true)]
async fn replica_reading_evaluator_fires_from_authority_change_request_record() {
    let authority = EngineHome::open("flotilla", "feta-root");
    let subject =
        LeafAddress::ChangeRequest { service: "github.com".to_string(), scope: "flotilla-org/flotilla".to_string(), number: 1365 };
    let name = cr_name("github.com", "flotilla-org/flotilla", 1365);
    let records = authority.keyed::<ChangeRequest>();
    let created = records
        .create(
            "flotilla",
            &InputMeta::builder().name(name).build(),
            flotilla_resources::ChangeRequestSpec::builder()
                .service("github.com".to_string())
                .scope("flotilla-org/flotilla".to_string())
                .number(1365)
                .observing_authority("feta".to_string())
                .build(),
        )
        .await
        .expect("create authority CR");
    let observed_at = flotilla_resources::clock::now();
    records
        .set_status(
            "flotilla",
            &created.metadata.name,
            &created.metadata.resource_version,
            &flotilla_resources::ChangeRequestStatus {
                failing_checks: Vec::new(),
                web_url: Default::default(),
                title: Default::default(),
                author: Default::default(),
                review_decision: Default::default(),
                review_requested_from_owner: Default::default(),
                state: flotilla_resources::Observation::known(flotilla_resources::ObservedChangeRequestState::Merged, observed_at),
                head_sha: flotilla_resources::Observation::known("abc".to_string(), observed_at),
                checks: flotilla_resources::Observation::known(flotilla_resources::ObservedChecks::Pass, observed_at),
                review: flotilla_resources::ChangeRequestReviewObservation {
                    actionable_at_head: flotilla_resources::Observation::known(false, observed_at),
                },
                mergeable: flotilla_resources::Observation::known(flotilla_resources::ObservedMergeability::Mergeable, observed_at),
            },
        )
        .await
        .expect("publish authority CR");

    let reader = EngineHome::open("flotilla", "kiwi");
    flotilla_provisioning_testkit::replicate_home(authority.service(), "feta-root", reader.service());
    let calls = Arc::new(AtomicUsize::new(0));
    let refresher = refresher_at(
        &reader,
        Arc::new(CountingChangeRequests { calls: Arc::clone(&calls) }),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    let (event_tx, _) = broadcast::channel(16);
    let table = served_table(&reader, broadcast_test_sink(event_tx.clone()), refresher);
    let mut events = event_tx.subscribe();
    let subscription_id = table
        .subscribe_wait(
            uuid::Uuid::new_v4(),
            WaitSubscriptionRequest {
                namespace: "flotilla".to_string(),
                leaves: vec![leaf(subject, ".state", "merged")],
                freshness_demand: None,
            },
        )
        .await
        .expect("subscribe replica CR");
    assert_eq!(receive_fire(&mut events, subscription_id).await.value, "merged");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "replica reader must not become a second observing authority");
}

#[tokio::test(start_paused = true)]
async fn observed_issue_change_fires_wait_leaf() {
    let (surface, home) = engine_backend().await;
    let (event_tx, mut events) = broadcast::channel(16);
    let refresher = refresher_at(
        &home,
        Arc::new(UnavailableChangeRequests),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    let table = served_table(&home, broadcast_test_sink(event_tx), refresher);
    let connection = uuid::Uuid::new_v4();
    let leaf: Leaf = "issue/github.com/flotilla-org/flotilla/2052 .state == closed".parse().expect("issue leaf");
    table
        .subscribe_wait(
            connection,
            WaitSubscriptionRequest { namespace: "flotilla".into(), leaves: vec![leaf.clone()], freshness_demand: None },
        )
        .await
        .expect("subscribe issue");
    let name = flotilla_resources::address::record_name(
        &flotilla_resources::address::stored_issue_address("github.com", "flotilla-org/flotilla", 2052, &[]).expect("issue address"),
    )
    .expect("record name");
    let records = surface.listed::<Issue>();
    // The demand writes no record; the observer writes it on its first observation.
    let created = records
        .create(
            "flotilla",
            &InputMeta::builder().name(name.clone()).build(),
            flotilla_resources::IssueSpec::builder()
                .service("github.com".into())
                .scope("flotilla-org/flotilla".into())
                .number(2052)
                .observing_authority("test-host".into())
                .build(),
        )
        .await
        .expect("observed issue record");
    let now = flotilla_resources::clock::now();
    let status = flotilla_resources::IssueStatus {
        title: Default::default(),
        assignees: Default::default(),
        state: flotilla_resources::Observation::known(flotilla_resources::ObservedIssueState::Open, now),
        labels: flotilla_resources::Observation::known(vec!["ready".into()], now),
        updated_at: flotilla_resources::Observation::known(now, now),
    };
    let opened = records.set_status("flotilla", &name, &created.metadata.resource_version, &status).await.expect("open issue");
    let closed = flotilla_resources::IssueStatus {
        title: Default::default(),
        assignees: Default::default(),
        state: flotilla_resources::Observation::known(flotilla_resources::ObservedIssueState::Closed, flotilla_resources::clock::now()),
        ..status
    };
    records.set_status("flotilla", &name, &opened.metadata.resource_version, &closed).await.expect("close issue");
    let fired = tokio::time::timeout(Duration::from_secs(2), events.recv()).await.expect("issue leaf fired").expect("event");
    assert!(matches!(fired, DaemonEvent::LeafFired(fire) if fire.leaf == leaf && fire.value == "closed"));
    table.unsubscribe_connection(connection).await;
}

#[tokio::test(start_paused = true)]
async fn issue_leaf_uses_issue_refresher_staleness() {
    let (surface, home) = engine_backend().await;
    let records = surface.listed::<Issue>();
    let name = flotilla_resources::address::record_name(
        &flotilla_resources::address::stored_issue_address("github.com", "flotilla-org/flotilla", 2052, &[]).expect("issue address"),
    )
    .expect("record name");
    let created = records
        .create(
            "flotilla",
            &InputMeta::builder().name(name.clone()).build(),
            flotilla_resources::IssueSpec::builder()
                .service("github.com".into())
                .scope("flotilla-org/flotilla".into())
                .number(2052)
                .observing_authority("test-host".into())
                .build(),
        )
        .await
        .expect("issue");
    let old = flotilla_resources::clock::now();
    let stale = flotilla_resources::IssueStatus {
        title: Default::default(),
        assignees: Default::default(),
        state: flotilla_resources::Observation::known(flotilla_resources::ObservedIssueState::Closed, old),
        labels: flotilla_resources::Observation::known(vec![], old),
        updated_at: flotilla_resources::Observation::known(old, old),
    };
    let created = records.set_status("flotilla", &name, &created.metadata.resource_version, &stale).await.expect("stale issue");
    // An observation is stamped as it is written: five seconds on, it is stale.
    tokio::time::advance(Duration::from_secs(5)).await;
    let (event_tx, mut events) = broadcast::channel(16);
    let change_requests = refresher_at(
        &home,
        Arc::new(UnavailableChangeRequests),
        flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default(),
    );
    let issues = IssueRefresher::new(
        home.issue_reads(),
        "test-host".into(),
        Arc::new(UnavailableIssues),
        IssueRefreshCadence {
            state: Duration::from_secs(90),
            freshness_demanded: Duration::from_secs(10),
            stale_after: Duration::from_secs(1),
        },
    );
    let table = LeafSubscriptionTable::with_issues(
        home.leaf_reads(),
        broadcast_test_sink(event_tx),
        change_requests,
        issues,
        agent_reads(),
        detached_engines(),
    );
    let connection = uuid::Uuid::new_v4();
    table
        .subscribe_wait(
            connection,
            WaitSubscriptionRequest {
                namespace: "flotilla".into(),
                leaves: vec!["issue/github.com/flotilla-org/flotilla/2052 .state == closed".parse().expect("leaf")],
                freshness_demand: None,
            },
        )
        .await
        .expect("subscribe");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), events.recv()).await.is_err(),
        "stale issue must not fire under issue cadence"
    );
    let now = flotilla_resources::clock::now();
    records
        .set_status(
            "flotilla",
            &name,
            &created.metadata.resource_version,
            &flotilla_resources::IssueStatus {
                title: Default::default(),
                assignees: Default::default(),
                state: flotilla_resources::Observation::known(flotilla_resources::ObservedIssueState::Closed, now),
                labels: flotilla_resources::Observation::known(vec![], now),
                updated_at: flotilla_resources::Observation::known(now, now),
            },
        )
        .await
        .expect("fresh issue");
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(2), events.recv()).await.expect("fire").expect("event"),
        DaemonEvent::LeafFired(_)
    ));
    table.unsubscribe_connection(connection).await;
}

// #3351: a wait on a change request addressed from a repository URL with
// capitals reads the record the observer writes. GitHub looks owners and
// repositories up case-insensitively, so both spellings name one change
// request and therefore one record (ADR 0066 §3).
#[tokio::test(start_paused = true)]
async fn mixed_case_repository_leaf_reads_the_record_the_observer_writes() {
    let (_, home) = engine_backend().await;
    let (event_tx, _) = broadcast::channel(16);
    let source = Arc::new(ControlledChangeRequests { merged: AtomicBool::new(true) });
    let refresher = refresher_at(&home, source, flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default());
    let table = served_table(&home, broadcast_test_sink(event_tx.clone()), refresher);
    let mut events = event_tx.subscribe();
    // The capitalised spelling earlier generations wrote for that URL.
    let address =
        flotilla_protocol::LeafAddress::ChangeRequest { service: "github.com".into(), scope: "Flotilla-Org/Flotilla".into(), number: 3351 };
    let request = WaitSubscriptionRequest {
        namespace: "flotilla".to_string(),
        leaves: vec![leaf(address, ".state", "merged")],
        freshness_demand: None,
    };
    let subscription_id = table.subscribe_wait(uuid::Uuid::new_v4(), request).await.expect("subscribe CR wait");

    assert_eq!(receive_fire(&mut events, subscription_id).await.value, "merged");
}

/// Boundary fake for the forge read: records each key it is asked to observe.
#[derive(Default)]
struct RecordingChangeRequests {
    keys: std::sync::Mutex<Vec<ChangeRequestKey>>,
}

#[async_trait]
impl observation::ChangeRequestObservationSource for RecordingChangeRequests {
    async fn observe(&self, subject: &ChangeRequestKey) -> Result<flotilla_resources::ChangeRequestStatus, ObservationError> {
        self.keys.lock().expect("record observed key").push(subject.clone());
        ControlledChangeRequests { merged: AtomicBool::new(true) }.observe(subject).await
    }
}

// #3359: the observer's key is the change request's Address, so a forge-id
// spelling and a host spelling of one change request on a declared Forge are
// one observation subject; both waits read its one record.
#[tokio::test(start_paused = true)]
async fn host_and_forge_id_spellings_are_one_observation_subject() {
    let (surface, home) = engine_backend().await;
    let lab = flotilla_resources::ForgeSpec::builder()
        .forge_id("lab".into())
        .kind(flotilla_resources::ForgeKind::Forgejo)
        .hosts(BTreeSet::from(["forgejo.lab.example".into()]))
        .https_url("https://forgejo.lab.example".into())
        .git_ssh_host("forgejo.lab.example".into())
        .build();
    surface.keyed::<Forge>().create("flotilla", &InputMeta::builder().name("lab".into()).build(), lab).await.expect("Forge");
    let (event_tx, _) = broadcast::channel(16);
    let source = Arc::new(RecordingChangeRequests::default());
    let refresher =
        refresher_at(&home, source.clone(), flotilla_observation::change_request_observer::ChangeRequestRefreshCadence::default());
    let table = served_table(&home, broadcast_test_sink(event_tx.clone()), refresher);
    let mut events = event_tx.subscribe();
    let mut fired = Vec::new();
    for (service, scope) in [("lab", "Team/Repo"), ("forgejo.lab.example", "team/repo")] {
        let address = LeafAddress::ChangeRequest { service: service.to_string(), scope: scope.to_string(), number: 7 };
        let request = WaitSubscriptionRequest {
            namespace: "flotilla".to_string(),
            leaves: vec![leaf(address, ".state", "merged")],
            freshness_demand: None,
        };
        let subscription_id = table.subscribe_wait(uuid::Uuid::new_v4(), request).await.expect("subscribe CR wait");
        fired.push(receive_fire(&mut events, subscription_id).await.value);
    }

    assert_eq!(fired, ["merged", "merged"]);
    let keys = source.keys.lock().expect("observed keys").iter().map(|key| key.address().to_string()).collect::<BTreeSet<_>>();
    assert_eq!(keys, BTreeSet::from(["forge:lab/repo:team%2Frepo/cr:7".to_string()]));
}
