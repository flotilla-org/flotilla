//! The Environment controller's provider work (#3108): the shared [`Controller`] realises an
//! environment through its provider, and releases it once its vessel has ended and no checkout is
//! made in it.
//!
//! - **Realise** builds the spec the provider takes from the stored request: a built image's
//!   digest and delivery are its ImageBuild's, and the env entries derived at launch are composed
//!   from the holder vessel ([`LaunchEnvironment`]). The provider adopts a backing already there.
//!   Its report becomes the launch's facts, staged for the Realise edge ([`StagedFacts`]). A
//!   provision its provider gave no answer to is tried again on time, up to the failure limit.
//! - **Waits**: it is tried only while its provider is ready at its host
//!   (`HostObservation.providers[instance].readiness`) and its ImageBuild, if any, has finished.
//! - **Release** is held while a live Checkout is made in it (`checkout.by_environment`): the
//!   checkout's teardown runs commands there. Each checkout's commit looks again. A vessel's
//!   environment whose launch failed is not given up but kept for its release, which destroys any
//!   backing the failed launch left.
//! - **The host's own environment** stands whatever its failures: its cause is kept, and each pass of
//!   the host's environment probe tries it again.
//! - **Loss** is pushed by the host's environment probe as a [`super::controller::BackingEvent`];
//!   at start a realised environment is taken as present, and the probe reports it if not.
//!
//! [`Controller`]: super::controller::Controller

use std::{collections::BTreeMap, sync::Arc};

use async_trait::async_trait;
use flotilla_engine_store::store::{StoreError, StoreHandle, Write};
use flotilla_environment::environment::EnvironmentProvisionError;
use flotilla_resources::attentions::Reclaiming;
use flotilla_resources::{DockerImagePullPolicy, EnvironmentSpec};
use flotilla_schema::{read::EngineRead, Address, Identity, Kind, KindCode, ReadError as Unread, Ref, Timestamp};
use flotilla_state_machines::{
    machines::{
        lifecycle::{Lifecycle, LifecycleLabel, LifecycleState},
        vessel::VesselKind,
    },
    Cause, CauseCategory, ReadMoved, Resource, Version,
};

use super::{
    controller::{Actuator, Backing, Holding, ProviderFailure, Usability},
    environments::{launch_facts, spec_of},
    launch_log::{Fence, StagedFacts},
    reads::{backing_of, label_of, latest, ReadError, Reading, StoreReads},
    record_read, Gather, LiveKind,
};
use crate::{
    reconcilers::environment::{EnvironmentProvisioning, EnvironmentRuntime},
    stored::{
        checkout::{CheckoutKind, CheckoutRequest},
        environment::{EnvironmentKind, EnvironmentRequest},
        host::{HostObservation, Readiness},
        image_build::{Delivery, ImageBuildKind},
        terminal_session::{TerminalSessionKind, TerminalSessionRequest},
        Holder,
    },
};
use flotilla_resources::environment_records::{LaunchFacts, ROOM_WAIT};

/// What is derived at launch for a vessel's environment, from the vessel and its convoy each time
/// it is launched: env entries, for its credential grants and its crew's skills, and the devices
/// of its host its lease holds.
#[async_trait]
pub trait LaunchEnvironment: Send + Sync {
    async fn launch_env(&self, vessel: &str) -> Result<BTreeMap<String, String>, String>;
    async fn launch_devices(&self, vessel: &str) -> Result<Vec<String>, String>;
}

/// Nothing derived at launch: environments held for no vessel, and tests.
pub struct NoLaunchEnvironment;

#[async_trait]
impl LaunchEnvironment for NoLaunchEnvironment {
    async fn launch_env(&self, _: &str) -> Result<BTreeMap<String, String>, String> {
        Ok(BTreeMap::new())
    }

