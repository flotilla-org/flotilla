//! Launch-time delivery of a requester's bound account (#3907), and the two controllers that
//! follow bindings and provisions through their lifecycle (#3929).
//!
//! A crew whose item declares account access starts only in the explicit home its binding's
//! plan delivers: the vessel agent (or this daemon, on its own host) writes the bound
//! credential's material there, and the provision record notes what was delivered at this
//! place. A crew with no open binding is refused with the reason; nothing falls through to an
//! ambient login (#3907 contract 8).
//!
//! - The binding controller reconciles one convoy's requesters on the convoy's home: a convoy
//!   event reaches only that convoy, a binding event the convoy it names, and a grant or
//!   declaration event the convoys whose bindings use that credential and those still waiting
//!   for a binding. Only binding a requester is serialised against admission.
//! - The provision controller reconciles one provision at its place, on its binding's events.
//!   A withdrawal that fails is retried with backoff.
//!
//! Both read and write the account kinds through [`AccountRecords`], the engine's (#3824 layer 1),
//! and are woken by its changes.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use flotilla_agent::account_access::{AccountProvisioner, AccountProvisioners, EnvironmentKind};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_credentials::capture::{CapturedCredential, CapturedEgress, HeaderForm, InjectedHeader, PLACEHOLDER};
use flotilla_protocol::LifecycleReading;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provisioning::engine::controller::{homed_here, Policy, Runner, Trigger};
use flotilla_provisioning::engine::terminal_actuator::TerminalProvider;
use flotilla_resources::{
    account_access::{
        binding_name, material_generation, AccessName, AccountBindingSpec, AccountChange, AccountProvisionSpec, BindingRecord, Delivered,
        ProvisionPlan, ProvisionRecord,
    },
    ResourceError, ResourceObject, TerminalSession, TerminalSessionSource,
};
use flotilla_resources::{convoy_records::OpenLaunches, credential_records::CredentialChange};
use flotilla_schema::Identity;
use flotilla_schema::{Ref, Timestamp};
use futures::{stream::BoxStream, StreamExt};
use std::ops::ControlFlow;
use tokio_util::task::AbortOnDropHandle;

use super::state::ControllerRuntimeState;

/// What a launch needs to know about the requester and its place.
pub(super) struct AccountLaunch<'a> {
    pub namespace: &'a str,
    pub convoy: &'a str,
    pub role: &'a str,
    pub env_ref: &'a str,
    pub ssh_host: bool,
}

/// The environment kind a launch's place is.
async fn place_environment_kind(state: &ControllerRuntimeState, launch: &AccountLaunch<'_>) -> Result<EnvironmentKind, String> {
    if launch.ssh_host {
        return Ok(EnvironmentKind::SshHost);
    }
    if launch.env_ref == state.host_direct_environment_name {
        return Ok(EnvironmentKind::HostDirect);
    }
    let environment = state.environment(launch.env_ref).await?.map(|environment| environment.spec);
    EnvironmentKind::of_environment(environment.as_ref()).map_err(|reason| format!("environment `{}`: {reason}", launch.env_ref))
}

/// A requester's open binding, resolved for delivery at one place: its plan there and the
/// material it delivers. Refuses a requester with no open binding, or a place with no plan, with
/// the reason; nothing falls through to an ambient login (#3907 contract 8).
pub(super) struct BoundAccount {
    binding: BindingRecord,
    provisioner: Arc<dyn AccountProvisioner>,
    kind: EnvironmentKind,
    plan: ProvisionPlan,
    epoch: String,
    material: String,
}

impl BoundAccount {
    pub(super) async fn resolve(state: &ControllerRuntimeState, launch: &AccountLaunch<'_>, access: &AccessName) -> Result<Self, String> {
        let accounts = state.daemon.account_records();
        let Some(binding) = accounts.requester_binding(launch.namespace, launch.convoy, launch.role, access).await? else {
            return Err(format!(
                "crew `{}` has no account binding for `{access}`: its harness home is never left to an ambient login",
                launch.role
            ));
        };
        if let Some(reason) = binding.spec.state.value.reason() {
            return Err(format!("crew `{}` waits: {reason}; `flotilla convoy rebind` opens a new binding", launch.role));
        }
        let provisioner = AccountProvisioners::seeded()
            .for_access(access)
            .cloned()
            .ok_or_else(|| format!("no registered implementation supplies `{access}`"))?;
        let kind = place_environment_kind(state, launch).await?;
        // A replaced vessel on a kind with no plan refuses the requester there; the binding never
        // switches account to fit (#3882).
        let plan = provisioner
            .plan(kind)
            .map_err(|reason| format!("account binding `{}` cannot be provisioned at `{}`: {reason}", binding.name, launch.env_ref))?;
        let store = state.credential_store.as_ref().ok_or("host-local credential store unavailable for account delivery")?;
        let (declaration, material) = store.account_material(&binding.spec.credential.0).await?;
        Ok(Self { binding, provisioner, kind, plan, epoch: declaration.authorization_epoch.to_string(), material })
    }

