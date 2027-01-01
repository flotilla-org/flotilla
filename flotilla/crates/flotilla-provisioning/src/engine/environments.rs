//! Environments on the engine (#3108): the request a provider's spec makes, the spec a stored
//! request shows its readers and providers, and the [`EnvironmentRecords`] port over the decided
//! store.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::store::StoreHandle;
use flotilla_protocol::{ConfiguredResourceLimits, LifecycleReading};
use flotilla_resources::{
    checkout_path::environment_carries_home,
    environment_records::{EnvironmentObservations, EnvironmentRecord, EnvironmentRecords, LaunchFacts, ROOM_WAIT},
    lifecycle_reads::RecordChange,
    CloudSandboxEnvironmentSpec, DockerEnvironmentSpec, EnvironmentSpec, HostDirectEnvironmentSpec, VesselPower,
};
use flotilla_schema::{read::EngineRead, Address, AddressKind, Frozen, Identity, Kind, Ref, Text, Timestamp};
use flotilla_state_machines::{machines::lifecycle::LifecycleState, Resource};

use super::{
    controller::Backing,
    reads::{
        backing_of, ended_of, indexed, keyed, ready_of, realised_identity, scan, view, Joined, ReadError, Reading, Scan, StoreReads, View,
    },
    record_feed::{RecordFeed, EACH_CREW},
    Lifecycles, LiveKind,
};
use crate::stored::{
    environment::{
        CloudSandboxRecipe, DockerImage, DockerRecipe, Environment, EnvironmentKind, EnvironmentRequest, HostDirectRecipe, Recipe,
        LAUNCH_DERIVED_ENV,
    },
    launch_facts::{EnvironmentLaunchFacts, LaunchLimits},
    power::{EnvironmentPower, PowerState},
    Holder,
};

/// A provider's recipe, decoded by its shape.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeOf {
    Docker(DockerRecipe),
    HostDirect(HostDirectRecipe),
    Cloud(CloudSandboxRecipe),
}

impl RecipeOf {
    /// The recipe `recipe` holds. Each provider's recipe has fields the others lack (a
    /// host-direct root, Docker's adapters and pull policy, a cloud size), so its shape names it.
    pub fn of(recipe: &Recipe) -> Result<Self, String> {
        recipe
            .read::<HostDirectRecipe>()
            .map(Self::HostDirect)
            .or_else(|_| recipe.read::<DockerRecipe>().map(Self::Docker))
            .or_else(|_| recipe.read::<CloudSandboxRecipe>().map(Self::Cloud))
            .map_err(|_| "the recipe is none of the Docker, host-direct and cloud sandbox recipes".to_owned())
    }

    /// Whether the environment's teardown ends the processes run in it: a container or sandbox
    /// goes with them, while a host-direct environment's processes run on the host itself.
    pub fn teardown_ends_processes(&self) -> bool {
        match self {
            Self::Docker(_) | Self::Cloud(_) => true,
            Self::HostDirect(_) => false,
        }
    }
}

