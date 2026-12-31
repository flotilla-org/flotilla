//! Retry scenarios using the shared daemon harness.

use super::*;

pub async fn a_concurrent_pass_and_roll_start_one_convoy() {
    let (daemon, _reads, _clock, _temp) = standing_fixture().await;
    let opened = open_generation(&daemon).launch.name;
    let (left, right) = tokio::join!(daemon.standing_pass(), daemon.roll_standing(&opened));
    left.expect("the pass");
    right.expect("the roll");

    let convoy = open_generation(&daemon);
    assert_eq!((convoy.name(), convoy.launch.started()), (opened.as_str(), true));
    assert_eq!(generations(&daemon).len(), 1);
}

pub async fn refused_starts_retry_without_failures_or_a_hold() {
    let (daemon, _reads, clock, _temp) = standing_fixture().await;
    declare_changed(&daemon, |configuration| configuration.workflow_ref = "missing-workflow".into()).await;
    let opened = open_generation(&daemon).launch.name;
    let refused = || {
        let convoy = open_generation(&daemon).launch;
        assert_eq!((convoy.name.as_str(), convoy.started(), convoy.failures), (opened.as_str(), false, 0));
        daemon.standing().not_started(&opened).expect("its home knows why it has not started")
    };

    let first = daemon.standing_pass().await.expect_err("first refusal");
    assert!(first.contains("retry at"), "{first}");
    assert!(refused().reason.contains("missing-workflow"), "{:?}", refused());
    assert!(daemon.standing_pass().await.expect("backoff suppresses retry").is_empty());
    clock.advance(ChronoDuration::seconds(30));
    assert!(daemon.standing_pass().await.expect_err("second refusal").contains("retry at"));
    // #2875: refusals share the provisioning cadence and cap, and count no failure.
    for expected_delay in [60, 120, 240, 480, 900, 900] {
        clock.advance(ChronoDuration::seconds(expected_delay));
        assert!(daemon.standing_pass().await.expect_err("it keeps retrying").contains("retry at"));
        assert_eq!(refused().next_attempt.expect("deadline") - clock.now(), ChronoDuration::seconds((expected_delay * 2).min(900)));
    }
    assert!(open_holds(&daemon).await.is_empty());

    declare_changed(&daemon, |_| {}).await;
    assert_eq!(daemon.standing_pass().await.expect("a changed entry starts it at once").len(), 1);
    assert!(open_generation(&daemon).launch.started());
    assert_eq!(daemon.standing().not_started(&opened), None);
}

pub async fn resolved_default_branch_dependency_change_retries_admission_before_deadline() {
    let (daemon, reads, _clock, _temp) = standing_fixture().await;
    let projects = reads.listed::<Project>();
    let project = projects.get("flotilla", "standing-project").await.expect("project");
    let mut project_spec = project.spec.clone();
    project_spec.repositories[0].default_branch = None;
    projects
        .apply("flotilla", ApplyMeta::of(&InputMeta::from(&project.metadata)), project_spec.clone())
        .await
        .expect("require discovered default branch");

    let refusal = daemon.standing_pass().await.expect_err("unresolved default branch refuses admission");
    assert!(refusal.contains("still being looked up"), "{refusal}");
    let convoy = open_generation(&daemon).launch;
    assert_eq!((convoy.started(), convoy.failures), (false, 0), "a refusal is no failure");
    let refused = daemon.standing().not_started(&convoy.name).expect("why it has not started");
    assert!(refused.next_attempt.is_some());

    let repository = reads.listed::<Repository>().local("flotilla").await.expect("repositories").into_iter().next().expect("repository");
    // Another root resolves the default branch, and its record arrives through that root's log.
    let readiness_root = other_home(&daemon, "readiness-root");
    readiness_root.repository(&repository.metadata.name, &repository.spec).await;
    readiness_root
        .repository_status(
            &repository.metadata.name,
            &flotilla_resources::RepositoryStatus { default_branch: Some("main".to_string()), ..Default::default() },
        )
        .await;
    replicate_other_home(&daemon, "readiness-root");

    assert_eq!(
        daemon.standing_pass().await.expect("dependency change bypasses deadline"),
        vec![format!("quartermaster@standing-project: started convoy {}", open_generation(&daemon).name())]
    );
}
