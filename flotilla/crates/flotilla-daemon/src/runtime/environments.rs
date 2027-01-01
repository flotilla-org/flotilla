//! Provisioned-environment readoption and durable observation updates.

use std::{
    collections::{BTreeSet, HashMap},
    future::Future,
    sync::Arc,
    time::Duration,
};

use flotilla_environment::environment::{EnvironmentHandle, ObservationState, ProviderObservation, ProvisionedEnvironment};
use flotilla_protocol::{CanonicalHostId, EnvironmentId, LifecycleReading};
use flotilla_provisioning::engine::{
    checkout_actuator::Left,
    controller::{Backing, NOT_LOOKED_AT},
};
use flotilla_resources::{
    checkout_records::CheckoutHolder, convoy_reads, environment_records::EnvironmentRecord, relaunches, DockerEnvironmentSpec,
};
use tracing::{debug, info, warn};

use super::docker::{find_unanswered_tools, probe_provisioned_environment, verify_declared_agent_adapters};
use super::state::{canonical_runtime_host_id, ControllerRuntimeState};
use super::suspension::{self, is_suspended, recorded_power};

pub(super) struct ActiveProvisionedEnvironment {
    pub(super) handle: EnvironmentHandle,
}

pub(super) enum EnvironmentReadiness {
    Ready { identity: String },
    NotReady,
}