    /// Content identity of what a delivery writes: the authorization epoch and material
    /// generation. Marked pending unless this place's provision records it delivered, so a
    /// copy the provision controller withdrew is never taken as landed.
    pub(super) async fn digest(&self, state: &ControllerRuntimeState, launch: &AccountLaunch<'_>) -> Result<String, String> {
        let generation = material_generation(&self.material);
        let record = provision_name(&self.binding.name, launch.env_ref);
        let delivered = state.daemon.account_records().provision(launch.namespace, &record).await?.is_some_and(|provision| {
            provision.spec.delivered.is_some_and(|delivered| delivered.epoch == self.epoch && delivered.generation == generation)
        });
        let digest = format!("{}/{generation}", self.epoch);
        Ok(if delivered { digest } else { format!("{digest}/pending") })
    }

    /// The session variables that point the harness at its durable `home` and at the material
    /// in the material directory `dir`.
    pub(super) fn environment(&self, home: &str, dir: &str) -> Vec<(String, String)> {
        self.provisioner.environment(home, dir)
    }

    /// Deliver the material into the material directory `dir` through `runner` and record the
    /// provision.
    pub(super) async fn deliver(
        &self,
        state: &ControllerRuntimeState,
        launch: &AccountLaunch<'_>,
        dir: &str,
        runner: &dyn CommandRunner,
    ) -> Result<(), String> {
        let accounts = state.daemon.account_records();
        let name = &self.binding.name;
        // The provision controller cannot withdraw this binding's copy here while it is delivered.
        let lock = state.account_delivery_lock(name);
        let _delivering = lock.lock().await;
        let record = provision_name(name, launch.env_ref);
        // A copy recorded elsewhere, such as inside the home before #4012, is removed before the
        // record moves to `dir`: a failed removal leaves the old location recorded, so the next
        // launch retries it and no copy is ever left that no record names.
        let previous = accounts.provision(launch.namespace, &record).await?.map(|provision| provision.spec.home).filter(|home| home != dir);
        if let Some(previous) = previous {
            self.provisioner.remove(&previous, runner).await?;
        }
        let mut provision = AccountProvisionSpec {
            binding: Ref::new(name.clone(), self.binding.home.clone()),
            place: launch.env_ref.to_string(),
            environment_kind: self.kind.as_str().to_string(),
            plan: self.plan.clone(),
            home: dir.to_string(),
            delivered: None,
        };
        // Record the place before writing material there, so a copy is never left without a
        // record the provision controller would withdraw. A relaunch keeps its existing record,
        // and with it the previous delivery, until this one succeeds.
        accounts.record_provision(launch.namespace, &record, launch.convoy, &provision, false).await?;
        let material = placed_material(state, launch.env_ref, &self.binding.spec.credential.0, &self.material).await?;
        self.provisioner.deliver(dir, material, runner).await?;
        provision.delivered = Some(Delivered {
            epoch: self.epoch.as_str().into(),
            generation: material_generation(&self.material).into(),
            at: delivered_at(state, &self.binding.spec),
        });
        accounts.record_provision(launch.namespace, &record, launch.convoy, &provision, true).await
    }
}

/// When a delivery under `binding` happened, on the runtime's clock, for the provision
/// controller's "delivered before the binding opened" check. Never earlier than the binding's
/// own opening, so clock skew between the binding's home and this place can never make a fresh
/// copy look stale. A rebind is noticed once its opening, on the home's clock, passes the last
/// delivery's recorded time; a home clock behind this place's delays that, and a new account's
/// material is still pushed as a new generation meanwhile.
fn delivered_at(state: &ControllerRuntimeState, binding: &AccountBindingSpec) -> Timestamp {
    Timestamp::from_datetime(&state.daemon.clock().now()).max(binding.opened_at)
}

