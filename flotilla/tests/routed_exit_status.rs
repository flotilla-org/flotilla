//! What a `flotilla` command exits with when the answer comes from another host.

use flotilla_cli::cli::exit_status;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_resources::{Convoy, ResourceObject};

async fn convoy_homed_at_the_other(trusted: bool) -> (TestDaemon, TestDaemon, Option<flotilla_daemon_testkit::daemon::Peering>, String) {
    let (here, there) = tokio::join!(
        TestDaemon::builder().settings("host_name = \"here\"\n").tender(true).start(),
        TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).start()
    );
    let peering = if trusted {
        TestDaemon::trust(&here, &there).await;
        None
    } else {
        Some(TestDaemon::peer(&here, &there).await)
    };
    let convoy = there.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    here.wait("the other host's convoy replicated", |record: &ResourceObject<Convoy>| record.metadata.name == convoy).await;
    (here, there, peering, convoy)
}

fn reconcile_now(kind: &str, name: &str) -> CommandAction {
    CommandAction::ResourceReconcileNow { namespace: NAMESPACE.into(), kind: kind.into(), name: name.into() }
}

// A command whose home answers with an error exits non-zero, as one answered here does.
#[tokio::test(start_paused = true)]
async fn an_error_answered_by_the_home_exits_non_zero() {
    let (here, _there, _peering, convoy) = convoy_homed_at_the_other(true).await;
    let conflicting = serde_json::json!({
        "apiVersion": "flotilla.work/v1", "kind": "Convoy", "metadata": { "name": convoy, "namespace": NAMESPACE, "resourceVersion": "0" }, "spec": {}
    });
    let answer = here.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document: conflicting }).await;
    assert!(matches!(answer, CommandValue::Error { .. }), "{answer:?}");
    assert_eq!(exit_status(&answer), Some(1));
}

// A command refused because its home cannot be reached exits non-zero.
#[tokio::test(start_paused = true)]
async fn a_refused_route_exits_non_zero() {
    let (here, _there, _peering, convoy) = convoy_homed_at_the_other(false).await;
    let answer = here.execute(reconcile_now("Convoy", &convoy)).await;
    assert!(matches!(answer, CommandValue::Unreached { .. }), "{answer:?}");
    assert_eq!(exit_status(&answer), Some(1));
}
