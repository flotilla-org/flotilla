//! The conformance check of an image's declared user, against the reference
//! module reaching a real agent whose vessel is this host.
#![cfg(target_os = "linux")]
#[path = "../../drydock-host/tests/support/local.rs"]
mod local;
#[path = "../../drydock-host/tests/support/public_server.rs"]
mod public_server;
use drydock::{
    agent::{AgentReach, stand_in::Gateway},
    api::ProviderApi,
    conformance::{self, Report},
    runtime::Runtime,
};
use drydock_protocol::*;
use reqwest::Method;
use serde_json::json;

/// How the module's vessels are reached.
#[derive(Clone, Copy, Debug)]
enum Way {
    Relay,
    Ssh,
    Dial,
}

/// The run's report on a module that reports images declaring `image_user`. Its vessels are this
/// host, whose user the agent runs as, unless `rooted` claims they are machines of their own.
async fn report(way: Way, image_user: Option<&str>, rooted: bool) -> Report {
    let dir = local::private_dir();
    let mut settings = json!({"agent": true, "image_user": image_user, "host_filesystem": !rooted});
    let mut agents = AgentReach::new();
    // Each way's agent, held for the run.
    let (mut served, mut gateway) = (None, None);
    match way {
        Way::Relay => {
            let socket = dir.path().join("relayed.sock");
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            served = Some(tokio::spawn(drydock_agent::Agent::new(listener, "build".into(), "/unused".into()).run()));
            settings["relay_socket"] = json!(socket);
        }
        Way::Ssh => {
            let started = Gateway::start(dir.path(), b"build").unwrap();
            agents = agents.with_dialer(started.clone());
            gateway = Some(started);
            settings["reach"] = json!(Reach::Ssh {
                endpoint: "gateway.test:22".into(),
                user: Secret::new("minted"),
                host_key: "ssh-ed25519 AAAA".into(),
                reverse_forwards: false,
            });
        }
        Way::Dial => {
            let token = drydock_transport::tcp::Token::generate().unwrap();
            let listener = drydock_agent::tcp::TokenListener::bind("127.0.0.1:0".parse().unwrap(), token.clone()).await.unwrap();
            settings["reach"] = json!(Reach::Dial {
                url: format!("http://{}/v1/connect", listener.local_addr()),
                token: Secret::new(token.secret()),
                headers: Default::default(),
                expires_at: None,
            });
            served = Some(tokio::spawn(drydock_agent::Agent::new(listener, "build".into(), "/unused".into()).run()));
        }
    }
    let client = public_server::client(Runtime::new(drydock_host::reference::registry()), local::endpoint(dir.path(), "drydock")).await;
    let config = json!({"providers": {"a": {"module": "reference", "settings": settings}}});
    assert_eq!(client.wire(Method::PUT, &["v1", "config"], &[], Some(&config)).await.unwrap().0, 204);
    client.credential("a", Secret::new("token")).await.unwrap();
    let options = json!({
        "request": {
            "label": "conformance",
            "prepared": {
                "provider": "a", "id": "", "image_digest": "sha256:i", "tools_digest": "sha256:t",
                "platform": {"os": "linux", "architecture": "amd64"},
            },
            "size": {"cpus": 1.0, "memory_bytes": 1024},
        },
        "scenarios": ["image_user"],
    });
    let report = conformance::run_reaching(&client, "a", &serde_json::from_value(options).unwrap(), &agents).await;
    assert!(client.list("a").await.unwrap().is_empty(), "the run destroys what it made");
    if let Some(agent) = served {
        agent.abort();
    }
    drop(gateway);
    report
}

// A process started as the user an image declares runs as that user, unprivileged, whichever way
// the module's agent is reached.
#[tokio::test]
async fn a_process_runs_as_the_images_declared_user() {
    // SAFETY: neither call can fail or touches memory.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    if uid == 0 {
        eprintln!("skipped: run as root, this host's user is none an image may declare");
        return;
    }
    let declared = format!("{uid}:{gid}");
    for way in [Way::Relay, Way::Ssh, Way::Dial] {
        let report = report(way, Some(&declared), false).await;
        assert!(report.passed(), "{way:?}: {:?}", report.checks);
        assert!(report.checks.iter().any(|check| check.name == "image_user"), "{way:?}: {:?}", report.not_applicable);
    }
    // An agent running as that user itself, as an image's default process does, fails.
    let report = report(Way::Relay, Some(&declared), true).await;
    let check = report.checks.iter().find(|check| check.name == "image_user").expect("checked");
    assert!(!check.passed && check.detail.contains("agent does not run as root"), "{check:?}");
}

// A declared user that is root, that the image lacks, or that its processes do not run as fails.
#[tokio::test]
async fn a_declared_user_no_process_may_run_as_fails() {
    for (declared, reason) in [("root", "root"), ("0:1", "root"), ("no-such-user", "does not have"), ("daemon", "")] {
        let report = report(Way::Relay, Some(declared), false).await;
        let check = report.checks.iter().find(|check| check.name == "image_user").expect("checked");
        assert!(!check.passed && check.detail.contains(reason), "{declared}: {check:?}");
    }
}

// No declared user and none reported are told apart, and neither is a pass.
#[tokio::test]
async fn an_undeclared_user_is_reported_not_checked() {
    for (declared, reason) in [(Some(""), "declares no user"), (None, "does not report")] {
        let report = report(Way::Relay, declared, false).await;
        let not_checked = report.not_applicable.iter().find(|check| check.name == "image_user").expect("reported");
        assert!(not_checked.reason.contains(reason), "{}", not_checked.reason);
    }
}
