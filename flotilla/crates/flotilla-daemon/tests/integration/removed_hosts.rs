//! An SSH host taken out of `hosts.toml` is offered to no crew from the next start, and its records
//! go once no vessel is on it (#6084).
//!
//! No SSH host answers here: each test writes the records an earlier run of the daemon published of
//! one, and `hosts.toml` names that host, which is silent, or does not.

use std::{path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{catalog::CrewMix, DUMMY_AGENT_ADAPTER, DUMMY_TERMINAL_POOL};
use flotilla_engine_store::stream::Service;
use flotilla_environment::environment::{
    CheckoutStrategy, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderCapabilities, ProviderKind, ProviderReadiness,
};
use flotilla_protocol::{table::Row, CommandAction, CommandValue};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_provisioning_testkit::VesselsFixture;
use flotilla_resources::{
    checkout_records::CheckoutHolder, CheckoutSpec, FreshCloneCheckoutSpec, FulfilmentGrant, FulfilmentKind, FulfilmentKindSpec,
    FulfilmentRealisation, Host, HostConnection, HostSpec, RepositoryKey, ResourceObject, AGENT_ADAPTERS_CAPABILITY,
    ENVIRONMENT_PROVIDERS_CAPABILITY, MANAGED_BY_LABEL,
};
use serde_json::{json, Value};

use crate::{
    closed_hosts::{ask, preview},
    later_build::store_file,
    text,
};

const BOX: &str = "box-id";
const KIND: &str = "host-direct-box-id";
const LISTED: &str = r#"
[hosts.box]
hostname = "box.invalid"
expected_host_name = "box"
ssh_host = true
max_vessels = 2
"#;
/// A `hosts.toml` that names no host.
const EMPTY: &str = "";
const TAKEN_OUT: &str = "was taken out of this daemon's hosts.toml";

/// A network on which no SSH host answers.
struct NoSsh;

#[async_trait]
impl CommandRunner for NoSsh {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        if cmd == "ssh" {
            return Err("ssh: connect to host box.invalid port 22: No route to host".into());
        }
        ProcessCommandRunner.run(cmd, args, cwd, label).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd == "ssh" {
            return Err("ssh: connect to host box.invalid port 22: No route to host".into());
        }
        ProcessCommandRunner.run_output(cmd, args, cwd, label).await
    }

    async fn exists(&self, cmd: &str, _: &[&str]) -> bool {
        cmd == "git"
    }
}

struct NoHttp;

#[async_trait]
impl HttpClient for NoHttp {
    async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        Err(format!("an unexpected request: {}", request.url()))
    }
}

/// `daemon` started again with `hosts.toml` as given, or without the file.
async fn restart_with(daemon: TestDaemon, hosts: Option<&str>) -> TestDaemon {
    let path = daemon.config_dir().join("hosts.toml");
    let stopped = daemon.stop().await;
    match hosts {
        Some(hosts) => std::fs::write(&path, hosts).expect("write hosts.toml"),
        None => std::fs::remove_file(&path).expect("remove hosts.toml"),
    }
    stopped.start().await
}

/// Applies Host `name`, an SSH host of the daemon `owner`.
async fn declare_host(daemon: &TestDaemon, name: &str, display_name: &str, owner: &str) {
    let connection = HostConnection::SshHost { owning_daemon: owner.to_owned(), destination: "box.invalid".into() };
    daemon
        .apply::<Host>(name, HostSpec { display_name: display_name.into(), connection, max_vessels: Some(2), ..HostSpec::default() })
        .await;
}

/// Applies host-direct kind `name` on Host `host`, managed by `manager` if anything says it does.
async fn declare_kind(daemon: &TestDaemon, name: &str, host: &str, manager: Option<&str>) {
    let spec = FulfilmentKindSpec::builder()
        .host_ref(host.into())
        .pool(DUMMY_TERMINAL_POOL.to_owned())
        .grants([FulfilmentGrant::platform("linux".into()), FulfilmentGrant::network("scoped".into())].into())
        .realisation(FulfilmentRealisation::HostDirect)
        .build();
    let labels: Value = manager.map_or(json!({}), |manager| json!({ MANAGED_BY_LABEL: manager }));
    let document = json!({
        "apiVersion": "flotilla.work/v1",
        "kind": "FulfilmentKind",
        "metadata": { "name": name, "namespace": NAMESPACE, "labels": labels },
        "spec": spec,
    });
    let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(matches!(applied, CommandValue::ResourceObject(_)), "{applied:?}");
}

