//! A home whose front door is gone leaves its records replicated on every host that followed it;
//! `flotilla fleet forget-home` removes them on the host it runs on (#4708).

use flotilla_client::resource::ResourceListRequest;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_protocol::{commands::CommandValue, CommandAction, NodeId, ResourceRecordProvenance};

/// The names of the records of `kind` that `daemon` holds as replicas of `home`.
async fn replicas_of(daemon: &TestDaemon, kind: &str, home: &str) -> Vec<String> {
    let request = ResourceListRequest::builder().kind(kind.into()).namespace(NAMESPACE.into()).include_replicas(true).build();
    let listed = daemon.resources().list(request).await.unwrap_or_else(|message| panic!("list {kind}: {message}"));
    listed
        .records
        .into_iter()
        .filter(
            |record| matches!(&record.provenance, ResourceRecordProvenance::Replica { origin_root, .. } if origin_root.as_str() == home),
        )
        .filter_map(|record| record.object?.pointer("/metadata/name")?.as_str().map(str::to_owned))
        .collect()
}

fn forget(home: String) -> CommandAction {
    CommandAction::FleetForgetHome { home: NodeId::new(home) }
}

// While a home is followed, forgetting it is refused, as is forgetting this host's own home. Once
// its front door goes, its records stay; forgetting it removes every one of them from the store,
// which the daemon reads afresh when it restarts.
#[tokio::test(start_paused = true)]
async fn a_gone_home_is_forgotten_and_a_followed_or_own_home_is_not() {
    let (here, gone) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").start(),
        TestDaemon::builder().settings("host_name = \"gone\"\n").start()
    );
    let host = gone.list::<flotilla_resources::Host>().await.into_iter().map(|host| host.metadata.name).next().expect("gone's Host");
    let peering = TestDaemon::link(&here, &gone).await;
    here.wait("gone's Host replicated", |record: &flotilla_resources::ResourceObject<flotilla_resources::Host>| {
        record.metadata.name == host
    })
    .await;

    let refused = here.execute(forget(gone.home())).await;
    let CommandValue::Error { message } = refused else { panic!("a followed home is not forgotten: {refused:?}") };
    assert!(message.contains("is still followed through its front door"), "{message}");
    let refused = here.execute(forget(here.home())).await;
    let CommandValue::Error { message } = refused else { panic!("this host's own home is not forgotten: {refused:?}") };
    assert!(message.contains("is this host's own home"), "{message}");
    let refused = here.execute(forget("never-held".into())).await;
    let CommandValue::Error { message } = refused else { panic!("a home never held is not forgotten: {refused:?}") };
    assert!(message.contains("holds no records of home never-held"), "{message}");

    drop(peering);
    assert_eq!(replicas_of(&here, "Host", &gone.home()).await, vec![host.clone()], "a gone home's records stay");
    let kinds = ["Host", "FulfilmentKind", "Project", "Repository"];
    let mut held = Vec::new();
    for kind in kinds {
        held.extend(replicas_of(&here, kind, &gone.home()).await);
    }

    assert_eq!(here.execute(forget(gone.home())).await, CommandValue::Ok);
    // The resident views follow each home's log forward and miss a home reset behind them, so they
    // drop the forgotten records when the daemon next reads its store whole: at its restart.
    let here = here.restart().await;
    for kind in kinds {
        assert_eq!(replicas_of(&here, kind, &gone.home()).await, Vec::<String>::new(), "{kind} of the forgotten home, of {held:?}");
    }
    assert!(here.get::<flotilla_resources::Host>(&host).await.is_none(), "the forgotten home's Host is gone");
}
