//! The access layer's per-access status (#3964 contract 4): one [`AccessDelivery`] per
//! (access, place), holding the home, each need's mechanism and digest, and the retry
//! state of a delivery that failed. `convoy explain` reads it; launch honours its retry.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use flotilla_engine_store::store::StoreError;
use flotilla_engine_store::views::Found;
use flotilla_provider_runtime::{ChannelLabel, CommandRunner};
use flotilla_provisioning::{
    engine::{
        access_deliveries::{AccessDeliveries, HeldDelivery},
        controller::{Actuator, Backing, Holding, ProviderFailure, Usability},
        plain_controlled::PlainLifecycle,
        reads::{ReadError, Reading, StoreReads},
    },
    stored::environment::Environment,
};
use flotilla_resources::{
    access_delivery::{convoy_of_access, record_name, DeliveredNeed, DeliveryMechanism, DeliveryRetry},
    account_access::{requester_convoy_dir, REQUESTER_HOME_DIR, REQUESTER_MATERIAL_DIR},
    attentions::Reclaiming,
    convoy_reads::{self, ConvoyRead},
    AccessDeliverySpec,
};
use flotilla_schema::{read::EngineRead, Identity, Kind, KindCode, Timestamp};
use flotilla_state_machines::{
    machines::convoy::{Convoy as EngineConvoy, ConvoyLabel, ConvoySpec},
    Cause, CauseCategory, Resource as EngineResource,
};
use flotilla_vessel_delivery::{Access, Action, FetchBy, Liveness, Mechanism, Plan};

use super::super::{account_access::AccountLaunch, state::ControllerRuntimeState};

/// The longest diagnostic a retry keeps; the full error is in the launch's own log.
const ERROR_LIMIT: usize = 1024;
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(60);
/// How a permanent failure's diagnostic begins, so `convoy explain` and launch say why
/// no retry is due.
const PERMANENT: &str = "permanent, not retried: ";

/// One access's status at one place, as launch read it before delivering.
pub(in crate::runtime) struct AccessStatus {
    deliveries: AccessDeliveries,
    name: String,
    identity: AccessDeliverySpec,
    existing: Option<HeldDelivery>,
}

impl AccessStatus {
    pub(in crate::runtime) async fn read(
        state: &ControllerRuntimeState,
        launch: &AccountLaunch<'_>,
        access: &str,
        harness: &str,
    ) -> Result<Self, String> {
        let deliveries = state.access_deliveries();
        let name = record_name(access, launch.env_ref);
        let existing = deliveries.get(&name)?;
        let identity = AccessDeliverySpec {
            access: access.to_string().into(),
            place: launch.env_ref.to_string().into(),
            harness: harness.to_string().into(),
            home: existing.as_ref().map(|existing| existing.spec.home.clone()).unwrap_or_default(),
            needs: existing.as_ref().map(|existing| existing.spec.needs.clone()).unwrap_or_default(),
            retry: None,
        };
        Ok(Self { deliveries, name, identity, existing })
    }

    /// Refuse a delivery before its recorded retry is due.
    pub(in crate::runtime) fn due(&self, state: &ControllerRuntimeState) -> Result<(), String> {
        let now = Timestamp::from_datetime(&state.daemon.clock().now());
        match self.existing.as_ref().and_then(|existing| existing.spec.retry.as_ref()) {
            Some(retry) if retry.next_at > now => Err(format!(
                "access `{}` delivery retries after attempt {} failed at `{}`: {}",
                self.identity.access, retry.attempts, retry.need, retry.error
            )),
            _ => Ok(()),
        }
    }

