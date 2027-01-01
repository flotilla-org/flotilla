//! The generic provider path (#3981): an Environment that is not a Docker one is
//! prepared and provisioned by its own provider. Where the provider's vessels
//! receive the generation's tools, the vessel layer (#3956 Q4) then lands
//! through the vessel agent alone: the tools, the crew socket and the
//! environment that names them, added to what the provider configured. Interior
//! discovery registers the vessel, and its image is checked against the typed
//! probe needs its Environment declares. A vessel already running is adopted
//! instead: reached again, given what its layer lacks and registered, with
//! nothing fixed at its launch read or changed. Nothing here names a provider
//! or interprets a reach.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_discovery_api::EnvironmentBag;
use flotilla_environment::environment::{
    EnvironmentHandle, EnvironmentProvider, EnvironmentProvisionError, EnvironmentToolAssetKind, EnvironmentVariableUpdate,
    ObservationState, PrepareOpts, ProvisionOpts, StoppedCause, VesselAgent, VesselError, CONTAINED_DAEMON_REQUIRED_ENV, DAEMON_SOCKET_ENV,
};
use flotilla_protocol::{EnvironmentExitCause, EnvironmentId};
use flotilla_provider_runtime::execution_context::{AccountVariables, BaseLayer, ObservationContext, LOCALE_VARIABLES};
use flotilla_provisioning::reconcilers::{CloudProvisioning, EnvironmentProvisioning, LocalProvisioning};
use flotilla_resources::{environment_records::EnvironmentRecord, EnvironmentSpec};
use sha2::Digest;
use tracing::warn;

use super::docker::{discard_failed_environment, drydock_image_pull_auth, lacking, probe_provisioned_environment};
use super::drydock_instances::Away;
use super::environments::register_running_environment;
use super::state::ControllerRuntimeState;
use super::suspension::{is_suspended, recorded_power};
use crate::environment_tools::{EnvironmentToolContext, EnvironmentToolProviderKind, DOCKER_PROVIDER_KIND, SSH_HOST_PROVIDER_KIND};

/// The crew socket's file name in the vessel.
const CREW_SOCKET: &str = "flotilla.sock";
/// The contained tool layout, under `/opt/flotilla`: a layout the tool
/// provisioner keys by its Docker kind, not the vessel's provider.
const CONTAINED_TOOL_LAYOUT: EnvironmentToolProviderKind = DOCKER_PROVIDER_KIND;
/// A layout published under a vessel's own prefix: what an SSH host's vessel
/// takes, keyed by that kind (#3792). It relies on that kind's factories laying
/// the generation out below `tools_prefix()`, as `FleetToolsTool` does; a change
/// there changes drydock `local` vessels too.
const SHARED_TOOL_LAYOUT: EnvironmentToolProviderKind = SSH_HOST_PROVIDER_KIND;
/// The `PATH` a vessel's tools prepend to when the vessel has none of its own.
const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Provision `name` through its own provider, then deliver its vessel layer. A cloud vessel that
/// stopped meanwhile would only be refused, asked for again (#5956). One its provider says was
/// stopped from outside, killed for memory say, was made all the same: it is provisioned, and the
/// next provisioned-environments pass ends it Lost for that reason, so it is replaced as one that
/// ends later is. One that stopped of itself fails with what its provider said of its set-up, where
/// it said anything: the next would stop alike.
pub(super) async fn provision(
    state: &Arc<ControllerRuntimeState>,
    name: &str,
    spec: &EnvironmentSpec,
) -> Result<EnvironmentProvisioning, EnvironmentProvisionError> {
    // Before the provider is looked up, so that one registered meanwhile is a change yet to be heard.
    let away = state.drydockds_away();
    let registered = spec.provider_address.as_ref().is_some_and(|address| state.environment_providers().get(address).is_ok());
    let error = match set_up(state, name, spec).await {
        Ok(provisioned) => return Ok(provisioned),
        Err(error) => error,
    };
    // It waits for its drydockd, and is tried again once that answers (#6195).
    if let Some(awaited) = awaited_drydockd(&away, registered, spec, &error) {
        return Err(EnvironmentProvisionError::Held(awaited));
    }
    let Some(cloud) = &spec.cloud_sandbox else { return Err(error) };
    // One that failed for good has no backing left to ask of.
    if matches!(error, EnvironmentProvisionError::Failed(_)) {
        return Err(error);
    }
    let provider = state.provider_for_environment(name).await?;
    let Ok(Some(handle)) = provider.inspect(&EnvironmentId::new(name)).await else { return Err(error) };
    let Some(provider_descriptor) = handle.provider_descriptor() else { return Err(error) };
    match stop(state, name, &handle).await {
        Some(Stop::FromOutside) => {}
        Some(Stop::OfItself) => {
            return Err(match error {
                EnvironmentProvisionError::NotUp(why) => EnvironmentProvisionError::Failed(why),
                error => error,
            })
        }
        None => return Err(error),
    }
    warn!(environment = %name, %error, "the environment ended as it was set up");
    Ok(EnvironmentProvisioning::Cloud(CloudProvisioning {
        backing_id: handle.backing_id().to_string(),
        // The provider's inventory does not say what image a backing runs.
        image_ref: cloud.image.clone(),
        provider_descriptor: Box::new(provider_descriptor),
    }))
}

