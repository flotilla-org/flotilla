//! Dummy environments for load testing (#3206).
//!
//! A dummy-class provider instance that realises per-vessel environments
//! without containers. Provisioning waits a configured delay, fails at a
//! configured rate (drawn deterministically from the seed and environment ID),
//! and otherwise returns a handle whose command runner is an in-memory world:
//! files written by provisioning are kept, `test` and `cat` read them back, and
//! every other program is absent; detection finds only the dummy crew harness.
//! Its environment marks itself with [`DUMMY_FLEET_ENV`], so discovery inside
//! it selects the other dummy providers (terminal pool, agent adapter, VCS) and
//! nothing real.
//!
//! The provider is selected like any other instance: placement freezes
//! [`DUMMY_ENVIRONMENT_INSTANCE`] for a Docker kind on a host where it is the
//! only per-vessel provider. A cloud-sandbox-class instance,
//! [`DUMMY_CLOUD_ENVIRONMENT_INSTANCE`], stands in for a sandbox vendor: it
//! realises cloud-sandbox kinds and reports a provider descriptor for each
//! backing, as every cloud backing must.
//!
//! Tests act as the vendor through [`DummyEnvironmentProvider::vanish`],
//! [`DummyEnvironmentProvider::stop`],
//! [`DummyEnvironmentProvider::fail_commands`],
//! [`DummyEnvironmentProvider::hang_commands`],
//! [`DummyEnvironmentProvider::silence_agent`],
//! [`DummyEnvironmentProvider::drop_link`],
//! [`DummyEnvironmentProvider::lose_launch_answer`],
//! [`DummyEnvironmentProvider::exit_agents`] and
//! [`DummyEnvironmentProvider::refuse_provisioning`]: the provider then reports
//! only what the vendor did, and no stored record is touched.
//!
//! A vendor's backings outlive the daemon process, as Docker's containers do:
//! the provider tells its journal each [`DummyVendorChange`], and a provider
//! built in the next process is [restored](DummyEnvironmentProvider::restore)
//! from them.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[cfg(unix)]
mod fearnought;
#[cfg(unix)]
mod forwards;

use async_trait::async_trait;
use flotilla_protocol::{EnvironmentId, ImageId};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRewrite, CommandRunner, RefusableCall};
use flotilla_resources::{ImageLayerProbe, ImageLayerSpec, ImageProbeOutcome, PlacedImageIdentity};
use sha2::{Digest, Sha256};

use super::{
    image::{BuiltImage, FailedImageBuild, ImageBuildRequest, ImageBuildService, ImageDeliveryTarget},
    EnvironmentHandle, EnvironmentInput, EnvironmentProvider, LocalImageCache, PrepareOpts, PreparedEnvironment, ProvisionOpts,
    ProvisionedEnvironment, ProvisionedMount, RegistryAuth, VesselError,
};

/// The home directory of a dummy environment's user.
pub const DUMMY_HOME: &str = "/home/crew";

/// Environment variable that marks a dummy environment. Dummy providers inside
/// an environment activate only when its discovery bag asserts this variable.
pub const DUMMY_FLEET_ENV: &str = "FLOTILLA_DUMMY_FLEET";

/// The dummy crew's harness, the one program a dummy environment's detection finds.
pub const DUMMY_CREW_BINARY: &str = flotilla_connector_dummy::CREW;
const DUMMY_CREW_PATH: &str = "/usr/local/bin/flotilla-dummy-crew";

/// The directories a dummy image holds, a workspace not among them.
const IMAGE_DIRECTORIES: [&str; 5] = [DUMMY_HOME, "/opt", "/run", "/tmp", "/var/lib"];

/// `$0` of the script that reads an agent's exit receipt, run by `flotilla_agent::process`.
const EXIT_RECEIPT: &str = "flotilla-agent-exit";

/// `$0` of the checkout-removal script run by `flotilla_vcs::vcs::remove_checkout_tree`.
const REMOVE_CHECKOUT_TREE: &str = "flotilla-remove-checkout";

/// Where a dummy vessel's agent keeps its artifact store, one file for each entry.
const ARTIFACT_STORE: &str = "/var/lib/dummy-vessel/artifacts";

/// `$0` of the script that makes a requester's account directory, run by `flotilla_agent::account_access`.
const REQUESTER_HOME: &str = "flotilla-requester-home";

/// `$0` of the script that finds the user's durable state directory, run by `super::runner::home_base`.
const DURABLE_BASE: &str = "flotilla-durable-base";

/// Registry key of the dummy provider instance.
pub const DUMMY_ENVIRONMENT_INSTANCE: &str = "dummy";

/// Registry key of the dummy cloud-sandbox provider instance.
pub const DUMMY_CLOUD_ENVIRONMENT_INSTANCE: &str = "dummy-cloud";

/// The drydockd the cloud-sandbox vendor stands in for.
pub fn dummy_drydock() -> flotilla_protocol::provider::PublicationId {
    flotilla_protocol::provider::PublicationId { scope: "drydock:dummy".into(), name: "drydock/api".into() }
}

/// The vendor class a dummy instance stands in for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum DummyEnvironmentClass {
    /// Per-vessel environments on the daemon's host, as Docker realises them.
    #[default]
    Container,
    /// Per-vessel sandboxes a cloud vendor realises, reached through an account.
    CloudSandbox,
}

/// The command that finds the devices an observed dummy environment was given, and is absent
/// where there are none.
pub const DUMMY_DEVICE_PROBE: &str = "dummy-devices";

/// Names the devices a cloud-sandbox backing was given.
const DUMMY_DEVICES_ENV: &str = "DUMMY_DEVICES";

/// What the vendor holds, by environment, since the provider was created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DummyEnvironmentCounts {
    /// Backings the vendor realised.
    pub provisioned: u64,
    /// Backings destroyed on the daemon's request.
    pub destroyed: u64,
    /// Backings the vendor deleted of its own accord.
    pub vanished: u64,
    /// Backings the vendor holds now, running, stopped or still being made.
    pub live: u64,
    /// Devices of the host given to backings.
    pub devices_given: u64,
    /// Times the vendor was asked what became of a backing.
    pub observed: u64,
}

// A backing's vendor-side state, beside its requested destruction.
const RUNNING: u8 = 0;
const STOPPED: u8 = 1;
const VANISHED: u8 = 2;
const KILLED_FOR_MEMORY: u8 = 3;
const AGENT_EXITED: u8 = 4;

/// How long the daemon waits for a dummy vessel's agent to answer, as it does a real one.
pub const AGENT_HELLO: Duration = Duration::from_secs(30);

/// The memory every running dummy backing uses, and its limit.
pub const DUMMY_MEMORY_BYTES: u64 = 256 << 20;
pub const DUMMY_MEMORY_LIMIT_BYTES: u64 = 1 << 30;

/// Realisation behaviour, taken from the daemon's `[dummy_fleet]` settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DummyEnvironmentBehaviour {
    pub seed: u64,
    pub realise_delay: Duration,
    pub failure_rate: f64,
    /// The devices a cloud-sandbox instance lends, each to one backing at a time.
    pub devices: Vec<String>,
}

/// In-process providers model resources that a real container destroys with it.
pub type DummyEnvironmentCleanup = Arc<dyn Fn(&str) + Send + Sync>;

/// Told each change to a vendor's backings, in order.
pub type DummyVendorJournal = Arc<dyn Fn(DummyVendorChange) + Send + Sync>;

/// A change to a dummy vendor's backings, by backing (environment ID).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "vendor", rename_all = "snake_case")]
pub enum DummyVendorChange {
    /// The vendor realised a backing.
    ///
    /// A journal keeps the names in `environment` but not their values, which are the
    /// provisioning's tokens; only the dummy's own markers keep theirs.
    Provisioned {
        id: String,
        image: String,
        mounts: Vec<ProvisionedMount>,
        #[serde(serialize_with = "serialize_withholding_tokens")]
        environment: BTreeMap<String, String>,
    },
    /// The daemon destroyed it.
    Destroyed { id: String },
    /// The vendor deleted it of its own accord.
    Vanished { id: String },
    /// The vendor stopped it.
    Stopped { id: String },
    /// Its processes were killed for memory, and it stopped.
    KilledForMemory { id: String },
    /// The vendor started it again.
    Started { id: String },
    /// A command inside it changed its files.
    Files { id: String, change: DummyFileChange },
    /// Counts carried over from backings no longer held, added to those the other changes make.
    Counts { provisioned: u64, destroyed: u64, vanished: u64 },
}

/// The environment's names, with only the dummy's own markers' values: the rest are tokens.
fn serialize_withholding_tokens<S: serde::Serializer>(environment: &BTreeMap<String, String>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_map(environment.iter().map(|(name, value)| {
        let kept = name == DUMMY_FLEET_ENV || name == "FLOTILLA_ENVIRONMENT_ID";
        (name, if kept { value.as_str() } else { "" })
    }))
}

/// A change to the file tree inside a dummy environment.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DummyFileChange {
    /// A journal keeps the path but never the content: delivered credentials, gitconfig and the
    /// composed agent environment reach a vessel as ordinary files, and the dummy cannot tell
    /// them apart. A restored file is present and empty.
    Wrote {
        path: PathBuf,
        #[serde(skip_serializing, default)]
        content: String,
    },
    Made {
        paths: Vec<PathBuf>,
    },
    Removed {
        path: PathBuf,
    },
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
}

pub struct DummyEnvironmentProvider {
    behaviour: DummyEnvironmentBehaviour,
    class: DummyEnvironmentClass,
    cleanup: Option<DummyEnvironmentCleanup>,
    journal: Option<DummyVendorJournal>,
    owner: Arc<()>,
    handles: Mutex<HashMap<EnvironmentId, Arc<DummyEnvironment>>>,
    /// Backings whose provision has not answered yet. The vendor lists and destroys them as it
    /// does the rest, as a drydockd does.
    making: Mutex<HashMap<EnvironmentId, Arc<DummyEnvironment>>>,
    refusing: AtomicBool,
    /// See [`cut_off`](Self::cut_off).
    unreachable: Arc<AtomicBool>,
    /// The backings the vendor's machine holds at once; any number while none.
    room: Mutex<Option<u64>>,
    room_reports: tokio::sync::broadcast::Sender<()>,
    exiting: Mutex<Option<String>>,
    holding_directories: Arc<tokio::sync::watch::Sender<bool>>,
    losing_answer: Arc<Mutex<Option<LaunchAnswer>>>,
    provisioned: AtomicU64,
    devices_given: AtomicU64,
    destroyed_counter: Arc<AtomicU64>,
    observed_counter: Arc<AtomicU64>,
    vanished: AtomicU64,
    changes: tokio::sync::broadcast::Sender<Option<EnvironmentId>>,
}

impl DummyEnvironmentProvider {
    pub fn new(behaviour: DummyEnvironmentBehaviour) -> Self {
        Self {
            behaviour,
            class: DummyEnvironmentClass::Container,
            cleanup: None,
            journal: None,
            owner: Arc::new(()),
            handles: Mutex::new(HashMap::new()),
            making: Mutex::new(HashMap::new()),
            refusing: AtomicBool::new(false),
            unreachable: Arc::default(),
            room: Mutex::default(),
            room_reports: tokio::sync::broadcast::channel(8).0,
            exiting: Mutex::default(),
            holding_directories: Arc::default(),
            losing_answer: Arc::default(),
            provisioned: AtomicU64::new(0),
            devices_given: AtomicU64::new(0),
            destroyed_counter: Arc::default(),
            observed_counter: Arc::default(),
            vanished: AtomicU64::new(0),
            changes: tokio::sync::broadcast::Sender::new(64),
        }
    }

    /// A cloud-sandbox-class instance: it realises cloud-sandbox kinds.
    pub fn cloud(behaviour: DummyEnvironmentBehaviour) -> Self {
        Self { class: DummyEnvironmentClass::CloudSandbox, ..Self::new(behaviour) }
    }

    pub fn with_cleanup(mut self, cleanup: DummyEnvironmentCleanup) -> Self {
        self.cleanup = Some(cleanup);
        self
    }

    /// Tell `journal` each change to the vendor's backings.
    pub fn with_journal(mut self, journal: DummyVendorJournal) -> Self {
        self.journal = Some(journal);
        self
    }

    fn record(&self, change: DummyVendorChange) {
        if let Some(journal) = &self.journal {
            journal(change);
        }
    }