    /// Record what landed: each need's mechanism and digest, keeping when an unchanged need
    /// first landed, and clear any retry.
    pub(in crate::runtime) async fn delivered(&self, state: &ControllerRuntimeState, plan: &Plan, home: &str) -> Result<(), String> {
        let now = Timestamp::from_datetime(&state.daemon.clock().now());
        let needs = plan
            .steps
            .iter()
            .map(|step| {
                let digest = step.digest.as_str().to_string();
                let previous = self.identity.needs.get(step.need.as_str()).filter(|previous| previous.digest == digest);
                let at = match (step.action, previous) {
                    (Action::Keep, Some(previous)) => previous.at,
                    _ => now,
                };
                (step.need.as_str().into(), DeliveredNeed { mechanism: delivery_mechanism(step.mechanism), digest: digest.into(), at })
            })
            .collect();
        self.write(state, AccessDeliverySpec { home: home.into(), needs, retry: None, ..self.identity.clone() }).await
    }

    /// Record a failed delivery: the need it failed at, a bounded diagnostic and when the
    /// next attempt is due. A permanent failure, such as an authority refusal or a policy
    /// violation, is never due again: launch stops retrying until the record is removed.
    /// What landed before stays recorded.
    pub(in crate::runtime) async fn failed(
        &self,
        state: &ControllerRuntimeState,
        need: String,
        error: &str,
        permanent: bool,
    ) -> Result<(), String> {
        let now = state.daemon.clock().now();
        let attempts = self.existing.as_ref().and_then(|existing| existing.spec.retry.as_ref()).map_or(0, |retry| retry.attempts) + 1;
        let (next_at, error) = if permanent {
            (Timestamp::MAX, bounded(&format!("{PERMANENT}{error}")))
        } else {
            (Timestamp::from_datetime(&(now + retry_delay(attempts))), bounded(error))
        };
        let retry = DeliveryRetry { need: need.into(), attempts, error: error.into(), next_at };
        self.write(state, AccessDeliverySpec { retry: Some(retry), ..self.identity.clone() }).await
    }

    async fn write(&self, state: &ControllerRuntimeState, spec: AccessDeliverySpec) -> Result<(), String> {
        if self.existing.as_ref().is_some_and(|existing| existing.spec == spec) {
            return Ok(());
        }
        let now = Timestamp::from_datetime(&state.daemon.clock().now());
        self.deliveries.write(&self.name, self.existing.as_ref().map(|existing| existing.version), &spec, now).map(drop)
    }
}

/// Record a push of `need` outside a launch into the home `record` names (#4037): the
/// digest that landed, or the retry a failure leaves. Answers when that retry falls due, unless
/// the push has failed `limit` times in a row.
pub(in crate::runtime) async fn record_push(
    state: &ControllerRuntimeState,
    record: &HeldDelivery,
    need: &str,
    digest: &str,
    pushed: Result<(), String>,
    limit: u32,
) -> Result<Option<Timestamp>, String> {
    let now = state.daemon.clock().now();
    let mut spec = record.spec.clone();
    spec.retry = match pushed {
        Ok(()) => {
            if let Some(landed) = spec.needs.get_mut(need) {
                landed.digest = digest.to_string().into();
                landed.at = Timestamp::from_datetime(&now);
            }
            // A launch's retry for another need stays recorded.
            record.spec.retry.clone().filter(|retry| retry.need != need)
        }
        Err(error) => {
            let attempts = record.spec.retry.as_ref().filter(|retry| retry.need == need).map_or(0, |retry| retry.attempts) + 1;
            let next_at = Timestamp::from_datetime(&(now + retry_delay(attempts)));
            Some(DeliveryRetry { need: need.to_string().into(), attempts, error: bounded(&error).into(), next_at })
        }
    };
    state.access_deliveries().write(&record.name, Some(record.version), &spec, Timestamp::from_datetime(&now))?;
    Ok(spec.retry.filter(|retry| retry.need == need && retry.attempts < limit).map(|retry| retry.next_at))
}

fn delivery_mechanism(mechanism: Mechanism) -> DeliveryMechanism {
    match mechanism {
        Mechanism::HostPath { access: Access::ReadOnly, liveness: Liveness::Live } => DeliveryMechanism::HostPathReadOnlyLive,
        Mechanism::HostPath { access: Access::ReadOnly, liveness: Liveness::Snapshot } => DeliveryMechanism::HostPathReadOnlySnapshot,
        Mechanism::HostPath { access: Access::ReadWrite, liveness: Liveness::Live } => DeliveryMechanism::HostPathReadWriteLive,
        Mechanism::HostPath { access: Access::ReadWrite, liveness: Liveness::Snapshot } => DeliveryMechanism::HostPathReadWriteSnapshot,
        Mechanism::AgentFetch { by: FetchBy::Url } => DeliveryMechanism::AgentFetchUrl,
        Mechanism::AgentFetch { by: FetchBy::Digest } => DeliveryMechanism::AgentFetchDigest,
        Mechanism::AgentPush => DeliveryMechanism::AgentPush,
    }
}