/// What a place's copy of the account holds: its material, or in a captured vessel a placeholder,
/// while purser holds the material, bound to the vessel's client, and writes it on its requests.
/// A place whose Environment runs captured and is not captured yet, as after a restart before its
/// re-adoption, is refused: its copy waits for the capture rather than taking the material.
async fn placed_material<'a>(state: &ControllerRuntimeState, place: &str, credential: &str, material: &'a str) -> Result<&'a str, String> {
    let Some(purser) = state.purser.as_ref().filter(|purser| purser.captured(place)) else {
        let captured = state
            .environment(place)
            .await?
            .is_some_and(|environment| environment.spec.cloud_sandbox.as_ref().is_some_and(|cloud| cloud.capture.is_some()));
        return match captured {
            true => Err(format!("{place} runs captured and is not captured yet; its account is placed once it is")),
            false => Ok(material),
        };
    };
    let name = format!("claude-{credential}");
    let headers = vec![InjectedHeader { destination: "api.anthropic.com:443".into(), name: "authorization", form: HeaderForm::Bearer }];
    let credential = CapturedCredential { name: &name, shared: true, headers, material: material.trim() };
    purser.put(place, credential).await?;
    Ok(PLACEHOLDER)
}

/// Puts every account copy delivered at `place` back to its purser, once `place` is captured
/// again: a restart's re-adoption holds a fresh client, and nothing else would bind it the
/// account. The copies in the vessel already hold the placeholder.
pub(super) async fn recapture_accounts(state: &ControllerRuntimeState, place: &str) -> Result<(), String> {
    let Some(store) = state.credential_store.as_ref() else { return Ok(()) };
    let accounts = state.daemon.account_records();
    for provision in accounts.local_provisions(&state.namespace).await? {
        if provision.spec.place != place || provision.spec.delivered.is_none() {
            continue;
        }
        let lock = state.account_delivery_lock(&provision.spec.binding.name);
        let _delivering = lock.lock().await;
        let Some(binding) = accounts.binding(&state.namespace, &provision.spec.binding.name).await? else { continue };
        if !binding.spec.state.value.is_open() {
            continue;
        }
        let (_, material) = store.account_material(&binding.spec.credential.0).await?;
        placed_material(state, place, &binding.spec.credential.0, &material).await?;
    }
    Ok(())
}

/// One provision record per (binding, place).
fn provision_name(binding: &str, place: &str) -> String {
    format!("{binding}.{place}")
}

/// Reconciles one convoy's account bindings on the convoy's home.
/// Reconciles one provision at its place against its binding.
/// - A binding revoked, closed or archived: the delivered copy is deleted, the requester's harness
///   session's process is stopped, and the record removed.
/// - A binding not read here, and not archived, is not known to have ended: the provision is left
///   as it is, until the binding is read.
///   No launch can record a delivery meanwhile: launch refuses a binding that is not open.
/// - A binding reopened by a rebind since the delivery: the copy is deleted, the session
///   stopped so a fresh one starts, and the record's delivery cleared only at the version
///   withdrawn; a relaunch that recorded a new delivery first wins.
/// - A place whose environment is gone: the record is removed; its copies went with it.
/// - Otherwise a new material generation or epoch is pushed into the home (update mode push).
async fn reconcile_provision(state: &Arc<ControllerRuntimeState>, namespace: &str, name: &str) -> Result<(), String> {
    let accounts = state.daemon.account_records();
    // Read under the binding's lock: a launch may record a new delivery meanwhile.
    let Some(unlocked) = accounts.provision(namespace, name).await? else { return Ok(()) };
    let lock = state.account_delivery_lock(&unlocked.spec.binding.name);
    let _withdrawing = lock.lock().await;
    let Some(provision) = accounts.provision(namespace, name).await? else { return Ok(()) };
    let spec = &provision.spec;
    // A place that ended is gone: its environment is not launched again.
    if spec.place != state.host_direct_environment_name
        && state.environment(&spec.place).await?.is_none_or(|environment| environment.reading.ended())
    {
        return accounts.delete_provision(namespace, name).await;
    }
    let binding = accounts.binding(namespace, &spec.binding.name).await?;
    let provisioners = AccountProvisioners::seeded();
    match binding {
        Some(binding) if binding.spec.state.value.is_open() => {
            let superseded = spec.delivered.as_ref().is_some_and(|delivered| delivered.at < binding.spec.opened_at);
            if !superseded {
                return push_generation(state, namespace, &provision, &binding, &provisioners).await;
            }
            withdraw(state, namespace, spec, &provisioners).await?;
            let mut cleared = spec.clone();
            cleared.delivered = None;
            accounts.update_provision(namespace, &provision, &cleared).await.map(drop)
        }
        Some(_) => {
            withdraw(state, namespace, spec, &provisioners).await?;
            accounts.delete_provision(namespace, name).await
        }
        None if accounts.binding_archived(namespace, &spec.binding).await? => {
            withdraw(state, namespace, spec, &provisioners).await?;
            accounts.delete_provision(namespace, name).await
        }
        None => Ok(()),
    }
}