impl EnvironmentReadiness {
    pub(super) fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

pub(super) fn environment_readiness(environment: &EnvironmentRecord) -> EnvironmentReadiness {
    match &environment.reading {
        LifecycleReading::Ready { identity } => EnvironmentReadiness::Ready { identity: identity.clone() },
        _ => EnvironmentReadiness::NotReady,
    }
}

#[cfg(test)]
pub(super) async fn reconcile_provisioned_environments(state: &Arc<ControllerRuntimeState>, namespace: &str) -> Result<(), String> {
    look_at_environments(state, namespace, None).await.result
}

/// What a look at this home's environments came to.
pub(super) struct Looked {
    pub(super) result: Result<(), String>,
    /// Those to look at again though nothing tells of them: their look failed, or something in them
    /// did not answer it.
    pub(super) again: BTreeSet<String>,
}

/// Looks at each of this home's environments, or at `only`, as something tells that it changed: one
/// whose backing ended is lost, and one that runs has its registration, host tools and daemon
/// forward. A look at one observes no inventory for the barrier.
pub(super) async fn look_at_environments(state: &Arc<ControllerRuntimeState>, namespace: &str, only: Option<&EnvironmentId>) -> Looked {
    let again = Again::default();
    let result = reconcile_environments(state, namespace, only, &again).await;
    let mut again = std::mem::take(&mut *again.lock());
    match only {
        // A look its release overtook found an agent silent that is gone.
        Some(only) if state.daemon.lifecycle_reads().environments().is_ok_and(|held| held.ended(only.as_str()) == Ok(true)) => {
            state.forget_agent(only);
            again.clear();
        }
        Some(only) => again.extend(is_unanswered(state, only).then(|| only.to_string())),
        None => {
            let held = state.provisioned_environments.lock().await.values().map(|active| active.handle.id().clone()).collect::<Vec<_>>();
            again.extend(held.iter().filter(|id| is_unanswered(state, id)).map(ToString::to_string));
        }
    }
    Looked { result, again }
}

/// Whether environment `id`'s agent, or a tool in it, did not answer when last asked.
fn is_unanswered(state: &ControllerRuntimeState, id: &EnvironmentId) -> bool {
    state.agent_links.silent(id.as_str()).is_some()
        || state.daemon.environment_manager().provisioned_environment(id).is_ok_and(|held| !held.env_bag.unanswered().is_empty())
}

/// The environments a look is to be followed by another at.
#[derive(Clone, Default)]
struct Again(Arc<std::sync::Mutex<BTreeSet<String>>>);

impl Again {
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<String>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn look(&self, environment: &str) {
        self.lock().insert(environment.to_owned());
    }
}

/// Records what each vessel this home holds uses of its memory. Nothing tells of that, and the last
/// reading is all that is left of a vessel killed for it.
pub(super) async fn sample_vessel_resources(state: &ControllerRuntimeState) {
    let held = state.provisioned_environments.lock().await.values().map(|active| active.handle.clone()).collect::<Vec<_>>();
    let sampled = held.iter().map(|handle| async move {
        let Some(used) = handle.resources().await else { return };
        if let Err(error) = record_environment_observation(state, handle.id(), &used).await {
            warn!(environment = %handle.id(), %error, "cannot record the environment's runtime observation");
        }
    });
    futures::future::join_all(sampled).await;
}

/// Has the controller try each host's own environment that failed once more: what failed it may be
/// gone, and nothing else asks for it again (#3606).
fn retry_failed_hosts(state: &ControllerRuntimeState, environments: &[EnvironmentRecord], again: &Again) {
    for environment in environments {
        if environment.spec.host_direct.is_none() || !matches!(environment.reading, LifecycleReading::Exhausted { .. }) {
            continue;
        }
        again.look(&environment.name);
        // The next look asks again for one that is not taken now.
        if let Err(error) = state.environment_rechecks.try_send(environment.name.clone()) {
            warn!(environment = %environment.name, %error, "a failed host environment is not tried again this pass");
        }
    }
}

async fn reconcile_environments(
    state: &Arc<ControllerRuntimeState>,
    namespace: &str,
    only: Option<&EnvironmentId>,
    again: &Again,
) -> Result<(), String> {
    // This home's environments: the ones its providers realise.
    let (candidates, whole) =
        state.readable_environments(only).await.map_err(|error| format!("list environments for adoption: {error}"))?;
    retry_failed_hosts(state, &candidates, again);
    let local_host_id = CanonicalHostId::resolved(&state.local_host_ref);
    let mut environments = Vec::new();
    // One this build cannot read is not adopted, and while there is one the inventory-complete
    // barrier below is not published: its backing evidence would be incomplete. The others are adopted.
    let (cloud, candidates): (Vec<_>, Vec<_>) = candidates.into_iter().partition(|environment| environment.spec.cloud_sandbox.is_some());
    let mut cloud_jobs = Vec::new();
    let mut running = BTreeSet::new();
    for environment in cloud {
        if !environment.spec.provider_address.as_ref().is_some_and(|address| state.environment_providers().get(address).is_ok())
            || !environment_readiness(&environment).is_ready()
        {
            continue;
        }
        running.insert(environment.name.clone());
        let (state, again) = (Arc::clone(state), again.clone());
        cloud_jobs.push((environment.name.clone(), async move {
            let look = state.environment_look(&EnvironmentId::new(&environment.name));
            let _looking = look.lock().await;
            reconcile_cloud_environment(&state, &environment).await.inspect_err(|_| again.look(&environment.name))
        }));
    }
    if only.is_none() {
        state.unadopted.retain(&running);
    }
    // Start cloud work before any Docker inventory/SSH awaits. Dropping this
    // JoinSet aborts its coordinator, which in turn aborts its active jobs.
    let cloud_reconciliations = start_cloud_reconciliations(cloud_jobs, {
        let (state, again) = (Arc::clone(state), again.clone());
        move |name, reason| {
            state.agent_silent(&EnvironmentId::new(name), reason);
            again.look(name);
        }
    });
    for environment in candidates {
        let Some(spec) = environment.spec.docker.as_ref() else {
            continue;
        };
        let Ok(canonical) = canonical_runtime_host_id(&state.daemon, namespace, &local_host_id, &spec.host_ref).await else {
            continue;
        };
        if canonical == local_host_id {
            if let EnvironmentReadiness::Ready { identity } = environment_readiness(&environment) {
                environments.push((environment, identity));
            }
        }
    }
    // This adoption path still consumes stored Docker status. Its input filter
    // must stay narrower than the profile's per_vessel capability test. Retire
    // the legacy-input bridge and these recovery filters together at #3108.
    if environments.is_empty() && only.is_some() {
        return collect_cloud_reconciliations(cloud_reconciliations, Vec::new()).await;
    }
    if environments.is_empty() {
        let mut observed = false;
        for (_, provider) in state
            .current_local_registry()
            .environment_providers
            .iter()
            .filter(|(_, provider)| provider.legacy_input() == Some(flotilla_environment::environment::EnvironmentInput::Docker))
        {
            provider.list().await?;
            observed = true;
        }
        if observed && whole {
            state.local_backing_observed.send_if_modified(|observed| !std::mem::replace(observed, true));
        }
        return collect_cloud_reconciliations(cloud_reconciliations, Vec::new()).await;
    }
    let mut inventories = HashMap::new();
    let mut reconciliations = Vec::new();
    for (environment, container_id) in environments {
        let instance = state.provider_address(&environment.name, &environment.spec, None).await?;
        let receives_host_tools = state.environment_providers().get(&instance)?.receives_host_tools();
        if !inventories.contains_key(&instance) {
            let provider = state.environment_providers().get(&instance)?;
            let handles = provider
                .list()
                .await?
                .into_iter()
                .map(|handle| {
                    let backing = handle.backing_id().to_string();
                    ((handle.id().clone(), backing), handle)
                })
                .collect::<HashMap<_, _>>();
            inventories.insert(instance.clone(), handles);
        }
        let env_id = EnvironmentId::new(environment.name.clone());
        let handles = inventories.get_mut(&instance).expect("provider inventory loaded");
        // Preceding-generation records stored a Docker transport name. Accept
        // that alias during adoption; new provisioning stores the opaque ID.
        let key = handles
            .keys()
            .find(|key| key.0 == env_id && (key.1 == container_id || handles[*key].container_name() == Some(container_id.as_str())))
            .cloned();
        let handle = key.and_then(|key| handles.remove(&key));
        reconciliations.push((environment, env_id, container_id, handle, receives_host_tools));
    }
    let results =
        futures::future::join_all(reconciliations.into_iter().map(|(environment, env_id, container_id, handle, receives_host_tools)| {
            let state = Arc::clone(state);
            async move {
                let look = state.environment_look(&env_id);
                let looked = async {
                    let _looking = look.lock().await;
                    reconcile_provisioned_environment(&state, environment, env_id.clone(), container_id, handle, receives_host_tools).await
                };
                match tokio::time::timeout(ENVIRONMENT_ADOPTION_TIMEOUT, looked).await {
                    Ok(result) => {
                        if !matches!(result, Ok(None)) {
                            again.look(env_id.as_str());
                        }
                        result
                    }
                    Err(_) => {
                        again.look(env_id.as_str());
                        let seconds = ENVIRONMENT_ADOPTION_TIMEOUT.as_secs();
                        state.agent_silent(&env_id, &look_timed_out());
                        Err(format!("environment {env_id} adoption timed out after {seconds}s; will retry"))
                    }
                }
            }
        }))
        .await;
    // Cloud uncertainty must not suppress the successful Docker inventory
    // barrier used by standing-convoy teardown, and neither does an agent not ready yet: its
    // environment's backing was observed.
    if only.is_none() && whole && results.iter().all(Result::is_ok) {
        state.local_backing_observed.send_if_modified(|observed| !std::mem::replace(observed, true));
    }
    let mut errors = results.into_iter().filter_map(|result| result.unwrap_or_else(Some)).collect::<Vec<_>>();
    if let Err(error) = collect_cloud_reconciliations(cloud_reconciliations, Vec::new()).await {
        errors.push(error);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Each cloud job can hold provider HTTP and SSH preparation work. Sixteen
/// permits ordinary siblings to progress while bounding both kinds of load.
/// FIFO admission in listing order, with immediate refill on any completion,
/// lets fast jobs refill slots without waiting for an entire slow wave.
pub(super) const CLOUD_RECONCILIATION_LIMIT: usize = 16;

/// Admit jobs in FIFO listing order and refill each completed slot.
/// Each deadline starts at admission; the returned set owns the coordinator
/// and its children, so dropping it cancels all outstanding work.
/// `timed_out` is told the name of each job its deadline ended, and why.
pub(super) fn start_cloud_reconciliations<F>(
    jobs: Vec<(String, F)>,
    timed_out: impl Fn(&str, &str) + Clone + Send + 'static,
) -> tokio::task::JoinSet<Result<(), String>>
where
    F: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    let mut batch = tokio::task::JoinSet::new();
    batch.spawn(flotilla_schema::reads::carry_task(async move {
        let mut queued = jobs.into_iter();
        let mut active = tokio::task::JoinSet::new();
        let mut errors = Vec::new();
        loop {
            while active.len() < CLOUD_RECONCILIATION_LIMIT {
                let Some((name, job)) = queued.next() else {
                    break;
                };
                let timed_out = timed_out.clone();
                active.spawn(flotilla_schema::reads::carry_task(async move {
                    match tokio::time::timeout(ENVIRONMENT_ADOPTION_TIMEOUT, job).await {
                        Ok(result) => result,
                        // Drop never destroys backing; the next pass label-adopts
                        // it if timeout followed creation but preceded publication.
                        Err(_) => {
                            timed_out(&name, &look_timed_out());
                            Err(format!("cloud environment {name} adoption timed out; will retry"))
                        }
                    }
                }));
            }
            match active.join_next().await {
                Some(Ok(Ok(()))) => {}
                Some(Ok(Err(error))) => errors.push(error),
                Some(Err(error)) => errors.push(error.to_string()),
                None => break,
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }));
    batch
}

fn look_timed_out() -> String {
    format!("looking at its environment took over {}s", ENVIRONMENT_ADOPTION_TIMEOUT.as_secs())
}

async fn collect_cloud_reconciliations(mut jobs: tokio::task::JoinSet<Result<(), String>>, mut errors: Vec<String>) -> Result<(), String> {
    while let Some(result) = jobs.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => errors.push(error),
            Err(error) => errors.push(error.to_string()),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub(super) async fn reconcile_provisioned_environment(
    state: &Arc<ControllerRuntimeState>,
    environment: EnvironmentRecord,
    env_id: EnvironmentId,
    container_id: String,
    handle: Option<EnvironmentHandle>,
    receives_host_tools: bool,
) -> Result<Option<String>, String> {
    let spec = environment.spec.docker.as_ref().expect("candidate filtering requires a local Docker spec");
    let Some(handle) = handle else {
        return mark_lost_environment(state, &env_id, Ended::Gone, &format!("Docker container {container_id} is gone")).await.map(|_| None);
    };
    let observed = observe(handle.as_ref()).await;
    let observation = observed.runtime;
    if let Some(observation) = &observation {
        record_environment_observation(state, &env_id, observation).await?;
    }
    if let Some(termination) = observation.as_ref().and_then(|observation| observation.termination.as_ref()) {
        let ended = Ended::of(&observed.state).unwrap_or(Ended::Stopped);
        return mark_lost_environment(state, &env_id, ended, &format!("Docker container {container_id} {termination}")).await.map(|_| None);
    }
    match observed.state {
        ObservationState::Running => {}
        observed_state @ (ObservationState::Stopped { .. } | ObservationState::Gone { .. }) => {
            return mark_lost_environment(
                state,
                &env_id,
                Ended::of(&observed_state).unwrap_or(Ended::Stopped),
                &format!("Docker container {container_id} is not running (observation: {observed_state:?})"),
            )
            .await
            .map(|_| None);
        }
        ObservationState::Unknown { reason } => {
            return Err(format!("Docker container {container_id} liveness check failed for environment {env_id}: {reason:?}; will retry"));
        }
    }
    let backing = Arc::clone(&handle);
    let serving = serve_running_environment(state, spec, &env_id, container_id, handle, receives_host_tools);
    unless_ended(backing.as_ref(), serving).await.unwrap_or_else(|| Err(ended_meanwhile(&env_id)))
}

/// Gives environment `env_id`, whose container runs, what this daemon serves it: its host tools,
/// daemon forward and registration. What of it waits, if any.
async fn serve_running_environment(
    state: &Arc<ControllerRuntimeState>,
    spec: &DockerEnvironmentSpec,
    env_id: &EnvironmentId,
    container_id: String,
    handle: EnvironmentHandle,
    receives_host_tools: bool,
) -> Result<Option<String>, String> {
    // A container whose agent did not answer adoption gets its tools and its daemon forward
    // once it does: the pass reports why they wait. Adoption delivers only what provisioning
    // did: a provider that takes no host tools got neither tools nor a crew socket.
    let (agent, agent_unready) = match handle.reach_agent().await {
        Ok(agent) => (Some(agent), None),
        Err(reason) => {
            // Before it is registered: a launch that finds it registered finds its agent silent.
            let reason = reason.to_string();
            state.agent_silent(env_id, &reason);
            (None, Some(reason))
        }
    };
    if let Some(agent) = agent.as_ref().filter(|_| receives_host_tools) {
        let context = super::docker::DockerToolContext;
        let tools = state.environment_tools.prepare(crate::environment_tools::DOCKER_PROVIDER_KIND, env_id.as_str(), &context).await?;
        // Preparing published this release's tools where a container made since #5626 mounts them.
        // Shim `container-without-tools-mount`: one made before has no such mount and is sent them.
        let mounted = handle.provisioned_mounts();
        let mut shared = tools.iter().flat_map(|tool| &tool.assets).filter(|asset| !asset.requires_mount());
        if !shared.any(|asset| mounted.iter().any(|mount| mount.environment_path == asset.environment_path)) {
            agent.push_tools(&tools).await?;
        }
    }

    // Retry the socket even when the interior registry was already adopted.
    // A bind failure must not become a permanently skipped reconciliation step.
    if let Some(sockets) = state.environment_sockets.as_ref().filter(|_| receives_host_tools) {
        sockets.prepare(env_id.clone()).await?;
    }
    let mut unserved = None;
    // Restores the forward a restarted flotillad lost, so running crews' HTTP hooks resume.
    if let Some(agent) = &agent {
        if let Err(error) = super::daemon_http::serve_daemon_http(state, env_id, agent.as_ref()).await {
            warn!(environment = %env_id, %error, "daemon forward unavailable; will retry");
            unserved = Some(format!("environment {env_id}: its daemon forward is unavailable: {error}"));
        }
    }

    let taken_up = state.daemon.environment_registry_for_environment(env_id).is_none();
    if taken_up {
        // Its backing was observed running, so its crew runs: whatever fails here is unknown,
        // and the next pass looks again.
        if let Err(error) = register_running_environment(state, env_id, Some(spec), &handle).await {
            return Ok(Some(format!("environment {env_id} adoption incomplete: {error}; will retry")));
        }
        info!(environment = %env_id, container = %container_id, "restored provisioned environment registration");
    }
    state.adopt_provisioned_environment(container_id, handle).await;
    if taken_up {
        state.environment_taken_up(env_id);
    }
    if agent.is_some() {
        state.agent_answers(env_id);
    }
    if !taken_up {
        find_unanswered_tools(state, env_id).await;
    }
    Ok(agent_unready
        .map(|reason| format!("environment {env_id}: its agent is not ready ({reason}); its host tools and daemon forward wait for it"))
        .or(unserved))
}

/// Probes a running environment's interior and registers it, so its crew's sessions, messages and
/// logs resolve here again. `docker`, where it has one, declares the agent adapters it was made with.
pub(super) async fn register_running_environment(
    state: &ControllerRuntimeState,
    env_id: &EnvironmentId,
    docker: Option<&DockerEnvironmentSpec>,
    handle: &EnvironmentHandle,
) -> Result<(), String> {
    let probed = probe_provisioned_environment(state, env_id, handle).await?.with_sessions()?;
    // What gave no answer is unknown, not missing.
    if let Some(spec) = docker.filter(|_| probed.bag.unanswered().is_empty()) {
        if let Err(error) = verify_declared_agent_adapters(spec, &probed.registry) {
            warn!(environment = %env_id, %error, "a running environment seems to lack a declared agent adapter; it is taken up all the same");
        }
    }
    state
        .daemon
        .register_provisioned_environment(env_id.clone(), Arc::clone(handle), probed.bag, Some(probed.registry))
        .map_err(|error| format!("register environment {env_id}: {error}"))
}

/// Persist diagnostics before marking backing lost: dependency watchers may
/// immediately start teardown, and neither inspect nor cgroup evidence survives it.
/// Cloud liveness uses provider facts, including cap loss. A running sandbox this
/// daemon holds no handle to is adopted, never provisioned again. A sandbox
/// present but unhealthy is logged, never recorded: only its absence ends the launch.
async fn reconcile_cloud_environment(state: &Arc<ControllerRuntimeState>, environment: &EnvironmentRecord) -> Result<(), String> {
    let provider = state.provider_for_environment(&environment.name).await?;
    let id = EnvironmentId::new(&environment.name);
    let cached =
        state.provisioned_environments.lock().await.values().find(|active| active.handle.id() == &id).map(|active| active.handle.clone());
    let Some(cached) = cached else {
        state.unadopted.adopting(&environment.name);
        let adopted = match provider.inspect(&id).await {
            Ok(handle) => judge_cloud_environment(state, environment, handle, Held::No).await,
            Err(error) => Err(error),
        };
        match &adopted {
            Ok(()) => state.unadopted.settled(&environment.name),
            Err(error) => state.unadopted.failed(&environment.name, error.clone()),
        }
        return adopted;
    };
    judge_cloud_environment(state, environment, Some(cached), Held::Yes).await
}

/// What `looking` finds; none once `handle`'s provider reports its backing ended meanwhile, for which
/// nothing that waits on the vessel's agent need wait.
pub(super) async fn unless_ended<T>(handle: &dyn ProvisionedEnvironment, looking: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        biased;
        () = handle.ended() => None,
        found = looking => Some(found),
    }
}

/// What `handle`'s provider says of its backing, its agent waited for only while the backing runs.
pub(super) async fn observe(handle: &dyn ProvisionedEnvironment) -> ProviderObservation {
    match unless_ended(handle, handle.observe()).await {
        Some(observed) => observed,
        None => handle.observe().await,
    }
}

/// What `asking`, which asks something of the vessel of environment `env_ref`, comes to: failed at
/// once where that vessel has ended, or ends meanwhile.
pub(super) async fn asked_of<T>(
    state: &Arc<ControllerRuntimeState>,
    env_ref: &str,
    asking: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    if env_ref == state.host_direct_environment_name || state.ssh_host.contains_key(env_ref) {
        return asking.await;
    }
    match suspension::cached(state, env_ref).await {
        Some(handle) => {
            unless_ended(handle.as_ref(), asking).await.unwrap_or_else(|| Err(format!("the vessel of environment {env_ref} does not run")))
        }
        None => asking.await,
    }
}

/// Whether this daemon holds an environment's own handle, or only its provider's inventory of it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Yes,
    No,
}

/// Observes `handle` and acts on what its backing is: loses one that ended, and adopts one that
/// runs and is not `held`. One that ends as it is looked at fails the look: what told of its end
/// has it looked at again.
async fn judge_cloud_environment(
    state: &Arc<ControllerRuntimeState>,
    environment: &EnvironmentRecord,
    handle: Option<EnvironmentHandle>,
    held: Held,
) -> Result<(), String> {
    let id = EnvironmentId::new(&environment.name);
    let observed = match &handle {
        Some(handle) => Some(observe(handle.as_ref()).await),
        None => None,
    };
    if let Some(runtime) = observed.as_ref().and_then(|observed| observed.runtime.as_ref()) {
        record_environment_observation(state, &id, runtime).await?;
    }
    match handle.zip(observed.map(|observed| observed.state)) {
        // Suspended while its crew waits: a delivery resumes it.
        Some((handle, observed)) if is_suspended(state, handle.as_ref(), environment.power.as_ref(), &observed).await? => Ok(()),
        Some((handle, observed)) => match observed {
            ObservationState::Running => {
                let looking = async {
                    if held == Held::Yes {
                        // Nothing else watches its agent between uses; this look reconnects a link that dropped.
                        look_at_agent(state, &id, handle.as_ref()).await;
                        find_unanswered_tools(state, &id).await;
                    } else {
                        if let Err(error) = super::provider_path::adopt(state, environment).await {
                            state.agent_silent(&id, &error);
                            warn!(environment = %environment.name, %error, "environment adoption failed; will retry");
                            return Err(error);
                        }
                    }
                    Ok(())
                };
                unless_ended(handle.as_ref(), looking).await.unwrap_or_else(|| Err(ended_meanwhile(&id)))?;
                let health = handle.detect_readiness().await;
                let ready = matches!(health, flotilla_environment::environment::ProviderReadiness::Ready);
                let message = match health {
                    flotilla_environment::environment::ProviderReadiness::Unknown { reason } => Some(reason),
                    flotilla_environment::environment::ProviderReadiness::MissingTool { reason }
                    | flotilla_environment::environment::ProviderReadiness::MissingCredential { reason } => Some(reason),
                    flotilla_environment::environment::ProviderReadiness::Ready => handle.health_message(),
                };
                if !ready {
                    warn!(environment = %environment.name, detail = message.as_deref().unwrap_or_default(), "environment is unhealthy");
                }
                Ok(())
            }
            observed @ (ObservationState::Gone { .. } | ObservationState::Stopped { .. }) => {
                let ended = Ended::of(&observed).unwrap_or(Ended::Stopped);
                mark_lost_environment(state, &id, ended, &how_it_ended(state, &id, &observed)).await.map(|_| ())
            }
            ObservationState::Unknown { reason } => {
                // A drydock says so of a running vessel whose agent does not answer, for which launches
                // wait: each look counts towards telling a person.
                if held == Held::Yes {
                    let looking = look_at_agent(state, &id, handle.as_ref());
                    unless_ended(handle.as_ref(), looking).await.ok_or_else(|| ended_meanwhile(&id))?;
                }
                let message = format!("environment {id} observation unknown: {reason:?}");
                warn!(environment = %environment.name, %message, "environment liveness unknown; will retry");
                Err(message)
            }
        },
        None => mark_lost_environment(state, &id, Ended::Gone, &missing(state, &id)).await.map(|_| ()),
    }
}

fn ended_meanwhile(id: &EnvironmentId) -> String {
    format!("environment {id} ended as it was looked at; it is looked at again")
}

/// Records whether the agent of environment `id` answers `handle` now.
async fn look_at_agent(
    state: &ControllerRuntimeState,
    id: &EnvironmentId,
    handle: &dyn flotilla_environment::environment::ProvisionedEnvironment,
) {
    match handle.reach_agent().await {
        Ok(_) => state.agent_answers(id),
        Err(reason) => {
            state.agent_silent(id, &reason.to_string());
            warn!(environment = %id, %reason, "environment's agent does not answer; will retry");
        }
    }
}

/// What this home last observed of environment `env_id`'s runtime: once its backing goes, all that
/// is left of how it ended.
fn last_observed(state: &ControllerRuntimeState, env_id: &EnvironmentId) -> flotilla_protocol::EnvironmentRuntimeObservation {
    let reads = state.daemon.lifecycle_reads();
    let held = reads.environments().ok().and_then(|environments| environments.observations().get(env_id.as_str()));
    held.unwrap_or_default()
}

/// How environment `env_id`, now `ended`, came to: its termination where one was observed, which
/// names the cause, or else the cause its provider states and what is known beside it. A cause
/// nothing states is said to be unknown.
fn how_it_ended(state: &ControllerRuntimeState, env_id: &EnvironmentId, ended: &ObservationState) -> String {
    ending(env_id, ended, last_observed(state, env_id))
}

/// How environment `env_id`, now `ended`, came to, given what was `observed` of its runtime.
pub(super) fn ending(
    env_id: &EnvironmentId,
    ended: &ObservationState,
    observed: flotilla_protocol::EnvironmentRuntimeObservation,
) -> String {
    let (ended, cause) = match ended {
        ObservationState::Gone { cause } => (format!("environment {env_id} is gone"), cause.as_ref().map(|cause| format!("{cause:?}"))),
        ObservationState::Stopped { cause } => (relaunches::stopped(env_id.as_str()), cause.as_ref().map(|cause| format!("{cause:?}"))),
        ObservationState::Running | ObservationState::Unknown { .. } => (relaunches::stopped(env_id.as_str()), None),
    };
    let known = observed.ending();
    if observed.termination.is_none() && cause.is_none() && observed.out_of_memory == Some(true) {
        let known = known.unwrap_or_default();
        return format!("{ended}: {known}; its provider did not say whether that stopped it");
    }
    let cause = observed.termination.is_none().then(|| cause.unwrap_or_else(|| "cause unknown, its provider stated none".to_owned()));
    let why = cause.into_iter().chain(known).collect::<Vec<_>>().join("; ");
    format!("{ended}: {why}")
}

/// That environment `env_id`'s provider no longer holds it, with what is known of how it ended.
fn missing(state: &ControllerRuntimeState, env_id: &EnvironmentId) -> String {
    let ending = last_observed(state, env_id).ending().map(|ending| format!("; {ending}")).unwrap_or_default();
    format!("environment {env_id} is gone from its provider's inventory{ending}")
}

/// Records `observation` of environment `env_id` in this home's memory and, when it changed,
/// reports it as a metric: a runtime observation is the home's own, never replicated (#3108 Q2).
pub(super) async fn record_environment_observation(
    state: &ControllerRuntimeState,
    env_id: &EnvironmentId,
    observation: &flotilla_protocol::EnvironmentRuntimeObservation,
) -> Result<(), String> {
    let reads = state.daemon.lifecycle_reads();
    let environments = reads.environments()?;
    if let Some(observed) = environments.observations().observe(env_id.as_str(), observation) {
        tracing::info!(
            target: "flotilla::metrics",
            environment = %env_id,
            container = observed.container_id.as_deref().unwrap_or_default(),
            memory_usage_bytes = ?observed.memory_usage_bytes,
            terminated = observed.termination.is_some(),
            "environment runtime observed"
        );
    }
    Ok(())
}

/// Asks the provider now whether this home's environment `env_ref` still has its backing, for a
/// crew session about to start in it, or that could not start or disappeared there. One gone is
/// judged lost now, as the next provisioned-environments pass would judge it: its vessel is lost
/// and relaunched, and no session starts or ends in it meanwhile. The reason it is gone; none
/// while it runs or is kept, stopped, for what an ended crew left in it, for the host's own and SSH
/// host environments, or where nothing can tell.
pub(super) async fn backing_gone_now(state: &Arc<ControllerRuntimeState>, env_ref: &str) -> Option<String> {
    if env_ref == state.host_direct_environment_name || state.ssh_host.contains_key(env_ref) {
        return None;
    }
    let id = EnvironmentId::new(env_ref);
    let cached =
        state.provisioned_environments.lock().await.values().find(|active| active.handle.id() == &id).map(|active| active.handle.clone());
    let handle = match cached {
        Some(handle) => Some(handle),
        None => {
            let provider = state.provider_for_environment(env_ref).await.ok()?;
            provider.inspect(&id).await.ok()?
        }
    };
    let (ended, reason) = match handle {
        None => (Ended::Gone, missing(state, &id)),
        Some(handle) => {
            let before = recorded_power(state, env_ref).await.ok()?;
            let observed = observe(handle.as_ref()).await;
            if is_suspended(state, handle.as_ref(), before.as_ref(), &observed.state).await.ok()? {
                return None;
            }
            if let Some(runtime) = &observed.runtime {
                if let Err(error) = record_environment_observation(state, &id, runtime).await {
                    warn!(environment = %id, %error, "cannot record the environment's runtime observation");
                }
            }
            let terminated = observed.runtime.as_ref().is_some_and(|runtime| runtime.termination.is_some());
            if !terminated && matches!(observed.state, ObservationState::Running | ObservationState::Unknown { .. }) {
                return None;
            }
            (Ended::of(&observed.state).unwrap_or(Ended::Stopped), how_it_ended(state, &id, &observed.state))
        }
    };
    match mark_lost_environment(state, &id, ended, &reason).await {
        Ok(Judged::Kept) => return None,
        Ok(Judged::Ended) => {}
        Err(error) => {
            warn!(environment = %id, %error, "a crew session's environment is gone, but its loss is not recorded; the next pass judges it");
        }
    }
    Some(reason)
}

/// How environment `env_ref` came to stop, where its provider says now that it is stopped; none
/// where it runs or is gone, where nothing can tell, and for the host's own and SSH host environments.
async fn stopped_now(state: &Arc<ControllerRuntimeState>, env_ref: &str) -> Option<String> {
    if env_ref == state.host_direct_environment_name || state.ssh_host.contains_key(env_ref) {
        return None;
    }
    let handle = suspension::handle(state, env_ref).await.ok()??;
    let observed = observe(handle.as_ref()).await.state;
    (Ended::of(&observed) == Some(Ended::Stopped)).then(|| how_it_ended(state, handle.id(), &observed))
}

/// Why what a crew left in environment `env_ref` could not be removed, which failed with `error`: that
/// its vessel is stopped, where it is.
pub(super) async fn not_removed(state: &Arc<ControllerRuntimeState>, env_ref: &str, error: String) -> String {
    match stopped_now(state, env_ref).await {
        Some(stopped) => {
            state.removal_waits(env_ref);
            format!("{stopped}. Its files are kept. {NOT_LOOKED_AT}. ({error})")
        }
        None => error,
    }
}

/// How a backing that does not run was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ended {
    /// Its provider still holds it, and its files.
    Stopped,
    /// Its provider holds it no more.
    Gone,
}

impl Ended {
    /// None for one that runs, or of which that is not known.
    fn of(observed: &ObservationState) -> Option<Self> {
        match observed {
            ObservationState::Stopped { .. } => Some(Ended::Stopped),
            ObservationState::Gone { .. } => Some(Ended::Gone),
            ObservationState::Running | ObservationState::Unknown { .. } => None,
        }
    }
}

/// What became of an environment whose backing does not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Judged {
    /// It ends Lost, or ended or is being released already.
    Ended,
    /// It is stopped, and kept for what an ended crew left in it.
    Kept,
}

/// Why a crew's launch that failed in environment `env_ref` waits rather than fails: its backing is
/// gone, or its agent does not answer. A container being killed drops its connections before its
/// provider says it stopped, so a silent agent leaves the question to the next
/// provisioned-environments pass. None where the environment runs and answers.
pub(super) async fn gone_or_silent(state: &Arc<ControllerRuntimeState>, env_ref: &str) -> Option<String> {
    if let Some(gone) = backing_gone_now(state, env_ref).await {
        return Some(gone);
    }
    let id = EnvironmentId::new(env_ref);
    let handle = state
        .provisioned_environments
        .lock()
        .await
        .values()
        .find(|active| active.handle.id() == &id)
        .map(|active| active.handle.clone())?;
    match unless_ended(handle.as_ref(), handle.reach_agent()).await {
        Some(Ok(_)) => {}
        Some(Err(reason)) => state.agent_silent(&id, &reason.to_string()),
        None => return backing_gone_now(state, env_ref).await,
    }
    state.waits_for_agent(env_ref)
}

/// Ends environment `env_id` Lost, unless it only stopped and holds an ended crew's checkout, which may
/// hold work that exists nowhere else: no crew works on in another vessel, and once it runs again the
/// checkout's release saves that work, or asks a person about it. `message` is the positive fact that
/// says so: its provider answered that its backing `ended` so. A look that failed is no such fact.
pub(super) async fn mark_lost_environment(
    state: &Arc<ControllerRuntimeState>,
    env_id: &EnvironmentId,
    ended: Ended,
    message: &str,
) -> Result<Judged, String> {
    // The pass judged from its live read, made before it listed or probed the backing. Read
    // again now, after that evidence: an environment ended since, or whose vessel has ended so
    // its release is due or running, is its release's to end, and the backing it took down is
    // no loss. Its release starts only once its vessel has ended and no checkout is left in it, so
    // either still live here means the backing was gone before any teardown.
    match wanted(state, env_id).await? {
        Wanted::No => {
            debug!(environment = %env_id, cause = message, "backing gone while the environment is released; not judged");
            logs_end(state, env_id);
            return Ok(Judged::Ended);
        }
        Wanted::ForEndedCrew if ended == Ended::Stopped => {
            debug!(environment = %env_id, cause = message, "stopped with a checkout of an ended crew in it; kept");
            return Ok(Judged::Kept);
        }
        Wanted::ForEndedCrew | Wanted::Yes => {}
    }
    let registered_container = state.daemon.environment_manager().environment_container_name(env_id);
    state.daemon.remove_provisioned_environment(env_id);
    state.provisioned_environments.lock().await.retain(|_, active| active.handle.id() != env_id);
    state.forget_agent(env_id);
    logs_end(state, env_id);
    if let Some(container_id) = registered_container {
        state.provisioned_environments.lock().await.remove(&container_id);
    }
    // The checkouts launched in this environment, at any home, go with it.
    let reads = state.daemon.lifecycle_reads();
    let environment = env_id.as_str().to_owned();
    let launches =
        tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.checkouts()?.in_environment(&environment, None)))
            .await
            .map_err(|error| error.to_string())??;
    // One that does not read may have held work too: it is named by its path, or by its name where that
    // does not read either.
    let unread = launches.unreadable.into_iter().map(|launch| launch.texts.get("path").cloned().unwrap_or(launch.name));
    let mut held_paths: Vec<String> = flotilla_resources::checkout_records::latest_launches(launches.found)
        .into_values()
        .filter_map(|checkout| checkout.path().map(str::to_owned))
        .chain(unread)
        .collect();
    held_paths.sort();
    held_paths.dedup();
    let cause = message;
    let mut message = format!("lost, recoverable: {cause}; rehydration is not available yet (#2872)");
    if !held_paths.is_empty() {
        message = format!("{message}; it held checkout(s), with any work not pushed: {}", held_paths.join(", "));
    }
    // The Environment controller is the launch's single writer: it ends the launch Lost.
    state.observe_environment_backing(env_id.as_str(), Backing::Absent { reason: Some(cause.to_string()) }).await;
    warn!(environment = %env_id, %message, "provisioned environment backing is unavailable");
    Ok(Judged::Ended)
}