/// The drydockd, among those `away`, whose silence is why `spec`, whose provider was `registered` or
/// not, was not set up for `error`.
fn awaited_drydockd(away: &Away, registered: bool, spec: &EnvironmentSpec, error: &EnvironmentProvisionError) -> Option<String> {
    spec.cloud_sandbox.as_ref()?;
    if registered && !matches!(error, EnvironmentProvisionError::Unanswered(_)) {
        return None;
    }
    away.awaited(spec.provider_address.as_ref()?.name(), registered)
}

/// How a backing being set up stopped, as its provider tells it.
enum Stop {
    /// Its memory ran out, or its provider paused it: nothing its set-up did.
    FromOutside,
    /// Nothing says it was stopped, so what it runs ended.
    OfItself,
}

/// How `name`'s backing `handle` stopped; none while it runs, or is to be resumed.
async fn stop(state: &Arc<ControllerRuntimeState>, name: &str, handle: &EnvironmentHandle) -> Option<Stop> {
    let before = recorded_power(state, name).await.ok()?;
    let observed = handle.observe().await;
    let ObservationState::Stopped { cause } = &observed.state else { return None };
    if is_suspended(state, handle.as_ref(), before.as_ref(), &observed.state).await.unwrap_or(true) {
        return None;
    }
    let for_memory = observed.runtime.is_some_and(|runtime| {
        use EnvironmentExitCause::{CgroupOom, HostOomd, KernelOom};
        runtime.out_of_memory == Some(true)
            || runtime.termination.is_some_and(|ended| ended.oom_killed || matches!(ended.cause, CgroupOom | HostOomd | KernelOom))
    });
    match for_memory || *cause == Some(StoppedCause::PausedByProvider) {
        true => Some(Stop::FromOutside),
        false => Some(Stop::OfItself),
    }
}