    async fn launch_devices(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

/// The Environment kind's [`Actuator`] over the host's environment providers.
pub struct EnvironmentActuator<R> {
    runtime: Arc<R>,
    reads: StoreReads,
    home: String,
    staged: StagedFacts,
    launch: Arc<dyn LaunchEnvironment>,
}

/// The newest launch of `name` at `home`, and its lifecycle label.
pub(crate) fn latest_label_of<K>(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<(Identity, LifecycleLabel)>, Unread>
where
    K: crate::stored::Launches + LiveKind,
{
    for launch in read.walk_down(K::by_launch(name))? {
        let launch = launch?;
        if launch.home() == home {
            return Ok(Some((launch.identity(), launch.get(K::STATE)?)));
        }
    }
    Ok(None)
}

/// Whether the `K` resource `name` at `home` has ended, as `read` holds it: an end state it
/// reached, or, where the views do not hold it, the tombstone its home's archive left. One this
/// store does not read (never seen here, or its replica missing or behind) is not known to have
/// ended, and has not.
pub(crate) fn has_ended<K>(read: &Reading, name: &str, home: &str) -> Result<bool, ReadError>
where
    K: LiveKind,
    Resource<Lifecycle<K>>: Kind,
{
    let record = Identity { kind: Resource::<Lifecycle<K>>::CODE, name: name.to_owned(), home: home.to_owned() };
    read.readable(&record)?;
    match label_of::<K>(&read.in_place(), name, home)? {
        Some(label) => Ok(!label.live()),
        None => read.archived(&record),
    }
}

/// Whether `environment` is realised, so that what is made in it can be.
pub(crate) fn environment_realised(read: &Reading, environment: &Ref<Resource<Lifecycle<EnvironmentKind>>>) -> Result<bool, ReadError> {
    read.readable(&environment.identity())?;
    Ok(label_of::<EnvironmentKind>(&read.in_place(), &environment.name, &environment.home)? == Some(LifecycleLabel::Realised))
}

impl<R> EnvironmentActuator<R> {
    pub fn new(
        runtime: Arc<R>,
        reads: StoreReads,
        home: impl Into<String>,
        staged: StagedFacts,
        launch: Arc<dyn LaunchEnvironment>,
    ) -> Self {
        Self { runtime, reads, home: home.into(), staged, launch }
    }
}

const IMAGE_BUILD: KindCode = <Resource<Lifecycle<ImageBuildKind>> as Kind>::CODE;
const CHECKOUT: KindCode = <Resource<Lifecycle<CheckoutKind>> as Kind>::CODE;
const ENVIRONMENT: KindCode = <Resource<Lifecycle<EnvironmentKind>> as Kind>::CODE;
const VESSEL: KindCode = <Resource<Lifecycle<VesselKind>> as Kind>::CODE;
const OBSERVATION: KindCode = <HostObservation as Kind>::CODE;
const TERMINAL_SESSION: KindCode = <Resource<Lifecycle<TerminalSessionKind>> as Kind>::CODE;

/// A failure time alone may fix: tried again on the kind's backoff, up to its failure limit.
fn tried_again(detail: String) -> ProviderFailure {
    let now = Timestamp::from_datetime(&flotilla_resources::clock::now());
    ProviderFailure { retry_at: Some(now), ..failed(detail, true) }
}

fn failed(detail: impl Into<String>, retryable: bool) -> ProviderFailure {
    let category = if retryable { CauseCategory::Transient } else { CauseCategory::External };
    ProviderFailure::new(Cause::new(category, detail.into()), retryable)
}

/// The vessel `holder` names, if it is a vessel's.
fn vessel_of(holder: &Option<Holder>) -> Option<&str> {
    holder.as_ref().and_then(|holder| holder.0.strip_prefix("vessel:"))
}

/// The host and instance of a host's provider; an account's provider has no host.
pub(crate) fn host_provider(provider: &Address) -> Option<(&str, &str)> {
    match provider.segments().as_slice() {
        [host, instance] if host.kind().as_str() == "host" && instance.kind().as_str() == "provider" => {
            Some((host.value(), instance.value()))
        }
        _ => None,
    }
}

impl<R> EnvironmentActuator<R> {
    /// The image the provider runs for a built environment: its build's newest launch's digest,
    /// and how the provider gets it. The controller tries only once that launch has finished.
    fn built(&self, build: &Ref<Resource<Lifecycle<ImageBuildKind>>>) -> Result<(String, Delivery), ProviderFailure> {
        let view = self
            .reads
            .read(|read| latest::<ImageBuildKind>(read, &build.name, &build.home))
            .map_err(|error| failed(format!("read ImageBuild {}: {error}", build.name), true))?
            .ok_or_else(|| failed(format!("ImageBuild {} awaiting replicated build status", build.name), true))?;
        match view.state {
            LifecycleState::Realised { identity } => Ok((identity.into(), view.request.delivery)),
            LifecycleState::Requested { .. } => Err(failed(format!("ImageBuild {} is not built yet", build.name), true)),
            _ => Err(failed(format!("ImageBuild {} ended without an image: {}", build.name, view.judgement.reading().label()), false)),
        }
    }

    /// The spec the provider takes for `request`, with what is fixed at launch filled in.
    async fn launch_spec(&self, request: &EnvironmentRequest) -> Result<EnvironmentSpec, ProviderFailure> {
        let mut spec = spec_of(request).map_err(|error| failed(error, false))?;
        let built = match &request.image_build {
            Some(build) => Some(self.built(build)?),
            None => None,
        };
        if let Some(docker) = spec.docker.as_mut() {
            if let Some((digest, delivery)) = built {
                docker.image = digest;
                // A local build exists only on its builder. A registry digest is pinned, so pulling
                // it if absent is always safe; the provider pulls with its pull credential.
                docker.pull_policy = match delivery {
                    Delivery::Local => DockerImagePullPolicy::Never,
                    Delivery::Registry { .. } => DockerImagePullPolicy::IfNotPresent,
                };
            }
            if let Some(vessel) = vessel_of(&request.holder) {
                let derived = self.launch.launch_env(vessel).await.map_err(|error| failed(error, true))?;
                docker.env.extend(derived);
                docker.devices = self.launch.launch_devices(vessel).await.map_err(|error| failed(error, true))?;
            }
        } else if let Some(cloud) = spec.cloud_sandbox.as_mut() {
            if let Some((digest, delivery)) = built {
                // A cloud provider reads the image from a registry, never from a builder's local store.
                if delivery == Delivery::Local {
                    let build = request.image_build.as_ref().map(|build| build.name.as_str()).unwrap_or_default();
                    return Err(failed(
                        format!("ImageBuild {build} is not delivered to the fleet image cache, where a cloud sandbox reads its image"),
                        false,
                    ));
                }
                cloud.image = digest;
            }
            if let Some(vessel) = vessel_of(&request.holder) {
                cloud.devices = self.launch.launch_devices(vessel).await.map_err(|error| failed(error, true))?;
            }
        }
        Ok(spec)
    }
}

/// The identity a provision is realised under, and the facts it fixes.
fn realised(name: &str, spec: &EnvironmentSpec, provisioning: EnvironmentProvisioning) -> (String, LaunchFacts) {
    match provisioning {
        // A cloud sandbox runs its image by digest, from a registry: the digest is its image's
        // identity, and the pinned reference is the registry digest.
        EnvironmentProvisioning::Cloud(cloud) => (
            cloud.backing_id,
            LaunchFacts {
                local_image_id: cloud.image_ref.rsplit_once('@').map(|(_, digest)| digest.to_owned()),
                registry_digest: Some(cloud.image_ref.clone()),
                image_ref: Some(cloud.image_ref),
                provider_descriptor: Some(*cloud.provider_descriptor),
                configured_limits: None,
            },
        ),
        EnvironmentProvisioning::Local(local) => {
            // A container, or the host-direct root.
            let identity = local
                .backing_id
                .or_else(|| spec.host_direct.as_ref().map(|host| host.repo_default_dir.clone()))
                .unwrap_or_else(|| name.to_owned());
            (
                identity,
                LaunchFacts {
                    image_ref: local.image_ref,
                    local_image_id: local.local_image_id,
                    registry_digest: local.registry_digest,
                    configured_limits: local.configured_limits,
                    provider_descriptor: None,
                },
            )
        }
    }
}

#[async_trait]
impl<R> Actuator<EnvironmentKind> for EnvironmentActuator<R>
where
    R: EnvironmentRuntime + 'static,
{
    async fn observe(&self, name: &str, _: &EnvironmentRequest) -> Result<Backing, Cause> {
        // A realised environment is present until the host's probe reports it gone; a requested
        // one is realised again, which adopts a backing that is already there.
        self.reads
            .read(|read| Ok(backing_of::<EnvironmentKind>(&read.in_place(), name, &self.home)?))
            .map_err(|error| Cause::new(CauseCategory::Transient, format!("read environment {name}: {error}")))
    }

    async fn realise(&self, name: &str, request: &EnvironmentRequest) -> Result<String, ProviderFailure> {
        let spec = self.launch_spec(request).await?;
        let provisioning = match self.runtime.provision_environment(name, &spec).await {
            Ok(provisioning) => provisioning,
            // The backing is retained; another attempt adopts it.
            Err(EnvironmentProvisionError::RetryAdoption(message)) => {
                return Err(tried_again(format!("adoption failed; backing retained for retry: {message}")))
            }
            // No room for it now (#6089): it waits, and is tried again once room opens.
            Err(EnvironmentProvisionError::Held(message)) => {
                let cause = Cause::new(CauseCategory::Transient, format!("{ROOM_WAIT}{message}"));
                return Err(ProviderFailure::no_room(cause));
            }
            // The provider may still be making it. Asked again under the same name, on the kind's
            // backoff and within its failure limit, it answers with the one it made.
            Err(EnvironmentProvisionError::Unanswered(message) | EnvironmentProvisionError::NotUp(message)) => {
                return Err(tried_again(message));
            }
            // Asked again under the same name, it is refused: its holder's next launch may be up.
            Err(EnvironmentProvisionError::Went(message)) => {
                return Err(ProviderFailure::new(Cause::new(CauseCategory::Transient, message), false));
            }
            Err(error) if spec.docker.is_some() && error.to_string().starts_with("waiting on build:") => {
                return Err(ProviderFailure::new(Cause::new(CauseCategory::External, error.to_string()), true))
            }
            Err(error) => return Err(failed(error.to_string(), false)),
        };
        let (identity, facts) = realised(name, &spec, provisioning);
        let facts = launch_facts(&facts).map_err(|error| failed(error, false))?;
        self.staged.stage(name, facts);
        Ok(identity)
    }

    async fn release(&self, name: &str, request: &EnvironmentRequest, identity: Option<&str>) -> Result<(), Cause> {
        let host_direct = spec_of(request).map_err(|error| failed(error, false).cause)?.host_direct.is_some();
        let released = match identity {
            // The host-direct root is not a backing: its provider only cleans up.
            _ if host_direct => self.runtime.cleanup(name).await,
            Some(backing) => self.runtime.destroy(name, backing).await,
            // A backing whose identity was never recorded.
            None => self.runtime.destroy_unrecorded(name).await,
        };
        released.map_err(|error| Cause::new(CauseCategory::Transient, format!("environment teardown failed: {error}")))
    }

    /// A vessel's environment whose launch failed is kept for its release: its provider may have
    /// made the backing before the failure (#4703), and the release destroys that by provider and
    /// name alone once the vessel ends.
    fn kept_for_release(&self, request: &EnvironmentRequest) -> bool {
        vessel_of(&request.holder).is_some()
    }

    /// The host's own environment is requested once, as its daemon starts, and lasts as long as the
    /// host: the host's environment probe tries a failed one again (#3606).
    fn stands(&self, request: &EnvironmentRequest) -> bool {
        request.holder.is_none() && spec_of(request).is_ok_and(|spec| spec.host_direct.is_some())
    }

    fn followed(&self) -> Vec<KindCode> {
        vec![IMAGE_BUILD, VESSEL, CHECKOUT, TERMINAL_SESSION, OBSERVATION]
    }

    fn dependencies(&self, request: &EnvironmentRequest) -> Vec<Identity> {
        let mut depends = Vec::new();
        if let Some(vessel) = vessel_of(&request.holder) {
            depends.push(Identity { kind: VESSEL, name: vessel.to_owned(), home: self.home.clone() });
        }
        if let Some(build) = &request.image_build {
            depends.push(Identity { kind: IMAGE_BUILD, name: build.name.to_string(), home: build.home.to_string() });
        }
        depends
    }

    fn holder(&self, read: &Reading, _: &str, request: &EnvironmentRequest) -> Result<Holding, ReadError> {
        // The vessel's lease is homed here, on its pinned host. A lease this store does not read
        // has not ended: its commit wakes the environment once it does.
        let Some(vessel) = vessel_of(&request.holder) else { return Ok(Holding::open()) };
        let lease = Identity { kind: VESSEL, name: vessel.to_owned(), home: self.home.clone() };
        Ok(Holding::followed(has_ended::<VesselKind>(read, vessel, &self.home)?, lease))
    }

    fn usability(&self, read: &Reading, request: &EnvironmentRequest) -> Result<Vec<Usability>, ReadError> {
        let mut facts = Vec::new();
        if let Some((host, instance)) = host_provider(&request.provider) {
            if let Some(observation) = read.get::<HostObservation>(host, &self.home)? {
                // A provider the host has not reported is not judged here: provisioning reports it.
                if let Some(provider) = observation.value.providers.get(instance) {
                    facts.push(Usability {
                        fact: Identity { kind: OBSERVATION, name: host.to_owned(), home: self.home.clone() },
                        usable: provider.readiness == Readiness::Ready,
                    });
                }
            }
        }
        if let Some(build) = &request.image_build {
            // A build still being made holds the launch; a finished one, built or not, lets it run.
            // The build's newest launch is read: an operator's retry launches it again.
            let newest = latest_label_of::<ImageBuildKind>(&read.in_place(), &build.name, &build.home)?;
            newest.as_ref().map_or(Ok(()), |(launch, _)| read.readable(launch))?;
            let building = newest.is_none_or(|(_, label)| label == LifecycleLabel::Requested);
            facts.push(Usability {
                fact: Identity { kind: IMAGE_BUILD, name: build.name.to_string(), home: build.home.to_string() },
                usable: !building,
            });
        }
        Ok(facts)
    }

    fn told_about(&self, read: &Reading, _: &str, request: &EnvironmentRequest) -> Result<Option<(String, Reclaiming)>, ReadError> {
        let Some(vessel) = vessel_of(&request.holder) else { return Ok(None) };
        Ok(super::vessel::reclaiming(&read.in_place(), vessel, &self.home))
    }

    /// The checkouts made in it and the terminal sessions running in it: each is released
    /// before the environment it lives in.
    fn release_blockers(&self, read: &Reading, name: &str, _: &EnvironmentRequest) -> Result<Vec<Identity>, ReadError> {
        let (environment, read) = (Ref::new(name.to_owned(), self.home.clone()), &read.in_place());
        let mut blockers = live::<CheckoutKind>(read, CheckoutRequest::by_environment(&environment))?;
        blockers.extend(live::<TerminalSessionKind>(read, TerminalSessionRequest::by_environment(&environment))?);
        Ok(blockers)
    }

    /// The checkouts made in it.
    fn holds_its_blockers(&self, read: &Reading, name: &str) -> Result<bool, ReadError> {
        let environment = Ref::new(name.to_owned(), self.home.clone());
        Ok(!live::<CheckoutKind>(&read.in_place(), CheckoutRequest::by_environment(&environment))?.is_empty())
    }
}

/// The live checkouts and terminal sessions in environment `name` at `home`, each at its version,
/// as its release fence reads them in the decision's own transaction.
fn blockers(write: &mut Write<'_>, name: &str, home: &str) -> Result<Vec<(Identity, u64)>, StoreError> {
    let environment = Ref::new(name.to_owned(), home.to_owned());
    let mut blockers = live_written::<CheckoutKind, _>(write, &CheckoutRequest::by_environment(&environment), CHECKOUT)?;
    blockers.extend(live_written::<TerminalSessionKind, _>(
        write,
        &TerminalSessionRequest::by_environment(&environment),
        TERMINAL_SESSION,
    )?);
    Ok(blockers)
}

/// An environment's release decision, as its log takes it: refused while a checkout or session
/// lives in it. Its step read its blockers as none, but one made since is a record its read did not
/// name, so its log reads them again in the decision's own transaction.
pub fn release_fence() -> Fence {
    Arc::new(|write: &mut Write<'_>, name: &str| {
        let home = flotilla_engine_store::store::LogReads::home(write).to_owned();
        Ok(blockers(write, name, &home)?.into_iter().next().map(|(blocker, version)| ReadMoved {
            kind: if blocker.kind == CHECKOUT {
                Resource::<Lifecycle<CheckoutKind>>::KIND
            } else {
                Resource::<Lifecycle<TerminalSessionKind>>::KIND
            }
            .to_owned(),
            name: blocker.name,
            read: None,
            now: Some(Version(version)),
        }))
    })
}

/// Whether environment `environment` is releasing, as admitting a record made in it reads it from
/// `store`: none when this store does not hold it.
pub fn fenced(
    store: &StoreHandle,
    environment: &Ref<Resource<Lifecycle<EnvironmentKind>>>,
    here: &str,
) -> Result<Option<Gather<bool>>, String> {
    let mut store = store.reader().map_err(|error| error.to_string())?;
    let mut read = store.read().map_err(|error| error.to_string())?;
    let identity = Identity { kind: ENVIRONMENT, name: environment.name.to_string(), home: environment.home.to_string() };
    let Some(id) = read.resolve(ENVIRONMENT, &identity.name, &identity.home).map_err(|error| error.to_string())? else { return Ok(None) };
    let Some(loaded) = read.load::<Resource<Lifecycle<EnvironmentKind>>>(id).map_err(|error| error.to_string())? else { return Ok(None) };
    let reads = vec![record_read(&mut read, &identity, here).map_err(|error| error.to_string())?];
    Ok(Some(Gather { reads, value: loaded.value.state().releasing() }))
}

/// The live resources of kind `K` that `query` selects, as the views hold them.
pub(crate) fn live<K: LiveKind>(
    read: &impl EngineRead,
    query: flotilla_schema::IndexQuery<'_, K::Request>,
) -> Result<Vec<Identity>, Unread> {
    let mut live = Vec::new();
    for held in read.walk(query)? {
        let held = held?;
        if held.get(K::STATE)?.live() {
            live.push(held.identity());
        }
    }
    Ok(live)
}

/// The live resources of kind `K` that `query` selects, as `code` identities, each at its version,
/// read in `write`'s own transaction.
fn live_written<K, Q>(
    write: &mut Write<'_>,
    query: &flotilla_schema::IndexQuery<Q>,
    code: KindCode,
) -> Result<Vec<(Identity, u64)>, StoreError>
where
    K: flotilla_state_machines::machines::lifecycle::LifecycleKind,
    Resource<Lifecycle<K>>: Kind,
{
    let mut live = Vec::new();
    let mut after = None;
    loop {
        let page = write.page(query, after.as_ref(), 256)?;
        for id in page.ids {
            let Some(loaded) = write.load::<Resource<Lifecycle<K>>>(id)? else { continue };
            if loaded.value.state().live() {
                live.push((Identity { kind: code, name: loaded.name, home: loaded.home }, loaded.version));
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(live),
        }
    }
}