    /// A backing as the vendor holds it, running, with an empty file tree.
    fn backing_of(
        &self,
        id: EnvironmentId,
        image: String,
        mounts: Vec<ProvisionedMount>,
        environment: HashMap<String, String>,
    ) -> DummyEnvironment {
        let journal = self.journal.clone().map(|journal| {
            let id = id.to_string();
            Box::new(move |change| journal(DummyVendorChange::Files { id: id.clone(), change })) as FileJournal
        });
        // Its image's own directories, and each one its engine made to mount something at. As
        // drydock does, a sandbox's vendor also makes the workspace it declares.
        let workspace = (self.class == DummyEnvironmentClass::CloudSandbox).then(|| self.class.capabilities().workspace_root);
        let made = mounts.iter().map(|mount| mount.environment_path.as_path()).chain(workspace.as_deref());
        let directories = made.chain(IMAGE_DIRECTORIES.iter().map(Path::new)).flat_map(Path::ancestors).map(Path::to_path_buf).collect();
        let link = Arc::new(tokio::sync::watch::Sender::new(Link::Up));
        let breaks = Arc::<tokio::sync::watch::Sender<u64>>::default();
        let losing =
            Arc::new(LostAnswers { losing: Arc::clone(&self.losing_answer), link: Arc::clone(&link), breaks: Arc::clone(&breaks) });
        let runner = Arc::new_cyclic(|this| DummyCommandRunner {
            journal,
            #[cfg(unix)]
            fearnought: fearnought::Servers::losing(Arc::clone(&losing)),
            environment: environment.clone(),
            this: this.clone(),
            image: true,
            directories: Mutex::new(directories),
            ..DummyCommandRunner::default()
        });
        DummyEnvironment {
            unreachable: Arc::clone(&self.unreachable),
            commands: Arc::new(DaemonCommands {
                inner: Arc::clone(&runner),
                trouble: Mutex::default(),
                link: Arc::clone(&link),
                holding_directories: Arc::clone(&self.holding_directories),
            }),
            runner,
            container_name: format!("flotilla-dummy-{id}"),
            local_image_id: dummy_image_id(&image),
            descriptor: self.descriptor(&image),
            image: ImageId::new(image),
            mounts,
            environment,
            agent: Arc::new(DummyAgentState {
                holding_directories: Arc::clone(&self.holding_directories),
                link,
                breaks,
                losing,
                ..DummyAgentState::default()
            }),
            id,
            destroyed: Arc::default(),
            vendor: Arc::new(AtomicU8::new(RUNNING)),
            cleanup: self.cleanup.clone(),
            journal: self.journal.clone(),
            destroyed_count: Arc::clone(&self.destroyed_counter),
            observed_count: Arc::clone(&self.observed_counter),
            changes: self.changes.clone(),
        }
    }

    /// Apply a change a previous process's provider recorded, without recording it again or
    /// cleaning up after it: what it destroyed was cleaned up then.
    pub fn restore(&self, change: DummyVendorChange) {
        let held = |id: &str| self.handles().get(&EnvironmentId::new(id)).cloned();
        match change {
            DummyVendorChange::Provisioned { id, image, mounts, environment } => {
                let backing = self.backing_of(EnvironmentId::new(&id), image, mounts, environment.into_iter().collect());
                self.handles().insert(EnvironmentId::new(id), Arc::new(backing));
                self.provisioned.fetch_add(1, Ordering::Relaxed);
            }
            DummyVendorChange::Destroyed { id } => {
                if let Some(handle) = self.handles().remove(&EnvironmentId::new(id)) {
                    handle.destroyed.store(true, Ordering::Release);
                    self.destroyed_counter.fetch_add(1, Ordering::Relaxed);
                }
            }
            DummyVendorChange::Vanished { id } => {
                if let Some(handle) = self.handles().remove(&EnvironmentId::new(id)) {
                    handle.vendor.store(VANISHED, Ordering::Release);
                    self.vanished.fetch_add(1, Ordering::Relaxed);
                }
            }
            DummyVendorChange::Stopped { id } => {
                if let Some(handle) = held(&id) {
                    handle.set(STOPPED);
                }
            }
            DummyVendorChange::KilledForMemory { id } => {
                if let Some(handle) = held(&id) {
                    handle.set(KILLED_FOR_MEMORY);
                }
            }
            DummyVendorChange::Started { id } => {
                if let Some(handle) = held(&id) {
                    handle.set(RUNNING);
                }
            }
            DummyVendorChange::Files { id, change } => {
                if let Some(handle) = held(&id) {
                    handle.runner.apply(&change);
                }
            }
            DummyVendorChange::Counts { provisioned, destroyed, vanished } => {
                self.provisioned.fetch_add(provisioned, Ordering::Relaxed);
                self.destroyed_counter.fetch_add(destroyed, Ordering::Relaxed);
                self.vanished.fetch_add(vanished, Ordering::Relaxed);
            }
        }
    }

    /// The fewest changes that [restore](Self::restore) what the vendor holds now and its counts.
    pub fn snapshot(&self) -> Vec<DummyVendorChange> {
        let held = self.handles().values().filter(|handle| handle.held()).cloned().collect::<Vec<_>>();
        let counts = self.counts();
        let mut changes = vec![DummyVendorChange::Counts {
            provisioned: counts.provisioned - held.len() as u64,
            destroyed: counts.destroyed,
            vanished: counts.vanished,
        }];
        for handle in held {
            let id = handle.id.to_string();
            changes.push(DummyVendorChange::Provisioned {
                id: id.clone(),
                image: handle.image.as_str().to_owned(),
                mounts: handle.mounts.clone(),
                environment: handle.environment.clone().into_iter().collect(),
            });
            match handle.vendor.load(Ordering::Acquire) {
                STOPPED => changes.push(DummyVendorChange::Stopped { id: id.clone() }),
                KILLED_FOR_MEMORY => changes.push(DummyVendorChange::KilledForMemory { id: id.clone() }),
                _ => {}
            }
            changes.extend(handle.runner.snapshot().into_iter().map(|change| DummyVendorChange::Files { id: id.clone(), change }));
        }
        changes
    }

    fn handles(&self) -> std::sync::MutexGuard<'_, HashMap<EnvironmentId, Arc<DummyEnvironment>>> {
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn making(&self) -> std::sync::MutexGuard<'_, HashMap<EnvironmentId, Arc<DummyEnvironment>>> {
        self.making.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The backing for `environment`, by environment ID or backing name.
    fn backing(&self, environment: &str) -> Option<Arc<DummyEnvironment>> {
        self.handles()
            .iter()
            .find(|(id, handle)| (id.as_str() == environment || handle.container_name == environment) && handle.held())
            .map(|(_, handle)| Arc::clone(handle))
    }

    /// The controller socket the agent of `environment` (environment ID or backing name)
    /// forwards the vessel's daemon endpoint to, once the daemon has asked for the forward.
    pub fn forward_target(&self, environment: &str) -> Option<PathBuf> {
        self.backing(environment)?.agent.controller_forward.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// The command world inside `environment`'s backing, by environment ID or backing name, as a
    /// process running in it sees it. `None` when the vendor holds no such backing.
    pub fn runner(&self, environment: &str) -> Option<Arc<dyn CommandRunner>> {
        self.backing(environment).map(|handle| Arc::clone(&handle.runner) as Arc<dyn CommandRunner>)
    }

    /// The daemon's way to run a command inside `environment`'s backing, which goes over its
    /// [link](Self::drop_link). `None` when the vendor holds no such backing.
    pub fn daemon_runner(&self, environment: &str) -> Option<Arc<dyn CommandRunner>> {
        self.backing(environment).map(|handle| Arc::clone(&handle.commands) as Arc<dyn CommandRunner>)
    }

    /// Appends `content` to the file at `path` inside `environment`'s backing, as a process
    /// running in it does. False when the vendor holds no such backing.
    pub fn append(&self, environment: &str, path: &Path, content: &str) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        handle.runner.append(path, content);
        true
    }

    /// The vendor deletes `environment`'s backing, as a sandbox vendor evicts
    /// one: it leaves the inventory, its handles report it gone, and the
    /// processes inside it end. False when the vendor holds no such backing.
    pub fn vanish(&self, environment: &str) -> bool {
        let making = self.making().get(&EnvironmentId::new(environment)).cloned();
        let Some(handle) = making.or_else(|| self.backing(environment)) else { return false };
        if handle.vendor.swap(VANISHED, Ordering::AcqRel) == VANISHED {
            return false;
        }
        handle.agent.link.send_replace(Link::Gone);
        handle.agent.end_connection();
        self.vanished.fetch_add(1, Ordering::Relaxed);
        #[cfg(unix)]
        {
            handle.runner.fearnought.stop_all();
            handle.agent.forwards.clear();
        }
        self.handles().retain(|_, current| !Arc::ptr_eq(current, &handle));
        self.record(DummyVendorChange::Vanished { id: handle.id.to_string() });
        if let Some(cleanup) = &self.cleanup {
            cleanup(handle.id.as_str());
        }
        self.changed(&handle.id);
        let _ = self.room_reports.send(());
        true
    }

    fn changed(&self, id: &EnvironmentId) {
        // No receiver is no one to tell.
        let _ = self.changes.send(Some(id.clone()));
    }

    /// The vendor's machine holds at most `backings` at once; none for any number. A machine of
    /// none holds no environment, however long it is waited for. Room made by raising it is
    /// reported, as a backing that vanishes is; what the daemon destroys itself is not.
    pub fn limit_room(&self, backings: Option<u64>) {
        *self.room.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = backings;
        let _ = self.room_reports.send(());
    }

    /// Refuses a new backing the vendor's machine has no room for.
    fn refused_for_room(&self) -> Result<(), super::EnvironmentProvisionError> {
        let Some(limit) = *self.room.lock().unwrap_or_else(std::sync::PoisonError::into_inner) else { return Ok(()) };
        if limit == 0 {
            return Err("this environment asks for more memory than the dummy machine has".to_owned().into());
        }
        let held = self.handles().values().filter(|handle| handle.held()).count() as u64;
        if held < limit {
            return Ok(());
        }
        Err(super::EnvironmentProvisionError::Held(format!(
            "the dummy machine is full: this environment asks for 1 backing's room and {held} of {limit} are taken"
        )))
    }

    /// The devices `environment`'s backing was given; empty when the vendor holds no such backing.
    pub fn devices(&self, environment: &str) -> Vec<String> {
        self.backing(environment).map(|handle| handle.devices()).unwrap_or_default()
    }

    /// The vendor stops `environment`'s backing; it stays in the inventory.
    pub fn stop(&self, environment: &str) -> bool {
        self.end(environment, STOPPED, |id| DummyVendorChange::Stopped { id })
    }

    /// `environment`'s processes are killed for memory, its main one among them, so its backing
    /// stops; it stays in the inventory.
    pub fn kill_for_memory(&self, environment: &str) -> bool {
        self.end(environment, KILLED_FOR_MEMORY, |id| DummyVendorChange::KilledForMemory { id })
    }

    fn end(&self, environment: &str, state: u8, change: impl FnOnce(String) -> DummyVendorChange) -> bool {
        // One still being made is recorded with its end once its provision answers.
        if let Some(making) = self.making().get(&EnvironmentId::new(environment)) {
            return making.vendor.compare_exchange(RUNNING, state, Ordering::AcqRel, Ordering::Acquire).is_ok();
        }
        let Some(handle) = self.backing(environment) else { return false };
        let ended = handle.vendor.compare_exchange(RUNNING, state, Ordering::AcqRel, Ordering::Acquire).is_ok();
        if ended {
            handle.set(state);
            self.record(change(handle.id.to_string()));
            self.changed(&handle.id);
        }
        ended
    }

