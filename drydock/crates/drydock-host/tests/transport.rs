//! How drydockd finds and reaches its hosts on this platform: drydock-client
//! reaches a host over the platform's local endpoint (a Unix socket on Unix,
//! an owner-only named pipe on Windows), and the host binary is found beside
//! drydock's own under the platform's file name.
#[path = "support/local.rs"]
mod local;
use drydock::{
    api::{ConfigUpdate, ProviderApi},
    client::Client,
};
use drydock_protocol::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// A client made with `Client::local` on the endpoint a host serves answers
// a typed call, and carries an upgraded stream both ways: on Windows over
// the named pipe, the transport drydockd and its hosts use there.
#[tokio::test]
async fn clients_reach_a_host_over_the_local_endpoint() {
    let dir = local::private_dir();
    let endpoint = local::endpoint(dir.path(), "host");
    let host = drydock_host::Host::new(drydock_host::reference::registry());
    tokio::spawn(local::serve_host(host, endpoint.clone(), std::future::pending()));
    let client = Client::local(&endpoint).unwrap();
    // The server binds once spawned; the first call may come before it.
    tokio::time::timeout(Duration::from_secs(5), async {
        while client.hello().await.is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the host answers on its endpoint");
    let configuration = serde_json::from_value(serde_json::json!({"providers": {"a": {"module": "reference"}}})).unwrap();
    client.configure(ConfigUpdate::Replace(configuration)).await.unwrap();
    let size = Size { cpus: 1., memory_bytes: 1024, disk_bytes: None };
    let prepared = client
        .prepare(
            "a",
            &PrepareRequest {
                platform: None,
                route: None,
                image_pull: None,
                size: size.clone(),
                image_digest: "sha256:image".into(),
                tools_digest: "sha256:tools".into(),
            },
        )
        .await
        .unwrap();
    let request = ProvisionRequest {
        caller: None,
        label: "label".into(),
        prepared,
        size,
        egress: EgressRequest::default(),
        ssh_public_key: None,
        mounts: vec![],
        devices: vec![],
        overcommit: None,
    };
    let environment = client.provision("a", &request).await.unwrap().into_inner();
    let mut stream = client.relay("a", &environment.id).await.unwrap();
    stream.write_all(b"over the local endpoint").await.unwrap();
    let mut echoed = [0; 23];
    stream.read_exact(&mut echoed).await.unwrap();
    assert_eq!(&echoed, b"over the local endpoint");
}

// drydockd finds drydock-host beside its own binary by the platform's file
// name: `drydock-host.exe` on Windows. The directory stands in for an
// installation: drydockd and its hosts in one directory.
#[test]
fn hosts_are_found_beside_drydock_by_the_platforms_file_name() {
    let installed = tempfile::tempdir().unwrap();
    let file = |name: &str| installed.path().join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    for name in ["drydockd", "drydock-host"] {
        std::fs::write(file(name), "").unwrap();
    }
    let found = drydock::local::companion_beside("drydock-host", "DRYDOCK_TEST_HOST_BIN_UNSET", || Ok(file("drydockd"))).unwrap();
    assert_eq!(found, file("drydock-host"));
}