/// The requester's crew sessions at a place: those whose convoy, role and access name this
/// binding. Matching by the derived name, not by parsing it, holds whatever the names contain.
async fn requester_sessions(
    state: &ControllerRuntimeState,
    namespace: &str,
    binding: &BindingRecord,
    access: &AccessName,
    place: &str,
) -> Result<Vec<ResourceObject<TerminalSession>>, String> {
    let Some((convoy, role)) = flotilla_resources::account_access::requester_parts(&binding.spec.requester) else { return Ok(Vec::new()) };
    let sessions = state
        .daemon
        .resource_reads()
        .listed::<TerminalSession>()
        .local(namespace)
        .await
        .map_err(|error| format!("list terminal sessions: {error}"))?;
    let requester = binding_name(&convoy, &role, access);
    Ok(sessions
        .into_iter()
        .filter(|session| {
            session.spec.env_ref == place
                && matches!(
                    &session.spec.source,
                    TerminalSessionSource::Agent { context, .. }
                        if binding_name(&context.convoy, &session.spec.role, access) == requester
                )
        })
        .collect())
}

/// A runner that reaches the requester's home at a place.
async fn place_runner(
    state: &Arc<ControllerRuntimeState>,
    sessions: &[ResourceObject<TerminalSession>],
    place: &str,
) -> Result<Arc<dyn CommandRunner>, String> {
    let runtime = super::terminal::TerminalControllerRuntime { state: Arc::clone(state) };
    match sessions.first() {
        Some(session) => runtime.runner_for_spec((&session.spec).into()).await,
        None => runtime.runner_for_env(place),
    }
}

/// Delete the delivered copy and stop the requester's harness session at a place.
async fn withdraw(
    state: &Arc<ControllerRuntimeState>,
    namespace: &str,
    spec: &AccountProvisionSpec,
    provisioners: &AccountProvisioners,
) -> Result<(), String> {
    let implementation = provisioners
        .for_implementation(&spec.plan.implementation)
        .ok_or_else(|| format!("no registered implementation `{}` to remove its copy", spec.plan.implementation))?;
    let access = AccessName(implementation.access().to_string().into());
    let sessions = match state.daemon.account_records().binding(namespace, &spec.binding.name).await? {
        Some(binding) => requester_sessions(state, namespace, &binding, &access, &spec.place).await?,
        None => Vec::new(),
    };
    let runner = place_runner(state, &sessions, &spec.place).await?;
    implementation.remove(&spec.home, &*runner).await?;
    // Stopping a launch held here ends its process; the engine reads it ended at the next probe.
    let reads = state.daemon.lifecycle_reads();
    let terminals = reads.terminals()?;
    let runtime = super::terminal::TerminalControllerRuntime { state: Arc::clone(state) };
    for session in sessions {
        let Some(record) = terminals.get(&session.metadata.name, None)? else { continue };
        let Some(session_id) = record.session_id().map(str::to_owned) else { continue };
        if !matches!(record.reading, LifecycleReading::Ready { .. }) {
            continue;
        }
        TerminalProvider::kill(&runtime, &record, &session_id)
            .await
            .map_err(|error| format!("stop harness session `{}`: {error}", record.name))?;
    }
    Ok(())
}

