use super::*;
use crate::testkits::engine::{admit_convoy, engine};
use flotilla_resources::convoy_reads;
use flotilla_resources::{CredentialGrant, CredentialGrantSelector, CredentialGrantSpec};
use futures::{stream::BoxStream, StreamExt};

/// A daemon whose convoy launches are its engine's, with `credential-0` bound to `claude-max`.
async fn binding_daemon(temp: &Path) -> (Arc<InProcessDaemon>, String) {
    fs::write(temp.join("daemon.toml"), "machine_id = \"account-binding-test\"\n").expect("daemon config");
    let daemon = in_memory_daemon(Vec::new(), Arc::new(ConfigStore::with_base(temp))).await;
    designate_fleet(&daemon).await;
    engine(&daemon);
    let bound = admit(&daemon, "credential-0").await;
    bind_account(&daemon, &bound, "coder", "claude-max", "a@example.com").await;
    (daemon, bound)
}

async fn admit(daemon: &InProcessDaemon, name: &str) -> String {
    let spec = ConvoySpec::builder().project_ref(NAMESPACE.into()).workflow_ref("test".to_string()).build();
    admit_convoy(daemon, flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder"))).await
}

async fn grant(daemon: &InProcessDaemon, name: &str, credential: &str) {
    let spec = CredentialGrantSpec::builder()
        .selector(CredentialGrantSelector::builder().build())
        .credentials(BTreeSet::from([credential.to_string()]))
        .build();
    let grants = daemon.resource_reads().listed::<CredentialGrant>();
    grants.create(NAMESPACE, &InputMeta::builder().name(name.into()).build(), spec).await.expect("grant");
}

/// Grants `credential` under fresh names until the wakes name a convoy, and returns those named.
async fn woken_by_grants(
    daemon: &InProcessDaemon,
    wakes: &mut BoxStream<'static, Vec<String>>,
    prefix: &str,
    credential: &str,
) -> Vec<String> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut n = 0;
        loop {
            grant(daemon, &format!("{prefix}-{n}"), credential).await;
            if let Ok(Some(names)) = tokio::time::timeout(Duration::from_millis(100), wakes.next()).await {
                if !names.is_empty() {
                    return names;
                }
            }
            n += 1;
        }
    })
    .await
    .expect("a grant wakes a convoy")
}

/// Ends convoy launch `convoy` at `daemon`'s home, as an operator's abandon ends it.
pub(super) async fn end_convoy(daemon: &InProcessDaemon, convoy: &str) {
    let view = convoy_reads::held(daemon.lifecycle_reads().as_ref(), convoy).expect("convoy");
    let engine = daemon.convoy_engine_path();
    engine.abandon(&view.launch, "operator", "ended").await.expect("convoy ended");
}

// Behaviour: a grant reaches the convoys whose bindings use its credential and the open convoys
// here still waiting for a binding, as they are when it comes: a convoy admitted since the
// watch's last grant is reached, and one ended since is not.
#[tokio::test(start_paused = true)]
async fn a_grant_reaches_the_open_unbound_convoys_as_they_are_when_it_comes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (daemon, bound) = binding_daemon(temp.path()).await;
    let mut wakes = super::super::account_access::binding_wakes(Arc::clone(&daemon), NAMESPACE.to_string());

    // The bound convoy's credential reaches it, and no other convoy is open.
    assert_eq!(woken_by_grants(&daemon, &mut wakes, "warm", "claude-max").await, vec![bound.clone()]);

    let waiting = admit(&daemon, "credential-1").await;
    let ended = admit(&daemon, "credential-2").await;
    end_convoy(&daemon, &ended).await;
    let heard = woken_by_grants(&daemon, &mut wakes, "unused", "unused-credential").await;
    assert!(heard.contains(&waiting), "the convoy admitted since is waiting for a binding: {heard:?}");
    assert!(!heard.contains(&ended), "the ended convoy is not reached: {heard:?}");
}