/// Doubling from a second, at most a minute apart.
fn retry_delay(attempts: u32) -> Duration {
    FIRST_RETRY.saturating_mul(1 << attempts.saturating_sub(1).min(6)).min(LAST_RETRY)
}

fn bounded(error: &str) -> String {
    match error.char_indices().nth(ERROR_LIMIT) {
        Some((end, _)) => format!("{}…", &error[..end]),
        None => error.to_string(),
    }
}

/// What ends a delivery, as the store holds its place and its convoy now.
#[derive(Debug, Default)]
struct Ending {
    place_gone: bool,
    convoy_gone: bool,
    /// Why it is held: its place or its convoy is not found here.
    unresolved: Vec<String>,
    /// The records of its place and its convoy, whose commits look at it again.
    followed: Vec<Identity>,
}

impl Ending {
    /// Holds the delivery on `what`, which is not found, or was not read as `error` says: looked at
    /// again when the record that did not read is written, or one `here` is.
    fn hold_on(&mut self, error: Option<StoreError>, what: String, here: Identity) {
        let Some(error) = error else {
            self.unresolved.push(format!("{what} is not found"));
            self.followed.push(here);
            return;
        };
        self.unresolved.push(format!("{what} is not read: {error}"));
        self.followed.push(match error {
            StoreError::Unreadable { identity, .. } => *identity,
            StoreError::Read(flotilla_schema::ReadError::Unreadable { record, .. }) => record,
            _ => here,
        });
    }

    fn ended(&self) -> bool {
        self.place_gone || self.convoy_gone
    }
}

/// The record of kind `K` named `name`: this home's, else the first other home's. Refused while
/// one that is unreadable may be it.
fn find<K: Kind + Send + Sync + 'static>(read: &Reading, name: &str, home: &str) -> Result<Option<Found<K>>, StoreError> {
    let named = read.views().named::<K>(name)?.resolving(home)?;
    let here = named.iter().position(|found| *found.home == *home);
    Ok(named.into_iter().nth(here.unwrap_or(0)))
}