/// Push a new material generation or epoch into the home (#3881 update mode push).
async fn push_generation(
    state: &Arc<ControllerRuntimeState>,
    namespace: &str,
    provision: &ProvisionRecord,
    binding: &BindingRecord,
    provisioners: &AccountProvisioners,
) -> Result<(), String> {
    let spec = &provision.spec;
    let Some(delivered) = &spec.delivered else { return Ok(()) };
    let store = state.credential_store.as_ref().ok_or("host-local credential store unavailable for account delivery")?;
    let (declaration, material) = store.account_material(&binding.spec.credential.0).await?;
    let generation = material_generation(&material);
    let epoch = declaration.authorization_epoch.to_string();
    if generation == delivered.generation && epoch == delivered.epoch {
        return Ok(());
    }
    let implementation = provisioners
        .for_implementation(&spec.plan.implementation)
        .ok_or_else(|| format!("no registered implementation `{}` to push its generation", spec.plan.implementation))?;
    let access = AccessName(implementation.access().to_string().into());
    let sessions = requester_sessions(state, namespace, binding, &access, &spec.place).await?;
    let runner = place_runner(state, &sessions, &spec.place).await?;
    let placed = placed_material(state, &spec.place, &binding.spec.credential.0, &material).await?;
    implementation.deliver(&spec.home, placed, &*runner).await?;
    let mut updated = spec.clone();
    updated.delivered = Some(Delivered { epoch: epoch.into(), generation: generation.into(), at: delivered_at(state, &binding.spec) });
    state
        .daemon
        .account_records()
        .update_provision(namespace, provision, &updated)
        .await
        .map(drop)
        .map_err(|error| format!("record pushed generation for `{}`: {error}", provision.name))
}

/// The AccountBinding controller (#4412): reconciles one convoy's requesters on the convoy's
/// home, on the engine's shared [`Runner`].
///
/// It never lists the kind and has no resync tick. A convoy's requesters are reconciled:
///
/// - at the start, and at a rescan of this home's log: each launch homed here that has not
///   retired;
/// - at a commit of its own launch here;
/// - when one of its bindings or provisions changes, at its home or a replica;
/// - when one of its requesters' AgentSessions holds a stop notice that states a reset (#4906), at
///   its home or a replica, to record that usage limit on the requester's binding;
/// - when a credential declaration or grant its bindings use changes, and, for any such change,
///   while it waits for a binding: an open launch here;
/// - after a failed pass, at a backoff that doubles from a second to a minute.
///
/// At most one pass of a convoy runs at a time: a wake during one passes it once more when it ends.
pub(super) struct BindingPolicy {
    daemon: Arc<InProcessDaemon>,
    namespace: String,
    home: Arc<flotilla_engine_convoys::convoys::Convoys>,
    failures: BTreeMap<String, u32>,
    again: BTreeSet<String>,
}

/// What one pass found.
type BindingPass = Result<(), String>;

impl BindingPolicy {
    pub(super) fn new(daemon: Arc<InProcessDaemon>, namespace: String) -> Self {
        let home = Arc::clone(daemon.engine_convoys());
        Self { daemon, namespace, home, failures: BTreeMap::new(), again: BTreeSet::new() }
    }

    pub(super) fn home(&self) -> &str {
        self.home.home()
    }

    fn pass(&mut self, runner: &mut Runner<BindingPass>, names: impl IntoIterator<Item = String>) {
        for name in names {
            if runner.flying(&name) {
                self.again.insert(name);
                continue;
            }
            runner.unschedule(&name);
            let (daemon, namespace, convoy) = (Arc::clone(&self.daemon), self.namespace.clone(), name.clone());
            let span = tracing::info_span!("engine_controller.pass", kind = "AccountBinding", name = %name);
            runner.spawn(
                &name,
                tracing::Instrument::instrument(
                    async move {
                        for (binding, change) in daemon.admission().reconcile_convoy_accounts(&namespace, &convoy).await? {
                            tracing::info!(%binding, ?change, "account binding changed");
                        }
                        Ok(())
                    },
                    span,
                ),
            );
        }
    }
}

#[async_trait::async_trait]
impl Policy for BindingPolicy {
    type Done = BindingPass;
    type Wake = Vec<String>;
    type Name = String;

