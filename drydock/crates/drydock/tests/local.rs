//! A daemon configured with the `local` provider takes a launch through to an
//! agent it has connected to, the whole path a convoy's crew uses, with no
//! credential configured and no cloud or container runtime involved.
#![cfg(target_os = "linux")]
#[path = "../../drydock-host/tests/support/agent.rs"]
mod agent;
use drydock::{
    HostConnection,
    config::Config,
    daemon::{Daemon, HostOption, ProviderApi, Seams},
    launch::LaunchOptions,
};
use drydock_protocol::*;
use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct Digests;
#[async_trait::async_trait]
impl drydock::launch::ImageResolver for Digests {
    async fn resolve(&self, image: &str) -> Result<String, drydock::client::Error> {
        Ok(image.into())
    }
}

/// The agent build drydock pushes to a vessel: the very binary the vessel runs.
struct Build;
#[async_trait::async_trait]
impl drydock::daemon::AgentBuilds for Build {
    async fn build(&self, _: &Platform) -> Result<rigging_pinned_file::PinnedFile, String> {
        Ok(rigging_pinned_file::PinnedFile::new(agent::agent_binary()))
    }
}

async fn start(dir: &Path) -> Arc<Daemon> {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let socket = dir.join("host.sock");
    if !socket.exists() {
        let mut registry = drydock_host::reference::registry();
        registry.extend(drydock_host::local::registry());
        let host = drydock_host::Host::new(registry);
        let served = socket.clone();
        tokio::spawn(async move { host.serve_unix(served, std::future::pending()).await.unwrap() });
        tokio::time::timeout(Duration::from_secs(5), async {
            while !socket.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    // An agent that exits as it starts.
    let broken = dir.join("broken-agent");
    std::fs::write(&broken, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The provider has no `credential`: a local vessel needs none.
    let text = format!(
        "[providers.local]\nmodule='local'\nimage='image@sha256:{digest}'\nsettings={{root='{}', agent='{}'}}\n\
         [providers.broken]\nmodule='local'\nimage='image@sha256:{digest}'\nsettings={{root='{}', agent='{}'}}\n\
         [providers.guarded]\nmodule='reference'\nimage='image@sha256:{digest}'\n",
        dir.join("vessels").display(),
        agent::agent_binary().display(),
        dir.join("broken").display(),
        broken.display(),
        digest = "a".repeat(64)
    );
    let run = dir.join("run");
    let option = HostOption { optional: false, name: "rust".into(), connection: HostConnection::ExternalUnix { path: socket } };
    let seams = Seams { builds: Arc::new(Build), ..Seams::new(Arc::new(Digests)) };
    Daemon::start_with_seams(Config::parse(&text).unwrap(), &run, run.join("keys"), vec![option], seams).await.unwrap()
}

#[tokio::test]
async fn launch_reaches_an_agent_and_the_vessel_lives_through_its_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = start(dir.path()).await;
    let providers = daemon.providers();
    let local = providers.iter().find(|p| p.provider == "local").unwrap();
    assert_eq!(local.readiness, Readiness::Ready);
    assert!(local.capabilities.agent);
    // Leaving out a credential is no way round one a module needs.
    let guarded = providers.iter().find(|p| p.provider == "guarded").unwrap();
    assert!(matches!(guarded.readiness, Readiness::MissingCredential { .. }), "{:?}", guarded.readiness);

    // Launch returns only once drydock has connected to the vessel's current agent.
    let vessel = daemon.launch("local", &LaunchOptions::default()).await.unwrap();
    assert_eq!(vessel.state, Observation::Running);
    assert_eq!(vessel.platform, Some(Platform::current()));
    assert!(dir.path().join("vessels").join(&vessel.id).join("run/drydock/agent.sock").exists());

    let token = daemon.suspend("local", &vessel.id).await.unwrap();
    assert!(matches!(daemon.inspect("local", &vessel.id).await.unwrap().state, Observation::Stopped { .. }));
    daemon.resume("local", &vessel.id, &token).await.unwrap();
    assert_eq!(daemon.inspect("local", &vessel.id).await.unwrap().state, Observation::Running);
    let mut stream = daemon.relay("local", &vessel.id).await.unwrap();
    stream.write_all(b"GET /hello HTTP/1.1\r\nhost: agent\r\nconnection: close\r\n\r\n").await.unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");

    daemon.destroy("local", &vessel.id).await.unwrap();
    assert!(daemon.list("local").await.unwrap().is_empty());
    assert!(!dir.path().join("vessels").join(&vessel.id).exists());
}

// A change of what a provider declares, here the credential it was missing, is
// told on the event stream once, naming the provider; one that stays as it was
// tells nothing, however often drydockd looks at its host.
#[tokio::test]
async fn a_change_of_what_a_provider_declares_is_told() {
    use futures::StreamExt;
    let dir = tempfile::tempdir().unwrap();
    let daemon = start(dir.path()).await;
    assert!(ProviderApi::hello(&*daemon).await.unwrap().tells_declarations);
    let mut events = ProviderApi::observe(&*daemon, None).await.unwrap();
    let mut told = async |within: Duration| {
        tokio::time::timeout(within, async {
            loop {
                if let ObserveRecord::Event { event } = events.next().await.unwrap().unwrap()
                    && event.event == EventKind::Declared
                {
                    return event.provider;
                }
            }
        })
        .await
        .ok()
    };
    // Three passes over the host.
    assert_eq!(told(Duration::from_secs(3)).await, None);
    ProviderApi::credential(&*daemon, "guarded", Secret::new("token")).await.unwrap();
    assert_eq!(told(Duration::from_secs(5)).await.as_deref(), Some("guarded"));
    assert_eq!(ProviderApi::provider(&*daemon, "guarded").await.unwrap().readiness, Readiness::Ready);
    assert_eq!(told(Duration::from_secs(2)).await, None);
}

// A provision whose agent cannot start fails, and names the vessel it left,
// which stays listed under its label until the client destroys it.
#[tokio::test]
async fn a_failed_provision_names_what_it_left() {
    let dir = tempfile::tempdir().unwrap();
    let daemon = start(dir.path()).await;
    let (prepared, size) = daemon.prepare("broken", &LaunchOptions::default()).await.unwrap();
    let request = ProvisionRequest {
        caller: None,
        label: "left".into(),
        prepared,
        size,
        egress: EgressRequest::Open,
        ssh_public_key: None,
        mounts: vec![],
        devices: vec![],
        overcommit: None,
    };
    let failure = daemon.provision("broken", &request).await.unwrap_err();
    let Left::Made { provider, id } = failure.left else { panic!("{failure}") };
    assert_eq!(provider, "broken");
    let listed = daemon.list("broken").await.unwrap();
    assert_eq!(listed.iter().map(|e| (e.id.as_str(), e.label.as_deref())).collect::<Vec<_>>(), [(id.as_str(), Some("left"))]);
    daemon.destroy("broken", &id).await.unwrap();
}

/// Connects from inside a local vessel by running a command through its agent.
struct ThroughAgent(drydock_agent::Client);
#[async_trait::async_trait]
impl drydock::conformance::GuestConnect for ThroughAgent {
    async fn echo(&self, address: &drydock::conformance::GuestAddress, payload: &[u8]) -> Result<Vec<u8>, String> {
        use drydock::conformance::GuestAddress;
        let (kind, target) = match address {
            GuestAddress::Tcp(a) => ("tcp", a.clone()),
            GuestAddress::Unix(p) => ("unix", p.clone()),
        };
        let script = "import socket,sys\n\
            kind,target,payload=sys.argv[1],sys.argv[2],bytes.fromhex(sys.argv[3])\n\
            if kind=='unix':\n s=socket.socket(socket.AF_UNIX); s.connect(target)\n\
            else:\n host,port=target.rsplit(':',1); s=socket.create_connection((host,int(port)),timeout=10)\n\
            s.settimeout(10); s.sendall(payload); s.shutdown(socket.SHUT_WR)\n\
            data=b''\n\
            while True:\n chunk=s.recv(4096)\n if not chunk: break\n data+=chunk\n\
            sys.stdout.buffer.write(data)";
        let hex: String = payload.iter().map(|b| format!("{b:02x}")).collect();
        let request = drydock_agent::Exec::new("python3", ["-c", script, kind, &target, &hex]);
        let (out, err, status) =
            self.0.run(request, 1 << 16).await.map_err(|e| format!("running python3 in the vessel (it must be installed): {e}"))?;
        if status.success() { Ok(out) } else { Err(String::from_utf8_lossy(&err).into_owned()) }
    }
}

// Each way the local module declares works: the vessel reaches a listener
// that only this host can reach, over the host's own network and through an
// outward exposure.
#[tokio::test]
async fn local_ways_to_reach_a_destination_work() {
    use drydock::conformance::reach_way;
    let dir = tempfile::tempdir().unwrap();
    let daemon = start(dir.path()).await;
    let providers = daemon.providers();
    let local = providers.iter().find(|p| p.provider == "local").unwrap();
    assert_eq!(local.capabilities.reach_ways, [ReachWay::HostNetwork, ReachWay::OutwardExposure]);
    // A module that runs no agent carries no exposure and declares no way.
    let guarded = providers.iter().find(|p| p.provider == "guarded").unwrap();
    assert!(guarded.capabilities.reach_ways.is_empty());

    let vessel = daemon.launch("local", &LaunchOptions::default()).await.unwrap();
    let build = std::fs::read(agent::agent_binary()).unwrap();
    let open = || async {
        let stream = daemon.relay("local", &vessel.id).await.map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(Box::new(stream) as _)
    };
    let client = drydock_agent::Client::connect_current(open, &Platform::current(), &build[..], Duration::from_secs(10)).await.unwrap();
    let guest = ThroughAgent(client);
    let environment = daemon.inspect("local", &vessel.id).await.unwrap();
    let directory = dir.path().join("vessels").join(&vessel.id);
    for way in [ReachWay::HostNetwork, ReachWay::OutwardExposure] {
        reach_way(&*daemon, "local", &environment, way, &guest, directory.to_str().unwrap(), Duration::from_secs(30))
            .await
            .unwrap_or_else(|e| panic!("{way:?}: {e}"));
    }
    // A check that times out still removes its exposure.
    struct Hangs;
    #[async_trait::async_trait]
    impl drydock::conformance::GuestConnect for Hangs {
        async fn echo(&self, _: &drydock::conformance::GuestAddress, _: &[u8]) -> Result<Vec<u8>, String> {
            std::future::pending().await
        }
    }
    let timed_out =
        reach_way(&*daemon, "local", &environment, ReachWay::OutwardExposure, &Hangs, directory.to_str().unwrap(), Duration::from_secs(2))
            .await;
    assert_eq!(timed_out, Err("timed out waiting for the way to work".into()));
    assert!(daemon.outwards("local", &vessel.id).await.unwrap().is_empty(), "the exposure was left behind");
    // The module declares no way it does not have.
    let reference = daemon.inspect("local", &vessel.id).await.unwrap();
    assert!(reach_way(&*daemon, "guarded", &reference, ReachWay::HostNetwork, &guest, "/", Duration::from_secs(5)).await.is_err());
    daemon.destroy("local", &vessel.id).await.unwrap();
}
