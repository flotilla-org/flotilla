//! The conformance check of an image's declared user, against the reference
//! module relaying to a real agent whose vessel is this host.
#![cfg(target_os = "linux")]
#[path = "../../drydock-host/tests/support/local.rs"]
mod local;
#[path = "../../drydock-host/tests/support/public_server.rs"]
mod public_server;
use drydock::{
    api::ProviderApi,
    conformance::{self, Report},
    runtime::Runtime,
};
use drydock_protocol::*;
use reqwest::Method;
use serde_json::json;

/// The run's report on a module that reports images declaring `image_user`.
async fn report(image_user: Option<&str>) -> Report {
    let dir = local::private_dir();
    let socket = dir.path().join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let agent = tokio::spawn(drydock_agent::Agent::new(listener, "build".into(), "/unused".into()).run());
    let client = public_server::client(Runtime::new(drydock_host::reference::registry()), local::endpoint(dir.path(), "drydock")).await;
    let settings = json!({"agent": true, "relay_socket": socket, "image_user": image_user});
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
    let report = conformance::run(&client, "a", &serde_json::from_value(options).unwrap()).await;
    assert!(client.list("a").await.unwrap().is_empty(), "the run destroys what it made");
    agent.abort();
    report
}

// A process started as the user an image declares runs as that user, unprivileged.
#[tokio::test]
async fn a_process_runs_as_the_images_declared_user() {
    // SAFETY: neither call can fail or touches memory.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    if uid == 0 {
        eprintln!("skipped: run as root, this host's user is none an image may declare");
        return;
    }
    let report = report(Some(&format!("{uid}:{gid}"))).await;
    assert!(report.passed(), "{:?}", report.checks);
    assert!(report.checks.iter().any(|check| check.name == "image_user"), "{:?}", report.not_applicable);
}

// A declared user that is root, that the image lacks, or that its processes do not run as fails.
#[tokio::test]
async fn a_declared_user_no_process_may_run_as_fails() {
    for (declared, reason) in [("root", "root"), ("0:1", "root"), ("no-such-user", "does not have"), ("daemon", "")] {
        let report = report(Some(declared)).await;
        let check = report.checks.iter().find(|check| check.name == "image_user").expect("checked");
        assert!(!check.passed && check.detail.contains(reason), "{declared}: {check:?}");
    }
}

// No declared user and none reported are told apart, and neither is a pass.
#[tokio::test]
async fn an_undeclared_user_is_reported_not_checked() {
    for (declared, reason) in [(Some(""), "declares no user"), (None, "does not report")] {
        let report = report(declared).await;
        let not_checked = report.not_applicable.iter().find(|check| check.name == "image_user").expect("reported");
        assert!(not_checked.reason.contains(reason), "{}", not_checked.reason);
    }
}
