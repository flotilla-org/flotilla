//! Provider configuration through drydockd's public API: one provider's
//! refusal leaves the others ready, a document can be validated without a
//! daemon, and a contradiction between configuration and module is refused.
use drydock::{
    HostConnection,
    client::{Client, Error},
    config::Config,
    daemon::{Daemon, HostOption, ProviderApi},
};
use drydock_protocol::*;
use std::{path::Path, sync::Arc};
#[path = "../../drydock-host/tests/support/local.rs"]
mod local;

async fn daemon(dir: &Path, text: &str) -> (Arc<Daemon>, tokio::task::JoinHandle<()>) {
    let (socket, host) = local::reference(dir).await;
    let run = dir.join("run");
    let option = HostOption { optional: false, name: "rust".into(), connection: HostConnection::ExternalUnix { path: socket } };
    (Daemon::start(Config::parse(text).unwrap(), &run, run.join("keys"), vec![option]).await.unwrap(), host)
}
fn readiness(daemon: &Daemon, provider: &str) -> Readiness {
    daemon.providers().into_iter().find(|p| p.provider == provider).unwrap().readiness
}
fn refused(readiness: &Readiness, words: &str) -> bool {
    matches!(readiness, Readiness::Unknown { reason } if reason.starts_with("configuration refused: ") && reason.contains(words))
}
// Settings `owned` makes a reference provider ready without a credential; an
// unknown setting is one its module refuses.
const GOOD: &str = "module = 'reference'\nsettings = { owned = true }\n";
const BAD: &str = "module = 'reference'\nsettings = { owned = true, team = 'missing' }\n";
const REGISTRIES: &str = "
[registries.ghcr]
repository = 'ghcr.io/org/staging'
push = { username = 'bot', credential = { env = 'PUSH' } }
pull = { username = 'bot', credential = { env = 'PULL' } }
[registries.public]
repository = 'registry.example/public'
push = { username = 'bot', credential = { env = 'PUSH' } }
";

// The host refuses one provider's settings. The providers on either side of it
// are configured and serve calls; the refused one reports the module's reason
// as its readiness, and calls to it are refused with that readiness.
#[tokio::test]
async fn one_refused_provider_leaves_the_others_ready() {
    let dir = tempfile::tempdir().unwrap();
    // `relayed` the host takes, but drydockd refuses: its module reads no webhooks.
    let relayed = "events = { relay = 'https://relay.example/i/lab', source = 'reference', token = { env = 'RELAY_TOKEN' } }\n";
    let text = format!("[providers.alpha]\n{GOOD}[providers.broken]\n{BAD}[providers.omega]\n{GOOD}[providers.relayed]\n{GOOD}{relayed}");
    let (daemon, host) = daemon(dir.path(), &text).await;
    assert_eq!(readiness(&daemon, "alpha"), Readiness::Ready);
    assert_eq!(readiness(&daemon, "omega"), Readiness::Ready);
    let broken = readiness(&daemon, "broken");
    assert!(refused(&broken, "invalid reference settings"), "{broken:?}");
    for provider in ["alpha", "omega"] {
        assert!(daemon.list(provider).await.unwrap().is_empty());
    }
    assert!(matches!(daemon.list("broken").await, Err(Error::NotReady(r)) if r == broken));
    let relayed = readiness(&daemon, "relayed");
    assert!(refused(&relayed, "reads no webhooks"), "{relayed:?}");
    host.abort();
}

// A low-space threshold that means nothing is refused with the document, and
// one that leaves either half out takes the agent's default for it.
#[test]
fn a_low_space_threshold_is_a_percentage_and_a_quantity() {
    let parse = |low: &str| Config::parse(&format!("[providers.p]\n{GOOD}disk_low = {low}\n")).map(|c| c.providers["p"].disk_low.clone());
    let low = parse("{ percent = 5, free = '2GiB' }").unwrap();
    assert_eq!((low.percent, low.free.unwrap().bytes()), (Some(5), Ok(2 << 30)));
    assert_eq!(parse("{ free = 1024 }").unwrap().percent, None);
    for wrong in ["{ percent = 101 }", "{ free = 'much' }", "{ least = 1 }"] {
        assert!(parse(wrong).is_err(), "{wrong}");
    }
}

// A private registry in `pull_from`, for a module that pulls anonymously only,
// is refused with the reason; the same module pulling from a public one is ready.
#[tokio::test]
async fn pulling_from_a_private_registry_anonymously_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{REGISTRIES}[providers.private]\n{GOOD}pull_from = ['public', 'ghcr']\n[providers.public]\n{GOOD}pull_from = ['public']\n"
    );
    let (daemon, host) = daemon(dir.path(), &text).await;
    assert_eq!(readiness(&daemon, "public"), Readiness::Ready);
    let private = readiness(&daemon, "private");
    assert!(refused(&private, "registry \"ghcr\", which takes pull credentials"), "{private:?}");
    assert!(matches!(daemon.list("private").await, Err(Error::NotReady(r)) if r == private));
    host.abort();
}

// `drydock validate` starts no daemon: it reports each provider's verdict,
// module settings and contradictions included, fails unless all are valid,
// and leaves the host it checked against as it found it.
#[tokio::test]
async fn validate_reports_each_provider_without_a_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let (host, task) = local::reference(dir.path()).await;
    // A provider the host already serves, which validating must leave alone.
    let live = Client::local(&host).unwrap();
    let patch = serde_json::json!({ "providers": { "live": { "module": "reference", "settings": { "owned": true } } } });
    live.configure(drydock::api::ConfigUpdate::MergePatch(patch)).await.unwrap();
    let validate = |text: String| {
        let config = dir.path().join("drydock.toml");
        std::fs::write(&config, text).unwrap();
        let host = host.clone();
        let socket = dir.path().join("no-daemon.sock");
        async move {
            tokio::process::Command::new(env!("CARGO_BIN_EXE_drydock"))
                .arg("--config")
                .arg(&config)
                .arg("--socket")
                .arg(&socket)
                .args(["validate", "--external-host"])
                .arg(&host)
                .env("DRYDOCK_DAEMON_BIN", "/not-installed/drydockd")
                .output()
                .await
                .unwrap()
        }
    };
    let text = format!(
        "{REGISTRIES}[providers.good]\n{GOOD}[providers.broken]\n{BAD}[providers.private]\n{GOOD}pull_from = ['ghcr']\n\
         [providers.absent]\nmodule = 'absent'\n"
    );
    let output = validate(text).await;
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], false);
    let providers = &report["providers"];
    assert_eq!(providers["good"], serde_json::json!({ "status": "valid" }));
    assert_eq!(providers["broken"]["status"], "refused");
    assert!(providers["broken"]["reason"].as_str().unwrap().contains("invalid reference settings"));
    assert_eq!(providers["private"]["status"], "refused");
    assert!(providers["private"]["reason"].as_str().unwrap().contains("ghcr"));
    assert_eq!(providers["absent"]["status"], "missing_tool");
    let left: Vec<_> = live.providers().await.unwrap().into_iter().map(|p| p.provider).collect();
    assert_eq!(left, ["live"]);
    assert!(!dir.path().join("no-daemon.sock").exists());

    let output = validate(format!("[providers.good]\n{GOOD}")).await;
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["valid"], true);
    task.abort();
}
