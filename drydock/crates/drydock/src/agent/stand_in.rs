//! An in-process SSH gateway and vessel for clients' tests of agent reach. It
//! serves a real agent, and dials it as an SSH local forward does: one
//! connection to the agent's socket, cut when the agent dies. Guest paths in
//! the agent's requests are this host's own paths. It is test support for
//! drydock and its embedding clients, never a production dialer.
use super::SshDialer;
use async_trait::async_trait;
use drydock_protocol::Platform;
use drydock_transport::{ByteStream, ssh::SshConfig};
use rigging_pinned_file::PinnedFile;
use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    net::{UnixListener, UnixStream},
    task::JoinHandle,
};

/// The one agent build a test's daemon has for every platform.
pub struct Build {
    _directory: tempfile::TempDir,
    file: PinnedFile,
}
impl Build {
    pub fn of(build: &[u8]) -> Self {
        let directory = tempfile::tempdir().expect("a directory for the build");
        let path = directory.path().join("drydock-agent");
        std::fs::write(&path, build).expect("the build is written");
        Self { _directory: directory, file: PinnedFile::new(path) }
    }
}
#[async_trait]
impl crate::daemon::AgentBuilds for Build {
    async fn build(&self, _: &Platform) -> Result<PinnedFile, String> {
        Ok(self.file.clone())
    }
}

pub struct Gateway {
    agent_socket: PathBuf,
    executable: PathBuf,
    /// Stands in for nft: it takes the capture table and installs nothing,
    /// so captured connections reach the agent only through its explicit
    /// proxy port. The last table it was given is left in `nft.rules` beside it.
    nft: PathBuf,
    /// Capture binds its ports on this host, so each gateway's agent takes
    /// ports claimed here rather than a vessel's fixed ones. Every agent it
    /// serves keeps them, as a restarted vessel agent keeps its own.
    claimed: drydock_agent::ClaimedPorts,
    fingerprint: String,
    platform: Platform,
    /// The agent's own environment, where it is not this test's.
    environment: Option<Vec<(std::ffi::OsString, std::ffi::OsString)>>,
    /// The space its agent keeps for the system's writes.
    reserved: Mutex<Option<PathBuf>>,
    dials: AtomicUsize,
    agent: Mutex<Option<JoinHandle<()>>>,
    /// Bumped when the agent dies, cutting every connection it served.
    cut: tokio::sync::watch::Sender<u64>,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Gateway {
    /// Serve an agent whose fingerprint is `build`'s, with its socket in `directory`.
    pub fn start(directory: &Path, build: &[u8]) -> io::Result<Arc<Self>> {
        Self::start_as(directory, build, Platform::current())
    }

    /// As [`Gateway::start`], with the agent reporting `platform`: the vessel
    /// stands in for a guest of the platform it was prepared for, whatever
    /// host the test runs on.
    pub fn start_as(directory: &Path, build: &[u8], platform: Platform) -> io::Result<Arc<Self>> {
        Self::start_with(directory, build, platform, None)
    }

    /// As [`Gateway::start_as`], with the agent's processes starting from
    /// `environment` rather than this test's: the vessel stands in for one
    /// whose agent runs as another user, as a container's agent runs as root
    /// with root's `HOME`, which its vessel user cannot read.
    pub fn start_with_environment(
        directory: &Path,
        build: &[u8],
        platform: Platform,
        environment: impl IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
    ) -> io::Result<Arc<Self>> {
        Self::start_with(directory, build, platform, Some(environment.into_iter().collect()))
    }

    fn start_with(
        directory: &Path,
        build: &[u8],
        platform: Platform,
        environment: Option<Vec<(std::ffi::OsString, std::ffi::OsString)>>,
    ) -> io::Result<Arc<Self>> {
        let gateway = Arc::new(Self {
            agent_socket: directory.join("agent.sock"),
            executable: directory.join("drydock-agent"),
            nft: directory.join("nft"),
            claimed: drydock_agent::ClaimedPorts::new()?,
            fingerprint: format!("{:x}", Sha256::digest(build)),
            platform,
            environment,
            reserved: Mutex::default(),
            dials: AtomicUsize::new(0),
            agent: Mutex::default(),
            cut: tokio::sync::watch::channel(0).0,
        });
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&gateway.nft, "#!/bin/sh\n[ \"$1\" = list ] && exit 1\ncat > \"$0.rules\"\n")?;
            std::fs::set_permissions(&gateway.nft, std::fs::Permissions::from_mode(0o755))?;
        }
        gateway.restart()?;
        Ok(gateway)
    }

    /// Restart the agent with `directory` for the system's own writes. It is
    /// used only while a [`drydock_agent::StandInDisk`] there sets it apart
    /// from the vessel's other disks.
    pub fn reserve(&self, directory: &Path) -> io::Result<()> {
        *self.reserved.lock().unwrap() = Some(directory.to_owned());
        self.restart()
    }

    /// The agent dies, closing every connection; its socket refuses new ones.
    pub fn stop(&self) {
        if let Some(agent) = self.agent.lock().unwrap().take() {
            agent.abort();
        }
        self.cut.send_modify(|generation| *generation += 1);
    }

    /// A new agent serves the vessel, as its supervisor restarts it: it has
    /// none of the configuration or forwards the previous one was given.
    pub fn restart(&self) -> io::Result<()> {
        self.stop();
        match std::fs::remove_file(&self.agent_socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(&self.agent_socket)?;
        let mut agent = drydock_agent::Agent::new(listener, self.fingerprint.clone(), self.executable.clone())
            .with_platform(self.platform.clone())
            .with_capture_system(self.nft.clone(), self.agent_socket.with_file_name("ca.pem"))
            .with_capture_ports(self.claimed.ports)
            .with_disk_period(std::time::Duration::from_millis(50));
        if let Some(reserved) = self.reserved.lock().unwrap().clone() {
            agent = agent.with_reserved(Ok(reserved));
        }
        if let Some(environment) = &self.environment {
            agent = agent.with_environment(environment.iter().cloned());
        }
        *self.agent.lock().unwrap() = Some(tokio::spawn(async move {
            let _ = agent.run().await;
        }));
        Ok(())
    }

    /// The port of the agent's explicit proxy on 127.0.0.1, which a vessel's
    /// clients name in `HTTPS_PROXY`.
    pub fn proxy_port(&self) -> u16 {
        self.claimed.ports.proxy
    }

    /// How many times a client dialled, refused dials included.
    pub fn dials(&self) -> usize {
        self.dials.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl SshDialer for Gateway {
    async fn dial(&self, _: SshConfig) -> io::Result<ByteStream> {
        self.dials.fetch_add(1, Ordering::Relaxed);
        // The connection runs through a pair this gateway can cut, as a dying
        // agent process closes its end of every connection.
        let agent = UnixStream::connect(&self.agent_socket).await?;
        let (near, far) = UnixStream::pair()?;
        let mut cut = self.cut.subscribe();
        tokio::spawn(async move {
            let (mut far, mut agent) = (far, agent);
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut far, &mut agent) => {}
                _ = cut.changed() => {}
            }
        });
        Ok(Box::new(near))
    }
}