    fn kind(&self) -> &'static str {
        "AccountBinding"
    }

    fn live(&self) -> Result<Vec<String>, String> {
        self.home.unretired_launches()
    }

    fn own(&self, identity: &Identity, home: &str) -> Option<String> {
        homed_here(identity, home)
    }

    async fn evaluate(&mut self, runner: &mut Runner<BindingPass>, touched: BTreeMap<String, Trigger>) {
        self.pass(runner, touched.into_keys());
    }

    async fn landed(&mut self, runner: &mut Runner<BindingPass>, name: String, pass: BindingPass) {
        match pass {
            Ok(()) => {
                self.failures.remove(&name);
            }
            Err(error) => {
                let failures = self.failures.entry(name.clone()).or_default();
                *failures += 1;
                tracing::warn!(convoy = %name, failures = *failures, %error, "account binding pass failed");
                let delay = RETRY_BASE.saturating_mul(1 << failures.saturating_sub(1).min(6)).min(RETRY_CAP);
                let at = runner.clock().now() + chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::MAX);
                runner.retry_at(&name, Timestamp::from_datetime(&at));
            }
        }
        if self.again.remove(&name) {
            self.pass(runner, [name]);
        }
    }

    async fn woken(&mut self, runner: &mut Runner<BindingPass>, names: Vec<String>) -> ControlFlow<()> {
        // Another home's convoy is its home's to bind.
        let held: Vec<String> = names.into_iter().filter(|name| !matches!(self.home.launch(name), Ok(None))).collect();
        self.pass(runner, held);
        ControlFlow::Continue(())
    }
}

/// The convoys the account kinds' and the credentials' changes reach, from outside the log: a
/// binding's or provision's convoy; for a credential declaration or grant, the convoys whose
/// bindings use the credentials it names and the open launches here still waiting for a binding,
/// as they are when it comes. A failure to read the changes ends the stream, and the controller
/// with it, for the supervisor to start again.
pub(super) fn binding_wakes(daemon: Arc<InProcessDaemon>, namespace: String) -> BoxStream<'static, Vec<String>> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(flotilla_store::load_metrics::inherit(async move {
        let accounts = daemon.account_records();
        let credentials = daemon.credential_records();
        let (account_changes, credential_changes) = match (accounts.changes(&namespace).await, credentials.changes().await) {
            (Ok(account_changes), Ok(credential_changes)) => (account_changes, credential_changes),
            (Err(error), _) | (_, Err(error)) => {
                tracing::warn!(%error, "the account binding wakes could not follow their changes");
                return;
            }
        };
        let events = futures::stream::select(
            account_changes.map(|change| {
                change.map(|change| match change {
                    AccountChange::Binding { convoy, .. } | AccountChange::Provision { convoy, .. } => BindingEvent::Convoy(convoy),
                    // The convoy's binding pass records the limit its requester reported (#4906).
                    AccountChange::Limit { convoy, .. } => BindingEvent::Convoy(Some(convoy)),
                })
            }),
            credential_changes.map(|change| {
                change.map(|change| {
                    BindingEvent::Credentials(match change {
                        CredentialChange::Spec { name, .. } => vec![name],
                        CredentialChange::Grant { spec } => spec.credentials.into_iter().collect(),
                    })
                })
            }),
        );
        let mut events = std::pin::pin!(events);
        let mut open = OpenLaunches::default();
        while let Some(event) = events.next().await {
            let convoys = match event {
                Ok(BindingEvent::Convoy(convoy)) => convoy.into_iter().collect(),
                Ok(BindingEvent::Credentials(credentials)) => {
                    match credential_convoys(&daemon, &namespace, &credentials, &mut open).await {
                        Ok(convoys) => convoys,
                        // Its convoys are unknown: the controller starts again and passes every launch.
                        Err(error) => {
                            tracing::warn!(%error, "a credential change's convoys could not be read");
                            return;
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "the account binding wakes lost their changes");
                    return;
                }
            };
            if sender.send(convoys).is_err() {
                return;
            }
        }
    }));
    // The task runs while the stream is held.
    futures::stream::unfold((receiver, AbortOnDropHandle::new(task)), |(mut receiver, task)| async move {
        receiver.recv().await.map(|convoys| (convoys, (receiver, task)))
    })
    .boxed()
}

/// What an account or credential change names.
enum BindingEvent {
    Convoy(Option<String>),
    Credentials(Vec<String>),
}

