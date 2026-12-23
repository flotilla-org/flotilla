#![cfg(unix)]

use std::{sync::Arc, time::Duration};

use porthole_core::in_memory::InMemoryAdapter;
use portholed::{agent_store::AgentPolicyStore, events::EventBus, server::serve_with_agent_policy};

#[tokio::test]
async fn daemon_serves_info_over_uds() {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("porthole.sock");

    let adapter = Arc::new(InMemoryAdapter::new());
    let socket_for_serve = socket.clone();
    let agent_store = AgentPolicyStore::open_in_memory().await.unwrap();
    let server_task = tokio::spawn(async move { serve_with_agent_policy(adapter, socket_for_serve, agent_store, EventBus::new()).await });

    // Wait for the socket to appear (up to ~2s).
    for _ in 0..200 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(socket.exists(), "socket did not appear");

    let client = porthole::client::DaemonClient::new(&socket);
    let info: porthole_protocol::info::InfoResponse = client.get_json("/info").await.expect("get_json");
    assert_eq!(info.adapters.len(), 1);
    assert_eq!(info.adapters[0].name, "in-memory");

    server_task.abort();
}
