//! Optional-language integration enabled explicitly by the TypeScript CI command.
//! Public conformance runs at Daemon; the child implements only the provider trait.
//! The TypeScript host serves only `--unix`, so this runs on Unix hosts only.
#![cfg(unix)]
use drydock::{
    HostConnection,
    api::ProviderApi,
    client::Client,
    config::Config,
    conformance::{self, Options, Scenario},
    daemon::{Daemon, HostOption},
};
use drydock_protocol::*;
use std::{os::unix::fs::PermissionsExt, time::Duration};

#[tokio::test]
#[ignore = "requires the built companion; run by hosts/typescript pnpm check"]
async fn typescript_reference_conforms_through_main_server() {
    let binary = std::env::var_os("DRYDOCK_TYPESCRIPT_TEST_BIN").expect("set by the TypeScript conformance script");
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let private_socket = dir.path().join("typescript.sock");
    let mut child = tokio::process::Command::new(binary)
        .arg("--unix")
        .arg(&private_socket)
        .env_remove("DRYDOCK_TYPESCRIPT_MODULES")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // Drain without retaining diagnostics/credentials or risking a full child pipe.
    let mut stdout = child.stdout.take().unwrap();
    let stdout = tokio::spawn(async move { tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await.unwrap() });
    let mut stderr = child.stderr.take().unwrap();
    let stderr = tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await.unwrap() });
    let private = Client::local(&private_socket).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if private.hello().await.is_ok() {
                break;
            }
            assert!(child.try_wait().unwrap().is_none(), "TypeScript child exited before hello");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("TypeScript child did not answer hello within 10s");
    let credential = dir.path().join("credential");
    std::fs::write(&credential, "test-only-reference-token").unwrap();
    std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o600)).unwrap();
    let config: Config = toml::from_str(&format!(
        r#"
[providers.a]
module = "reference"
credential = {{ file = {:?} }}
settings = {{ seed_unlabelled = true }}
"#,
        credential
    ))
    .unwrap();
    let daemon = Daemon::start(
        config,
        &dir.path().join("server"),
        dir.path().join("keys"),
        vec![HostOption { name: "typescript".into(), optional: false, connection: HostConnection::ExternalUnix { path: private_socket } }],
    )
    .await
    .expect("public server did not answer hello within 10s");
    // Embedded entry reaches the same server policy: optional ports are absent,
    // so it refuses before attempting a TypeScript optional route.
    let err = ProviderApi::quota(&*daemon, "a").await.unwrap_err();
    assert!(matches!(err, drydock::client::Error::Protocol(ProtocolError::Refused { .. })), "{err}");
    let public_socket = dir.path().join("public.sock");
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let d = daemon.clone();
    let socket = public_socket.clone();
    let server = tokio::spawn(async move {
        d.serve(&socket, async {
            let _ = stopped.await;
        })
        .await
        .unwrap();
    });
    let client = Client::local(&public_socket).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while client.hello().await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let size = Size { cpus: 1., memory_bytes: 1024, disk_bytes: None };
    let options = Options {
        resources: Default::default(),
        storage_owner: None,
        request: ProvisionRequest {
            caller: None,
            label: "typescript-conformance".into(),
            prepared: Prepared {
                provider: "a".into(),
                id: "to-be-prepared".into(),
                platform: Platform::new("linux", "amd64"),
                image_digest: "image".into(),
                tools_digest: "tools".into(),
                image_user: None,
            },
            size,
            egress: EgressRequest::Open,
            ssh_public_key: None,
            mounts: vec![],
            devices: vec![],
            overcommit: None,
        },
        // Managed private UDS is filesystem-authorized; network authentication is
        // covered by main serving tests. Exec-based host fixtures wait for #85, and
        // reach waits for the exposure redesign in #132.
        scenarios: Scenario::ALL
            .iter()
            .copied()
            .filter(|s| !matches!(s, Scenario::Authentication | Scenario::HostFixtures | Scenario::Reach))
            .collect(),
        fixture_configuration: None,
        auth_audit: None,
        billing_sample_millis: 25,
        billing_settle_millis: 0,
        timeouts: Default::default(),
        echo_relay: false,
        reach_probe: None,
        egress_probe: None,
        storage: vec![],
    };
    let report = conformance::run(&client, "a", &options).await;
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(10), server).await.expect("public server did not stop within 10s").unwrap();
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    assert_eq!(stdout.await.unwrap(), 0, "bridge must not log requests/credentials");
    assert_eq!(stderr.await.unwrap(), 0, "bridge must not log requests/credentials");
    assert!(report.passed(), "{}", serde_json::to_string_pretty(&report).unwrap());
}