    /// The vendor starts `environment`'s stopped backing again, with the files it held. False when it
    /// holds no such backing, or one that runs.
    pub fn start(&self, environment: &str) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        if handle.vendor.load(Ordering::Acquire) == RUNNING {
            return false;
        }
        handle.set(RUNNING);
        self.record(DummyVendorChange::Started { id: handle.id.to_string() });
        self.changed(&handle.id);
        true
    }

    /// The daemon's next `times` commands in `environment`'s backing that contain `naming` do not
    /// run, as when `docker exec` fails to start one; the backing and the processes in it carry on.
    /// It replaces what an earlier call asked for. False when the vendor holds no such backing.
    pub fn fail_commands(&self, environment: &str, naming: &str, times: u64) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        handle.commands.trouble(CommandTrouble::Fails { naming: naming.to_owned(), times });
        true
    }

    /// The daemon's commands in `environment`'s backing that contain `naming` start and never end,
    /// as a wrapper script that hangs does; the rest carry on. It replaces what an earlier call of
    /// this or [`fail_commands`](Self::fail_commands) asked for. False when the vendor holds no such
    /// backing.
    pub fn hang_commands(&self, environment: &str, naming: &str) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        handle.commands.trouble(CommandTrouble::Hangs { naming: naming.to_owned() });
        true
    }

    /// While `silent`, the agent of `environment`'s backing answers no hello, as a frozen
    /// container's does not; the daemon gives up on each after [`AGENT_HELLO`], and has no agent
    /// there to ask anything of. A read of a file there waits as long for one. False when the vendor holds no such backing.
    pub fn silence_agent(&self, environment: &str, silent: bool) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        // An agent that answers no ping has its connection ended.
        if !handle.agent.silent.send_replace(silent) && silent {
            handle.agent.end_connection();
        }
        true
    }

    /// The daemon's process ends, and with it the sockets it forwarded from every backing's
    /// daemons; the next one forwards them again as it takes each backing back.
    #[cfg(unix)]
    pub fn end_forwards(&self) {
        for handle in self.handles().values() {
            handle.agent.forwards.end();
            handle.agent.unconnected.store(true, Ordering::Release);
        }
    }

    /// While `dropped`, the daemon's link to `environment`'s backing is down, as while the drydockd
    /// that carries it restarts: each command and file operation there fails at once, and a hello
    /// waits for the link. The backing and the processes in it carry on. False when the vendor holds
    /// no such backing.
    pub fn drop_link(&self, environment: &str, dropped: bool) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        let link = if dropped { Link::Dropped } else { Link::Up };
        if handle.agent.link.send_replace(link) == Link::Up && dropped {
            handle.agent.end_connection();
        }
        true
    }

    /// The next launch of a crew's session in any backing that asks for what `answer` answers has it
    /// done, and its link [drops](Self::drop_link) before the answer comes. Once.
    pub fn lose_launch_answer(&self, answer: LaunchAnswer) {
        *self.losing_answer.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(answer);
    }

    /// How many feeders were started in `environment`'s backing, those stopped since included.
    pub fn feeders_started(&self, environment: &str) -> Option<u64> {
        let handle = self.backing(environment)?;
        #[cfg(unix)]
        return Some(handle.runner.fearnought.feeders_started());
        #[cfg(not(unix))]
        return handle.held().then_some(0);
    }

    /// Whether the link to `environment`'s backing drops now, before `answer` comes.
    pub fn loses(&self, environment: &str, answer: LaunchAnswer) -> bool {
        let Some(handle) = self.backing(environment) else { return false };
        handle.agent.losing.loses(answer)
    }

    /// While given, the agent of each new backing exits as it starts, its log ending with this. The
    /// vendor keeps the backing, stopped, and says so in its answer, as a drydock does.
    pub fn exit_agents(&self, saying: Option<&str>) {
        *self.exiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = saying.map(str::to_owned);
    }

    /// Which backing has any of `devices`, each given to one at a time.
    fn device_holder(&self, devices: &[String]) -> Option<String> {
        let handles = self.handles();
        let holder = handles.values().find(|held| held.held() && devices.iter().any(|device| held.devices().contains(device)))?;
        Some(format!("{} holds {}", holder.id, devices.join(" ")))
    }

    /// While set, nothing asked of the vendor gets an answer, as while the Docker daemon is down: it
    /// makes, lists and destroys nothing, and every link to its backings is down. The backings and
    /// the processes in them carry on.
    pub fn cut_off(&self, unreachable: bool) {
        self.unreachable.store(unreachable, Ordering::Release);
        let held: Vec<_> = self.handles().values().chain(self.making().values()).cloned().collect();
        for handle in held {
            if handle.vendor.load(Ordering::Acquire) != RUNNING {
                continue;
            }
            let link = if unreachable { Link::Dropped } else { Link::Up };
            if handle.agent.link.send_replace(link) == Link::Up && unreachable {
                handle.agent.end_connection();
            }
        }
    }

    fn reached(&self) -> Result<(), String> {
        unanswered_while(&self.unreachable)
    }

    /// While set, the vendor refuses to realise any new backing.
    pub fn refuse_provisioning(&self, refuse: bool) {
        self.refusing.store(refuse, Ordering::Release);
    }

    /// While set, no directory the daemon makes in a vessel is finished, by its agent or by a `mkdir`
    /// run there: a crew whose directory its launch makes is not in its vessel yet, nor is a checkout,
    /// which is a directory here.
    pub fn hold_directories(&self, hold: bool) {
        self.holding_directories.send_replace(hold);
    }

    pub fn counts(&self) -> DummyEnvironmentCounts {
        DummyEnvironmentCounts {
            provisioned: self.provisioned.load(Ordering::Relaxed),
            destroyed: self.destroyed_counter.load(Ordering::Relaxed),
            vanished: self.vanished.load(Ordering::Relaxed),
            live: self.handles().values().chain(self.making().values()).filter(|handle| handle.held()).count() as u64,
            devices_given: self.devices_given.load(Ordering::Relaxed),
            observed: self.observed_counter.load(Ordering::Relaxed),
        }
    }

    /// What a cloud vendor reports about a backing: the instance the kind
    /// freezes, its class and capabilities, and the image it ran.
    fn descriptor(&self, image: &str) -> Option<flotilla_resources::EnvironmentProviderDescriptor> {
        (self.class == DummyEnvironmentClass::CloudSandbox).then(|| flotilla_resources::EnvironmentProviderDescriptor {
            instance: DUMMY_CLOUD_ENVIRONMENT_INSTANCE.into(),
            kind: self.kind(),
            image_digest: dummy_image_id(image),
            host_version: "dummy".into(),
            module_version: Some("dummy".into()),
            capabilities: self.class.capabilities(),
            agent_connection: None,
            mounted: Vec::new(),
        })
    }
}

/// A stable draw in `[0, 1)` for one subject. FNV-1a keeps it reproducible
/// across processes and toolchains, unlike the standard library hasher.
pub fn dummy_draw(seed: u64, domain: &str, subject: &str) -> f64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ seed;
    for byte in domain.bytes().chain([0]).chain(subject.bytes()) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    // Finalise so nearby subjects spread across the interval.
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    (hash >> 11) as f64 / (1u64 << 53) as f64
}

/// `image`'s ID, of a real one's length: readers check that an image is pinned by a whole digest.
fn dummy_image_id(image: &str) -> String {
    format!("sha256:{:064x}", (dummy_draw(0, "image", image) * u64::MAX as f64) as u64)
}

#[async_trait]
impl EnvironmentProvider for DummyEnvironmentProvider {
    async fn detect_readiness(&self) -> super::ProviderReadiness {
        super::ProviderReadiness::Ready
    }
    fn changes(&self) -> Option<super::EnvironmentChanges> {
        Some(self.changes.subscribe())
    }
    fn drydock(&self) -> Option<flotilla_protocol::provider::PublicationId> {
        (self.class == DummyEnvironmentClass::CloudSandbox).then(dummy_drydock)
    }
    fn room_reports(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        Some(self.room_reports.subscribe())
    }
    fn offered_devices(&self) -> Option<Vec<String>> {
        (self.class == DummyEnvironmentClass::CloudSandbox).then(|| self.behaviour.devices.clone())
    }
    async fn room(&self, ask: &super::RoomAsk) -> super::Room {
        match self.device_holder(&ask.vessel.devices) {
            Some(holder) => super::Room::No { reason: holder, lasting: false },
            None => super::Room::Yes,
        }
    }
    fn inventory_is_shared(&self) -> bool {
        self.class == DummyEnvironmentClass::CloudSandbox
    }
    fn kind(&self) -> super::ProviderKind {
        let class = match self.class {
            DummyEnvironmentClass::Container => super::EnvironmentClass::Dummy,
            DummyEnvironmentClass::CloudSandbox => super::EnvironmentClass::CloudSandbox,
        };
        super::ProviderKind::new(class, "dummy")
    }
    fn capabilities(&self) -> Option<super::ProviderCapabilities> {
        Some(self.class.capabilities())
    }

    fn legacy_input(&self) -> Option<EnvironmentInput> {
        (self.class == DummyEnvironmentClass::Container).then_some(EnvironmentInput::Docker)
    }

    fn detection(&self) -> Option<&dyn super::EnvironmentDetection> {
        Some(self)
    }

    async fn prepare(
        &self,
        spec: &flotilla_resources::EnvironmentSpec,
        _opts: &PrepareOpts,
    ) -> Result<PreparedEnvironment, super::EnvironmentProvisionError> {
        let image = match self.class {
            DummyEnvironmentClass::Container => {
                &spec.docker.as_ref().filter(|_| spec.host_direct.is_none()).ok_or("dummy provider requires legacy image inputs")?.image
            }
            DummyEnvironmentClass::CloudSandbox => {
                let image = &spec.cloud_sandbox.as_ref().ok_or("dummy cloud provider requires cloud sandbox inputs")?.image;
                // As a drydock's does.
                if !flotilla_resources::is_digest_pinned_reference(image) {
                    return Err("cloud sandbox image must be pinned by sha256 digest".into());
                }
                image
            }
        };
        Ok(PreparedEnvironment::new(&self.owner, image.clone()))
    }

    async fn provision(
        &self,
        id: EnvironmentId,
        prepared: &PreparedEnvironment,
        opts: ProvisionOpts,
    ) -> Result<EnvironmentHandle, super::EnvironmentProvisionError> {
        let image = prepared.get::<String>(&self.owner)?.clone();
        self.reached().map_err(super::EnvironmentProvisionError::Unanswered)?;
        self.handles().retain(|_, handle| handle.held());
        let existing = self.handles().get(&id).cloned();
        if let Some(existing) = existing {
            // As a drydock, which takes up no stopped environment by its label.
            if self.class == DummyEnvironmentClass::CloudSandbox && existing.vendor.load(Ordering::Acquire) != RUNNING {
                return Err(super::EnvironmentProvisionError::RetryAdoption(format!(
                    "drydock refused to adopt the existing backing: environment {} under label {id} is stopped; \
                     destroy it to provision the label again",
                    existing.container_name
                )));
            }
            return Ok(existing);
        }
        let mut environment: HashMap<String, String> = opts.tokens.into_iter().collect();
        environment.insert(DUMMY_FLEET_ENV.into(), "1".into());
        environment.insert("FLOTILLA_ENVIRONMENT_ID".into(), id.to_string());
        environment.insert("HOME".into(), DUMMY_HOME.into());
        if self.class == DummyEnvironmentClass::CloudSandbox && !opts.devices.is_empty() {
            if let Some(holder) = self.device_holder(&opts.devices) {
                return Err(super::EnvironmentProvisionError::Held(holder));
            }
            environment.insert(DUMMY_DEVICES_ENV.into(), opts.devices.join(" "));
        }
        self.refused_for_room()?;
        let handle = Arc::new(self.backing_of(id.clone(), image, opts.provisioned_mounts, environment));
        if !self.behaviour.realise_delay.is_zero() {
            self.making().insert(id.clone(), Arc::clone(&handle));
            tokio::time::sleep(self.behaviour.realise_delay).await;
            self.making().remove(&id);
            if !handle.held() {
                let went = format!("dummy environment {id} was destroyed while it was made");
                return Err(match self.class {
                    // A drydock reports one that went as not up; its container says it went.
                    DummyEnvironmentClass::CloudSandbox => super::EnvironmentProvisionError::NotUp(went),
                    _ => super::EnvironmentProvisionError::Went(went),
                });
            }
        }
        if self.refusing.load(Ordering::Acquire) {
            return Err(format!("dummy vendor refuses to provision {id}").into());
        }
        if dummy_draw(self.behaviour.seed, "environment-failure", id.as_str()) < self.behaviour.failure_rate {
            return Err(format!("dummy environment {id} failed to realise (configured failure rate)").into());
        }
        let exited = self.exiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if exited.is_some() {
            handle.vendor.store(AGENT_EXITED, Ordering::Release);
        }
        // One that stopped as it was set up is the vendor's all the same.
        let ended = handle.vendor.load(Ordering::Acquire);
        let mut handles = self.handles();
        let held = handles.entry(id).or_insert_with(|| {
            self.provisioned.fetch_add(1, Ordering::Relaxed);
            self.devices_given.fetch_add(opts.devices.len() as u64, Ordering::Relaxed);
            self.record(DummyVendorChange::Provisioned {
                id: handle.id.to_string(),
                image: handle.image.as_str().to_owned(),
                mounts: handle.mounts.clone(),
                environment: handle.environment.clone().into_iter().collect(),
            });
            let id = handle.id.to_string();
            match ended {
                STOPPED | AGENT_EXITED => self.record(DummyVendorChange::Stopped { id }),
                KILLED_FOR_MEMORY => self.record(DummyVendorChange::KilledForMemory { id }),
                _ => {}
            }
            handle
        });
        if let Some(said) = exited {
            return Err(super::EnvironmentProvisionError::NotUp(format!(
                "provision: agent exited during startup; its agent.log ends:\n{said}"
            )));
        }
        self.reached().map_err(super::EnvironmentProvisionError::Unanswered)?;
        if ended != RUNNING {
            // Its connections dropped before anything said it stopped.
            return Err(super::EnvironmentProvisionError::Unanswered("operation was canceled".into()));
        }
        Ok(Arc::clone(held) as EnvironmentHandle)
    }

