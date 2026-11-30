//! Integration test for peer connect / reconnect local state send flow (#306).
//!
//! Verifies the end-to-end path: peer connects → outbound task receives
//! PeerConnectedNotice → send_local_to_peer sends the local host summary → peer receives it.
//!
//! Uses a `NotifyPeerSender` that signals a `tokio::sync::Notify` on each
//! message, replacing timing-dependent sleeps with deterministic waits.

use std::sync::{Arc, Mutex as StdMutex};

use async_trait::async_trait;
use flotilla_config::ConfigStore;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::peer::PeerManager;
use flotilla_daemon::peer::PeerSender;
use flotilla_daemon::server::PeerConnectedNotice;
use flotilla_daemon::server::PeerConnectionEvent;
use flotilla_daemon_testkit::peer::ensure_test_connection_generation;
use flotilla_discovery_testkit::fake_discovery;
use flotilla_discovery_testkit::init_git_repo;
use flotilla_protocol::{GoodbyeReason, HostName, NodeId, PeerWireMessage};
use tokio::sync::{Mutex, Notify};

fn test_node_id(name: &str) -> NodeId {
    NodeId::new(format!("node-{name}"))
}

fn test_config_store(config_dir: std::path::PathBuf) -> Arc<ConfigStore> {
    std::fs::create_dir_all(&config_dir).expect("create config dir");
    std::fs::write(config_dir.join("daemon.toml"), "machine_id = \"test-machine\"\n").expect("write daemon config");
    Arc::new(ConfigStore::with_base(config_dir))
}

/// Peer sender that captures messages and signals a `Notify` on each send,
/// allowing tests to wait deterministically instead of sleeping.
struct NotifyPeerSender {
    sent: Arc<StdMutex<Vec<PeerWireMessage>>>,
    notify: Arc<Notify>,
}

#[async_trait]
impl PeerSender for NotifyPeerSender {
    async fn send(&self, msg: PeerWireMessage) -> Result<(), String> {
        self.sent.lock().expect("lock").push(msg);
        self.notify.notify_waiters();
        Ok(())
    }

    async fn retire(&self, reason: GoodbyeReason) -> Result<(), String> {
        self.sent.lock().expect("lock").push(PeerWireMessage::Goodbye { reason });
        self.notify.notify_waiters();
        Ok(())
    }
}

async fn wait_for_local_state(sent: &Arc<StdMutex<Vec<PeerWireMessage>>>, notify: &Notify, node_id: &NodeId) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let notified = notify.notified();
            let complete = sent
                .lock()
                .expect("lock")
                .iter()
                .any(|message| matches!(message, PeerWireMessage::HostIdentity(summary) if summary.node.node_id == *node_id));
            if complete {
                return;
            }
            notified.await;
        }
    })
    .await
    .expect("timed out waiting for local peer state");
}

fn local_summary_count(messages: &[PeerWireMessage], node_id: &NodeId) -> usize {
    messages.iter().filter(|message| matches!(message, PeerWireMessage::HostIdentity(summary) if summary.node.node_id == *node_id)).count()
}

#[tokio::test(start_paused = true)]
async fn peer_connect_triggers_local_state_send() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_path = tmp.path().join("repo");
    init_git_repo(&repo_path);
    let config = test_config_store(tmp.path().join("config"));
    let host_a = HostName::new("host-a");
    let _host_b = HostName::new("host-b");
    let node_b = test_node_id("host-b");

    let daemon = InProcessDaemon::new(
        vec![repo_path.clone()],
        config,
        fake_discovery(false),
        host_a.clone(),
        std::sync::Arc::new(flotilla_discovery_testkit::HostPeerOverlay::default()),
    )
    .await;
    let node_a = daemon.node_id().clone();

    let sent = Arc::new(StdMutex::new(Vec::new()));
    let notify = Arc::new(Notify::new());
    let sender: Arc<dyn PeerSender> = Arc::new(NotifyPeerSender { sent: Arc::clone(&sent), notify: Arc::clone(&notify) });
    let peer_manager = Arc::new(Mutex::new(PeerManager::new(node_a.clone())));
    let generation = {
        let mut pm = peer_manager.lock().await;
        ensure_test_connection_generation(&mut pm, &node_b, || Arc::clone(&sender))
    };

    let (_handle, peer_connected_tx) =
        flotilla_daemon_testkit::server::spawn_test_peer_networking(Arc::clone(&daemon), Arc::clone(&peer_manager));

    peer_connected_tx
        .send(PeerConnectionEvent::Connected(PeerConnectedNotice { peer: node_b.clone(), generation, resource_socket_path: None }))
        .expect("send notice");

    wait_for_local_state(&sent, &notify, &node_a).await;

    let messages = sent.lock().expect("lock");
    assert!(
        messages.iter().any(|m| matches!(m, PeerWireMessage::HostIdentity(s) if s.node.node_id == node_a)),
        "peer should receive HostSummary from host-a, got: {messages:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn peer_reconnect_resends_local_state() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let repo_path = tmp.path().join("repo");
    init_git_repo(&repo_path);
    let config = test_config_store(tmp.path().join("config"));
    let host_a = HostName::new("host-a");
    let _host_b = HostName::new("host-b");
    let node_b = test_node_id("host-b");

    let daemon = InProcessDaemon::new(
        vec![repo_path.clone()],
        config,
        fake_discovery(false),
        host_a.clone(),
        std::sync::Arc::new(flotilla_discovery_testkit::HostPeerOverlay::default()),
    )
    .await;
    let node_a = daemon.node_id().clone();

    let sent = Arc::new(StdMutex::new(Vec::new()));
    let notify = Arc::new(Notify::new());
    let sender: Arc<dyn PeerSender> = Arc::new(NotifyPeerSender { sent: Arc::clone(&sent), notify: Arc::clone(&notify) });
    let peer_manager = Arc::new(Mutex::new(PeerManager::new(node_a.clone())));
    let gen1 = {
        let mut pm = peer_manager.lock().await;
        ensure_test_connection_generation(&mut pm, &node_b, || Arc::clone(&sender))
    };

    let (_handle, peer_connected_tx) =
        flotilla_daemon_testkit::server::spawn_test_peer_networking(Arc::clone(&daemon), Arc::clone(&peer_manager));

    // First connection
    peer_connected_tx
        .send(PeerConnectionEvent::Connected(PeerConnectedNotice { peer: node_b.clone(), generation: gen1, resource_socket_path: None }))
        .expect("send notice 1");
    wait_for_local_state(&sent, &notify, &node_a).await;

    let first_count = sent.lock().expect("lock").len();
    let first_summary_count = local_summary_count(&sent.lock().expect("lock"), &node_a);
    assert!(first_count > 0, "first connect should have sent messages");

    // Disconnect + reconnect
    let gen2 = {
        let mut pm = peer_manager.lock().await;
        pm.disconnect_peer(&node_b, gen1);
        ensure_test_connection_generation(&mut pm, &node_b, || Arc::clone(&sender))
    };

    peer_connected_tx
        .send(PeerConnectionEvent::Connected(PeerConnectedNotice { peer: node_b.clone(), generation: gen2, resource_socket_path: None }))
        .expect("send notice 2");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let notified = notify.notified();
            if local_summary_count(&sent.lock().expect("lock"), &node_a) > first_summary_count {
                break;
            }
            notified.await;
        }
    })
    .await
    .expect("timed out waiting for reconnect local state");

    let total_count = sent.lock().expect("lock").len();
    assert!(total_count > first_count, "reconnect should resend local state (first: {first_count}, total: {total_count})");
}
