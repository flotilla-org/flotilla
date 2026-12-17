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
    time::{SystemTime, UNIX_EPOCH},
};

use purser_types::{Binding, Client, Control, Credential, Destination, Events, Header, Material, Unnamed};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use tokio::{
    process::Command,
    signal::unix::{SignalKind, signal},
    sync::{mpsc, oneshot},
    task::JoinHandle,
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
    /// The controller id the client is kept under; the client's id when absent.
    #[serde(default)]
    pub controller: Option<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub lease_seconds: Option<u64>,
    #[serde(default)]
    pub private: Vec<String>,
    #[serde(rename = "destination")]
    pub destinations: Vec<Destination>,
    /// What happens to destinations not named; absent, they are refused.
    #[serde(default)]
    pub unnamed: Option<Unnamed>,
    pub credential: CredentialFile,
    #[serde(default)]
    pub harness: Harness,
    /// How many reconnects in a row may fail before the driver gives up.
    #[serde(default = "default_reconnect_limit")]
    pub reconnect_limit: u32,
}

fn default_reconnect_limit() -> u32 {
    3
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

    fn controller(&self) -> &str {
        self.controller.as_deref().unwrap_or(&self.client)
    }
}

/// Puts the objects, runs `command` (or, without one, waits for a signal)
/// with the harness's variables set, then deletes the objects. SIGHUP reads
/// the material file again. Returns the command's status.
pub async fn run(config: DriveConfig, env_file: Option<&Path>, command: &[String]) -> io::Result<Option<ExitStatus>> {
    let mut driver = Driver::start(config).await?;
    let result = async {
        if let Some(path) = env_file {
            write_env_file(path, driver.env())?;
        }
        // Before the child, so a signal never meets the default action.
        let mut hangup = signal(SignalKind::hangup())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let mut child = match command.split_first() {
            Some((program, arguments)) => Some(Command::new(program).args(arguments).envs(driver.env()).spawn()?),
            None => None,
        };
        let reloads = driver.reloads.clone();
        let outcome = loop {
            tokio::select! {
                status = async {
                    match child.as_mut() {
                        Some(child) => child.wait().await,
                        None => std::future::pending().await,
                    }
                } => return status.map(Some),
                _ = hangup.recv() => if let Err(error) = reload(&reloads).await {
                    warn!(%error, "reading or putting the material failed");
                },
                result = tokio::signal::ctrl_c() => break result.map(|()| None),
                _ = terminate.recv() => break Ok(None),
                error = driver.failed() => break Err(error),
            }
        };
        if let Some(child) = child.as_mut() {
            child.start_kill()?;
            child.wait().await?;
        }
        outcome
    }
    .await;
    driver.stop().await;
    result
}

/// The objects put, and kept while the controller's event stream is open.
/// When the stream ends the driver connects again and puts everything, with
/// the same client secret; it gives up after `reconnect_limit` failures in a
/// row.
pub struct Driver {
    config: Arc<DriveConfig>,
    env: BTreeMap<String, String>,
    reloads: mpsc::Sender<Reload>,
    /// `None` once it has given up and [`Driver::failed`] has said so.
    keeper: Option<JoinHandle<io::Error>>,
}

impl Driver {
    pub async fn start(config: DriveConfig) -> io::Result<Self> {
        let config = Arc::new(config);
        let control = Control::new(&config.control_socket).map_err(io::Error::other)?;
        let mut state = Kept { secret: secret()?, material: String::new(), generation: 0 };
        let events = state.connect(&control, &config).await?;
        let env = harness_env(&config, &state.secret);
        let (reloads, requests) = mpsc::channel(1);
        let keeper = tokio::spawn(keep(control, config.clone(), state, events, requests));
        Ok(Self { config, env, reloads, keeper: Some(keeper) })
    }