    async fn adopt(
        &self,
        id: &EnvironmentId,
        _spec: &flotilla_resources::EnvironmentSpec,
        _launched: &flotilla_resources::environment_records::LaunchFacts,
    ) -> Result<EnvironmentHandle, String> {
        self.reached()?;
        let held = self.backing(id.as_str()).ok_or_else(|| format!("the dummy vendor holds no backing for {id}"))?;
        // As a drydock does, which hands a sandbox over with its agent connected.
        held.agent.hello().await?;
        held.agent.unconnected.store(false, Ordering::Release);
        Ok(held)
    }

    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        self.reached()?;
        let (handles, making) = (self.handles(), self.making());
        let held = handles.values().chain(making.values()).filter(|handle| handle.held());
        Ok(held
            .map(|handle| match self.class {
                DummyEnvironmentClass::Container => Arc::clone(handle) as EnvironmentHandle,
                // As a drydock's inventory, which does not say what image a backing runs.
                DummyEnvironmentClass::CloudSandbox => Arc::new(DummyEnvironment { image: ImageId::new(""), ..(**handle).clone() }),
            })
            .collect())
    }

    async fn destroy(&self, container_id: &str) -> Result<(), String> {
        self.reached()?;
        let destroyed = self
            .handles()
            .iter()
            .chain(self.making().iter())
            .filter(|(id, handle)| handle.container_name == container_id || id.as_str() == container_id)
            .map(|(_, handle)| Arc::clone(handle))
            .collect::<Vec<_>>();
        for handle in destroyed {
            handle.destroy().await?;
            // Keep failed handles discoverable for retry. Do not remove a new
            // handle if provisioning has already replaced the destroyed one.
            let mut handles = self.handles();
            if handles.get(&handle.id).is_some_and(|current| Arc::ptr_eq(current, &handle)) {
                handles.remove(&handle.id);
            }
        }
        Ok(())
    }
}

/// The dummy fleet's stand-in image builder: every build succeeds at once, under a digest that
/// is the identity it was asked for, and nothing is written anywhere.
struct DummyImageBuilder;

#[async_trait]
impl ImageBuildService for DummyImageBuilder {
    async fn build(&self, request: ImageBuildRequest<'_>, _log: &mut String) -> Result<BuiltImage, FailedImageBuild> {
        let digest = format!("sha256:{:x}", Sha256::digest(request.identity.as_bytes()));
        let passed = |layer: &ImageLayerSpec| ImageLayerProbe { layer: layer.name.clone(), outcome: ImageProbeOutcome::Passed };
        Ok(BuiltImage {
            digest: match request.delivery {
                ImageDeliveryTarget::Push { repository, .. } => format!("{repository}@{digest}"),
                ImageDeliveryTarget::Load => digest,
            },
            probes: request.layers.iter().map(passed).collect(),
        })
    }
}

/// The dummy fleet's stand-in image store. Every image is present: a dummy
/// environment never pulls.
pub struct DummyImageCache;

#[async_trait]
impl LocalImageCache for DummyImageCache {
    async fn inspect(&self, digest: &str) -> Result<Option<PlacedImageIdentity>, String> {
        Ok(Some(PlacedImageIdentity { local_image_id: dummy_image_id(digest), registry_digest: None }))
    }

    async fn inspect_reference(&self, reference: &str) -> Result<Option<PlacedImageIdentity>, String> {
        self.inspect(reference).await
    }

    async fn registry_available(&self, _reference: &str) -> Result<(), String> {
        Ok(())
    }

    async fn pull(&self, _reference: &str, _auth: Option<&RegistryAuth>) -> Result<(), String> {
        Ok(())
    }

    async fn inventory(&self) -> Result<BTreeSet<String>, String> {
        Ok(BTreeSet::new())
    }

    async fn changes(&self) -> Result<futures::stream::BoxStream<'static, ()>, String> {
        Ok(Box::pin(futures::stream::pending()))
    }

    async fn remove(&self, _digest: &str) -> Result<(), String> {
        Ok(())
    }
}

impl super::docker_image::HostImages {
    /// The dummy fleet's stand-in host image component: its cache holds
    /// every image and its builder builds any at once.
    pub fn dummy() -> Self {
        Self { instance: DUMMY_ENVIRONMENT_INSTANCE.into(), cache: Arc::new(DummyImageCache), builder: Some(Arc::new(DummyImageBuilder)) }
    }
}

#[derive(Clone)]
struct DummyEnvironment {
    /// Its vendor's: see [`DummyEnvironmentProvider::cut_off`].
    unreachable: Arc<AtomicBool>,
    destroyed: Arc<AtomicBool>,
    /// The vendor's view of the backing: running, stopped or vanished.
    vendor: Arc<AtomicU8>,
    cleanup: Option<DummyEnvironmentCleanup>,
    journal: Option<DummyVendorJournal>,
    destroyed_count: Arc<AtomicU64>,
    observed_count: Arc<AtomicU64>,
    id: EnvironmentId,
    image: ImageId,
    local_image_id: String,
    container_name: String,
    descriptor: Option<flotilla_resources::EnvironmentProviderDescriptor>,
    mounts: Vec<ProvisionedMount>,
    environment: HashMap<String, String>,
    runner: Arc<DummyCommandRunner>,
    commands: Arc<DaemonCommands>,
    agent: Arc<DummyAgentState>,
    /// Its vendor's: see [`EnvironmentProvider::changes`].
    changes: tokio::sync::broadcast::Sender<Option<EnvironmentId>>,
}

/// The way the daemon's commands reach a backing, which [fails](DummyEnvironmentProvider::fail_commands)
/// or [hangs](DummyEnvironmentProvider::hang_commands) them as the vendor asks.
struct DaemonCommands {
    inner: Arc<DummyCommandRunner>,
    trouble: Mutex<CommandTrouble>,
    link: Arc<tokio::sync::watch::Sender<Link>>,
    holding_directories: Arc<tokio::sync::watch::Sender<bool>>,
}

/// The daemon's link to a backing, which its commands and its agent's operations go over.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Link {
    #[default]
    Up,
    /// Its vendor [dropped](DummyEnvironmentProvider::drop_link) it.
    Dropped,
    /// The backing stopped: it holds its files, and runs nothing.
    Stopped,
    /// The backing vanished.
    Gone,
}

impl Link {
    fn carries(self) -> Result<(), String> {
        match self {
            Link::Up => Ok(()),
            Link::Dropped => Err("operation was canceled".into()),
            Link::Stopped => Err("the vessel is stopped: connection refused".into()),
            Link::Gone => Err("the vessel is gone: connection refused".into()),
        }
    }
}

/// What a launch of a crew's session waits to hear from the vessel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchAnswer {
    /// That its session, or its feeder, was started.
    Started,
    /// That its feeder took its brief.
    Briefed,
}

/// The [launch answer](DummyEnvironmentProvider::lose_launch_answer) to lose next, and the link of the
/// backing whose launch loses it.
#[derive(Default)]
struct LostAnswers {
    losing: Arc<Mutex<Option<LaunchAnswer>>>,
    link: Arc<tokio::sync::watch::Sender<Link>>,
    breaks: Arc<tokio::sync::watch::Sender<u64>>,
}

impl LostAnswers {
    fn loses(&self, answer: LaunchAnswer) -> bool {
        let lost = self.losing.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take_if(|losing| *losing == answer).is_some();
        if lost {
            self.link.send_replace(Link::Dropped);
            self.breaks.send_modify(|breaks| *breaks += 1);
        }
        lost
    }
}

/// Waits for the end of a vendor's hold: its caller has `holding`, so only that ends the wait.
async fn released(holding: &tokio::sync::watch::Sender<bool>) {
    let _ = holding.subscribe().wait_for(|held| !held).await;
}

/// What the vendor does to the daemon's commands that contain `naming`.
#[derive(Default)]
enum CommandTrouble {
    #[default]
    None,
    /// The next `times` do not run.
    Fails { naming: String, times: u64 },
    /// Each starts and never ends.
    Hangs { naming: String },
}

impl DaemonCommands {
    fn trouble(&self, trouble: CommandTrouble) {
        *self.trouble.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = trouble;
    }

    async fn reach(&self, command: &str) -> Result<(), String> {
        self.link.borrow().carries()?;
        let hangs = match &mut *self.trouble.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            CommandTrouble::Fails { naming, times } if *times > 0 && command.contains(naming.as_str()) => {
                *times -= 1;
                return Err(format!("`{command}` exited with code 128: DeadlineExceeded: failed to start io pipe copy"));
            }
            CommandTrouble::Hangs { naming } => command.contains(naming.as_str()),
            _ => false,
        };
        if hangs {
            std::future::pending::<()>().await;
        }
        Ok(())
    }
}

#[async_trait]
impl CommandRewrite for DaemonCommands {
    const REFUSED: &'static [RefusableCall] = &[];

    fn inner(&self) -> &dyn CommandRunner {
        self.inner.as_ref()
    }

    async fn rewrite(&self, cmd: &str, args: &[&str]) -> Result<(String, Vec<String>), String> {
        self.reach(&format!("{cmd} {}", args.join(" "))).await?;
        if cmd == "mkdir" {
            released(&self.holding_directories).await;
            // A link that dropped meanwhile carries no answer.
            self.link.borrow().carries()?;
        }
        Ok((cmd.to_owned(), args.iter().map(|arg| (*arg).to_owned()).collect()))
    }
}

/// What a dummy vessel's resident agent holds beyond its file tree. A real agent's forward
/// lives as long as the controller process that asked for it, so none is journalled: the next
/// daemon asks again when it adopts the vessel.
#[derive(Default)]
struct DummyAgentState {
    /// The controller socket the vessel's daemon forward carries connections to.
    controller_forward: Mutex<Option<PathBuf>>,
    /// Where the daemon reaches the sockets of the vessel's own daemons.
    #[cfg(unix)]
    forwards: forwards::Forwards,
    /// What [`VesselAgent::extend_environment`] added for the vessel's commands.
    environment: Mutex<BTreeMap<String, String>>,
    /// Whether a daemon started since has yet to connect to it, as it does on adopting its vessel.
    unconnected: AtomicBool,
    /// Whether it leaves the daemon's hellos unanswered.
    silent: tokio::sync::watch::Sender<bool>,
    link: Arc<tokio::sync::watch::Sender<Link>>,
    /// How often the link broke, each time ending the connection it carried.
    breaks: Arc<tokio::sync::watch::Sender<u64>>,
    losing: Arc<LostAnswers>,
    /// Its vendor's [hold](DummyEnvironmentProvider::hold_directories) on making directories.
    holding_directories: Arc<tokio::sync::watch::Sender<bool>>,
}

impl DummyAgentState {
    async fn hello(&self) -> Result<(), String> {
        let answers = async {
            let _ = self.silent.subscribe().wait_for(|silent| !silent).await;
            let _ = self.link.subscribe().wait_for(|link| *link != Link::Dropped).await;
        };
        match tokio::time::timeout(AGENT_HELLO, answers).await {
            Ok(()) => self.reach(),
            Err(_) => Err(format!("no hello from the vessel agent within {AGENT_HELLO:?}")),
        }
    }

    /// The connection it is reached by ends.
    fn end_connection(&self) {
        self.breaks.send_modify(|breaks| *breaks += 1);
    }

    /// [`Self::reach`], for a read of a file: it waits for the hello of an agent that is silent, and so of
    /// one that was when its vessel vanished.
    async fn reach_file(&self) -> Result<(), String> {
        let silent = *self.silent.borrow();
        match silent {
            true => self.hello().await,
            false => self.reach(),
        }
    }

    /// Refuses an operation while the link does not carry it.
    fn reach(&self) -> Result<(), String> {
        self.link.borrow().carries()
    }
}

/// The resident agent of a dummy vessel: its file operations are the in-memory file tree's,
/// its command runner the dummy's, and it serves the controller's forward by recording its host
/// target, where a dummy crew in the vessel connects. Tools pushed to it are present in the tree
/// at their vessel paths, holding the host path they came from rather than their bytes, and so are
/// the artifacts of its store ([`ARTIFACT_STORE`]).
struct DummyVesselAgent {
    runner: Arc<DummyCommandRunner>,
    commands: Arc<DaemonCommands>,
    state: Arc<DummyAgentState>,
}