/// Makes `name` and sets it up: see [`provision`].
async fn set_up(
    state: &Arc<ControllerRuntimeState>,
    name: &str,
    spec: &EnvironmentSpec,
) -> Result<EnvironmentProvisioning, EnvironmentProvisionError> {
    let provider = state.provider_for_environment(name).await?;
    let prepared_auth = match &spec.cloud_sandbox {
        Some(cloud) => {
            drydock_image_pull_auth(&state.daemon, &state.namespace, &state.local_host_ref, state.credential_store.as_deref(), cloud)
                .await?
        }
        None => None,
    };
    let prepared = provider.prepare(spec, &PrepareOpts { prepared_auth, ..Default::default() }).await?;
    let id = EnvironmentId::new(name);
    let devices = spec.cloud_sandbox.as_ref().map(|cloud| cloud.devices.clone()).unwrap_or_default();
    let handle = provider.provision(id.clone(), &prepared, ProvisionOpts { devices, ..Default::default() }).await?;
    // A captured vessel's egress goes through its purser before anything in it reaches out:
    // its pre-session clone included. A purser it cannot use fails it; it never runs open.
    if let Some(scope) = spec.cloud_sandbox.as_ref().and_then(|cloud| cloud.capture.as_deref()) {
        if let Err(error) = capture(state, name, scope, provider.as_ref(), &handle).await {
            return Err(discard(state, &handle, name, error).await);
        }
    }
    // A cloud backing's Ready status records its provider's facts: a provider
    // that gives none fails here, before the vessel layer, not at Ready.
    let described = match &spec.cloud_sandbox {
        None => None,
        Some(_) => match handle.provider_descriptor() {
            Some(descriptor) => Some(descriptor),
            None => {
                let error = format!("cloud provider for {name} reported no provider descriptor");
                return Err(discard(state, &handle, name, error).await);
            }
        },
    };
    // A cloud sandbox is registered even when its provider takes no host tools,
    // so its checkouts and sessions resolve it by name; only a provider that
    // receives host tools gets the vessel layer. A host-direct environment is
    // the host's own, registered as direct already.
    if provider.receives_host_tools() || spec.cloud_sandbox.is_some() {
        let delivered = async {
            connect(state, provider.as_ref(), &id, spec, &handle).await?;
            let probed = probe_provisioned_environment(state, &id, &handle).await?;
            if let Some(cloud) = &spec.cloud_sandbox {
                let factories = &state.daemon.discovery_runtime().factories;
                let accounts = factories.account_variables();
                let harnesses = factories.harnesses(&GuestProbeEnvironment(&probed.bag));
                verify_cloud_image_needs(&cloud.probe_needs, &cloud.image, &handle, &probed.bag, &accounts, &harnesses)
                    .await
                    .map_err(|error| probed.lacking(error))?;
            }
            state
                .daemon
                .register_provisioned_environment(id.clone(), Arc::clone(&handle), probed.bag, Some(probed.registry))
                .map_err(|error| VesselError::Refused(format!("failed to register provisioned environment {id}: {error}")))
        }
        .await;
        if let Err(error) = delivered {
            // A retained backing keeps its socket for the retry; a discarded one does not.
            let error = discard(state, &handle, name, error).await;
            if let (EnvironmentProvisionError::Failed(_), Some(sockets)) = (&error, &state.environment_sockets) {
                sockets.remove(&id).await?;
            }
            return Err(error);
        }
    }
    let facts = match described {
        Some(described) => EnvironmentProvisioning::Cloud(CloudProvisioning {
            backing_id: handle.backing_id().to_string(),
            image_ref: handle.image().as_str().to_string(),
            // Read again, so the descriptor carries the agent's latest connection
            // (the vessel layer may have reconnected). A handle's descriptor does
            // not vanish once given; the first read stands if it ever did.
            provider_descriptor: Box::new(handle.provider_descriptor().unwrap_or(described)),
        }),
        None => EnvironmentProvisioning::Local(LocalProvisioning {
            backing_id: Some(handle.backing_id().to_string()),
            // A backing that reports its image's digest names the image it runs.
            image_ref: handle.local_image_id().map(|_| handle.image().as_str().to_string()),
            local_image_id: handle.local_image_id().map(str::to_owned),
            registry_digest: handle.registry_digest().map(str::to_owned),
            configured_limits: None,
        }),
    };
    state.register_provisioned_environment(handle.backing_id().to_string(), handle).await;
    Ok(facts)
}