/// The home and state of the convoy `name`: this home's copy, else the first other home's. Refused
/// where its state, or without one here that of any other, does not read.
fn convoy_state(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<(String, ConvoyLabel)>, flotilla_schema::ReadError> {
    if let Some(convoy) = read.get::<ConvoySpec>(name, home)? {
        return Ok(Some((home.to_owned(), convoy.get(ConvoySpec::STATE)?)));
    }
    let mut first = None;
    for convoy in read.named::<ConvoySpec>(name)? {
        let convoy = convoy?;
        let state = convoy.get(ConvoySpec::STATE)?;
        first.get_or_insert_with(|| (convoy.home().to_owned(), state));
    }
    Ok(first)
}

/// Judges `delivery` against its place and its convoy, as `read` holds them. A place that ended is
/// gone: its environment is not launched again. A convoy that ended is gone too: a launch is ended,
/// never deleted, and holds no access. Not finding either is no record that it ended, nor is one that does not read: the delivery
/// is held, and its requester state stays. Imported ended convoys rely on the start pass (#3108
/// ruling (x)): one held only by an access delivery the old fleet had not yet removed retires once
/// this removes it.
fn ending(read: &Reading, delivery: &AccessDeliverySpec, home: &str, host_direct: &str) -> Ending {
    let environment = <EngineResource<Environment> as Kind>::CODE;
    let convoy_code = <EngineResource<EngineConvoy> as Kind>::CODE;
    let mut ending = Ending::default();
    let place = &delivery.place;
    // The host-direct place never ends.
    if place != host_direct {
        match find::<EngineResource<Environment>>(read, place, home) {
            Ok(Some(found)) => {
                ending.place_gone = !found.value.state().live();
                ending.followed.push(Identity { kind: environment, name: found.name, home: found.home.to_string() });
            }
            missing => {
                let here = Identity { kind: environment, name: place.to_string(), home: home.to_owned() };
                ending.hold_on(missing.err(), format!("its place `{place}`"), here);
            }
        }
    }
    if let Some(convoy) = convoy_of_access(&delivery.access) {
        match convoy_state(&read.views().in_place(), &convoy, home).map_err(StoreError::from) {
            Ok(Some((held_at, state))) => {
                ending.convoy_gone = state != ConvoyLabel::Open;
                ending.followed.push(Identity { kind: convoy_code, name: convoy.clone(), home: held_at });
            }
            missing => {
                let here = Identity { kind: convoy_code, name: convoy.clone(), home: home.to_owned() };
                ending.hold_on(missing.err(), format!("its convoy `{convoy}`"), here);
            }
        }
    }
    ending
}

/// AccessDelivery's actuator on the engine [`Controller`] (#3964, #4415): a record is released,
/// and so removed, once its place or its convoy is recorded as ended; the home went with the place,
/// and the access ended with the convoy. Its holders are its place's Environment and its convoy,
/// whose commits look at it again, as its own do. An SSH host's requester state goes with a
/// convoy's end; a failure keeps the record, retried at the injected clock's backoff.
///
/// [`Controller`]: flotilla_provisioning::engine::controller::Controller
pub(in crate::runtime) struct AccessDeliveryActuator {
    state: Arc<ControllerRuntimeState>,
    reads: StoreReads,
    home: String,
    /// Each record held because its place or convoy cannot be found, by name, with the reason
    /// last logged: a hold is logged when it begins or its reason changes, not at every pass.
    held: Mutex<BTreeMap<String, String>>,
}

impl AccessDeliveryActuator {
    pub(in crate::runtime) fn new(state: Arc<ControllerRuntimeState>) -> Self {
        let service = state.daemon.decided_store();
        let home = service.home().to_owned();
        Self { state, reads: StoreReads::new(service.store()), home, held: Mutex::default() }
    }

    /// How `delivery` stands against its place and its convoy now.
    fn ending(&self, delivery: &AccessDeliverySpec) -> Result<Ending, String> {
        self.reads
            .read(|read| Ok(ending(read, delivery, &self.home, &self.state.host_direct_environment_name)))
            .map_err(|error| error.to_string())
    }

    /// Removes the requester state of `delivery`'s convoy from its SSH host once the convoy has
    /// ended. With the place gone too the host is no longer ours to drive, so nothing is removed.
    async fn release_requester_state(&self, delivery: &AccessDeliverySpec) -> Result<(), String> {
        let ending = self.ending(delivery)?;
        if !ending.convoy_gone || ending.place_gone {
            return Ok(());
        }
        let place = &delivery.place;
        match (convoy_of_access(&delivery.access), self.state.ssh_host.get(place.as_str())) {
            (Some(convoy), Some(profile)) => remove_requester_state(profile.runner.as_ref(), &convoy).await,
            (convoy, None) => {
                tracing::debug!(%place, ?convoy, "no SSH host profile for the place; requester state not removed");
                Ok(())
            }
            (None, Some(_)) => Ok(()),
        }
    }

    /// Notes `name` held for `reason`, or no longer held with none; a hold is logged when it
    /// begins or its reason changes.
    fn hold(&self, name: &str, reason: Option<String>) {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        match reason {
            Some(reason) if held.get(name) != Some(&reason) => {
                tracing::warn!(delivery = %name, %reason, "access delivery held: not retired, requester state kept");
                held.insert(name.to_owned(), reason);
            }
            Some(_) => {}
            None => {
                held.remove(name);
            }
        }
    }
}

#[async_trait]
impl Actuator<PlainLifecycle<AccessDeliverySpec>> for AccessDeliveryActuator {
    /// A record held is its own backing.
    async fn observe(&self, name: &str, _: &AccessDeliverySpec) -> Result<Backing, Cause> {
        Ok(Backing::Present { identity: name.to_owned() })
    }

    /// Never asked: a record is realised as soon as launch writes it.
    async fn realise(&self, name: &str, _: &AccessDeliverySpec) -> Result<String, ProviderFailure> {
        Ok(name.to_owned())
    }

    async fn release(&self, name: &str, delivery: &AccessDeliverySpec, _: Option<&str>) -> Result<(), Cause> {
        self.hold(name, None);
        self.release_requester_state(delivery).await.map_err(|error| Cause::new(CauseCategory::External, error))
    }

    fn followed(&self) -> Vec<KindCode> {
        vec![<EngineResource<Environment> as Kind>::CODE, <EngineResource<EngineConvoy> as Kind>::CODE]
    }

    /// Its holders are its only inputs.
    fn dependencies(&self, _: &AccessDeliverySpec) -> Vec<Identity> {
        Vec::new()
    }

    fn holder(&self, read: &Reading, name: &str, delivery: &AccessDeliverySpec) -> Result<Holding, ReadError> {
        let ending = ending(read, delivery, &self.home, &self.state.host_direct_environment_name);
        let ended = ending.ended();
        self.hold(name, (!ended && !ending.unresolved.is_empty()).then(|| ending.unresolved.join("; ")));
        Ok(Holding { ended, records: ending.followed })
    }

    fn told_about(&self, _: &Reading, _: &str, delivery: &AccessDeliverySpec) -> Result<Option<(String, Reclaiming)>, ReadError> {
        Ok(convoy_of_access(&delivery.access).map(|convoy| (convoy, Reclaiming::Convoy)))
    }

    /// Nothing waits: a record is never tried.
    fn usability(&self, _: &Reading, _: &AccessDeliverySpec) -> Result<Vec<Usability>, ReadError> {
        Ok(Vec::new())
    }
}

/// Remove every requester directory of `convoy` from a host: its material (credential-bearing,
/// under the runtime base), its home (under the durable base), and the homes a runtime base held
/// before #4012. Missing paths are not errors; read-only content is made writable first (#4070).
async fn remove_requester_state(runner: &dyn CommandRunner, convoy: &str) -> Result<(), String> {
    let fallback = Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE);
    let runtime = runner.writable_config_base(None, fallback).await?;
    let durable = flotilla_environment::environment::runner::home_base(runner).await?;
    let paths = [
        requester_convoy_dir(&runtime, REQUESTER_MATERIAL_DIR, convoy),
        requester_convoy_dir(&durable, REQUESTER_HOME_DIR, convoy),
        requester_convoy_dir(&runtime, REQUESTER_HOME_DIR, convoy),
    ];
    let mut args = vec!["-c", REMOVE_TREES, "flotilla-requester-remove"];
    let paths = paths.iter().map(|path| path.display().to_string()).collect::<Vec<_>>();
    args.extend(paths.iter().map(String::as_str));
    runner
        .run("sh", &args, Path::new("/"), &ChannelLabel::Default)
        .await
        .map(drop)
        .map_err(|error| format!("remove requester state of convoy `{convoy}`: {error}"))
}