#[async_trait]
impl super::VesselAgent for DummyVesselAgent {
    fn connection(&self) -> u64 {
        *self.state.breaks.borrow()
    }
    fn ended(&self) -> Option<tokio::sync::watch::Receiver<u64>> {
        Some(self.state.breaks.subscribe())
    }
    async fn ready(&self) -> Result<(), VesselError> {
        Ok(self.state.hello().await?)
    }
    async fn forward_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.state.reach()?;
        // A test's stand-in for the vessel's daemon listens at the guest's path on this host.
        #[cfg(unix)]
        if guest.exists() {
            return Ok(self.state.forwards.reach(guest)?);
        }
        Err(format!("nothing serves {} inside a dummy vessel", guest.display()).into())
    }
    #[cfg(unix)]
    async fn fearnought_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.state.reach()?;
        Ok(self.runner.fearnought.sockets(guest.parent().unwrap_or(guest)).conversations)
    }
    #[cfg(unix)]
    async fn fearnought_control_socket(&self, guest: &Path) -> Result<PathBuf, VesselError> {
        self.state.reach()?;
        Ok(self.runner.fearnought.sockets(guest.parent().unwrap_or(guest)).control)
    }
    async fn push_tools(&self, tools: &[super::EnvironmentTool]) -> Result<(), VesselError> {
        self.state.reach()?;
        for tool in tools {
            for asset in &tool.assets {
                let source = format!("dummy vessel copy of {}\n", asset.host_path.as_path().display());
                self.runner.write_file(asset.environment_path.as_path(), &source).await?;
            }
            if !self.runner.has_path(tool.executable.as_path()) {
                self.runner.write_file(tool.executable.as_path(), &format!("dummy vessel tool {}\n", tool.name)).await?;
            }
        }
        Ok(())
    }
    async fn forward_controller_socket(&self, _guest: &Path, _tcp: Option<SocketAddr>, controller: &Path) -> Result<(), VesselError> {
        self.state.reach()?;
        *self.state.controller_forward.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(controller.to_path_buf());
        Ok(())
    }
    async fn extend_environment(&self, environment: BTreeMap<String, String>) -> Result<(), VesselError> {
        self.state.reach()?;
        self.state.environment.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(environment);
        Ok(())
    }
    fn commands(&self) -> Arc<dyn CommandRunner> {
        Arc::clone(&self.commands) as Arc<dyn CommandRunner>
    }
    async fn writable_base(&self) -> Result<PathBuf, VesselError> {
        Ok(self.runner.writable_config_base(None, Path::new(super::runner::CONTAINED_WRITABLE_CONFIG_BASE)).await?)
    }
    async fn stat(&self, path: &Path) -> Result<Option<super::EntryKind>, VesselError> {
        self.state.reach()?;
        Ok(if self.runner.files().contains_key(path) {
            Some(super::EntryKind::File)
        } else if self.runner.directories().contains(path) {
            Some(super::EntryKind::Directory)
        } else {
            None
        })
    }
    async fn create_dir(&self, path: &Path, _mode: u32) -> Result<(), VesselError> {
        self.state.reach()?;
        self.runner.writable(path)?;
        self.own_dir(path).await
    }
    /// As the vessel's root, which may make a directory anywhere.
    async fn own_dir(&self, path: &Path) -> Result<(), VesselError> {
        self.state.reach()?;
        released(&self.state.holding_directories).await;
        // A link that dropped meanwhile carries no answer.
        self.state.reach()?;
        if self.runner.files().contains_key(path) {
            return Err(format!("{} is not a directory", path.display()).into());
        }
        self.runner.change(DummyFileChange::Made {
            paths: path.ancestors().filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf).collect(),
        });
        Ok(())
    }
    async fn read(&self, path: &Path, limit: u64) -> Result<Option<Vec<u8>>, VesselError> {
        self.state.reach_file().await?;
        match self.runner.files().get(path) {
            Some(content) if content.len() as u64 > limit => Err(format!("{} is larger than {limit} bytes", path.display()).into()),
            Some(content) => Ok(Some(content.clone().into_bytes())),
            None => Ok(None),
        }
    }
    async fn write(&self, path: &Path, bytes: Vec<u8>, mode: u32) -> Result<(), VesselError> {
        self.state.reach()?;
        let text = String::from_utf8(bytes).map_err(|_| format!("{} must be UTF-8 in a dummy vessel", path.display()))?;
        Ok(self.runner.write_file_with_mode(path, &text, mode).await?)
    }
    async fn symlink(&self, path: &Path, target: &Path) -> Result<(), VesselError> {
        self.state.reach()?;
        // The tree holds no links: the path reads as what it points at, as following one does.
        let content = self.runner.files().get(target).cloned().unwrap_or_default();
        Ok(self.runner.write_file(path, &content).await?)
    }
    async fn rename(&self, from: &Path, to: &Path) -> Result<(), VesselError> {
        self.state.reach()?;
        if self.runner.has_path(to) {
            return Err(format!("{} already exists", to.display()).into());
        }
        if !self.runner.files().contains_key(from) {
            return Err(format!("{} is absent in the dummy vessel", from.display()).into());
        }
        self.runner.change(DummyFileChange::Moved { from: from.into(), to: to.into() });
        Ok(())
    }
    async fn architecture(&self) -> Result<String, VesselError> {
        Ok("amd64".into())
    }
    async fn fetch_artifact(&self, sha256: &str, urls: &[String], _unpack: super::PinUnpack) -> Result<(), VesselError> {
        self.state.reach()?;
        let entry = format!("dummy vessel copy of {}\n", urls.join(" "));
        Ok(self.runner.write_file(&Path::new(ARTIFACT_STORE).join(sha256), &entry).await?)
    }
    async fn push_artifact(&self, sha256: &str, file: &Path, _unpack: super::PinUnpack) -> Result<(), VesselError> {
        self.state.reach()?;
        let entry = format!("dummy vessel copy of {}\n", file.display());
        Ok(self.runner.write_file(&Path::new(ARTIFACT_STORE).join(sha256), &entry).await?)
    }
    async fn link_artifact(&self, path: &Path, sha256: &str, _member: &Path) -> Result<(), VesselError> {
        if !self.has_artifact(sha256).await? {
            return Err(format!("the dummy vessel's store holds no {sha256}").into());
        }
        self.symlink(path, &Path::new(ARTIFACT_STORE).join(sha256)).await
    }
    async fn has_artifact(&self, sha256: &str) -> Result<bool, VesselError> {
        self.state.reach()?;
        Ok(self.runner.has_path(&Path::new(ARTIFACT_STORE).join(sha256)))
    }
    fn follows_files(&self) -> Result<bool, String> {
        Ok(true)
    }
    async fn list_dir(&self, path: &Path) -> Result<Option<Vec<super::DirEntry>>, VesselError> {
        self.state.reach_file().await?;
        if !self.runner.directories().contains(path) {
            return Ok(None);
        }
        let entry = |name: &Path, kind, size| super::DirEntry {
            name: name.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default(),
            kind,
            size,
            modified_ns: 0,
        };
        let mut entries: Vec<_> = self
            .runner
            .directories()
            .iter()
            .filter(|directory| directory.parent() == Some(path))
            .map(|directory| entry(directory, super::EntryKind::Directory, 0))
            .collect();
        entries.extend(
            self.runner
                .files()
                .iter()
                .filter(|(file, _)| file.parent() == Some(path))
                .map(|(file, content)| entry(file, super::EntryKind::File, content.len() as u64)),
        );
        Ok(Some(entries))
    }
    /// The tree keeps no times: a directory's is made of the names in it.
    async fn entry(&self, path: &Path) -> Result<Option<super::DirEntry>, VesselError> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        self.state.reach_file().await?;
        if let Some(content) = self.runner.files().get(path) {
            return Ok(Some(super::DirEntry { name, kind: super::EntryKind::File, size: content.len() as u64, modified_ns: 0 }));
        }
        let Some(entries) = self.list_dir(path).await? else { return Ok(None) };
        let mut names = entries.into_iter().map(|entry| entry.name).collect::<Vec<_>>();
        names.sort();
        let mut hasher = DefaultHasher::new();
        names.hash(&mut hasher);
        Ok(Some(super::DirEntry { name, kind: super::EntryKind::Directory, size: 0, modified_ns: hasher.finish().into() }))
    }
    async fn read_range(&self, path: &Path, start: u64, len: usize) -> Result<Vec<u8>, VesselError> {
        self.state.reach_file().await?;
        let files = self.runner.files();
        let content = files.get(path).ok_or_else(|| format!("{} is absent in the dummy vessel", path.display()))?.as_bytes();
        let from = usize::try_from(start).unwrap_or(usize::MAX).min(content.len());
        Ok(content[from..from.saturating_add(len).min(content.len())].to_vec())
    }
    /// The file's bytes from `start`, then each append as the tree changes; it ends once the
    /// path holds no file, or one that does not begin with what was sent.
    #[cfg(unix)]
    async fn follow_file(&self, path: &Path, start: u64) -> Result<super::FileFollow, VesselError> {
        self.state.reach_file().await?;
        let content = self.runner.files().get(path).cloned().ok_or_else(|| format!("{} is absent in the dummy vessel", path.display()))?;
        let start = usize::try_from(start).map_err(|error| error.to_string())?;
        if content.len() < start {
            return Err(format!("{} is shorter than {start} bytes", path.display()).into());
        }
        let runner = Arc::clone(&self.runner);
        let changes = runner.changed.subscribe();
        let state = (runner, path.to_path_buf(), changes, content.into_bytes(), start);
        let followed = futures::stream::unfold(state, |(runner, path, mut changes, mut sent, from)| async move {
            loop {
                let now = runner.files().get(&path).map(|content| content.clone().into_bytes())?;
                if !now.starts_with(&sent) {
                    return None;
                }
                if now.len() > from {
                    let appended = now[from..].to_vec();
                    let to = now.len();
                    sent = now;
                    return Some((Ok(appended), (runner, path, changes, sent, to)));
                }
                changes.changed().await.ok()?;
            }
        });
        Ok(Box::pin(followed))
    }
}

impl DummyEnvironment {
    /// Its vendor runs or stops it for the daemon, unless it is so already.
    fn switch(&self, to: u8, change: impl FnOnce(String) -> DummyVendorChange) -> Result<(), String> {
        if !self.held() {
            return Err(format!("the dummy vendor holds no backing for {}", self.id));
        }
        if (self.vendor.load(Ordering::Acquire) == RUNNING) != (to == RUNNING) {
            self.set(to);
            if let Some(journal) = &self.journal {
                journal(change(self.id.to_string()));
            }
            let _ = self.changes.send(Some(self.id.clone()));
        }
        Ok(())
    }

    /// Runs or stops it, and its link with it: nothing in a stopped backing answers the daemon.
    fn set(&self, vendor: u8) {
        self.vendor.store(vendor, Ordering::Release);
        self.agent.link.send_replace(if vendor == RUNNING { Link::Up } else { Link::Stopped });
    }

    /// The devices it was given, while the vendor holds it.
    fn devices(&self) -> Vec<String> {
        let given = self.environment.get(DUMMY_DEVICES_ENV).filter(|_| self.held());
        given.map(|given| given.split(' ').map(str::to_owned).collect()).unwrap_or_default()
    }

    /// What the vendor reports of the backing's memory, in the vendor's own form: a Docker engine
    /// states both limits and a full account of an exit; a drydockd states what its engine does,
    /// here no swap limit, and a memory kill beside the exit code.
    fn used(&self, vendor: u8) -> flotilla_protocol::EnvironmentRuntimeObservation {
        use flotilla_protocol::{EnvironmentExitCause, EnvironmentMemoryLimits, EnvironmentTermination};
        let killed = vendor == KILLED_FOR_MEMORY;
        let running = vendor == RUNNING;
        let reported = flotilla_protocol::EnvironmentRuntimeObservation {
            container_id: Some(self.container_name.clone()),
            memory_usage_bytes: running.then_some(DUMMY_MEMORY_BYTES),
            memory_observed_at: running.then(|| flotilla_resources::clock::now().to_rfc3339()),
            ..Default::default()
        };
        if self.descriptor.is_some() {
            return flotilla_protocol::EnvironmentRuntimeObservation {
                memory_limit_bytes: Some(DUMMY_MEMORY_LIMIT_BYTES),
                out_of_memory: Some(killed),
                exit_code: match vendor {
                    KILLED_FOR_MEMORY => Some(137),
                    AGENT_EXITED => Some(1),
                    _ => None,
                },
                ..reported
            };
        }
        let termination = killed.then(|| {
            EnvironmentTermination::builder()
                .exit_code(137)
                .signal(9)
                .oom_killed(true)
                .cause(EnvironmentExitCause::CgroupOom)
                .finished_at(flotilla_resources::clock::now().to_rfc3339())
                .build()
        });
        flotilla_protocol::EnvironmentRuntimeObservation {
            memory_limits: Some(EnvironmentMemoryLimits { memory_bytes: DUMMY_MEMORY_LIMIT_BYTES, swap_bytes: 0 }),
            termination,
            ..reported
        }
    }

    /// Whether the vendor still holds this backing.
    fn held(&self) -> bool {
        !self.destroyed.load(Ordering::Acquire) && self.vendor.load(Ordering::Acquire) != VANISHED
    }
}

#[async_trait]
impl ProvisionedEnvironment for DummyEnvironment {
    fn provider_descriptor(&self) -> Option<flotilla_resources::EnvironmentProviderDescriptor> {
        self.descriptor.clone()
    }
    fn capabilities(&self) -> super::ProviderCapabilities {
        self.descriptor
            .as_ref()
            .map_or_else(|| DummyEnvironmentClass::Container.capabilities(), |descriptor| descriptor.capabilities.clone())
    }
    fn backing_id(&self) -> &str {
        &self.container_name
    }