/// Takes up `environment`'s running vessel, its crew aboard, which this daemon holds no handle to.
/// A failure is tried again later and never costs the vessel its backing.
pub(super) async fn adopt(state: &Arc<ControllerRuntimeState>, environment: &EnvironmentRecord) -> Result<(), String> {
    let EnvironmentRecord { name, spec, .. } = environment;
    let launched = environment.launch.as_ref().ok_or_else(|| format!("environment {name} records no launch"))?;
    let provider = state.provider_for_environment(name).await?;
    let id = EnvironmentId::new(name);
    let handle = provider.adopt(&id, spec, launched).await?;
    // Its purser knows it by what it last captured, which a restart may have lost.
    if let Some(scope) = spec.cloud_sandbox.as_ref().and_then(|cloud| cloud.capture.as_deref()) {
        capture(state, name, scope, provider.as_ref(), &handle).await?;
    }
    connect(state, provider.as_ref(), &id, spec, &handle).await?;
    register_running_environment(state, &id, None, &handle).await?;
    state.adopt_provisioned_environment(handle.backing_id().to_string(), handle).await;
    state.environment_taken_up(&id);
    // Its provider hands it over with its agent answering.
    state.agent_answers(&id);
    Ok(())
}

/// Joins a vessel to this flotillad through its agent: the vessel layer where its provider takes
/// host tools, and the daemon's HTTP for its crews' hooks.
async fn connect(
    state: &Arc<ControllerRuntimeState>,
    provider: &dyn EnvironmentProvider,
    id: &EnvironmentId,
    spec: &EnvironmentSpec,
    handle: &EnvironmentHandle,
) -> Result<(), VesselError> {
    if provider.receives_host_tools() {
        deliver_vessel_layer(state, id, handle).await?;
    }
    // A vessel without it keeps its crew socket.
    if spec.cloud_sandbox.is_some() && state.environment_sockets.is_some() {
        if let Err(error) = super::daemon_http::serve_daemon_http(state, id, handle.agent().as_ref()).await {
            warn!(environment = %id, %error, "daemon forward unavailable; HTTP hooks wait for the next launch");
        }
    }
    Ok(())
}

/// Discards a new vessel that failed set-up, with its purser client when its backing goes. One that
/// a step got no answer for is kept as it is: asked again, `name` finds it and is set up in it. So is
/// a cloud one that was stopped from outside under the step, which is then no failure of the step's.
async fn discard(
    state: &Arc<ControllerRuntimeState>,
    handle: &EnvironmentHandle,
    name: &str,
    error: impl Into<VesselError>,
) -> EnvironmentProvisionError {
    let error = match error.into() {
        VesselError::Refused(error) => error,
        unanswered @ VesselError::Unanswered(_) => return unanswered.into(),
    };
    if handle.provider_descriptor().is_some() && matches!(stop(state, name, handle).await, Some(Stop::FromOutside)) {
        return EnvironmentProvisionError::RetryAdoption(error);
    }
    let error = discard_failed_environment(handle, state.credential_store.as_deref(), name, error).await;
    if let (EnvironmentProvisionError::Failed(message), Some(purser)) = (&error, &state.purser) {
        if let Err(released) = purser.release(name).await {
            return format!("{message}; additionally failed to release its purser client: {released}").into();
        }
    }
    error
}

/// Joins the vessel's own trusted roots with the proxy's CA at `$2` into the file `$1`.
const TRUST_BUNDLE: &str =
    "set -e; umask 022; for roots in /etc/ssl/certs/ca-certificates.crt /etc/pki/tls/certs/ca-bundle.crt /etc/ssl/cert.pem; do \
    if [ -r \"$roots\" ]; then cat \"$roots\"; break; fi; done > \"$1.partial\"; cat \"$2\" >> \"$1.partial\"; mv \"$1.partial\" \"$1\"";

