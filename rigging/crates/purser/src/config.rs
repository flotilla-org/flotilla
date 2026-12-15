use std::{fs, io, net::SocketAddr, path::Path, path::PathBuf, time::Duration};

use serde::Deserialize;

/// The proxy's TOML configuration.
#[derive(Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where harnesses send `CONNECT` over TCP.
    #[serde(default)]
    pub listen: Option<SocketAddr>,
    /// Where harnesses send `CONNECT` over a Unix socket, mode 0600, under the
    /// same rules as the control socket. At least one of `listen` and
    /// `proxy_socket` is needed.
    #[serde(default)]
    pub proxy_socket: Option<PathBuf>,
    /// The control API's Unix socket, mode 0600. Its directory must exist,
    /// belong to this user and admit nobody else.
    pub control_socket: PathBuf,
    /// PEM certificate and key of the CA that mints leaves for terminated
    /// destinations. Harnesses trust the certificate.
    pub ca_certificate: PathBuf,
    pub ca_key: PathBuf,
    /// PEM certificates trusted for upstream servers beside the Mozilla roots.
    #[serde(default)]
    pub upstream_roots: Option<PathBuf>,
    /// How long a client is honoured after its controller's last event
    /// stream closes, when its put names no lease.
    #[serde(default = "default_lease_seconds")]
    pub lease_seconds: u64,
    /// How long open connections outlive their client's lease, its deletion
    /// or the proxy's own shutdown.
    #[serde(default = "default_grace_seconds")]
    pub grace_seconds: u64,
    /// Lets a destination a client lists as private resolve to this host's
    /// own loopback, for tests and single-host labs. Off, loopback is never
    /// reached.
    #[serde(default)]
    pub allow_loopback: bool,
}

fn default_lease_seconds() -> u64 {
    3600
}

fn default_grace_seconds() -> u64 {
    30
}

impl Config {
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = fs::read_to_string(path)?;
        toml::from_str(&text).map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
    }

    pub fn lease(&self) -> Duration {
        Duration::from_secs(self.lease_seconds)
    }

    pub fn grace(&self) -> Duration {
        Duration::from_secs(self.grace_seconds)
    }
}