    fn id(&self) -> &EnvironmentId {
        &self.id
    }
    fn image(&self) -> &ImageId {
        &self.image
    }
    fn local_image_id(&self) -> Option<&str> {
        Some(&self.local_image_id)
    }
    fn container_name(&self) -> Option<&str> {
        Some(&self.container_name)
    }
    fn provisioned_mounts(&self) -> Vec<ProvisionedMount> {
        self.mounts.clone()
    }
    async fn resources(&self) -> Option<flotilla_protocol::EnvironmentRuntimeObservation> {
        self.held().then(|| self.used(self.vendor.load(Ordering::Acquire)))
    }
    async fn observe(&self) -> super::ProviderObservation {
        self.observed_count.fetch_add(1, Ordering::Relaxed);
        if let Err(message) = unanswered_while(&self.unreachable) {
            let reason = super::UnknownReason::ProviderApiError { message };
            return super::ProviderObservation::new(super::ObservationState::Unknown { reason });
        }
        let vendor = self.vendor.load(Ordering::Acquire);
        let state = if self.destroyed.load(Ordering::Acquire) {
            super::ObservationState::Gone { cause: Some(super::GoneCause::DestroyedByRequest) }
        } else {
            match vendor {
                VANISHED => super::ObservationState::Gone { cause: Some(super::GoneCause::EvictedByProvider) },
                // A drydockd's Docker engine does not say what stopped one.
                STOPPED => {
                    let cause = self.descriptor.is_none().then_some(super::StoppedCause::PausedByProvider);
                    super::ObservationState::Stopped { cause }
                }
                AGENT_EXITED => super::ObservationState::Stopped { cause: Some(super::StoppedCause::GuestHalted) },
                // A drydockd's Docker engine states no cause beside the kill itself.
                KILLED_FOR_MEMORY => {
                    let cause = self.descriptor.is_none().then_some(super::StoppedCause::GuestHalted);
                    super::ObservationState::Stopped { cause }
                }
                // As a drydock's: a running vessel whose connected agent is not ready is Unknown.
                _ if self.descriptor.is_some() && !self.agent.unconnected.load(Ordering::Acquire) => match self.agent.hello().await {
                    Ok(()) => super::ObservationState::Running,
                    Err(message) => super::ObservationState::Unknown { reason: super::UnknownReason::ProviderApiError { message } },
                },
                _ => super::ObservationState::Running,
            }
        };
        super::ProviderObservation { runtime: self.held().then(|| self.used(vendor)), ..super::ProviderObservation::new(state) }
    }
    async fn ended(&self) {
        let has_ended = || std::future::ready(self.vendor.load(Ordering::Acquire) != RUNNING || self.destroyed.load(Ordering::Acquire));
        super::until_ended(self.changes.subscribe(), &self.id, has_ended).await
    }

    async fn detect_readiness(&self) -> super::ProviderReadiness {
        super::ProviderReadiness::Ready
    }

    async fn env_vars(&self) -> Result<HashMap<String, String>, VesselError> {
        self.commands.reach("printf HOME").await?;
        Ok(self.environment.clone())
    }
    fn runner(&self) -> Arc<dyn CommandRunner> {
        Arc::clone(&self.commands) as Arc<dyn CommandRunner>
    }
    fn agent(&self) -> Arc<dyn super::VesselAgent> {
        if *self.agent.silent.borrow() {
            return Arc::new(super::vessel_ops::UnavailableAgent(format!("dummy vessel {} answers no hello", self.id)));
        }
        Arc::new(DummyVesselAgent {
            runner: Arc::clone(&self.runner),
            commands: Arc::clone(&self.commands),
            state: Arc::clone(&self.agent),
        })
    }
    async fn reach_agent(&self) -> Result<Arc<dyn super::VesselAgent>, VesselError> {
        self.agent.hello().await?;
        Ok(self.agent())
    }
    async fn start(&self) -> Result<(), String> {
        self.switch(RUNNING, |id| DummyVendorChange::Started { id })
    }
    async fn stop(&self) -> Result<(), String> {
        self.switch(STOPPED, |id| DummyVendorChange::Stopped { id })
    }
    fn removal_command(&self) -> Option<String> {
        Some(format!("dummy destroy {}", self.container_name))
    }
    async fn destroy(&self) -> Result<(), String> {
        unanswered_while(&self.unreachable)?;
        #[cfg(unix)]
        {
            self.runner.fearnought.stop_all();
            self.agent.forwards.clear();
        }
        if !self.destroyed.swap(true, Ordering::AcqRel) && self.vendor.load(Ordering::Acquire) != VANISHED {
            self.destroyed_count.fetch_add(1, Ordering::Relaxed);
            if let Some(journal) = &self.journal {
                journal(DummyVendorChange::Destroyed { id: self.id.to_string() });
            }
            if let Some(cleanup) = &self.cleanup {
                cleanup(self.id.as_str());
            }
        }
        Ok(())
    }
}

fn unanswered_while(unreachable: &AtomicBool) -> Result<(), String> {
    match unreachable.load(Ordering::Acquire) {
        true => Err("cannot connect to the dummy vendor: is its daemon running?".to_owned()),
        false => Ok(()),
    }
}

fn absent(program: &str) -> CommandOutput {
    CommandOutput { stdout: String::new(), stderr: format!("{program}: not present in a dummy environment"), exit_code: Some(127) }
}

fn succeeded(stdout: impl Into<String>) -> CommandOutput {
    CommandOutput { stdout: stdout.into(), stderr: String::new(), exit_code: Some(0) }
}

fn failed(stderr: impl Into<String>) -> CommandOutput {
    failed_with(1, stderr)
}

fn failed_with(code: i32, stderr: impl Into<String>) -> CommandOutput {
    CommandOutput { stdout: String::new(), stderr: stderr.into(), exit_code: Some(code) }
}

/// The command world inside a dummy environment: an in-memory file tree and
/// the few file utilities that provisioning and teardown invoke. Anything
/// else is absent, so discovery detects no real binaries.
#[derive(Default)]
pub struct DummyCommandRunner {
    files: Mutex<HashMap<PathBuf, String>>,
    directories: Mutex<BTreeSet<PathBuf>>,
    journal: Option<FileJournal>,
    /// Whether the tree is a vessel's image: its processes start only in directories it holds, and,
    /// the crew's user not being root, make none beside those at its root.
    image: bool,
    /// Bumped at each change to the tree, for the files the vessel's agent follows.
    changed: tokio::sync::watch::Sender<u64>,
    /// What every process in the backing runs with.
    #[cfg_attr(not(unix), allow(dead_code))]
    environment: HashMap<String, String>,
    /// The runner itself, for the Fearnought servers it starts, which write to its tree.
    #[cfg_attr(not(unix), allow(dead_code))]
    this: std::sync::Weak<DummyCommandRunner>,
    #[cfg(unix)]
    fearnought: fearnought::Servers,
}

type FileJournal = Box<dyn Fn(DummyFileChange) + Send + Sync>;

impl DummyCommandRunner {
    /// Make `change` and tell the journal.
    fn change(&self, change: DummyFileChange) {
        self.apply(&change);
        self.changed(change);
    }

    /// Appends `content` to the file at `path` as one step: of appends made at once, none is lost.
    fn append(&self, path: &Path, content: &str) {
        self.make_parents(path);
        let written = {
            let mut files = self.files();
            let held = files.entry(path.to_path_buf()).or_default();
            held.push_str(content);
            held.clone()
        };
        self.changed(DummyFileChange::Wrote { path: path.into(), content: written });
    }

    /// Wakes what follows the tree, and tells the journal of `change`, made.
    fn changed(&self, change: DummyFileChange) {
        self.changed.send_modify(|changes| *changes += 1);
        if let Some(journal) = &self.journal {
            journal(change);
        }
    }

    fn apply(&self, change: &DummyFileChange) {
        match change {
            DummyFileChange::Wrote { path, content } => self.store(path, content),
            DummyFileChange::Made { paths } => self.directories().extend(paths.iter().cloned()),
            DummyFileChange::Removed { path } => self.remove(path),
            // A file, or a directory with everything beneath it.
            DummyFileChange::Moved { from, to } => {
                let beneath = |path: &Path| {
                    let rest = path.strip_prefix(from).ok()?;
                    Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) })
                };
                let files = self.files().iter().filter_map(|(path, content)| Some((beneath(path)?, content.clone()))).collect::<Vec<_>>();
                let directories = self.directories().iter().filter_map(|path| beneath(path)).collect::<Vec<_>>();
                self.remove(from);
                self.directories().extend(directories);
                for (path, content) in files {
                    self.store(&path, &content);
                }
            }
        }
    }

    /// The changes that make this file tree from an empty one.
    fn snapshot(&self) -> Vec<DummyFileChange> {
        let mut changes = vec![DummyFileChange::Made { paths: self.directories().iter().cloned().collect() }];
        let mut files = self.files().iter().map(|(path, content)| (path.clone(), content.clone())).collect::<Vec<_>>();
        files.sort();
        changes.extend(files.into_iter().map(|(path, content)| DummyFileChange::Wrote { path, content }));
        changes
    }

    fn files(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, String>> {
        self.files.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn directories(&self) -> std::sync::MutexGuard<'_, BTreeSet<PathBuf>> {
        self.directories.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Refuses `cwd` as a real vessel's agent does, where no process can start in it.
    fn enter(&self, cwd: &Path) -> Result<(), String> {
        match !self.image || self.directories().contains(cwd) {
            true => Ok(()),
            false => Err(format!("process.cwd {}: No such file or directory (os error 2)", cwd.display())),
        }
    }

    /// Refuses to make anything at `path` where the crew's user would have to make a directory at
    /// the root for it.
    fn writable(&self, path: &Path) -> Result<(), String> {
        let top = path.ancestors().filter(|ancestor| ancestor.parent() == Some(Path::new("/"))).last();
        match top.filter(|top| self.image && !self.directories().contains(*top)) {
            Some(top) => Err(format!("create {}: Permission denied (os error 13)", top.display())),
            None => Ok(()),
        }
    }

    fn has_path(&self, path: &Path) -> bool {
        self.files().contains_key(path) || self.directories().contains(path)
    }

    fn remove(&self, path: &Path) {
        self.files().retain(|file, _| !file.starts_with(path));
        self.directories().retain(|directory| !directory.starts_with(path));
    }

    fn make_parents(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            self.directories().extend(parent.ancestors().map(Path::to_path_buf));
        }
    }

    fn store(&self, path: &Path, content: &str) {
        self.make_parents(path);
        self.files().insert(path.to_path_buf(), content.to_string());
    }

    fn operands<'a>(args: &'a [&'a str]) -> impl Iterator<Item = &'a str> {
        args.iter().copied().filter(|arg| !arg.starts_with('-'))
    }

    fn execute(&self, cmd: &str, args: &[&str]) -> CommandOutput {
        match cmd {
            DUMMY_DEVICE_PROBE => self.environment.get(DUMMY_DEVICES_ENV).map_or_else(|| absent(cmd), succeeded),
            "true" | "chmod" | "chown" | "touch" | "sync" => succeeded(""),
            "mkdir" => {
                self.change(DummyFileChange::Made { paths: Self::operands(args).map(PathBuf::from).collect() });
                succeeded("")
            }
            "rm" | "rmdir" => {
                for path in Self::operands(args) {
                    self.change(DummyFileChange::Removed { path: path.into() });
                }
                succeeded("")
            }
            "mv" => {
                let operands = Self::operands(args).collect::<Vec<_>>();
                if let [source, destination] = operands.as_slice() {
                    self.change(DummyFileChange::Moved { from: source.into(), to: destination.into() });
                }
                succeeded("")
            }
            "test" => match args {
                [flag, path] if matches!(*flag, "-e" | "-f" | "-d") && self.has_path(Path::new(path)) => succeeded(""),
                _ => failed(""),
            },
            "cat" => {
                let mut stdout = String::new();
                for path in Self::operands(args) {
                    match self.files().get(Path::new(path)) {
                        Some(content) => stdout.push_str(content),
                        None => return failed(format!("cat: {path}: No such file or directory")),
                    }
                }
                succeeded(stdout)
            }
            "sh" | "bash" => match args {
                // What the receipt holds, and nothing for an absent one.
                ["-c", _, EXIT_RECEIPT, path] => succeeded(self.files().get(Path::new(path)).cloned().unwrap_or_default()),
                #[cfg(unix)]
                ["-c", script, "fearnought", dir, _program] => self.fearnought(script, Path::new(dir)),
                // What a forge credential's delivery asks once its Git helper is written.
                ["-c", script, ..] if script.trim_end().ends_with("| git credential fill >/dev/null") => succeeded(""),
                ["-c", _, REMOVE_CHECKOUT_TREE, path] => {
                    self.change(DummyFileChange::Removed { path: (*path).into() });
                    succeeded("")
                }
                ["-c", _, DURABLE_BASE] => succeeded(format!("{DUMMY_HOME}/.local/state/flotilla")),
                ["-c", _, REQUESTER_HOME, path] => {
                    self.change(DummyFileChange::Made { paths: Path::new(path).ancestors().map(Path::to_path_buf).collect() });
                    succeeded("")
                }
                ["-c", script, positional @ ..] => Self::script(script, positional),
                _ => failed_with(2, format!("{cmd}: only `-c` scripts run in a dummy environment")),
            },
            // A forge's answer to who a delivered token is.
            "curl" if args == ["--config", "-"] => succeeded(""),
            // The version the dummy connector declares its session log at.
            DUMMY_CREW_BINARY | DUMMY_CREW_PATH if args == ["--version"] => succeeded(format!("{DUMMY_CREW_BINARY} 1.0.0")),
            program => absent(program),
        }
    }

    /// One of the scripts the daemon runs a vessel's Fearnought server in `dir` by: start it,
    /// ask whether it runs, read its log's end, or stop it.
    #[cfg(unix)]
    fn fearnought(&self, script: &str, dir: &Path) -> CommandOutput {
        if script.contains(" serve --socket ") {
            self.change(DummyFileChange::Made { paths: dir.ancestors().map(Path::to_path_buf).collect() });
            return match self.fearnought.start(self.this.clone(), self.environment.clone(), dir) {
                Ok(()) => {
                    for file in ["s", "c", "log"] {
                        self.change(DummyFileChange::Wrote { path: dir.join(file), content: String::new() });
                    }
                    succeeded("")
                }
                Err(error) => failed(error),
            };
        }
        if script.contains("kill -0") {
            return succeeded(if self.fearnought.running(dir) { "running\n" } else { "gone\n" });
        }
        if script.contains("tail -n") {
            return succeeded(self.files().get(&dir.join("log")).cloned().unwrap_or_default());
        }
        self.fearnought.stop(dir);
        self.change(DummyFileChange::Removed { path: dir.to_path_buf() });
        succeeded("")
    }

    /// A `sh -c` script, `positional` being `$0` and its arguments. A shell answers the
    /// executable lookups it can make, as a real one does: found on stdout, a miss as exit 1
    /// with nothing printed. Any other script runs programs this world does not have, so it
    /// fails as a shell does when a program is absent (exit 127).
    fn script(script: &str, positional: &[&str]) -> CommandOutput {
        let lookup = match script.trim().strip_prefix("command -v ").map(str::trim) {
            Some("\"$1\"") => positional.get(1).copied(),
            Some(name) if !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)) => Some(name),
            _ => None,
        };
        match lookup {
            Some(name) => match Self::installed(name) {
                Some(path) => succeeded(format!("{path}\n")),
                None => failed(""),
            },
            None => {
                let name = positional.first().copied().unwrap_or("sh");
                failed_with(127, format!("{name}: the script's programs are not present in a dummy environment"))
            }
        }
    }

    /// Where a program present in a dummy environment's image is installed.
    fn installed(name: &str) -> Option<&'static str> {
        match name {
            DUMMY_CREW_BINARY => Some(DUMMY_CREW_PATH),
            "sh" => Some("/bin/sh"),
            // Crew images carry bash; a session's shell is looked up by name.
            "bash" => Some("/bin/bash"),
            _ => None,
        }
    }
}