/// The convoys whose bindings use `credentials`, and the open launches here with no binding.
async fn credential_convoys(
    daemon: &InProcessDaemon,
    namespace: &str,
    credentials: &[String],
    open: &mut OpenLaunches,
) -> Result<Vec<String>, String> {
    let (mut convoys, bound) = daemon.account_records().bound_convoys(namespace, credentials).await?;
    let reads = daemon.lifecycle_reads();
    let held = std::mem::take(open);
    let (held, launches) = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
        let mut held = held;
        let launches = reads.convoys().and_then(|convoys| held.read(convoys));
        (held, launches)
    }))
    .await
    .map_err(|error| error.to_string())?;
    *open = held;
    convoys.extend(launches?.into_iter().filter(|convoy| !bound.contains(convoy)));
    Ok(convoys.into_iter().collect())
}

/// The first retry delay of a provision whose reconcile failed, doubling to [`RETRY_CAP`].
const RETRY_BASE: Duration = Duration::from_secs(1);
const RETRY_CAP: Duration = Duration::from_secs(60);
/// Failed reconciles of one provision before it is left until it or its binding changes.
const RETRY_LIMIT: u32 = 10;

/// The provision controller: reconciles every provision at this place at start, each one again
/// when it or its binding changes, and a failed one again with backoff, up to [`RETRY_LIMIT`]
/// tries; a change starts its count again. A failure to read the changes ends the run, for the
/// supervisor to restart it.
pub(super) async fn run_provision_controller(state: Arc<ControllerRuntimeState>, namespace: String) -> Result<(), ResourceError> {
    let accounts = state.daemon.account_records();
    let mut changes = accounts.changes(&namespace).await.map_err(ResourceError::other)?;
    let mut retries: BTreeMap<String, (u32, tokio::time::Instant)> = BTreeMap::new();
    let mut failures: BTreeMap<String, u32> = BTreeMap::new();
    // The changes stream opened first, so nothing changed since is missed by this list.
    let mut due: BTreeSet<String> =
        accounts.local_provisions(&namespace).await.map_err(ResourceError::other)?.into_iter().map(|provision| provision.name).collect();
    loop {
        let now = tokio::time::Instant::now();
        let ready: Vec<String> = retries.iter().filter(|(_, (_, at))| *at <= now).map(|(name, _)| name.clone()).collect();
        for name in ready {
            retries.remove(&name);
            due.insert(name);
        }
        for name in std::mem::take(&mut due) {
            match reconcile_provision(&state, &namespace, &name).await {
                Ok(()) => {
                    failures.remove(&name);
                }
                Err(error) => {
                    let failed = failures.entry(name.clone()).or_insert(0);
                    *failed += 1;
                    if *failed >= RETRY_LIMIT {
                        tracing::error!(provision = %name, %error, failures = *failed, "account provision reconcile failed; left until it changes");
                        continue;
                    }
                    let delay = RETRY_BASE.saturating_mul(1 << (*failed).min(6)).min(RETRY_CAP);
                    tracing::warn!(provision = %name, %error, failures = *failed, "account provision reconcile failed; retrying");
                    retries.insert(name, (*failed, tokio::time::Instant::now() + delay));
                }
            }
        }
        let wake = retries.values().map(|(_, at)| *at).min();
        tokio::select! {
            change = changes.next() => match change {
                Some(Ok(AccountChange::Provision { name, .. })) => {
                    failures.remove(&name);
                    due.insert(name);
                }
                Some(Ok(AccountChange::Binding { name, .. })) => {
                    for provision in accounts.binding_provisions(&namespace, &[name], true).await.map_err(ResourceError::other)? {
                        failures.remove(&provision.name);
                        due.insert(provision.name);
                    }
                }
                // A reported limit changes no provision.
                Some(Ok(AccountChange::Limit { .. })) => {}
                Some(Err(error)) => return Err(ResourceError::other(error)),
                None => return Err(ResourceError::other("account changes closed")),
            },
            () = async { match wake { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => {}
        }
    }
}

/// Reconcile every provision here, as the provision controller would; tests drive it directly.
#[cfg(test)]
pub(super) async fn reconcile_place_provisions(state: &Arc<ControllerRuntimeState>, namespace: &str) -> Result<(), String> {
    for provision in state.daemon.account_records().local_provisions(namespace).await? {
        reconcile_provision(state, namespace, &provision.name).await?;
    }
    Ok(())
}