/// Captures `name`'s egress through `scope`'s purser, under a client of the vessel's convoy that
/// reaches the private hosts `provider` declares, and points the vessel's tools at roots that trust the proxy's CA beside their own.
async fn capture(
    state: &ControllerRuntimeState,
    name: &str,
    scope: &str,
    provider: &dyn EnvironmentProvider,
    handle: &EnvironmentHandle,
) -> Result<(), VesselError> {
    let purser = state.purser.as_ref().ok_or_else(|| format!("purser scope `{scope}` does not resolve: this daemon controls no purser"))?;
    let mut ca_pem = String::new();
    let private = provider.capture().map(|capture| capture.private).unwrap_or_default();
    let convoy = environment_convoy(state, name).await;
    purser
        .capture(name, scope, &private, convoy, async |capture| {
            ca_pem.clone_from(&capture.ca_pem);
            handle.capture_egress(capture).await
        })
        .await?;
    super::account_access::recapture_accounts(state, name).await?;
    // Capture runs before the vessel layer, so nothing has made the writable base yet: the
    // agent makes it, as the vessel layer's own directories are made, owned by the vessel's user.
    let agent = handle.agent();
    let directory = agent.writable_base().await?.join("purser");
    agent.create_dir(&directory, 0o700).await.map_err(|error| error.within("make the captured vessel's trust directory"))?;
    let ca = directory.join("ca.pem");
    agent.write(&ca, ca_pem.into_bytes(), 0o644).await.map_err(|error| error.within("write the proxy's CA"))?;
    let bundle = directory.join("trust.pem").to_string_lossy().into_owned();
    let ca = ca.to_string_lossy().into_owned();
    agent
        .run_command("sh", &["-c", TRUST_BUNDLE, "sh", &bundle, &ca])
        .await
        .and_then(|output| Ok(output.into_result("sh")?))
        .map_err(|error| error.within("join the proxy's CA to the vessel's roots"))?;
    let mut environment: BTreeMap<String, String> = ["SSL_CERT_FILE", "GIT_SSL_CAINFO", "CURL_CA_BUNDLE", "REQUESTS_CA_BUNDLE"]
        .into_iter()
        .map(|name| (name.to_owned(), bundle.clone()))
        .collect();
    environment.insert("NODE_EXTRA_CA_CERTS".to_owned(), ca);
    agent.extend_environment(environment).await.map_err(|error| error.within("configure the captured vessel's trust"))
}

/// The convoy whose vessel `environment` holds, which its purser client is grouped by.
async fn environment_convoy(state: &ControllerRuntimeState, environment: &str) -> Option<String> {
    let reads = state.daemon.lifecycle_reads();
    let named = BTreeSet::from([environment.to_owned()]);
    let read = flotilla_schema::reads::carry(move || flotilla_resources::vessel_records::environment_vessels(reads.as_ref(), Some(&named)));
    tokio::task::spawn_blocking(read).await.ok()?.ok()?.vessels.into_iter().next().map(|vessel| vessel.convoy)
}

