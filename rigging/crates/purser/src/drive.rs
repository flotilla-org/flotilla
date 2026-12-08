//! The driver: puts one client, one credential and one binding read from
//! local files, then points a harness at the proxy with a fresh client secret
//! and the proxy's CA, and takes the objects down again when it is done.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::ExitStatus,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use purser_types::{Binding, Client, Control, Credential, Destination, Header, Material};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::{
    process::Command,
    signal::unix::{SignalKind, signal},
    task::JoinHandle,
    time::{Instant, MissedTickBehavior, interval},
};
use tracing::{info, warn};

/// The driver's TOML file.
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct DriveConfig {
    pub control_socket: PathBuf,
    /// The proxy's `host:port` as the harness reaches it, which inside a
    /// vessel is a name and port of the vessel's own.
    pub proxy: String,
    /// The CA certificate's path as the harness sees it.
    pub ca_certificate: PathBuf,
    pub client: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub lease_seconds: Option<u64>,
    #[serde(default)]
    pub private: Vec<String>,
    #[serde(rename = "destination")]
    pub destinations: Vec<Destination>,
    pub credential: CredentialFile,
    #[serde(default)]
    pub harness: Harness,
    /// How often the proxy and the material file are checked.
    #[serde(default = "default_poll_seconds")]
    pub poll_seconds: u64,
}