/// Host `name` as this daemon observes one that answers, ready for crews.
async fn observed(daemon: &TestDaemon, name: &str) {
    let provider = ProviderAdvertisement {
        instance: "host-direct".into(),
        kind: Some(ProviderKind::new(EnvironmentClass::HostDirect, "host-direct")),
        capabilities: ProviderCapabilities {
            material_modes: vec![MaterialMode::Pushed, MaterialMode::Shared],
            checkout_strategies: vec![CheckoutStrategy::HostWorktree, CheckoutStrategy::HostClone],
            workspace_root: "/".into(),
            ..ProviderCapabilities::default()
        },
        readiness: ProviderReadiness::Ready,
        ..ProviderAdvertisement::default()
    };
    let status = json!({
        "ready": true,
        "heartbeat_at": flotilla_resources::clock::now(),
        "disk_free_bytes": 1_u64 << 40,
        "admission_free_space_floor_bytes": 1,
        "capabilities": { AGENT_ADAPTERS_CAPABILITY: [DUMMY_AGENT_ADAPTER], ENVIRONMENT_PROVIDERS_CAPABILITY: [provider] },
    });
    let patch = CommandAction::ResourceStatusPatch { namespace: NAMESPACE.into(), kind: "Host".into(), name: name.into(), status };
    let patched = daemon.execute(patch).await;
    assert!(!matches!(patched, CommandValue::Error { .. }), "{patched:?}");
}

/// A daemon whose `hosts.toml` names the box, which it published on an earlier run.
async fn with_the_box() -> TestDaemon {
    let transport = ForgeTransport { http: Arc::new(NoHttp), commands: Arc::new(NoSsh) };
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 600000").forges(transport).start().await;
    let own = own_id(&daemon).await;
    declare_host(&daemon, BOX, "box", &own).await;
    observed(&daemon, BOX).await;
    declare_kind(&daemon, KIND, BOX, Some("seeding")).await;
    let daemon = restart_with(daemon, Some(LISTED)).await;
    let offered = preview(&daemon, Some(KIND)).await;
    assert!(offered.ready, "listed, it is offered: {:?}", offered.refusals);
    daemon
}

async fn own_id(daemon: &TestDaemon) -> String {
    let name = daemon.host_name().to_string();
    daemon.list::<Host>().await.into_iter().find(|host| host.spec.display_name == name).expect("the daemon's own host").metadata.name
}

/// Why a start with no placement is not offered the box; none where the box is offered. The box is
/// not among the options at all once its Host is gone.
async fn unpinned(daemon: &TestDaemon) -> Option<Option<String>> {
    let preview = preview(daemon, None).await;
    let placement = preview.fields.into_iter().find(|field| field.name == "placement").expect("a placement field");
    assert!(placement.value != json!(KIND) || placement.options.iter().any(|option| option.value == KIND));
    placement.options.into_iter().find(|option| option.value == KIND).map(|option| option.refused)
}

async fn records(daemon: &TestDaemon) -> (bool, bool) {
    (daemon.get::<Host>(BOX).await.is_some(), daemon.get::<FulfilmentKind>(KIND).await.is_some())
}

// Taken out of hosts.toml, the box is gone at the next start: its kind, its Host and the offer of it.
#[tokio::test(start_paused = true)]
async fn a_host_taken_out_of_hosts_toml_is_offered_to_no_start() {
    let daemon = with_the_box().await;
    assert_eq!(unpinned(&daemon).await, Some(None), "a start with no placement may go there");

    let daemon = restart_with(daemon, Some(EMPTY)).await;
    assert_eq!(unpinned(&daemon).await, None);
    assert_eq!(records(&daemon).await, (false, false));
    let started = ask(&daemon, "convoy.start", Some(KIND)).await;
    assert_ne!(started["status"], json!("done"), "{started}");
}

/// `daemon` started again without the box, a vessel of `convoy` on it, with its checkout, as an
/// earlier run made them while the box answered.
async fn removed_under(daemon: TestDaemon, convoy: &str) -> TestDaemon {
    let (dir, home) = (daemon.config_dir(), daemon.home());
    let stopped = daemon.stop().await;
    let kinds = flotilla_provisioning::stored::decided_registry().expect("kinds");
    let service = Arc::new(Service::open(&store_file(&dir).expect("the engine's store"), &home, kinds).expect("open the store"));
    let vessels = VesselsFixture::over_service(&service);
    let checkout = CheckoutSpec::FreshClone(FreshCloneCheckoutSpec {
        source_clone_ref: None,
        repo_ref: RepositoryKey("fleet".into()),
        env_ref: KIND.into(),
        r#ref: "dummy/work".into(),
        base_ref: None,
        target_path: "/home/crew/dev/work".into(),
        url: "https://forge.example/fleet.git".into(),
    });
    vessels.checkouts.put_ready("on-the-box", &checkout, Some(&CheckoutHolder::Convoy(convoy.to_owned())));
    let vessel = vessels.request(convoy, "coder", BOX);
    vessels.ready(&vessel, KIND);
    drop((vessels, service));
    std::fs::write(dir.join("hosts.toml"), EMPTY).expect("write hosts.toml");
    stopped.start().await
}