/// The vessel layer, through the vessel agent: the generation's tools pushed,
/// the crew socket served in the vessel from this environment's own socket
/// here, and the environment naming both, added to what the provider
/// configured. Each step is idempotent, so adoption repeats it over what the
/// vessel has, and only the tools that differ are sent; a step that fails on a retained backing leaves the earlier ones for the retry.
async fn deliver_vessel_layer(state: &ControllerRuntimeState, id: &EnvironmentId, handle: &EnvironmentHandle) -> Result<(), VesselError> {
    let sockets = state.environment_sockets.as_ref().ok_or("EnvironmentSocketUnavailable: a vessel layer requires a crew socket server")?;
    let controller = sockets.prepare_forwarded(id.clone()).await?;
    let agent = handle.agent();
    // The crew socket lives with the vessel's other writable state, wherever its agent keeps that.
    let digest = format!("{:x}", sha2::Sha256::digest(id.as_str().as_bytes()));
    let base = agent.writable_base().await?;
    // The agent makes and owns the socket's own directory, so only its parent is made here.
    let sockets_root = base.join("crew-sockets");
    agent.create_dir(&sockets_root, 0o700).await?;
    let guest = sockets_root.join(&digest[..16]).join(CREW_SOCKET);
    let mut environment = BTreeMap::new();
    let host_filesystem = handle.provider_descriptor().is_some_and(|descriptor| descriptor.capabilities.host_filesystem);
    // The vessel's own writable prefix, made through its agent and so owned by the user its
    // processes run as. Cleat's state lives below it whichever layout the tools take (#4750):
    // a drydock vessel's processes need not run as root (#4705), and nothing else in the vessel
    // makes a fixed directory such as `/var/lib/flotilla/cleat` theirs.
    let prefix = base.join("vessel-layers").join(&digest[..16]);
    agent.create_dir(&prefix, 0o700).await?;
    let cleat_state = prefix.join("cleat");
    let mut tools = if host_filesystem {
        // A vessel on this machine's own filesystem (drydock's `local` module)
        // cannot take a container's fixed `/opt/flotilla`: its layer goes under
        // its own writable prefix too, as an SSH host's does.
        let composition = flotilla_environment::composition::flotilla_tools();
        let mut updates = composition
            .path_entries(&prefix)
            .into_iter()
            .rev()
            .map(|entry| EnvironmentVariableUpdate::prepend_path("PATH", entry.to_string_lossy()))
            .collect::<Vec<_>>();
        updates.extend(
            composition.variables(&prefix).into_iter().map(|(name, value)| EnvironmentVariableUpdate::set(name, value, "generation tools")),
        );
        updates.push(EnvironmentVariableUpdate::set(DAEMON_SOCKET_ENV, guest.to_string_lossy(), "the daemon socket"));
        updates.push(EnvironmentVariableUpdate::set(CONTAINED_DAEMON_REQUIRED_ENV, "1", "the contained host-daemon requirement"));
        for update in &updates {
            apply(&mut environment, update, &guest.to_string_lossy(), agent.as_ref()).await?;
        }
        state.environment_tools.prepare(SHARED_TOOL_LAYOUT, id.as_str(), &SharedFilesystem { prefix: prefix.clone() }).await?
    } else {
        state.environment_tools.prepare(CONTAINED_TOOL_LAYOUT, id.as_str(), &super::docker::DockerToolContext).await?
    };
    for tool in &mut tools {
        // The crew socket is the layer's own forward, not a pushed file.
        tool.assets.retain(|asset| asset.kind != EnvironmentToolAssetKind::UnixSocket);
        for update in &tool.environment {
            apply(&mut environment, update, &guest.to_string_lossy(), agent.as_ref()).await?;
        }
    }
    // Over the contained tools' fixed `/var/lib/flotilla/cleat`, which is a mount only the
    // built-in Docker route makes; the agent pushes no writable material.
    let cleat_state = EnvironmentVariableUpdate::set("CLEAT_RUNTIME_DIR", cleat_state.to_string_lossy(), "durable cleat state");
    apply(&mut environment, &cleat_state, &guest.to_string_lossy(), agent.as_ref()).await?;
    agent.forward_controller_socket(&guest, None, controller.as_path()).await.map_err(|error| error.within("forward crew socket"))?;
    agent.push_tools(&tools).await.map_err(|error| error.within("push vessel tools"))?;
    agent.extend_environment(environment).await.map_err(|error| error.within("configure vessel environment"))
}

/// One tool's update to the vessel's environment. The daemon socket variable
/// always names the vessel's own crew socket. A path prepends to the vessel's
/// own value, from its image or its provider, as its agent reports it; once per
/// variable, since later updates prepend to the value already gathered.
async fn apply(
    environment: &mut BTreeMap<String, String>,
    update: &EnvironmentVariableUpdate,
    socket: &str,
    agent: &dyn VesselAgent,
) -> Result<(), VesselError> {
    match update {
        EnvironmentVariableUpdate::Set { name, .. } if name == DAEMON_SOCKET_ENV => {
            environment.insert(name.clone(), socket.to_string());
        }
        EnvironmentVariableUpdate::Set { name, value, .. } => {
            environment.insert(name.clone(), value.clone());
        }
        EnvironmentVariableUpdate::PrependPath { name, value } => {
            let existing = match environment.get(name) {
                Some(existing) => existing.clone(),
                None => vessel_variable(agent, name).await?,
            };
            // Only a vessel with no `PATH` at all takes the conventional one.
            let existing = if existing.is_empty() && name == "PATH" { DEFAULT_PATH.to_string() } else { existing };
            let joined = if existing.is_empty() {
                value.clone()
            } else if existing.split(':').any(|entry| entry == value) {
                existing
            } else {
                format!("{value}:{existing}")
            };
            environment.insert(name.clone(), joined);
        }
    }
    Ok(())
}