#[async_trait]
impl CommandRunner for DummyCommandRunner {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
        self.enter(cwd)?;
        let output = self.execute(cmd, args);
        if output.success() {
            Ok(output.stdout)
        } else {
            Err(output.stderr)
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
        self.enter(cwd)?;
        Ok(self.execute(cmd, args))
    }

    async fn run_with_input(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        _input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        self.run(cmd, args, cwd, label).await
    }

    async fn run_from_file(&self, cmd: &str, args: &[&str], cwd: &Path, _source: &Path) -> Result<(), String> {
        self.run(cmd, args, cwd, &ChannelLabel::Default).await.map(drop)
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.execute(cmd, args).success()
    }

    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        Ok(self.has_path(path))
    }

    async fn same_filesystem(&self, _source: &Path, _destination: &Path) -> Result<bool, String> {
        Ok(true)
    }

    async fn writable_scratch_base(&self, _preferred: Option<&Path>, fallback: &Path) -> Result<PathBuf, String> {
        Ok(fallback.to_path_buf())
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        if let Some(existing) = self.files().get(path) {
            return Ok(existing.clone());
        }
        self.writable(path)?;
        self.change(DummyFileChange::Wrote { path: path.into(), content: content.into() });
        Ok(content.to_string())
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        self.writable(path)?;
        self.change(DummyFileChange::Wrote { path: path.into(), content: content.into() });
        Ok(())
    }

    async fn write_file_with_mode(&self, path: &Path, content: &str, _mode: u32) -> Result<(), String> {
        self.writable(path)?;
        self.change(DummyFileChange::Wrote { path: path.into(), content: content.into() });
        Ok(())
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        let content =
            self.files().get(source).cloned().ok_or_else(|| format!("{} is absent in the dummy environment", source.display()))?;
        tokio::fs::write(destination, content).await.map_err(|error| format!("copy {} to the host: {error}", source.display()))
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        let content = tokio::fs::read_to_string(source)
            .await
            .map_err(|error| format!("read {} for the dummy environment: {error}", source.display()))?;
        self.change(DummyFileChange::Wrote { path: destination.into(), content });
        Ok(())
    }
}

#[async_trait]
impl super::EnvironmentDetection for DummyEnvironmentProvider {
    async fn detect(
        &self,
        _image: Option<&str>,
        devices: &[String],
        _context: &flotilla_provider_runtime::execution_context::ObservationContext,
        binary: &str,
        _args: &[&str],
        _scratch: &Path,
    ) -> Result<CommandOutput, super::VesselError> {
        Ok(match binary {
            // The version the dummy connector declares its session log at.
            DUMMY_CREW_BINARY => succeeded(format!("{DUMMY_CREW_BINARY} 1.0.0")),
            DUMMY_DEVICE_PROBE if !devices.is_empty() => succeeded(devices.join(" ")),
            _ => absent(binary),
        })
    }
}

impl DummyEnvironmentClass {
    /// What a backing of this class can do. A cloud sandbox shares no storage with the host, as a
    /// drydockd's vessels do not: it takes no live mount, has no reference
    /// clone, and clones its checkouts inside.
    fn capabilities(self) -> super::ProviderCapabilities {
        let mut capabilities = super::ProviderCapabilities {
            material_modes: vec![super::MaterialMode::Frozen, super::MaterialMode::Pushed, super::MaterialMode::Shared],
            checkout_strategies: vec![
                super::CheckoutStrategy::HostWorktree,
                super::CheckoutStrategy::HostClone,
                super::CheckoutStrategy::CloneInVessel,
            ],
            workspace_root: "/workspace".into(),
            reference_root: Some("/ref/repo".into()),
            fallback_runner: true,
            receives_host_tools: false,
            per_vessel: true,
            egress_route: super::EgressRoute::Open,
            ..Default::default()
        };
        if self == Self::CloudSandbox {
            capabilities.material_modes.retain(|mode| *mode != super::MaterialMode::Shared);
            capabilities.checkout_strategies = vec![super::CheckoutStrategy::CloneInVessel];
            capabilities.reference_root = None;
        }
        capabilities
    }
}

#[cfg(test)]
mod tests {
    use flotilla_resources::{DockerEnvironmentSpec, EnvironmentSpec};

    use super::{
        super::{EntryKind, EnvironmentTool},
        *,
    };

    fn docker_spec(image: &str) -> EnvironmentSpec {
        EnvironmentSpec {
            cloud_sandbox: None,
            provider_address: None,
            host_direct: None,
            docker: Some(DockerEnvironmentSpec {
                host_ref: "host".into(),
                image: image.into(),
                image_build_ref: None,
                declared_agent_adapters: Default::default(),
                required_agent_adapters: Default::default(),
                pull_policy: Default::default(),
                mounts: Vec::new(),
                env: Default::default(),
                devices: Vec::new(),
            }),
        }
    }

    async fn provision(provider: &DummyEnvironmentProvider, id: &str) -> Result<EnvironmentHandle, String> {
        let prepared =
            provider.prepare(&docker_spec("dummy/crew:latest"), &PrepareOpts::default()).await.map_err(|error| error.to_string())?;
        provider
            .provision(
                EnvironmentId::new(id),
                &prepared,
                ProvisionOpts { tokens: vec![("CREW".into(), "coder".into())], ..Default::default() },
            )
            .await
            .map_err(|error| error.to_string())
    }