/// How often each SSH host is looked at for requester state no access serves: the provider edge.
pub(in crate::runtime) const REQUESTER_ORPHAN_SWEEP_INTERVAL: Duration = Duration::from_secs(600);

/// Removes from each SSH host the requester state of every convoy that has ended here and that no
/// live access delivery of that host serves: what a release could not remove. A host whose state
/// cannot be listed is left for the next pass. The failures, as errors.
pub(in crate::runtime) async fn sweep_requester_orphans(state: &ControllerRuntimeState) -> Vec<String> {
    if state.ssh_host.every().is_empty() {
        return Vec::new();
    }
    let reads = state.daemon.lifecycle_reads();
    let listed = reads.convoys().and_then(|convoys| convoy_reads::of(reads.as_ref(), convoys.at(convoys.home())?));
    let ended = match listed {
        Ok(listed) => listed.convoys.into_iter().filter(ConvoyRead::is_over).map(|convoy| convoy.launch.name).collect::<Vec<_>>(),
        Err(error) => return vec![format!("list convoys: {error}")],
    };
    let served = match state.access_deliveries().here() {
        Ok(here) => here
            .into_iter()
            .filter_map(|delivery| convoy_of_access(&delivery.spec.access).map(|convoy| (delivery.spec.place.clone(), convoy)))
            .collect::<BTreeSet<_>>(),
        Err(error) => return vec![format!("read access deliveries: {error}")],
    };
    let mut errors = Vec::new();
    for profile in state.ssh_host.every() {
        let place = profile.environment_id.as_str();
        let runner = profile.runner.as_ref();
        let present = match requester_convoy_dirs(runner).await {
            Ok(present) => present,
            Err(error) => {
                errors.push(format!("list requester state on {place}: {error}"));
                continue;
            }
        };
        for convoy in ended.iter().filter(|convoy| !served.contains(&(place.into(), (*convoy).clone()))) {
            let name = requester_convoy_dir(Path::new("/"), REQUESTER_HOME_DIR, convoy);
            if !name.file_name().is_some_and(|name| present.contains(&name.to_string_lossy().into_owned())) {
                continue;
            }
            tracing::warn!(%place, %convoy, "reclaiming an ended convoy's requester state");
            if let Err(error) = remove_requester_state(runner, convoy).await {
                errors.push(error);
            }
        }
    }
    errors
}