    /// The harness's variables.
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// Reads the material file again, and puts the credential with a newer
    /// generation if it changed.
    pub async fn reload(&self) -> io::Result<()> {
        reload(&self.reloads).await
    }

    /// Resolves if the driver gives up keeping the objects; after that, never again.
    pub async fn failed(&mut self) -> io::Error {
        let Some(keeper) = self.keeper.as_mut() else { return std::future::pending().await };
        let error = keeper.await.unwrap_or_else(io::Error::other);
        self.keeper = None;
        error
    }

    /// Stops keeping the objects and deletes them.
    pub async fn stop(self) {
        if let Some(keeper) = self.keeper {
            keeper.abort();
        }
        if let Ok(control) = Control::new(&self.config.control_socket) {
            take_down(&control, &self.config).await;
        }
    }
}

struct Kept {
    secret: String,
    material: String,
    generation: u64,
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

    async fn put_credential(&self, control: &Control, config: &DriveConfig) -> io::Result<()> {
        control.put_credential(&config.credential.id, &self.credential(&config.credential)).await.map_err(io::Error::other)
    }

    /// Opens the controller's stream, then puts the client, credential and
    /// binding, and the controller's full set of clients.
    async fn connect(&mut self, control: &Control, config: &DriveConfig) -> io::Result<Events> {
        self.read_material(config)?;
        let (connected, events) = control.events(config.controller()).await.map_err(io::Error::other)?;
        let client = Client {
            controller: config.controller().to_owned(),
            group: config.group.clone(),
            credential_sha256: hex(&Sha256::digest(self.secret.as_bytes())),
            destinations: config.destinations.clone(),
            private: config.private.clone(),
            unnamed: config.unnamed.clone(),
            lease_seconds: config.lease_seconds,
        };
        control.put_client(&config.client, &client).await.map_err(io::Error::other)?;
        self.put_credential(control, config).await?;
        let binding = Binding { client: config.client.clone(), credential: config.credential.id.clone() };
        control.put_binding(&config.binding(), &binding).await.map_err(io::Error::other)?;
        control.put_controller_clients(config.controller(), std::slice::from_ref(&config.client)).await.map_err(io::Error::other)?;
        info!(boot_id = connected.boot_id, "objects put");
        Ok(events)
    }

    async fn reload(&mut self, control: &Control, config: &DriveConfig) -> io::Result<()> {
        if self.read_material(config)? {
            info!(generation = self.generation, "material changed; putting a new generation");
            self.put_credential(control, config).await?;
        }
        Ok(())
    }
}

/// Holds the stream, reconnecting when it ends; returns once reconnecting
/// has failed `reconnect_limit` times in a row.
async fn keep(
    control: Control,
    config: Arc<DriveConfig>,
    mut state: Kept,
    mut events: Events,
    mut reloads: mpsc::Receiver<Reload>,
) -> io::Error {
    loop {
        let ended = events.ended();
        tokio::pin!(ended);
        let error = loop {
            tokio::select! {
                error = &mut ended => break error,
                Some(done) = reloads.recv() => {
                    let _ = done.send(state.reload(&control, &config).await);
                }
            }
        };
        info!(%error, "the event stream ended; connecting again");
        let mut failures = 0;
        events = loop {
            match state.connect(&control, &config).await {
                Ok(events) => break events,
                Err(error) => {
                    failures += 1;
                    warn!(%error, failures, "connecting again failed");
                    if failures >= config.reconnect_limit {
                        return error;
                    }
                }
            }
        };
    }
}

/// A request to read the material again, answered once it is put.
type Reload = oneshot::Sender<io::Result<()>>;

async fn reload(reloads: &mpsc::Sender<Reload>) -> io::Result<()> {
    let (done, answer) = oneshot::channel();
    let gone = || io::Error::other("the driver has stopped keeping its objects");
    reloads.send(done).await.map_err(|_| gone())?;
    answer.await.map_err(|_| gone())?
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

fn secret() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(hex(&bytes))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