/// The value `name` has for the vessel's commands, empty where it is unset.
async fn vessel_variable(agent: &dyn VesselAgent, name: &str) -> Result<String, VesselError> {
    let value = agent
        .run_command("sh", &["-c", "printenv \"$1\" || :", "sh", name])
        .await
        .and_then(|output| Ok(output.into_result("sh")?))
        .map_err(|error| error.within(format_args!("read vessel {name}")))?;
    Ok(value.trim_end_matches('\n').to_string())
}

/// The layer of a vessel sharing this machine's filesystem, under its own prefix.
struct SharedFilesystem {
    prefix: PathBuf,
}

impl EnvironmentToolContext for SharedFilesystem {
    fn tools_prefix(&self) -> Option<&Path> {
        Some(&self.prefix)
    }
}

struct GuestProbeEnvironment<'a>(&'a EnvironmentBag);
impl flotilla_provider_runtime::EnvVars for GuestProbeEnvironment<'_> {
    fn get(&self, key: &str) -> Option<String> {
        self.0.find_env_var(key).map(str::to_owned)
    }
}

/// The image check: the vessel's image provides every need its Environment
/// declares for a guest probe.
pub(super) async fn verify_cloud_image_needs(
    needs: &BTreeSet<flotilla_resources::CapabilityNeed>,
    image: &str,
    handle: &EnvironmentHandle,
    bag: &EnvironmentBag,
    accounts: &AccountVariables,
    harnesses: &[flotilla_agent::adapter::Harness],
) -> Result<(), VesselError> {
    if needs.is_empty() {
        return Ok(());
    }
    // The sandbox's agent states its own environment; its probes take that
    // `PATH` and locale as their base layer.
    let declared = std::iter::once("PATH").chain(LOCALE_VARIABLES.iter().copied());
    let base = BaseLayer::declared(
        declared.filter_map(|name| bag.find_env_var(name).map(|value| (name.to_string(), value.to_string()))),
        accounts,
    )?;
    let observation = ObservationContext::new(base, accounts);
    // This helper adopts an already-running command endpoint only for detection;
    // it never provisions or selects a runtime for the sandbox.
    let detector = flotilla_environment::environment::command_provider(
        flotilla_environment::environment::EnvironmentInput::HostDirect,
        handle.runner(),
    );
    let kind = flotilla_resources::FulfilmentKindSpec {
        host_ref: String::new(),
        pool: "cleat".into(),
        cost_class: Default::default(),
        grants: Default::default(),
        // The probe reads only which realisation this is.
        idle_suspend_grace_seconds: None,
        realisation: flotilla_resources::FulfilmentRealisation::Drydock {
            drydock: flotilla_resources::PublicationId { scope: String::new(), name: String::new() },
            provider: String::new(),
            image: Some(image.into()),
            size: flotilla_resources::CloudSandboxSize { cpus: 0, memory_bytes: 0, disk_bytes: None },
        },
    };
    let unanswered = Default::default();
    let facts = crate::fulfilment_probe::probe_kind(
        &kind,
        crate::fulfilment_probe::DetectionTarget {
            image: None,
            provider: detector.as_ref(),
            images: None,
            context: &observation,
            harnesses,
            pinned_harnesses: &BTreeMap::new(),
            // A need its host must give is never left to the image to prove.
            capabilities: &Default::default(),
            unanswered: &unanswered,
        },
        crate::fulfilment_probe::Known(None),
        true,
        &*handle.runner(),
        &GuestProbeEnvironment(bag),
        Path::new("/tmp/flotilla/probe"),
        &mut Default::default(),
    )
    .await?;
    let missing = needs
        .iter()
        .filter(|need| !need.covered_by(&Default::default(), &Default::default(), Some(&facts)))
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    if missing.is_empty() {
        Ok(())
    } else {
        let unanswered = unanswered.into_inner().expect("unanswered probes");
        Err(lacking(format!("cloud image does not satisfy {}", missing.join(", ")), &unanswered))
    }
}