fn default_poll_seconds() -> u64 {
    5
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct CredentialFile {
    pub id: String,
    pub destinations: Vec<String>,
    pub header: Header,
    /// Read whole, less trailing whitespace.
    pub material_file: PathBuf,
    #[serde(default, with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    /// Variables set as given, such as a placeholder for the token.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Variables set to the CA certificate's path.
    #[serde(default = "default_ca_env")]
    pub ca_env: Vec<String>,
}

impl Default for Harness {
    fn default() -> Self {
        Self { env: BTreeMap::new(), ca_env: default_ca_env() }
    }
}

fn default_ca_env() -> Vec<String> {
    vec!["NODE_EXTRA_CA_CERTS".into()]
}

impl DriveConfig {
    pub fn load(path: &Path) -> io::Result<Self> {
        toml::from_str(&fs::read_to_string(path)?).map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
    }

    fn binding(&self) -> String {
        format!("{}.{}", self.client, self.credential.id)
    }
}

/// Puts the objects, runs `command` (or, without one, waits for a signal)
/// with the harness's variables set, then deletes the objects. Returns the
/// command's status.
pub async fn run(config: DriveConfig, env_file: Option<&Path>, command: &[String]) -> io::Result<Option<ExitStatus>> {
    let driver = Driver::start(config).await?;
    let result = async {
        if let Some(path) = env_file {
            write_env_file(path, driver.env())?;
        }
        if command.is_empty() {
            wait_for_signal().await?;
            return Ok(None);
        }
        let mut child = Command::new(&command[0]).args(&command[1..]).envs(driver.env()).spawn()?;
        tokio::select! {
            status = child.wait() => status.map(Some),
            result = wait_for_signal() => {
                child.start_kill()?;
                child.wait().await?;
                result.map(|()| None)
            }
        }
    }
    .await;
    driver.stop().await;
    result
}

/// The objects put, and kept: the client's lease renewed at half its
/// length, everything put again when the proxy's boot id changes, and the
/// credential put with a newer generation when its material file changes.
pub struct Driver {
    config: Arc<DriveConfig>,
    env: BTreeMap<String, String>,
    keeper: JoinHandle<()>,
}

impl Driver {
    pub async fn start(config: DriveConfig) -> io::Result<Self> {
        let config = Arc::new(config);
        let control = Control::new(&config.control_socket).map_err(io::Error::other)?;
        let secret = secret()?;
        let mut state = Kept { secret, material: String::new(), generation: 0, boot_id: String::new(), renew_at: Instant::now() };
        state.read_material(&config)?;
        state.put_all(&control, &config).await?;
        let env = harness_env(&config, &state.secret);
        let keeper = tokio::spawn(keep(control, config.clone(), state));
        Ok(Self { config, env, keeper })
    }

    /// The harness's variables.
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// Stops keeping the objects and deletes them.
    pub async fn stop(self) {
        self.keeper.abort();
        if let Ok(control) = Control::new(&self.config.control_socket) {
            take_down(&control, &self.config).await;
        }
    }
}

struct Kept {
    secret: String,
    material: String,
    generation: u64,
    boot_id: String,
    renew_at: Instant,
}

impl Kept {
    /// Reads the material file; true when it changed, with a newer generation.
    fn read_material(&mut self, config: &DriveConfig) -> io::Result<bool> {
        let material = fs::read_to_string(&config.credential.material_file)?.trim_end().to_owned();
        if material == self.material {
            return Ok(false);
        }
        self.material = material;
        // Milliseconds since the epoch, so a restarted driver still puts a newer generation.
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_millis() as u64;
        self.generation = now.max(self.generation + 1);
        Ok(true)
    }

    fn credential(&self, file: &CredentialFile) -> Credential {
        Credential {
            destinations: file.destinations.clone(),
            header: file.header.clone(),
            material: Material(self.material.clone()),
            generation: self.generation,
            expires_at: file.expires_at,
        }
    }

    async fn put_client(&mut self, control: &Control, config: &DriveConfig) -> io::Result<()> {
        let client = Client {
            group: config.group.clone(),
            credential_sha256: hex(&Sha256::digest(self.secret.as_bytes())),
            destinations: config.destinations.clone(),
            private: config.private.clone(),
            lease_seconds: config.lease_seconds,
        };
        let lease = control.put_client(&config.client, &client).await.map_err(io::Error::other)?;
        let remaining = (lease.lease_expires_at - OffsetDateTime::now_utc()).max(time::Duration::ZERO);
        self.renew_at = Instant::now() + Duration::try_from(remaining / 2).unwrap_or_default();
        Ok(())
    }

    async fn put_all(&mut self, control: &Control, config: &DriveConfig) -> io::Result<()> {
        let boot_id = control.status().await.map_err(io::Error::other)?.boot_id;
        self.put_client(control, config).await?;
        control.put_credential(&config.credential.id, &self.credential(&config.credential)).await.map_err(io::Error::other)?;
        let binding = Binding { client: config.client.clone(), credential: config.credential.id.clone() };
        control.put_binding(&config.binding(), &binding).await.map_err(io::Error::other)?;
        // Only now, so a put that failed is tried again on the next tick.
        self.boot_id = boot_id;
        Ok(())
    }

    async fn tick(&mut self, control: &Control, config: &DriveConfig) -> io::Result<()> {
        if control.status().await.map_err(io::Error::other)?.boot_id != self.boot_id {
            info!("the proxy restarted; putting the objects again");
            return self.put_all(control, config).await;
        }
        if self.read_material(config)? {
            info!(generation = self.generation, "material changed; putting a new generation");
            control.put_credential(&config.credential.id, &self.credential(&config.credential)).await.map_err(io::Error::other)?;
        }
        if Instant::now() >= self.renew_at {
            self.put_client(control, config).await?;
        }
        Ok(())
    }
}

async fn keep(control: Control, config: Arc<DriveConfig>, mut state: Kept) {
    let mut ticks = interval(Duration::from_secs(config.poll_seconds));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        if let Err(error) = state.tick(&control, &config).await {
            warn!(%error, "keeping the proxy's objects failed; trying again");
        }
    }
}

async fn take_down(control: &Control, config: &DriveConfig) {
    let _ = control.delete_binding(&config.binding()).await;
    let _ = control.delete_credential(&config.credential.id).await;
    let _ = control.delete_client(&config.client).await;
}

/// The variables a harness needs: the proxy with this run's client secret
/// in its userinfo, and the CA.
pub fn harness_env(config: &DriveConfig, secret: &str) -> BTreeMap<String, String> {
    let mut env = config.harness.env.clone();
    let proxy = format!("http://{}:{secret}@{}", config.client, config.proxy);
    env.insert("HTTPS_PROXY".into(), proxy.clone());
    env.insert("https_proxy".into(), proxy);
    for name in &config.harness.ca_env {
        env.insert(name.clone(), config.ca_certificate.display().to_string());
    }
    env
}

/// `NAME=value` lines, mode 0600.
fn write_env_file(path: &Path, env: &BTreeMap<String, String>) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    for (name, value) in env {
        writeln!(file, "{name}={value}")?;
    }
    Ok(())
}

async fn wait_for_signal() -> io::Result<()> {
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(hex(&bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
