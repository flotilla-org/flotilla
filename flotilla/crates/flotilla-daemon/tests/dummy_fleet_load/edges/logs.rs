//! Session logs: the store they ship to, and a client that watches every crew's conversation. The
//! files are [`super::vessels`]', and what is written in them [`super::outside`]'s.

use std::{
    collections::HashMap,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};

use flotilla_config::RelayConfig;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_daemon::server::{HookEndpoint, MainHttp, MainSocketCaller};
use flotilla_engine_messages::session_address;
use flotilla_resources::crew_sessions;
use object_store::ObjectStore;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::task::AbortOnDropHandle;

use crate::env_or;

/// This install's bucket on the relay outside, through the client a `[relay]` section gives.
pub(super) fn store(directory: &Path) -> Arc<dyn ObjectStore> {
    let relay = std::fs::read(directory.join("relay.json")).expect("the relay's address");
    let relay: serde_json::Value = serde_json::from_slice(&relay).expect("the relay's address");
    let text = |name: &str| relay[name].as_str().expect("a relay").to_owned();
    let relay = RelayConfig { endpoint: text("endpoint"), install_id: text("install"), consumer_token_file: text("token_file").into() };
    flotilla_relay_store::connect(&relay).expect("the relay's store")
}

/// Watches each running crew's conversation, as a person's page does each it shows: of the first
/// `FLOTILLA_LOAD_WATCHED` crews, or of them all.
pub(super) fn watch_conversations(daemon: Arc<InProcessDaemon>, bytes: Arc<AtomicU64>) -> AbortOnDropHandle<()> {
    let http = MainHttp::for_daemon(&daemon, HookEndpoint::default());
    AbortOnDropHandle::new(tokio::spawn(async move {
        let most = env_or("FLOTILLA_LOAD_WATCHED", usize::MAX);
        let mut watched: HashMap<String, AbortOnDropHandle<()>> = HashMap::new();
        loop {
            let reads = daemon.lifecycle_reads();
            let sessions = crew_sessions::listed(reads.as_ref()).expect("the crews' sessions");
            let running = sessions.iter().filter(|session| session.here() && session.is_agent() && session.is_running());
            let running = running.filter_map(|session| {
                let address = session_address(session.launch().home(), session.convoy()?, session.role(), session.crew_id()?)?;
                Some((session.name().to_owned(), address))
            });
            let running = running.collect::<HashMap<_, _>>();
            watched.retain(|name, _| running.contains_key(name));
            for (name, address) in running {
                if watched.len() >= most {
                    break;
                }
                let http = &http;
                let address = flotilla_address::encode(address.as_str());
                watched
                    .entry(name)
                    .or_insert_with(|| AbortOnDropHandle::new(tokio::spawn(watch(http.clone(), address, Arc::clone(&bytes)))));
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }))
}

/// Reads the conversation at `address` as it is sent, keeping none of it, and asks again when that
/// ends: until the crew has begun it, the daemon refuses.
async fn watch(http: MainHttp, address: String, bytes: Arc<AtomicU64>) {
    let mut buffer = vec![0; 4096];
    loop {
        let (mut client, mut server) = tokio::net::UnixStream::pair().expect("a socket pair");
        let http = http.clone();
        let serving = tokio::spawn(async move {
            let first = server.read_u8().await.expect("a request");
            http.serve(server, first, MainSocketCaller::Local).await
        });
        let _serving = AbortOnDropHandle::new(serving);
        let request = format!(
            "GET /v1/conversations/{address}/events HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/cbor-seq\r\nConnection: close\r\n\r\n"
        );
        client.write_all(request.as_bytes()).await.expect("a request");
        while let Ok(read @ 1..) = client.read(&mut buffer).await {
            bytes.fetch_add(read as u64, Ordering::Relaxed);
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}