/// For ten minutes, `daemon` has the box's Host and no kind of its own for it, and refuses each of
/// `kinds` for the box having been taken out.
async fn kept_and_closed(daemon: &TestDaemon, kinds: &[&str]) {
    for _ in 0..2 {
        assert_eq!(records(daemon).await, (true, false));
        let refused = unpinned(daemon).await.expect("told of").expect("refused");
        assert!(refused.contains(TAKEN_OUT), "{refused}");
        for kind in kinds {
            let pinned = preview(daemon, Some(kind)).await;
            let why = pinned.refusals.iter().any(|refusal| refusal.reason.contains(TAKEN_OUT));
            assert!(!pinned.ready && why, "{kind}: {:?}", pinned.refusals);
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

// A vessel still on the box keeps its Host, which says why it takes no more, and nothing is offered
// there by any kind. The Host goes as the vessel's convoy ends, though no daemon can reach the box to
// remove the vessel's checkout, which stays recorded.
#[tokio::test(start_paused = true)]
async fn a_removed_host_with_a_vessel_on_it_is_retired_when_the_vessel_ends() {
    let daemon = with_the_box().await;
    let convoy = daemon.dispatch(CrewMix::Coder, KIND).await;
    let daemon = removed_under(daemon, &convoy).await;
    declare_kind(&daemon, "somebodys-own", BOX, None).await;
    kept_and_closed(&daemon, &[KIND, "somebodys-own"]).await;
    let on_the_box = |row: &Row| text(row, "convoy") == convoy && text(row, "state") == "Realised";
    assert!(daemon.rows("vessel", "").await.iter().any(on_the_box), "its vessel is left as it was");

    abandon(&daemon, &convoy).await;
    daemon.wait_gone::<Host>(BOX).await;
    assert_eq!(unpinned(&daemon).await, None);
    assert!(!preview(&daemon, Some("somebodys-own")).await.ready);
    let checkouts = daemon.rows("checkout", "").await;
    assert!(checkouts.iter().any(|row| text(row, "state") != "Released"), "its work there is not written off: {checkouts:?}");
}

// A convoy placed on the box whose vessel was never made keeps its Host the same.
#[tokio::test(start_paused = true)]
async fn a_removed_host_a_convoy_waits_for_is_retired_when_the_convoy_ends() {
    let daemon = with_the_box().await;
    let convoy = daemon.dispatch(CrewMix::Coder, KIND).await;
    let daemon = restart_with(daemon, Some(EMPTY)).await;
    kept_and_closed(&daemon, &[KIND]).await;
    abandon(&daemon, &convoy).await;
    daemon.wait_gone::<Host>(BOX).await;
}

async fn abandon(daemon: &TestDaemon, convoy: &str) {
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: convoy.to_owned(), reason: "done".into() };
    assert!(matches!(daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { .. }));
}

// Whoever declared it, what this daemon did not publish stays: another daemon's SSH host, one a
// person declared, which nothing has observed, and a kind something else manages on the box.
#[tokio::test(start_paused = true)]
async fn only_what_this_daemon_published_is_retired() {
    let daemon = with_the_box().await;
    let own = own_id(&daemon).await;
    let another = TestDaemon::builder().settings("host_name = \"another\"\n").start().await;
    declare_host(&another, "anothers", "anothers", &own_id(&another).await).await;
    observed(&another, "anothers").await;
    declare_kind(&another, "host-direct-anothers", "anothers", Some("seeding")).await;
    let linked = TestDaemon::link(&daemon, &another).await;
    daemon.wait("the other daemon's kind", |kind: &ResourceObject<FulfilmentKind>| kind.metadata.name == "host-direct-anothers").await;
    daemon.wait("the other daemon's host", |host: &ResourceObject<Host>| host.metadata.name == "anothers" && host.status.is_some()).await;
    drop(linked);
    declare_host(&daemon, "declared", "declared", &own).await;
    declare_kind(&daemon, "host-direct-declared", "declared", Some("seeding")).await;
    declare_kind(&daemon, "docker-on-box-id", BOX, Some("seeding")).await;
    let daemon = restart_with(daemon, Some(EMPTY)).await;
    assert_eq!(records(&daemon).await, (false, false));
    for host in ["anothers", "declared"] {
        assert!(daemon.get::<Host>(host).await.is_some(), "{host}");
        assert!(daemon.get::<FulfilmentKind>(&format!("host-direct-{host}")).await.is_some(), "{host}");
    }
    assert!(daemon.get::<FulfilmentKind>("docker-on-box-id").await.is_some());
    assert!(daemon.list::<Host>().await.iter().any(|host: &ResourceObject<Host>| host.metadata.name == own));
}

// A kind the daemon did not seed stays, though its Host goes.
#[tokio::test(start_paused = true)]
async fn a_kind_somebody_declared_under_a_removed_hosts_name_stays() {
    let daemon = with_the_box().await;
    declare_kind(&daemon, KIND, BOX, None).await;
    let daemon = restart_with(daemon, Some(EMPTY)).await;
    assert_eq!(records(&daemon).await, (false, true));
}

// A missing file says nothing of the box, which stays as it was.
#[tokio::test(start_paused = true)]
async fn a_missing_hosts_toml_retires_nothing() {
    let daemon = restart_with(with_the_box().await, None).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(records(&daemon).await, (true, true));
    assert_eq!(unpinned(&daemon).await, Some(None));
}

// Nor does one that does not parse.
#[tokio::test(start_paused = true)]
async fn an_unreadable_hosts_toml_retires_nothing() {
    let daemon = restart_with(with_the_box().await, Some("[hosts.box\n")).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(records(&daemon).await, (true, true));
    assert_eq!(unpinned(&daemon).await, Some(None));
}