/// The request `spec` makes, held for `vessel`. Env entries derived at launch are left out: they
/// are composed again at each launch, never stored (look-over ruling 5). A built image names its
/// build at the builder's home, `builder_home` of the build's name, where its launches are.
pub fn request_of(
    spec: &EnvironmentSpec,
    vessel: Option<&str>,
    builder_home: impl Fn(&str) -> Result<String, String>,
) -> Result<EnvironmentRequest, String> {
    let provider = spec.resolved_provider_address(None)?.ok_or("an environment names no provider or host")?;
    let built = |name: &Option<String>| name.as_ref().map(|name| builder_home(name).map(|home| Ref::new(name.clone(), home))).transpose();
    // A composed image names its build, whose realised digest is read at creation.
    let image = |image_build: &Option<_>, reference: &str| match image_build {
        Some(_) => DockerImage::Built,
        None => DockerImage::Pinned { reference: reference.to_owned() },
    };
    let stored_env = |env: &BTreeMap<String, String>| {
        env.iter().filter(|(key, _)| !LAUNCH_DERIVED_ENV.contains(&key.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let (recipe, image_build) = match (&spec.docker, &spec.host_direct, &spec.cloud_sandbox) {
        (Some(docker), None, None) => {
            let image_build = built(&docker.image_build_ref)?;
            let recipe = DockerRecipe {
                image: image(&image_build, &docker.image),
                declared_adapters: docker.declared_agent_adapters.clone(),
                required_adapters: docker.required_agent_adapters.clone(),
                pull_policy: docker.pull_policy,
                mounts: docker.mounts.clone(),
                env: stored_env(&docker.env),
            };
            recipe.validate(image_build.as_ref())?;
            (Recipe::of(&recipe)?, image_build)
        }
        (None, Some(host), None) => {
            let recipe = HostDirectRecipe { repo_default_dir: host.repo_default_dir.clone() };
            recipe.validate()?;
            (Recipe::of(&recipe)?, None)
        }
        (None, None, Some(cloud)) => {
            let image_build = built(&cloud.image_build_ref)?;
            let recipe = CloudSandboxRecipe {
                image: image(&image_build, &cloud.image),
                size: cloud.size.clone(),
                lifetime_cap_seconds: cloud.lifetime_cap_seconds,
                env: stored_env(&cloud.env),
                probe_needs: cloud.probe_needs.clone(),
                mounts: cloud.mounts.clone(),
                user: cloud.user,
                capture: cloud.capture.clone(),
            };
            recipe.validate(image_build.as_ref())?;
            (Recipe::of(&recipe)?, image_build)
        }
        _ => return Err("an environment is backed by exactly one of docker, host_direct and cloud_sandbox".into()),
    };
    let recipe = Frozen::new(recipe).map_err(|error| format!("freeze the provider's recipe: {error}"))?;
    Ok(EnvironmentRequest { provider, image_build, recipe, holder: vessel.map(Holder::vessel) })
}

/// The spec `request` shows its readers and providers. A built image's reference is empty: its
/// digest is the build's, read at launch.
pub fn spec_of(request: &EnvironmentRequest) -> Result<EnvironmentSpec, String> {
    let image_build_ref = request.image_build.as_ref().map(|build| build.name.clone());
    let reference = |image: &DockerImage| match image {
        DockerImage::Pinned { reference } => reference.clone(),
        DockerImage::Built => String::new(),
    };
    let mut spec =
        EnvironmentSpec { provider_address: Some(request.provider.clone()), host_direct: None, docker: None, cloud_sandbox: None };
    // The provider's host, when it is a host's provider; an account's cloud sandbox has none.
    let host = spec.host_ref().unwrap_or_default().to_owned();
    match RecipeOf::of(&request.recipe)? {
        RecipeOf::HostDirect(recipe) => {
            spec.host_direct = Some(HostDirectEnvironmentSpec { host_ref: host, repo_default_dir: recipe.repo_default_dir });
        }
        RecipeOf::Docker(recipe) => {
            spec.docker = Some(DockerEnvironmentSpec {
                host_ref: host,
                image: reference(&recipe.image),
                image_build_ref: image_build_ref.map(String::from),
                declared_agent_adapters: recipe.declared_adapters,
                required_agent_adapters: recipe.required_adapters,
                pull_policy: recipe.pull_policy,
                mounts: recipe.mounts,
                env: recipe.env,
                devices: Vec::new(),
            });
        }
        RecipeOf::Cloud(recipe) => {
            spec.cloud_sandbox = Some(CloudSandboxEnvironmentSpec {
                devices: Vec::new(),
                probe_needs: recipe.probe_needs,
                image: reference(&recipe.image),
                image_build_ref: image_build_ref.map(String::from),
                size: recipe.size,
                lifetime_cap_seconds: recipe.lifetime_cap_seconds,
                env: recipe.env,
                mounts: recipe.mounts,
                user: recipe.user,
                capture: recipe.capture,
            });
        }
    }
    Ok(spec)
}

/// The stored facts of a launch, from what its provider reported.
pub fn launch_facts(facts: &LaunchFacts) -> Result<EnvironmentLaunchFacts, String> {
    let limit = |value: Option<usize>| value.map(|value| value as u64);
    let limits = facts.configured_limits.clone().unwrap_or_default();
    Ok(EnvironmentLaunchFacts {
        image_ref: facts.image_ref.as_deref().map(Text::from),
        local_image_id: facts.local_image_id.as_deref().map(Text::from),
        registry_digest: facts.registry_digest.as_deref().map(Text::from),
        configured_limits: LaunchLimits {
            cpus: limit(limits.cpus),
            cpu_shares: limit(limits.cpu_shares),
            build_jobs: limit(limits.build_jobs),
            linker_threads: limit(limits.linker_threads),
        },
        provider_descriptor: facts
            .provider_descriptor
            .clone()
            .map(Frozen::new)
            .transpose()
            .map_err(|error| format!("freeze the provider descriptor: {error}"))?,
    })
}

/// A launch's facts as its readers see them. No configured limit known is no limits.
pub fn facts_of(facts: &EnvironmentLaunchFacts) -> LaunchFacts {
    let limits = &facts.configured_limits;
    let limit = |value: Option<u64>| value.map(|value| value as usize);
    let configured = ConfiguredResourceLimits {
        cpus: limit(limits.cpus),
        cpu_shares: limit(limits.cpu_shares),
        build_jobs: limit(limits.build_jobs),
        linker_threads: limit(limits.linker_threads),
    };
    LaunchFacts {
        image_ref: facts.image_ref.as_deref().map(String::from),
        local_image_id: facts.local_image_id.as_deref().map(String::from),
        registry_digest: facts.registry_digest.as_deref().map(String::from),
        configured_limits: (configured != ConfiguredResourceLimits::default()).then_some(configured),
        provider_descriptor: facts.provider_descriptor.as_ref().map(|descriptor| (**descriptor).clone()),
    }
}

/// The facts of launch `name` at `home`, if it was realised.
fn stored_facts(read: &Reading, name: &str, home: &str) -> Result<Option<LaunchFacts>, ReadError> {
    Ok(read.get::<EnvironmentLaunchFacts>(name, home)?.map(|found| facts_of(&found.value)))
}

/// A launch's power as its readers see it; none for a time no reader can tell.
pub fn power_of(power: &EnvironmentPower) -> Option<flotilla_resources::VesselPower> {
    let state = match power.state {
        PowerState::Running => flotilla_resources::VesselPowerState::Running,
        PowerState::Suspended => flotilla_resources::VesselPowerState::Suspended,
    };
    Some(flotilla_resources::VesselPower { state, since: power.since.to_datetime()? })
}

/// `view` as a reader sees it, with its launch's facts and power.
fn record(read: &Reading, view: View<EnvironmentKind>) -> Result<EnvironmentRecord, ReadError> {
    let launch = stored_facts(read, &view.name, &view.home)?;
    let power = read.get::<EnvironmentPower>(&view.name, &view.home)?.and_then(|found| power_of(&found.value));
    record_with(view, launch, power)
}

/// `view` as a reader sees it, with `launch`, the facts its launch was realised with, and `power`.
fn record_with(
    view: View<EnvironmentKind>,
    launch: Option<LaunchFacts>,
    power: Option<flotilla_resources::VesselPower>,
) -> Result<EnvironmentRecord, ReadError> {
    let spec = spec_of(&view.request).map_err(ReadError::new)?;
    let vessel = view.request.holder.as_ref().and_then(|holder| holder.0.strip_prefix("vessel:")).map(str::to_owned);
    let requested_at = view.created;
    let room_wait = match &view.state {
        LifecycleState::Requested { last_failure: Some(last), .. } => last.cause.detail.strip_prefix(ROOM_WAIT).map(str::to_owned),
        _ => None,
    };
    let reading = view.judgement.reading();
    Ok(EnvironmentRecord { reading, name: view.name, home: view.home, spec, vessel, requested_at, launch, power, room_wait })
}

/// The [`EnvironmentRecords`] port over one decided store: this home's environments through its
/// Environment home, and every home's through keyed and indexed reads.
pub struct EngineEnvironments {
    lifecycles: Arc<dyn Lifecycles<EnvironmentKind>>,
    reads: StoreReads,
    homes: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
    feed: RecordFeed,
    observations: EnvironmentObservations,
    /// Where this home writes its launches' power.
    power: flotilla_engine_store::plain::PlainLog,
}

impl EngineEnvironments {
    /// The port over `store`, whose homes `homes` names.
    pub fn new(
        lifecycles: Arc<dyn Lifecycles<EnvironmentKind>>,
        store: Arc<StoreHandle>,
        homes: impl Fn() -> Vec<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            lifecycles,
            power: flotilla_engine_store::plain::PlainLog::new(store.clone()),
            reads: StoreReads::new(store),
            homes: Arc::new(homes),
            feed: RecordFeed::new([<Resource<Environment> as Kind>::CODE, EnvironmentLaunchFacts::CODE, EnvironmentPower::CODE], EACH_CREW),
            observations: EnvironmentObservations::default(),
        }
    }

    /// The port over `service`'s store and homes.
    pub fn over(lifecycles: Arc<dyn Lifecycles<EnvironmentKind>>, service: Arc<flotilla_engine_store::stream::Service>) -> Self {
        let store = service.store();
        Self::new(lifecycles, store, move || service.homes())
    }

    /// Follows the environments' records in `service`'s log, at every home, telling
    /// [`EnvironmentRecords::changes`] of each. It runs at the store's commits.
    pub fn follow(&self, service: Arc<flotilla_engine_store::stream::Service>) -> Result<tokio::task::JoinHandle<()>, String> {
        self.feed.follow(service)
    }

    fn home(&self) -> &str {
        self.lifecycles.home()
    }
}

/// The writer of a launch's power.
const POWER_WRITER: &str = "environment-power";
/// How often a power write that loses a race reads and tries again.
const POWER_WRITE_ATTEMPTS: usize = 3;

impl EnvironmentRecords for EngineEnvironments {
    fn codes(&self) -> Vec<flotilla_schema::KindCode> {
        self.feed.codes()
    }

    fn record_power(&self, name: &str, power: &flotilla_resources::VesselPower) -> Result<(), String> {
        use flotilla_engine_store::plain::{PendingChange, PlainError};
        let value = EnvironmentPower {
            state: match power.state {
                flotilla_resources::VesselPowerState::Running => PowerState::Running,
                flotilla_resources::VesselPowerState::Suspended => PowerState::Suspended,
            },
            since: Timestamp::from_datetime(&power.since),
        };
        let home = self.home().to_owned();
        for _ in 0..POWER_WRITE_ATTEMPTS {
            let change = PendingChange::new(flotilla_schema::NewChange::new(POWER_WRITER, value.since));
            let written = match self.power.get::<EnvironmentPower>(name, &home).map_err(|error| error.to_string())? {
                Some(current) if current.spec == value => return Ok(()),
                Some(current) => self.power.edit(name, current.version, &value, &change),
                None => self.power.create(name, &value, &change),
            };
            match written {
                Ok(_) => return Ok(()),
                Err(PlainError::Conflict { .. } | PlainError::Exists { .. } | PlainError::Missing { .. }) => continue,
                Err(error) => return Err(format!("record environment {name}'s power: {error}")),
            }
        }
        Err(format!("record environment {name}'s power: lost {POWER_WRITE_ATTEMPTS} races with concurrent writers"))
    }

    fn cursor(&self) -> Option<Box<dyn flotilla_resources::lifecycle_reads::ChangeCursor<RecordChange>>> {
        self.feed.cursor(&self.reads)
    }

    fn observations(&self) -> &EnvironmentObservations {
        &self.observations
    }

    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.feed.changes()
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<EnvironmentRecord>, String> {
        let home = home.unwrap_or(self.home()).to_owned();
        self.reads
            .read(|read| keyed::<EnvironmentKind>(read, name, &home)?.map(|view| record(read, view)).transpose())
            .map_err(|error| format!("engine Environment/{name}: {error}"))
    }

    fn ready(&self, name: &str, home: &str) -> Result<bool, String> {
        self.reads
            .read(|read| Ok(ready_of::<EnvironmentKind>(&read.in_place(), name, home)?))
            .map_err(|error| format!("engine Environment/{name}: {error}"))
    }

    fn ended(&self, name: &str) -> Result<bool, String> {
        self.reads
            .read(|read| Ok(ended_of::<EnvironmentKind>(&read.in_place(), name, self.home())?))
            .map_err(|error| format!("engine Environment/{name}: {error}"))
    }

    fn made(&self, name: &str, backing: &str) -> Result<bool, String> {
        let identity = Identity { kind: <Resource<Environment> as Kind>::CODE, name: name.to_owned(), home: self.home().to_owned() };
        self.reads
            .read(|read| {
                let held = read.in_place().get::<EnvironmentRequest>(name, &identity.home)?.is_some();
                if !held && !read.archived(&identity)? {
                    return Ok(false);
                }
                // Shim `environment-name-without-home`.
                Ok(environment_carries_home(name, &identity.home)
                    || read.history(&identity, realised_identity::<EnvironmentKind>)?.as_deref() == Some(backing))
            })
            .map_err(|error| format!("whether environment {name} was made here: {error}"))
    }

    fn vessel_of(&self, name: &str) -> Result<Option<String>, String> {
        let here = self.home();
        self.reads
            .read(|read| {
                let mut found = None;
                for held in read.in_place().named::<EnvironmentRequest>(name)? {
                    let held = held?;
                    if found.is_none() || held.home() == here {
                        let holder = held.get(EnvironmentRequest::HOLDER)?;
                        found = Some(holder.and_then(|holder| Holder::vessel_in(holder.as_str())).map(str::to_owned));
                    }
                }
                Ok(found.flatten())
            })
            .map_err(|error| format!("engine Environment/{name}: {error}"))
    }

    fn provider_host(&self, name: &str) -> Result<Option<String>, String> {
        let here = self.home();
        self.reads
            .read(|read| {
                let mut found = None;
                for held in read.in_place().named::<EnvironmentRequest>(name)? {
                    let held = held?;
                    if found.is_none() || held.home() == here {
                        let provider: Option<Address> = held.get(EnvironmentRequest::PROVIDER)?.as_str().parse().ok();
                        found = Some(provider.and_then(|provider| provider.get(AddressKind::Host).map(str::to_owned)));
                    }
                }
                Ok(found.flatten())
            })
            .map_err(|error| format!("engine Environment/{name}: {error}"))
    }

    fn standing(&self, name: &str) -> Result<Option<(LifecycleReading, Option<VesselPower>)>, String> {
        let home = self.home();
        let realised = self.reads.read(|read| {
            // Realised says it all: any other state is judged from the whole record.
            let Backing::Present { identity } = backing_of::<EnvironmentKind>(&read.in_place(), name, home)? else { return Ok(None) };
            let power = read.get::<EnvironmentPower>(name, home)?.and_then(|found| power_of(&found.value));
            Ok(Some((LifecycleReading::Ready { identity }, power)))
        });
        match realised.map_err(|error| format!("engine Environment/{name}: {error}"))? {
            Some(realised) => Ok(Some(realised)),
            None => Ok(self.get(name, None)?.map(|environment| (environment.reading, environment.power))),
        }
    }

    fn find(&self, name: &str) -> Result<Option<EnvironmentRecord>, String> {
        let local = self.home().to_owned();
        self.reads
            .read(|read| {
                let mut found = None;
                for candidate in read.views().named::<Resource<Environment>>(name)?.resolving(&local)? {
                    let view = view::<EnvironmentKind>(read, candidate)?;
                    let here = view.home == local;
                    if found.is_none() || here {
                        found = Some(view);
                    }
                    if here {
                        break;
                    }
                }
                found.map(|view| record(read, view)).transpose()
            })
            .map_err(|error| format!("engine Environment/{name}: {error}"))
    }

    fn live(&self) -> Result<Vec<EnvironmentRecord>, String> {
        let home = self.home();
        self.reads
            .read(|read| {
                let live = read.query_at::<_, Resource<Environment>>(&EnvironmentKind::live(), home)?;
                live.into_iter().map(|found| record(read, view::<EnvironmentKind>(read, found)?)).collect()
            })
            .map_err(|error| format!("engine live environments: {error}"))
    }

    fn live_readable(&self) -> Result<Vec<EnvironmentRecord>, String> {
        let home = self.home();
        self.reads
            .read(|read| {
                let live = read.views().select_at::<_, Resource<Environment>>(&EnvironmentKind::live(), home)?;
                let mut records = Vec::with_capacity(live.found.len());
                for found in live.found {
                    match view::<EnvironmentKind>(read, found).and_then(|view| record(read, view)) {
                        Ok(record) => records.push(record),
                        // Its launch facts or power do not read.
                        Err(error) if error.unreadable.is_some() => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok(records)
            })
            .map_err(|error| format!("engine live environments: {error}"))
    }

    fn every(&self) -> Result<Vec<EnvironmentRecord>, String> {
        let homes = (self.homes)();
        self.reads
            .read(|read| {
                let mut records = Vec::new();
                for home in &homes {
                    // The home's launch facts and powers in one scan each, joined here.
                    let mut facts = Joined::<EnvironmentLaunchFacts>::at(read, home)?;
                    let mut powers = Joined::<EnvironmentPower>::at(read, home)?;
                    records.extend(scan::<EnvironmentKind, _>(read, home, Scan::Listing, |view| {
                        let launch = facts.take(&view.name)?.map(|found| facts_of(&found.value));
                        let power = powers.take(&view.name)?.and_then(|found| power_of(&found.value));
                        record_with(view, launch, power)
                    })?);
                }
                Ok(records)
            })
            .map_err(|error| format!("engine environments at every home: {error}"))
    }

    fn held(&self, vessel: &str) -> Result<Vec<EnvironmentRecord>, String> {
        let holder = Holder::vessel(vessel);
        self.reads
            .read(|read| {
                let views = indexed::<EnvironmentKind, _>(read, &EnvironmentRequest::by_holder(&holder))?;
                views.into_iter().map(|view| record(read, view)).collect()
            })
            .map_err(|error| format!("engine environments held for vessel {vessel}: {error}"))
    }

    fn request(&self, name: &str, spec: &EnvironmentSpec, vessel: Option<&str>) -> Result<bool, String> {
        if self.lifecycles.get(name).map_err(|error| error.to_string())?.is_some() {
            return Ok(false);
        }
        let homes = (self.homes)();
        let builder_home = |build: &str| {
            self.reads
                .read(|read| Ok(super::image_builds::builder_home(&read.in_place(), &homes, build)?))
                .map_err(|error| format!("find the builder of {build}: {error}"))?
                .ok_or_else(|| format!("image build {build} is demanded at no home this one follows"))
        };
        let request = request_of(spec, vessel, builder_home)?;
        let at = Timestamp::from_datetime(&flotilla_resources::clock::now());
        self.lifecycles.request(name, request, at).map(|_| true).map_err(|error| format!("request environment {name}: {error}"))
    }
}