/// What ships the logs of environment `env_id`'s crews waits for nothing more of it.
fn logs_end(state: &ControllerRuntimeState, env_id: &EnvironmentId) {
    if let Some(logs) = state.session_logs.get() {
        logs.gone(env_id.as_str());
    }
}

/// Who still needs an environment.
enum Wanted {
    No,
    Yes,
    /// The release of a checkout in it that no crew works on: its convoy has ended, or its vessel launch
    /// closed, as a rolled crew's, and no look found it to hold nothing.
    ForEndedCrew,
}

/// Who needs this home's environment `env_id`: nobody once it ended, or its vessel did and it holds no
/// live checkout. Keyed reads of the environment, its vessel, its checkouts and their convoys.
async fn wanted(state: &ControllerRuntimeState, env_id: &EnvironmentId) -> Result<Wanted, String> {
    let reads = state.daemon.lifecycle_reads();
    let (name, left) = (env_id.as_str().to_owned(), Arc::clone(&state.left_behind));
    tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let Some(environment) = reads.environments()?.get(&name, None)? else { return Ok(Wanted::No) };
        if environment.reading.ended() {
            return Ok(Wanted::No);
        }
        let Some(vessel) = environment.vessel.as_deref() else { return Ok(Wanted::Yes) };
        let vessel = reads.vessels()?.get(vessel, None)?.map(|vessel| vessel.reading);
        let crewed = vessel.as_ref().is_some_and(|vessel| !vessel.ended());
        let closed = vessel.as_ref().is_some_and(relaunches::closed);
        let mut wanted = if crewed { Wanted::Yes } else { Wanted::No };
        for checkout in reads.checkouts()?.in_environment(&name, None)?.found {
            if checkout.reading.ended() {
                continue;
            }
            wanted = Wanted::Yes;
            let Some(CheckoutHolder::Convoy { name: convoy, home }) = &checkout.holder else { continue };
            // A convoy not held here is judged by its vessel.
            if convoy_reads::held_at(reads.as_ref(), convoy, home.as_deref())?.map_or(!crewed, |convoy| convoy.phase.is_terminal()) {
                return Ok(Wanted::ForEndedCrew);
            }
            if closed && checkout.reading.is_ready() && left.found(&checkout.name) != Some(Left::Nothing) {
                return Ok(Wanted::ForEndedCrew);
            }
        }
        Ok(wanted)
    }))
    .await
    .map_err(|error| format!("read environment {env_id} again: {error}"))?
}

// Allow the 60-second SSH/agent connect budget plus asset and credential setup.
pub(super) const ENVIRONMENT_ADOPTION_TIMEOUT: Duration = Duration::from_secs(120);
