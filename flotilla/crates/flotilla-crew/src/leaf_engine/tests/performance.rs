use super::*;

fn observed_request(state: flotilla_resources::ObservedChangeRequestState, at: DateTime<Utc>) -> flotilla_resources::ChangeRequestStatus {
    flotilla_resources::ChangeRequestStatus {
        failing_checks: Vec::new(),
        title: Default::default(),
        author: Default::default(),
        review_decision: Default::default(),
        review_requested_from_owner: Default::default(),
        state: flotilla_resources::Observation::known(state, at),
        head_sha: Default::default(),
        checks: flotilla_resources::Observation::known(flotilla_resources::ObservedChecks::Pass, at),
        review: flotilla_resources::ChangeRequestReviewObservation {
            actionable_at_head: flotilla_resources::Observation::known(false, at),
        },
        mergeable: Default::default(),
    }
}

// One stale episode consults the observer schedule only once. Lag evidence is
// stable across ticks, so unchanged lag does not write the convoy every second;
// a fresh observation clears it and allows a new episode to read a schedule.
#[tokio::test(start_paused = true)]
async fn stale_episode_reads_one_schedule_and_does_not_rewrite_lag() {
    let (surface, home) = engine_backend().await;
    let wake = supervision_wake(&home);
    let lag = landing_launch(&home, "lag", convoy_spec(), ExitDeclaration::standard_table()).await;
    let start = flotilla_resources::clock::now();
    let id = uuid::Uuid::new_v4();
    wake.subscriptions.inner.rows.lock().await.insert(
        id,
        LeafSubscriptionRow {
            id,
            namespace: "flotilla".into(),
            leaves: vec!["cr/github.com/team/one/1 .state == merged".parse().unwrap()],
            watcher: LeafWatcher::ReconcilerWake { convoy: lag.clone() },
            maker: LeafMaker::Observed { refresher: "change_request".into(), external_party: "forge".into() },
            freshness_demand: Some(start),
            created_at: start,
            episode_key: Default::default(),
        },
    );
    let mut notes = home.engine().memory().subscribe();
    let current = || HashMap::from([(lag.clone(), Arc::new(home.view(&lag)))]);
    for age in [0, 19, 21, 22, 23, 24] {
        let objects = current();
        wake.judge_stalls_at("flotilla", &objects, start + chrono::Duration::seconds(age)).await.unwrap();
        assert_eq!(wake.subscriptions.inner.change_requests.grace_schedule_reads(), 1);
        let current = home.view(&lag);
        assert_eq!(current.stalled().is_some(), age >= 20);
        // The stall is a note on the launch: once written, unchanged lag writes nothing.
        let noted = notes_changed(&mut notes);
        if age >= 22 {
            assert!(!noted, "unchanged lag rewrote the launch at {age}s");
        }
    }
    // The observer reports after the episode began: the port stamps an observation when it lands.
    tokio::time::advance(Duration::from_secs(1)).await;
    let records = surface.listed::<ChangeRequest>();
    let name = cr_name("github.com", "team/one", 1);
    let created = records
        .create(
            "flotilla",
            &InputMeta::builder().name(name.clone()).build(),
            flotilla_resources::ChangeRequestSpec::builder()
                .service("github.com".into())
                .scope("team/one".into())
                .number(1)
                .observing_authority("test-host".into())
                .build(),
        )
        .await
        .unwrap();
    records
        .set_status(
            "flotilla",
            &name,
            &created.metadata.resource_version,
            &observed_request(flotilla_resources::ObservedChangeRequestState::Open, start + chrono::Duration::seconds(24)),
        )
        .await
        .unwrap();
    let objects = current();
    wake.judge_stalls_at("flotilla", &objects, start + chrono::Duration::seconds(24)).await.unwrap();
    assert!(home.view(&lag).stalled().is_none());
    wake.subscriptions.inner.rows.lock().await.get_mut(&id).unwrap().freshness_demand = Some(start + chrono::Duration::seconds(25));
    let objects = current();
    wake.judge_stalls_at("flotilla", &objects, start + chrono::Duration::seconds(25)).await.unwrap();
    assert_eq!(wake.subscriptions.inner.change_requests.grace_schedule_reads(), 2);
}

// A keyed change derives only that Convoy's standing rows. An empty selection
// does nothing, and a deleted key prunes without re-evaluating other parents.
#[tokio::test(start_paused = true)]
async fn row_sync_evaluates_only_selected_convoys() {
    let (_, home) = engine_backend().await;
    let wake = supervision_wake(&home);
    let mut launches = Vec::new();
    for index in 0..32 {
        launches.push(launch_at(&home, &format!("local-{index}"), ledger_owed(), ConvoyPhase::Active).await);
    }
    let mut objects = wake.local_convoys().expect("convoys");
    wake.sync_rows("flotilla", &objects).await.unwrap();
    let cell = wake.views("flotilla").await.unwrap();
    let calls = || cell.get().unwrap().row_evaluations.load(Ordering::Relaxed);
    let before = calls();
    let selected = HashSet::from([launches[0].clone()]);
    wake.sync_rows_selected("flotilla", &objects, Some(&selected)).await.unwrap();
    assert_eq!(calls(), before + 1);
    wake.sync_rows_selected("flotilla", &objects, Some(&HashSet::new())).await.unwrap();
    assert_eq!(calls(), before + 1);
    objects.remove(&launches[0]);
    wake.sync_rows_selected("flotilla", &objects, Some(&selected)).await.unwrap();
    assert_eq!(calls(), before + 1);
}