/// The names of the convoy directories of requester state on a host, in each tree it keeps them.
async fn requester_convoy_dirs(runner: &dyn CommandRunner) -> Result<BTreeSet<String>, String> {
    let fallback = Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE);
    let runtime = runner.writable_config_base(None, fallback).await?;
    let durable = flotilla_environment::environment::runner::home_base(runner).await?;
    let parents =
        [(runtime.clone(), REQUESTER_MATERIAL_DIR), (durable, REQUESTER_HOME_DIR), (runtime, REQUESTER_HOME_DIR)].map(|(base, tree)| {
            requester_convoy_dir(&base, tree, "convoy").parent().map(|parent| parent.display().to_string()).unwrap_or_default()
        });
    let mut args = vec!["-c", LIST_TREES, "flotilla-requester-list"];
    args.extend(parents.iter().map(String::as_str));
    let listed = runner.run("sh", &args, Path::new("/"), &ChannelLabel::Default).await?;
    Ok(listed.lines().filter(|line| !line.is_empty()).map(str::to_owned).collect())
}

/// Each argument is a directory whose entries are listed, one a line; a missing one lists none.
const LIST_TREES: &str = r#"for path in "$@"; do
  [ -d "$path" ] || continue
  ls -1A -- "$path" || exit 1
done"#;

/// Each argument is a directory to remove; a read-only tree is made writable first.
const REMOVE_TREES: &str = r#"for path in "$@"; do
  case "$path" in /?*) ;; *) echo "refusing $path" >&2; exit 1;; esac
  [ -e "$path" ] || [ -L "$path" ] || continue
  chmod -R u+rwX -- "$path" 2>/dev/null || true
  rm -rf -- "$path" || exit 1
done"#;

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#3964): every mechanism the planner can choose is stored as one whose
    // `convoy explain` spelling is the vocabulary's own, so the record names what ran.
    #[test]
    fn stored_mechanisms_read_as_the_vocabulary_names_them() {
        let mut mechanisms =
            vec![Mechanism::AgentFetch { by: FetchBy::Url }, Mechanism::AgentFetch { by: FetchBy::Digest }, Mechanism::AgentPush];
        for access in [Access::ReadOnly, Access::ReadWrite] {
            for liveness in [Liveness::Live, Liveness::Snapshot] {
                mechanisms.push(Mechanism::HostPath { access, liveness });
            }
        }
        for mechanism in mechanisms {
            assert_eq!(delivery_mechanism(mechanism).label(), mechanism.to_string());
        }
    }
}