    // Destroying a dummy container destroys its in-process child resources
    // once, by environment identity, including when addressed by container ID.
    #[tokio::test]
    async fn destroying_an_environment_cleans_up_its_in_process_children() {
        let removed = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&removed);
        let provider = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default())
            .with_cleanup(Arc::new(move |id| captured.lock().expect("removed").push(id.to_string())));
        let one = provision(&provider, "one").await.expect("one");
        provision(&provider, "two").await.expect("two");
        one.destroy().await.expect("destroy active handle");
        assert_eq!(
            one.observe().await.state,
            super::super::ObservationState::Gone { cause: Some(super::super::GoneCause::DestroyedByRequest) }
        );
        provider.destroy("flotilla-dummy-one").await.expect("destroy one");
        provider.destroy("one").await.expect("idempotent destroy");
        assert_eq!(*removed.lock().expect("removed"), vec!["one"]);
        assert_eq!(provider.list().await.expect("surviving environments").len(), 1);
    }

    // Behaviour: a test acting as the vendor changes only what the provider
    // reports. A vanished backing leaves the inventory, reports it gone and
    // ends its children; a stopped one stays listed and reports it stopped; a
    // refusing vendor realises nothing new; the counts follow each.
    #[tokio::test]
    async fn the_vendor_vanishes_stops_and_refuses_backings() {
        let removed = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&removed);
        let provider = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default())
            .with_cleanup(Arc::new(move |id| captured.lock().expect("removed").push(id.to_string())));
        let gone = provision(&provider, "gone").await.expect("gone");
        let paused = provision(&provider, "paused").await.expect("paused");
        assert!(provider.vanish("flotilla-dummy-gone"), "addressed by backing name");
        assert!(!provider.vanish("gone"), "a vanished backing is no longer held");
        assert_eq!(
            gone.observe().await.state,
            super::super::ObservationState::Gone { cause: Some(super::super::GoneCause::EvictedByProvider) }
        );
        assert!(EnvironmentProvider::inspect(&provider, &EnvironmentId::new("gone")).await.expect("inspect").is_none());
        assert_eq!(*removed.lock().expect("removed"), vec!["gone"]);

        assert!(provider.stop("paused"));
        assert_eq!(
            paused.observe().await.state,
            super::super::ObservationState::Stopped { cause: Some(super::super::StoppedCause::PausedByProvider) }
        );
        assert_eq!(provider.list().await.expect("list").len(), 1, "a stopped backing stays in the inventory");
        assert!(!provider.stop("paused"), "a stopped backing stops once");

        provider.refuse_provisioning(true);
        assert!(provision(&provider, "refused").await.is_err());
        assert!(provision(&provider, "paused").await.is_ok(), "a held backing is still adopted");
        provider.refuse_provisioning(false);
        provision(&provider, "accepted").await.expect("accepted");
        paused.destroy().await.expect("destroy");
        assert!(!provider.vanish("paused"), "a destroyed backing cannot vanish");
        assert_eq!(
            provider.counts(),
            DummyEnvironmentCounts {
                provisioned: 3,
                destroyed: 1,
                vanished: 1,
                live: 1,
                devices_given: 0,
                observed: provider.counts().observed
            }
        );
    }

    // A cloud-class vendor takes cloud sandbox inputs and offers no local image
    // cache or legacy input.
    #[tokio::test]
    async fn a_cloud_vendor_realises_and_describes_sandboxes() {
        let provider = DummyEnvironmentProvider::cloud(DummyEnvironmentBehaviour::default());
        assert!(provider.prepare(&docker_spec("dummy/crew:latest"), &PrepareOpts::default()).await.is_err());
        let spec = EnvironmentSpec {
            cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
                devices: Vec::new(),
                image: format!("dummy/crew@sha256:{}", "a".repeat(64)),
                image_build_ref: None,
                size: flotilla_resources::CloudSandboxSize { cpus: 1, memory_bytes: 1, disk_bytes: Some(1) },
                lifetime_cap_seconds: None,
                mounts: Vec::new(),
                user: None,
                probe_needs: Default::default(),
                env: Default::default(),
                capture: None,
            }),
            ..Default::default()
        };
        let prepared = provider.prepare(&spec, &PrepareOpts::default()).await.expect("prepare");
        let handle = provider.provision(EnvironmentId::new("env-cloud"), &prepared, Default::default()).await.expect("provision");
        let descriptor = handle.provider_descriptor().expect("a cloud backing is described");
        assert_eq!(descriptor.instance, DUMMY_CLOUD_ENVIRONMENT_INSTANCE);
        assert_eq!(descriptor.kind.class, super::super::EnvironmentClass::CloudSandbox);
        assert_eq!(provider.kind().class, super::super::EnvironmentClass::CloudSandbox);
        assert!(provider.legacy_input().is_none());
    }

    #[test]
    fn draws_are_stable_and_spread_over_the_unit_interval() {
        assert_eq!(dummy_draw(7, "environment-failure", "env-1"), dummy_draw(7, "environment-failure", "env-1"));
        assert_ne!(dummy_draw(7, "environment-failure", "env-1"), dummy_draw(8, "environment-failure", "env-1"));
        let draws = (0..1000).map(|index| dummy_draw(3, "d", &format!("subject-{index}"))).collect::<Vec<_>>();
        assert!(draws.iter().all(|draw| (0.0..1.0).contains(draw)));
        let below_half = draws.iter().filter(|draw| **draw < 0.5).count();
        assert!((400..600).contains(&below_half), "draws should be roughly uniform, got {below_half} of 1000 below one half");
    }

    #[tokio::test]
    async fn provisioning_realises_a_marked_environment_without_a_container() {
        let provider = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default());
        let handle = provision(&provider, "env-a").await.expect("dummy environment");
        let environment = handle.env_vars().await.expect("environment");
        assert_eq!(environment.get(DUMMY_FLEET_ENV).map(String::as_str), Some("1"));
        assert_eq!(environment.get("CREW").map(String::as_str), Some("coder"));
        assert_eq!(handle.observe().await.state, super::super::ObservationState::Running);
        assert!(!provider.receives_host_tools(), "dummy crews need no delivered cleat or CLI");
        assert!(handle.local_image_id().is_some());
        // Provisioning the same identity again returns the realised handle.
        let again = provision(&provider, "env-a").await.expect("idempotent provisioning");
        assert!(Arc::ptr_eq(&handle, &again));
        assert_eq!(provider.list().await.expect("list").len(), 1);
        provider.destroy(handle.container_name().expect("backing name")).await.expect("destroy");
        assert!(provider.list().await.expect("list").is_empty());
    }

    #[tokio::test]
    async fn the_failure_rate_refuses_exactly_the_drawn_environments() {
        let behaviour = DummyEnvironmentBehaviour { seed: 11, failure_rate: 0.5, ..Default::default() };
        let provider = DummyEnvironmentProvider::new(behaviour);
        let mut failures = 0;
        for index in 0..200 {
            let id = format!("env-{index}");
            let expected = dummy_draw(11, "environment-failure", &id) < 0.5;
            let result = provision(&provider, &id).await;
            assert_eq!(result.is_err(), expected, "{id}");
            failures += usize::from(expected);
        }
        assert!((60..140).contains(&failures), "half of the environments should fail, got {failures}");
        let none = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour { failure_rate: 0.0, ..Default::default() });
        assert!(provision(&none, "env-0").await.is_ok());
        let all = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour { failure_rate: 1.0, ..Default::default() });
        assert!(provision(&all, "env-0").await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn realisation_waits_for_the_configured_delay() {
        let behaviour = DummyEnvironmentBehaviour { realise_delay: Duration::from_secs(3), ..Default::default() };
        let provider = DummyEnvironmentProvider::new(behaviour);
        let started = tokio::time::Instant::now();
        provision(&provider, "env-slow").await.expect("delayed environment");
        assert!(started.elapsed() >= Duration::from_secs(3));
    }

    // A drydockd lists an environment before it answers the provision that makes it, and destroys
    // it then too.
    #[tokio::test(start_paused = true)]
    async fn an_environment_is_listed_and_destroyed_while_it_is_made() {
        let behaviour = DummyEnvironmentBehaviour { realise_delay: Duration::from_secs(3), ..Default::default() };
        let provider = DummyEnvironmentProvider::new(behaviour);
        let halfway = || tokio::time::sleep(Duration::from_secs(1));
        let (made, listed) = tokio::join!(provision(&provider, "env-kept"), async {
            halfway().await;
            provider.list().await.expect("list")
        });
        assert_eq!(listed.len(), 1);
        assert!(Arc::ptr_eq(&listed[0], &made.expect("the environment listed while it was made")));
        assert_eq!((provider.counts().provisioned, provider.counts().live), (1, 1));
        let (made, destroyed) = tokio::join!(provision(&provider, "env-destroyed"), async {
            halfway().await;
            provider.destroy("env-destroyed").await
        });
        destroyed.expect("destroy");
        assert!(made.is_err(), "destroyed while it was made");
        assert_eq!((provider.counts().destroyed, provider.counts().live), (1, 1));
    }

    #[tokio::test]
    async fn the_runner_keeps_written_files_and_finds_no_programs() {
        let runner = DummyCommandRunner::default();
        let root = Path::new("/");
        runner.write_file(Path::new("/home/crew/.config/brief.md"), "brief").await.expect("write");
        assert!(runner.path_exists(Path::new("/home/crew/.config/brief.md")).await.expect("exists"));
        assert!(runner.path_exists(Path::new("/home/crew")).await.expect("parent directory"));
        assert_eq!(runner.run("cat", &["/home/crew/.config/brief.md"], root, &ChannelLabel::Default).await, Ok("brief".into()));
        runner.run("rm", &["-rf", "/home/crew"], root, &ChannelLabel::Default).await.expect("remove");
        assert!(!runner.path_exists(Path::new("/home/crew/.config/brief.md")).await.expect("removed"));
        runner.write_file(Path::new("/receipts/b"), "3\n").await.expect("receipt");
        for (path, held) in [("/receipts/a", ""), ("/receipts/b", "3\n")] {
            let receipt = runner.run("sh", &["-c", "script", EXIT_RECEIPT, path], root, &ChannelLabel::Default).await;
            assert_eq!(receipt.as_deref(), Ok(held));
        }
        let git = runner.run_output("git", &["--version"], root, &ChannelLabel::Default).await.expect("spawned");
        assert_eq!(git.exit_code, Some(127));
        assert!(!CommandRunner::exists(&runner, "claude", &["--version"]).await);
    }

    // A shell's answers, as discovery reads them: a lookup finds what the image has and misses
    // the rest with exit 1 and nothing printed; a script running absent programs exits 127.
    #[tokio::test]
    async fn the_shell_misses_absent_programs_as_a_real_one_does() {
        let runner = DummyCommandRunner::default();
        let root = Path::new("/");
        let lookup = |name: &'static str| {
            let runner = &runner;
            async move { runner.run_output("sh", &["-c", "command -v \"$1\"", "probe", name], root, &ChannelLabel::Default).await }
        };
        let missing = lookup("claude").await.expect("spawned");
        assert_eq!((missing.exit_code, missing.stdout.as_str(), missing.stderr.as_str()), (Some(1), "", ""));
        assert_eq!(lookup(DUMMY_CREW_BINARY).await.expect("spawned").stdout, "/usr/local/bin/flotilla-dummy-crew\n");
        let literal = runner.run_output("sh", &["-c", "command -v gh"], root, &ChannelLabel::Default).await.expect("spawned");
        assert_eq!(literal.exit_code, Some(1));
        let script = runner
            .run_output("sh", &["-c", "exec absent \"$1\"", "flotilla-absent", "/x"], root, &ChannelLabel::Default)
            .await
            .expect("spawned");
        assert_eq!(script.exit_code, Some(127));
        assert!(script.stderr.starts_with("flotilla-absent:"), "{}", script.stderr);

        // Discovery's binary lookup now resolves the crew harness and finds no other harness,
        // rather than taking an empty success for a relative path.
        use flotilla_discovery_api::detectors::resolve_binary_path;
        assert_eq!(resolve_binary_path(&runner, "claude").await, Ok(None));
        assert_eq!(resolve_binary_path(&runner, DUMMY_CREW_BINARY).await, Ok(Some(PathBuf::from("/usr/local/bin/flotilla-dummy-crew"))));
    }

    // A dummy vessel's agent answers as a resident agent does: it is ready, serves the
    // controller's daemon forward (whose host target a crew in the vessel reads back), keeps
    // what is written, made, moved and pushed to it in memory, and refuses what a filesystem
    // refuses.
    #[tokio::test]
    async fn the_vessel_agent_serves_the_forward_and_keeps_delivered_files() {
        let provider = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default());
        let handle = provision(&provider, "one").await.expect("one");
        let agent = handle.agent();
        agent.ready().await.expect("ready");
        assert_eq!(provider.forward_target("one"), None, "no forward before the daemon asks");
        let controller = Path::new("/run/flotilla/environments/one.sock");
        agent.forward_controller_socket(Path::new("/run/flotilla/daemon.sock"), None, controller).await.expect("forward");
        assert_eq!(provider.forward_target("flotilla-dummy-one"), Some(controller.to_path_buf()), "by backing name too");

        let home = Path::new("/home/crew/.claude");
        agent.create_dir(home, 0o700).await.expect("directory");
        assert_eq!(agent.stat(home).await.expect("stat"), Some(EntryKind::Directory));
        agent.write(&home.join("settings.json.new"), b"{}".to_vec(), 0o600).await.expect("write");
        agent.rename(&home.join("settings.json.new"), &home.join("settings.json")).await.expect("rename");
        assert_eq!(agent.read(&home.join("settings.json"), 1024).await.expect("read"), Some(b"{}".to_vec()));
        assert_eq!(agent.stat(&home.join("settings.json.new")).await.expect("stat"), None);
        assert!(agent.read(&home.join("settings.json"), 1).await.is_err(), "over the limit");
        assert!(agent.create_dir(&home.join("settings.json"), 0o700).await.is_err(), "a file is not a directory");
        agent.write(&home.join("other"), b"x".to_vec(), 0o600).await.expect("write");
        assert!(agent.rename(&home.join("other"), &home.join("settings.json")).await.is_err(), "the target exists");

        let tool = EnvironmentTool::new("flotilla", "/opt/flotilla/bin/flotilla");
        agent.push_tools(&[tool]).await.expect("push");
        assert_eq!(agent.stat(Path::new("/opt/flotilla/bin/flotilla")).await.expect("stat"), Some(EntryKind::File));
        agent
            .extend_environment(BTreeMap::from([("FLOTILLA_DAEMON_SOCKET".into(), "/run/flotilla/daemon.sock".into())]))
            .await
            .expect("env");
        assert_eq!(agent.architecture().await.as_deref(), Ok("amd64"));
    }

    // Behaviour: appends made at once to one file all land, whole, as a crew's processes' do: a
    // harness queueing a prompt while its hook runs writes its transcript from both.
    #[tokio::test]
    async fn appends_made_at_once_all_land() {
        const WRITERS: usize = 8;
        const LINES: usize = 500;
        let provider = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default());
        let handle = provision(&provider, "one").await.expect("one");
        let path = Path::new("/home/crew/transcript.jsonl");
        let line = |writer: usize, line: usize| format!("{writer} {line}");
        std::thread::scope(|scope| {
            for writer in 0..WRITERS {
                let provider = &provider;
                scope.spawn(move || (0..LINES).for_each(|n| assert!(provider.append("one", path, &format!("{}\n", line(writer, n))))));
            }
        });
        let held = handle.agent().read(path, u64::MAX).await.expect("read").expect("the file");
        let held = String::from_utf8(held).expect("text");
        let mut lines: Vec<&str> = held.lines().collect();
        lines.sort_unstable();
        let mut written: Vec<String> = (0..WRITERS).flat_map(|writer| (0..LINES).map(move |n| line(writer, n))).collect();
        written.sort_unstable();
        assert_eq!(lines, written);
    }

    // The vendor's journal, as the fleet writes it to disk, holds no secret: provisioning tokens
    // keep their names but not their values, and written files their paths but not their
    // contents. A vendor restored from it holds the same backing, its files present and empty.
    #[tokio::test]
    async fn the_journal_keeps_no_token_or_file_content() {
        let journalled = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&journalled);
        let provider = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default())
            .with_journal(Arc::new(move |change| captured.lock().expect("journal").push(serde_json::to_string(&change).expect("json"))));
        let prepared = provider.prepare(&docker_spec("dummy/crew:latest"), &PrepareOpts::default()).await.expect("prepare");
        let tokens = vec![("GH_TOKEN".into(), "ghs-secret-token".into())];
        let handle =
            provider.provision(EnvironmentId::new("one"), &prepared, ProvisionOpts { tokens, ..Default::default() }).await.expect("one");
        let runner = handle.runner();
        runner.write_file_with_mode(Path::new("/home/crew/.claude/.credentials.json"), "oauth-secret", 0o600).await.expect("credential");
        runner.write_file(Path::new("/home/crew/.config/agent-environment"), "ANTHROPIC_API_KEY=sk-secret\n").await.expect("environment");

        let lines = journalled.lock().expect("journal").clone();
        let written = lines.join("\n");
        for secret in ["ghs-secret-token", "oauth-secret", "sk-secret"] {
            assert!(!written.contains(secret), "{secret} reached the journal: {written}");
        }
        assert!(written.contains("GH_TOKEN") && written.contains(".credentials.json"), "{written}");

        let restored = DummyEnvironmentProvider::new(DummyEnvironmentBehaviour::default());
        for line in &lines {
            restored.restore(serde_json::from_str(line).expect("a journal line decodes"));
        }
        let handle = restored.backing("one").expect("restored backing");
        let environment = handle.env_vars().await.expect("environment");
        assert_eq!(
            (environment.get("GH_TOKEN").map(String::as_str), environment.get(DUMMY_FLEET_ENV).map(String::as_str)),
            (Some(""), Some("1"))
        );
        let runner = handle.runner();
        assert!(runner.path_exists(Path::new("/home/crew/.claude/.credentials.json")).await.expect("exists"));
        assert_eq!(
            runner.run("cat", &["/home/crew/.claude/.credentials.json"], Path::new("/"), &ChannelLabel::Default).await,
            Ok(String::new())
        );
    }
}
