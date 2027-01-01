//! The Checkout controller's host work (#3108): the daemon's [`CheckoutProvider`], making,
//! inspecting and removing checkouts in this host's environments through the routing checkout
//! runtime; its [`HolderInputs`], read from the holder Convoy as the old checkout reconciler
//! read them at a checkout's creation; and this host's checkout inspector, which answers gates'
//! inspection requests.

use std::sync::Arc;

use async_trait::async_trait;
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_discovery::observation_credentials::GithubReader;
use flotilla_engine_messages::roles;
use flotilla_inbox::Pending;
use flotilla_projections::ports::LifecycleReads;
use flotilla_protocol::RepositoryKey;
use flotilla_provisioning::{
    checkout_runtime::{CheckoutRemoval, CheckoutRemovalOutcome, PreparedCheckout, RemovalOwner},
    engine::checkout_actuator::{
        Against, BranchLookupError, BranchValidation, CheckoutActuator, CheckoutInputs, CheckoutProvider, FreshClone, HolderInputs,
        LeftBehind,
    },
};
use flotilla_resources::{
    checkout_integration::convoy_change_request_id,
    checkout_records::{CheckoutHolder, Inspection},
    convoy_reads, crew_sessions,
    environment_records::EnvironmentRecord,
    lifecycle_reads::{record_codes, RecordSet},
    relaunches,
    unreadable::{self, refused_by},
    vessel_reads, CheckoutSpec, CloneCredentials, Forge, LandedEvidence, RepositorySpec,
};
use flotilla_state_machines::machines::message::{MessageBody, RequestBody};
use flotilla_store::kind_ports::KindQueried;
use flotilla_vcs::{
    checkout_integration::RecordedAssociation,
    vcs::{CheckoutMaterialisationError, LocalCloneRequest},
};

use futures::StreamExt;
use tracing::{debug, error, info, warn};

use super::{
    environments::{asked_of, not_removed},
    ports::{finish_clone_delivery, unauthorised_clone, RoutingCheckoutRuntime},
    role_consumer::{Handled, RoleRequests},
    tasks::{environments_named, pass_on_changes, told},
};

/// This host's checkout work for the engine's Checkout controller.
pub(super) struct EngineCheckoutProvider {
    pub(super) routing: RoutingCheckoutRuntime,
}

#[async_trait]
impl CheckoutProvider for EngineCheckoutProvider {
    fn waits_for(&self, environment: &str) -> Option<String> {
        let registered = self.routing.state.daemon.resolve_environment_ref(environment).is_some();
        if !registered {
            return Some(format!("environment {environment} is not registered on this host yet"));
        }
        self.routing.state.waits_for_agent(environment)
    }

    async fn gone_or_silent(&self, environment: &str) -> Option<String> {
        super::environments::gone_or_silent(&self.routing.state, environment).await
    }

    async fn path_exists(&self, environment: &str, path: &str) -> Result<Option<bool>, String> {
        self.routing.checkout_path_exists_in(environment, path).await
    }

    async fn create_worktree(
        &self,
        environment: &str,
        clone_path: &str,
        branch: &str,
        base: Option<&str>,
        target: &str,
        reason: &str,
    ) -> Result<PreparedCheckout, CheckoutMaterialisationError> {
        self.routing.create_worktree_in(environment, clone_path, branch, base, target, reason).await
    }

    async fn continue_worktree(
        &self,
        environment: &str,
        clone_path: &str,
        branch: &str,
        target: &str,
        reason: &str,
    ) -> Result<PreparedCheckout, CheckoutMaterialisationError> {
        let vcs = self.routing.runtime_for(environment, clone_path).await?.vcs(clone_path)?;
        let continued = vcs.continue_checkout(branch, target, reason).await?;
        Ok(PreparedCheckout { commit: continued.commit, branch_provenance: continued.provenance })
    }

    async fn create_fresh_clone(&self, environment: &str, clone: FreshClone<'_>) -> Result<PreparedCheckout, String> {
        if !clone.continuing {
            return self
                .routing
                .create_fresh_clone_in(environment, clone.url, clone.branch, clone.base, clone.target, clone.credentials)
                .await;
        }
        let (vcs, delivery) = self.routing.fresh_clone_vcs(environment, clone.url, clone.target, clone.credentials).await?;
        let continued = vcs.continue_fresh_clone(clone.url, clone.branch, clone.target).await;
        finish_clone_delivery(delivery, clone.target).await;
        let continued = continued.map_err(|error| unauthorised_clone(clone.url, clone.credentials, error))?;
        Ok(PreparedCheckout { commit: continued.commit, branch_provenance: continued.provenance })
    }

    async fn create_local_clone(
        &self,
        environment: &str,
        request: LocalCloneRequest<'_>,
    ) -> Result<(PreparedCheckout, Option<String>), String> {
        self.routing.create_local_clone_in(environment, request).await
    }

    async fn inspect(&self, environment: &str, path: &str, spec: &CheckoutSpec, against: Against<'_>) -> Result<Inspection, String> {
        let association = RecordedAssociation {
            change_request_id: against.change_request,
            complete: against.change_request_searched || against.change_request.is_some(),
            observe_remote_ref: against.remote,
        };
        let held = against.held.and_then(|held| held.landed_evidence.as_ref()).map(|landed| LandedEvidence {
            change_request_id: landed.change_request.to_string(),
            merged_at: landed.merged_at.map(|at| at.to_rfc3339()),
            target_ref: landed.target_ref.clone(),
            checkout_head_in_merged_head: landed.head_in_merged_head,
        });
        let runtime = match spec {
            CheckoutSpec::FreshClone(clone) if clone.source_clone_ref.is_some() => self.routing.vessel_owned_runtime(environment)?,
            _ => self.routing.runtime_for(environment, path).await?,
        };
        let runtime = match against.repository_url.and_then(|url| RepositorySpec::remote(url).ok()?.forge().cloned()) {
            Some(forge) => match self.routing.state.daemon.github_reader(&forge.service_url, &forge.repository).await? {
                GithubReader::Credential(reader) => runtime.with_github(reader.runner(), forge.repository.clone()),
                GithubReader::HostLogin => runtime,
            },
            None => runtime,
        };
        let status = runtime.inspect_at(path, spec, against.repository_url, association, held.as_ref()).await?;
        Ok(Inspection::of_status(&status))
    }

    async fn remove(&self, environment: &str, removal: &CheckoutRemoval, owner: &RemovalOwner) -> Result<CheckoutRemovalOutcome, String> {
        match asked_of(&self.routing.state, environment, self.routing.remove_checkout_in(environment, removal, owner)).await {
            Ok(removed) => Ok(removed),
            Err(error) => Err(not_removed(&self.routing.state, environment, error).await),
        }
    }

    async fn holds_unsaved(&self, environment: &str, path: &str, owner: &RemovalOwner) -> Result<bool, String> {
        asked_of(&self.routing.state, environment, self.routing.clone_holds_unsaved_in(environment, path, owner)).await
    }

    async fn protect(&self, environment: &str, clone_path: &str, target: &str, reason: &str) -> Result<(), String> {
        self.routing.protect_worktree_in(environment, clone_path, target, reason).await
    }
}

/// A new branch is validated against the change requests this host's forge observer finds from
/// the repository's own branch of that name (#3108); a fork's branch of the same name never counts.
pub(super) struct ForgeBranchValidation {
    pub(super) daemon: Arc<InProcessDaemon>,
}

#[async_trait]
impl BranchValidation for ForgeBranchValidation {
    async fn validate_new_branch(
        &self,
        repository: &str,
        branch: &str,
        continuing: bool,
        asking: &str,
    ) -> Result<Option<String>, BranchLookupError> {
        self.daemon.validate_new_branch(&RepositoryKey(repository.to_owned()), branch, continuing, asking).await
    }

    async fn looked_up_elsewhere(&self, repository: &str, home: &str) {
        self.daemon.change_requests_observed_elsewhere(&RepositoryKey(repository.to_owned()), home).await
    }
}

/// A checkout's inputs from its holder convoy: whether it continues the
/// repository's branch, the repository's URL, the change request bound to or found for its
/// branch, and, for a fresh clone, the credential grants of the vessel whose environment it is
/// cloned into, from the convoy's frozen requirement.
pub(super) struct ConvoyHolderInputs {
    pub(super) forges: Arc<dyn KindQueried<Forge>>,
    pub(super) namespace: String,
    pub(super) lifecycle_reads: Arc<dyn LifecycleReads>,
}

impl ConvoyHolderInputs {
    /// The grants of the vessel whose environment `environment` is, that cover `spec`'s repository.
    async fn credentials(&self, environment: &str, spec: &CheckoutSpec) -> Result<CloneCredentials, String> {
        let reads = Arc::clone(&self.lifecycle_reads);
        let name = environment.to_owned();
        let record = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.environments()?.get(&name, None)))
            .await
            .map_err(|error| format!("read environment {environment}: {error}"))??;
        let Some(vessel) = record.and_then(|record| record.vessel) else { return Ok(CloneCredentials::default()) };
        let requirement = vessel_reads::requirement(self.lifecycle_reads.as_ref(), &vessel)?;
        Ok(CloneCredentials::for_repository(
            spec.repo_ref(),
            &requirement.credential_refs,
            &requirement.credential_scopes,
            &requirement.credential_permissions,
        ))
    }
}

#[async_trait]
impl HolderInputs for ConvoyHolderInputs {
    async fn inputs(&self, holder: Option<&CheckoutHolder>, spec: &CheckoutSpec) -> Result<CheckoutInputs, String> {
        let Some(CheckoutHolder::Convoy(launch)) = holder else { return Ok(CheckoutInputs::default()) };
        // The holder is a launch (`<launch_of>#<n>`).
        let owner = Some(flotilla_resources::checkout_records::launched(launch).to_owned());
        // A holder with no record supplies nothing but its name.
        let Some(convoy) = convoy_reads::get(self.lifecycle_reads.as_ref(), launch)? else {
            return Ok(CheckoutInputs { owner, ..CheckoutInputs::default() });
        };
        // The Forges its repositories, its change request or a subject it carries could name.
        let forges = flotilla_store::forges_named_by(&*self.forges, &self.namespace, &(&convoy.launch.admission, &convoy.launch.subjects))
            .await
            .map_err(|error| format!("read forges: {error}"))?;
        let repo_ref = spec.repo_ref();
        let credentials = match spec {
            CheckoutSpec::FreshClone(fresh) => self.credentials(&fresh.env_ref, spec).await?,
            CheckoutSpec::Worktree(_) | CheckoutSpec::Observed(_) => CloneCredentials::default(),
        };
        Ok(CheckoutInputs {
            continuing: convoy.launch.admission.as_ref().and_then(|admission| admission.continuation.as_ref()) == Some(repo_ref),
            credentials,
            owner,
            repository_url: convoy
                .launch
                .repositories()
                .iter()
                .find(|repository| repository.repo_ref == *repo_ref)
                .map(|repository| repository.url.clone()),
            change_request: convoy_change_request_id(&convoy, repo_ref, &forges),
            change_request_searched: convoy.notes.branch_subject_scan_at.is_some(),
        })
    }
}

/// Rechecks this home's checkout launches as the refresh's discovered checkouts change (#3108): a
/// checkout discovered at a launch's path, changed there, or no longer discovered there, names that
/// launch to the Checkout controller, which observes it again.
pub(super) async fn recheck_on_discovered_refresh(state: Arc<super::state::ControllerRuntimeState>) {
    let discovered = state.daemon.discovered_checkouts();
    // Subscribed before the first read, so a refresh between the two is not missed.
    let mut changes = discovered.changes();
    let mut known = discovered_by_name(&discovered);
    loop {
        match changes.recv().await {
            // A lagged receiver missed some changes; the difference from what it knew covers them.
            Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        }
        let now = discovered_by_name(&discovered);
        let mut paths = std::collections::BTreeSet::new();
        for (name, spec) in known.iter().chain(&now) {
            if known.get(name) != now.get(name) {
                paths.insert(spec.path.clone());
            }
        }
        known = now;
        for path in paths {
            if !recheck_launches(&state, Some(&path)).await {
                return;
            }
        }
    }
}

/// Names the checkout launches in each environment this daemon takes up to the Checkout controller,
/// or whose agent answers again, which could neither make nor observe them before.
pub(super) async fn recheck_on_take_up(
    state: Arc<super::state::ControllerRuntimeState>,
    mut taken_up: tokio::sync::broadcast::Receiver<flotilla_protocol::EnvironmentId>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        let environment = match taken_up.recv().await {
            Ok(environment) => environment,
            Err(RecvError::Lagged(_)) => {
                // Which it missed is not known: every launch, whichever they are in.
                if !recheck_launches(&state, None).await {
                    return;
                }
                continue;
            }
            Err(RecvError::Closed) => return,
        };
        let reads = state.daemon.lifecycle_reads();
        let within = environment.clone();
        let held =
            tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.checkouts()?.in_environment(within.as_str(), None)))
                .await
                .map_err(|error| error.to_string())
                .and_then(|held| held);
        let held = match held {
            Ok(held) => held,
            Err(error) => {
                warn!(%environment, %error, "the checkouts in an environment taken up could not be read for a recheck");
                continue;
            }
        };
        // The controller reads one that does not decode at its next entry, not before.
        for unread in &held.unreadable {
            warn!(%environment, checkout = %unread, "a checkout in an environment taken up is not rechecked");
        }
        for launch in held.found.into_iter().filter(|checkout| !checkout.reading.ended()) {
            if state.checkout_rechecks.send(launch.name).await.is_err() {
                return;
            }
        }
    }
}

fn discovered_by_name(
    discovered: &flotilla_resources::discovered_checkouts::DiscoveredCheckouts,
) -> std::collections::BTreeMap<String, flotilla_resources::ObservedCheckoutSpec> {
    discovered.all().into_iter().map(|checkout| (checkout.name, checkout.spec)).collect()
}

/// Names this home's ready launches at `path` (every launch that has not ended when `None`) to the Checkout
/// controller; false once the controller has stopped.
async fn recheck_launches(state: &super::state::ControllerRuntimeState, path: Option<&str>) -> bool {
    let reads = state.daemon.lifecycle_reads();
    let here = match tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.checkouts()?.here()))
        .await
        .map_err(|error| error.to_string())
        .and_then(|here| here)
    {
        Ok(here) => here,
        Err(error) => {
            warn!(%error, "checkouts here could not be read for a recheck");
            return true;
        }
    };
    let launches = flotilla_resources::checkout_records::latest_launches(here)
        .into_values()
        .filter(|checkout| match path {
            Some(path) => checkout.reading.is_ready() && checkout.ready_path() == Some(path),
            None => !checkout.reading.ended(),
        })
        .map(|checkout| checkout.name);
    for launch in launches {
        if state.checkout_rechecks.send(launch).await.is_err() {
            return false;
        }
    }
    true
}

/// Looks at what each crew left in a vessel here whose launch closed while its convoy goes on, as a
/// rolled crew's, once none of its sessions is left to write there and while the vessel can still be
/// asked: once it stops, nothing can look inside. Each is looked at once.
pub(super) async fn look_at_what_crews_left<P: CheckoutProvider>(
    state: Arc<super::state::ControllerRuntimeState>,
    actuator: Arc<CheckoutActuator<P>>,
) {
    let reads = state.daemon.lifecycle_reads();
    let changes = (|| {
        let vessels = told(reads.vessels()?.changes(), |_| true);
        let checkouts = told(reads.checkouts()?.changes(), |_| true);
        let vessels = futures::stream::select(vessels, checkouts);
        Ok::<_, String>(futures::stream::select(vessels, crew_sessions::changes(&*reads)?.map(drop)))
    })();
    let changes = match changes {
        Ok(changes) => changes,
        Err(error) => {
            error!(%error, "this host's vessels cannot be read; what crews leave in them is not looked at");
            return;
        }
    };
    let answering = environments_named([state.environments_taken_up.subscribe(), state.agents_returned.subscribe()]).map(drop);
    let changes = futures::stream::select(changes, answering).ready_chunks(64);
    pass_on_changes("looking at what crews left", changes, || async {
        let (reads, left) = (Arc::clone(&reads), Arc::clone(&state.left_behind));
        let unseen = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || unseen_left(&*reads, &left)))
            .await
            .map_err(|error| format!("read what crews left: {error}"))??;
        let mut failed = Ok(());
        for launch in unseen {
            if let Err(error) = actuator.look_at_left(&launch).await {
                failed = Err(error);
            }
        }
        failed
    })
    .await;
}

/// The checkouts that crews left in this home's vessels that no look has found anything of yet. A vessel
/// whose records this build cannot read is passed over until its next change: nothing here makes them read.
fn unseen_left(reads: &dyn LifecycleReads, left: &LeftBehind) -> Result<Vec<String>, String> {
    let kinds = record_codes(reads, &[RecordSet::Vessels, RecordSet::Checkouts, RecordSet::CrewSessions]);
    let mut unseen = Vec::new();
    for environment in reads.environments()?.live_readable()?.into_iter().filter(|environment| environment.reading.is_ready()) {
        match unseen_in(reads, left, &environment) {
            Ok(held) => unseen.extend(held),
            Err(error) if refused_by(reads, &kinds, &error).is_some() => {
                debug!(environment = %environment.name, %error, "what a crew left is not looked at while a record does not read");
            }
            Err(error) => return Err(error),
        }
    }
    Ok(unseen)
}

/// Those of them in `environment`; none while a session of its crew's is left there.
fn unseen_in(reads: &dyn LifecycleReads, left: &LeftBehind, environment: &EnvironmentRecord) -> Result<Vec<String>, String> {
    let Some(vessel) = environment.vessel.as_deref() else { return Ok(Vec::new()) };
    if !reads.vessels()?.get(vessel, None)?.is_some_and(|vessel| relaunches::closed(&vessel.reading)) {
        return Ok(Vec::new());
    }
    let held = reads.checkouts()?.in_environment(&environment.name, None)?.found;
    let held = held.into_iter().filter(|checkout| checkout.reading.is_ready() && left.found(&checkout.name).is_none());
    let held = held.map(|checkout| checkout.name).collect::<Vec<_>>();
    if held.is_empty() || crew_sessions::launches_in(reads, &environment.name)?.iter().any(|session| !session.reading().ended()) {
        return Ok(Vec::new());
    }
    // A session that does not read may still run.
    unreadable::none(unreadable::sessions_in(reads, Some(&environment.name))?)?;
    Ok(held)
}

/// What an inspection request asks of this host: checkout `checkout` inspected afresh, its
/// branch's remote ref read when `remote`, and the inspection recorded on its latest launch. The
/// launch inspected, or `None` when no launch of it is realised here.
#[async_trait]
pub(super) trait RequestedInspection: Send + Sync {
    async fn inspect(&self, checkout: &str, remote: bool) -> Result<Option<String>, String>;
}

#[async_trait]
impl<P: CheckoutProvider> RequestedInspection for CheckoutActuator<P> {
    async fn inspect(&self, checkout: &str, remote: bool) -> Result<Option<String>, String> {
        self.inspect_on_request(checkout, remote).await
    }
}

/// This host's checkout inspector (#3108), served on its role's inbox
/// (`host:<h>/role:checkout-inspector`): the subject checkout (`host:<h>/checkout:<name>`) is
/// inspected and recorded, then the request takes the inspector's receipt, which its asker reads
/// as its answer.
pub(super) struct CheckoutInspector {
    pub(super) inspection: Arc<dyn RequestedInspection>,
}

#[async_trait]
impl RoleRequests for CheckoutInspector {
    fn role(&self) -> &'static str {
        roles::CHECKOUT_INSPECTOR
    }

    fn inbox(&self, home: &str) -> Result<Address, String> {
        roles::checkout_inspector(home)
    }

    /// A request for no checkout realised here is answered too: there is nothing newer to record,
    /// and its asker reads the checkout's record as it stands. A failed inspection is answered as
    /// well, since it is recorded as failing on the launch where it could be.
    async fn handle(&self, item: &Pending, home: &str) -> Handled {
        let subject = item.spec.references.iter().find(|reference| reference.subject).map(|reference| &reference.address);
        let asked = match (item.spec.body.value(), subject) {
            (MessageBody::Request(RequestBody::CheckoutInspection { remote }), Some(subject))
                if subject.get(AddressKind::Host) == Some(home) =>
            {
                subject.get(AddressKind::Checkout).map(|checkout| (checkout.to_owned(), *remote))
            }
            _ => None,
        };
        let inspected = match &asked {
            Some((checkout, remote)) => self.inspection.inspect(checkout, *remote).await,
            None => Ok(None),
        };
        match &inspected {
            Ok(Some(launch)) => debug!(message_name = %item.message, %launch, "checkout inspected for a gate"),
            Ok(None) => info!(
                target: "flotilla::checkout",
                event = "CheckoutInspectionUnheld",
                message_name = %item.message,
                host = home,
                subject = ?subject.map(Address::as_str),
                "an inspection request names no checkout realised here; it is answered with nothing recorded"
            ),
            Err(error) => warn!(message_name = %item.message, %error, "a gate's checkout inspection failed"),
        }
        Handled::Answered
    }
}

/// This host's forge observer (#3108), served on its role's inbox
/// (`host:<h>/role:forge-observer`): a ChangeRequestBranch request about a repository is looked
/// up with that repository's change request provider and what is found is recorded on the change
/// request's record, then the request takes the observer's receipt. A lookup that fails drops the
/// request, so branch validation fails rather than reading an absence nobody observed.
pub(super) struct ForgeObserver {
    pub(super) daemon: Arc<InProcessDaemon>,
}

#[async_trait]
impl RoleRequests for ForgeObserver {
    fn role(&self) -> &'static str {
        roles::FORGE_OBSERVER
    }

    fn inbox(&self, home: &str) -> Result<Address, String> {
        roles::forge_observer(home)
    }

    async fn handle(&self, item: &Pending, _home: &str) -> Handled {
        let subject = item.spec.references.iter().find(|reference| reference.subject).map(|reference| &reference.address);
        let (MessageBody::Request(RequestBody::ChangeRequestBranch { branch }), Some(repository)) = (item.spec.body.value(), subject)
        else {
            return Handled::Failed("the forge observer answers only a branch request about a repository".into());
        };
        match self.daemon.observe_change_request_branch(repository, branch).await {
            Ok(()) => {
                debug!(message_name = %item.message, %repository, %branch, "branch looked up for validation");
                Handled::Answered
            }
            Err(error) => Handled::Failed(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use flotilla_inbox::InboxBackend;
    use flotilla_provisioning_testkit::EngineReads;
    use flotilla_schema::Frozen;
    use flotilla_state_machines::machines::message::{MessageReference, MessageSpec, Relation};

    use super::*;
    use flotilla_engine_messages::{MessagePrimitives, RequestAnswer};
    use flotilla_engine_messages_testkit::{designate_fleet, EngineMessagesHome};

    const NAMESPACE: &str = "flotilla";
    const HOME: &str = "home-a";

    /// The home's engine and its Message path over the same store, the fleet designated so the
    /// system roles resolve.
    async fn home() -> (EngineReads, EngineMessagesHome) {
        let engine = EngineReads::open_in(HOME, NAMESPACE);
        designate_fleet(&engine, NAMESPACE).await;
        let messages = EngineMessagesHome::over(Arc::clone(&engine.service), NAMESPACE, &engine);
        (engine, messages)
    }

    /// The checkouts asked about, and the launch each is realised under.
    #[derive(Default)]
    struct Realised {
        asked: Mutex<Vec<(String, bool)>>,
    }

    #[async_trait]
    impl RequestedInspection for Realised {
        async fn inspect(&self, checkout: &str, remote: bool) -> Result<Option<String>, String> {
            self.asked.lock().expect("asked").push((checkout.to_owned(), remote));
            Ok((checkout == "feature").then(|| format!("{checkout}#1")))
        }
    }

    async fn request(primitives: &MessagePrimitives, checkout: &str) -> String {
        let roles = primitives.roles(NAMESPACE).await.expect("roles");
        let mut spec = MessageSpec::new(
            roles.address("teardown").expect("declared"),
            roles::checkout_inspector(HOME).expect("inspector inbox"),
            Relation::System,
            Frozen::new(MessageBody::Request(RequestBody::CheckoutInspection { remote: true })).expect("body"),
        );
        let subject = format!("host:{HOME}/checkout:{checkout}").parse::<Address>().expect("subject");
        spec.references.push(MessageReference { address: subject, revision: "1".into(), subject: true });
        primitives.inbox().enqueue(spec).await.expect("enqueued")
    }

    async fn answered(primitives: &MessagePrimitives, message: &str) {
        for _ in 0..200 {
            if matches!(primitives.request_answer(message).await.expect("answer"), RequestAnswer::Answered { .. }) {
                return;
            }
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("{message} was not answered");
    }

    /// A message to an inbox nobody serves, which wakes every inbox watch at the home.
    async fn unrelated(primitives: &MessagePrimitives) -> String {
        let roles = primitives.roles(NAMESPACE).await.expect("roles");
        let spec = MessageSpec::new(
            roles.address("teardown").expect("declared"),
            format!("host:{HOME}/role:unrelated").parse::<Address>().expect("inbox"),
            Relation::System,
            Frozen::new(MessageBody::Request(RequestBody::CheckoutInspection { remote: false })).expect("body"),
        );
        primitives.inbox().enqueue(spec).await.expect("enqueued")
    }

    /// Expires every idle inbox watch at the home, as an archive's expunge does: a message is
    /// admitted and read, then deleted and expunged behind the watches' backs, so the log no longer
    /// bridges their cursors; the next admission wakes them onto the gap.
    async fn expire_watches(primitives: &MessagePrimitives) {
        use flotilla_schema::{Kind, NewChange, Timestamp};
        use flotilla_state_machines::machines::message::Message;
        let gone = unrelated(primitives).await;
        settle().await;
        {
            let handle = primitives.service().store();
            let mut store = handle.lock().expect("store");
            let mut write = store.write().expect("write");
            let id = write.resolve(flotilla_state_machines::Resource::<Message>::CODE, &gone, HOME).expect("resolve").expect("held");
            let current = write.load::<flotilla_state_machines::Resource<Message>>(id).expect("load").expect("present");
            let origin = NewChange::new("archive", Timestamp::from_datetime(&flotilla_resources::clock::now()));
            write.delete::<flotilla_state_machines::Resource<Message>>(current.stamp(), &origin).expect("delete");
            write.expunge::<flotilla_state_machines::Resource<Message>>(id, &origin).expect("expunge");
            write.commit().expect("commit");
        }
        unrelated(primitives).await;
        settle().await;
    }

    /// Lets every task that can run, run.
    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    // Behaviour (#4800): a role's inbox watch that the log can no longer bridge, as an archive's
    // expunge makes it, is opened again and the inbox read afresh: however often it expires with
    // no request between, the role answers the next request.
    #[tokio::test(start_paused = true)]
    async fn the_inspector_answers_after_its_inbox_watch_expires_again_and_again() {
        let (_engine, messages) = home().await;
        let primitives = Arc::clone(messages.primitives());
        let inspector = Arc::new(CheckoutInspector { inspection: Arc::new(Realised::default()) as _ });
        tokio::spawn(super::super::role_consumer::serve_role(Arc::clone(&primitives), inspector));
        let first = request(&primitives, "feature").await;
        answered(&primitives, &first).await;
        for _ in 0..5 {
            expire_watches(&primitives).await;
        }
        let inbox = roles::checkout_inspector(HOME).expect("inbox");
        assert_eq!(primitives.role_state(&inbox), Some(flotilla_engine_messages::RoleState::Serving), "it serves on");
        let after = request(&primitives, "feature").await;
        answered(&primitives, &after).await;
    }

    /// Inspects nothing: it panics on a checkout named `panic`.
    struct Panicking;

    #[async_trait]
    impl RequestedInspection for Panicking {
        async fn inspect(&self, checkout: &str, _remote: bool) -> Result<Option<String>, String> {
            assert_ne!(checkout, "panic", "an inspection that panics");
            Ok(None)
        }
    }

    // Behaviour (#4800): a role whose handling panics ends loudly: it is marked stopped with the
    // panic's message, and the request it held fails with that reason rather than waiting on it.
    #[tokio::test(start_paused = true)]
    async fn a_role_whose_handling_panics_ends_failing_what_it_holds() {
        let (_engine, messages) = home().await;
        let primitives = Arc::clone(messages.primitives());
        let inspector = Arc::new(CheckoutInspector { inspection: Arc::new(Panicking) as _ });
        tokio::spawn(super::super::role_consumer::serve_role(Arc::clone(&primitives), inspector));
        let panicked = request(&primitives, "panic").await;
        let failed = loop {
            match primitives.request_answer(&panicked).await.expect("answer") {
                RequestAnswer::Failed { reason } => break reason,
                RequestAnswer::Waiting => settle().await,
                other => panic!("the request the role held fails: {other:?}"),
            }
        };
        assert!(failed.contains("stopped") && failed.contains("an inspection that panics"), "{failed}");
        let inbox = roles::checkout_inspector(HOME).expect("inbox");
        let ended = matches!(primitives.role_state(&inbox), Some(flotilla_engine_messages::RoleState::Ended(reason)) if reason.contains("panicked"));
        assert!(ended, "{:?}", primitives.role_state(&inbox));
    }

    // Behaviour: the inspector answers each request in its inbox as it arrives, after inspecting
    // the subject checkout with the remote read the request asks for; a request for a checkout
    // not realised here is answered too.
    #[tokio::test(start_paused = true)]
    async fn the_inspector_inspects_each_requests_subject_then_answers_it() {
        let (_engine, messages) = home().await;
        let primitives = Arc::clone(messages.primitives());
        let realised = Arc::new(Realised::default());
        let inspector = Arc::new(CheckoutInspector { inspection: Arc::clone(&realised) as _ });
        let before = request(&primitives, "feature").await;
        tokio::spawn(super::super::role_consumer::serve_role(Arc::clone(&primitives), inspector));
        answered(&primitives, &before).await;
        let after = request(&primitives, "gone").await;
        answered(&primitives, &after).await;
        assert_eq!(*realised.asked.lock().expect("asked"), vec![("feature".to_owned(), true), ("gone".to_owned(), true)]);
    }

    /// Inspects while each request it is asked about ends: checkout `delivered`'s is delivered by
    /// the delivery pass, which saw its receipt first, and any other's is dropped.
    struct Overtaken(Arc<MessagePrimitives>);

    #[async_trait]
    impl RequestedInspection for Overtaken {
        async fn inspect(&self, checkout: &str, _remote: bool) -> Result<Option<String>, String> {
            use flotilla_state_machines::{machines::message::Deliver, Transport};
            let inbox = roles::checkout_inspector(HOME)?;
            let (_, held) = self.0.pending_in(&inbox)?.pop().expect("the request");
            if checkout != "delivered" {
                self.0.fail_request(held.name(), "its convoy was abandoned").await?;
                return Ok(None);
            }
            let service = self.0.register_service(roles::CHECKOUT_INSPECTOR, flotilla_schema::Timestamp(0)).await?;
            self.0.inbox().receive(&service, held.name(), Transport::Turn).await.map_err(|error| error.to_string())?;
            let deliver = Deliver { receiver: service, transport: Transport::Turn };
            self.0.inbox().deliver(held.name(), deliver).await.map_err(|error| error.to_string())?;
            Ok(None)
        }
    }

    // Behaviour: a request that ends while the role answers it, delivered by the delivery pass or
    // dropped, keeps the end it has, and the role logs no failure and serves on.
    #[tokio::test(start_paused = true)]
    async fn a_request_that_ends_while_it_is_answered_is_no_failure() {
        let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
        let _logs = tracing::dispatcher::set_default(&dispatch);
        let (_engine, messages) = home().await;
        let primitives = Arc::clone(messages.primitives());
        let inspector = Arc::new(CheckoutInspector { inspection: Arc::new(Overtaken(Arc::clone(&primitives))) as _ });
        tokio::spawn(super::super::role_consumer::serve_role(Arc::clone(&primitives), inspector));
        let dropped = request(&primitives, "dropped").await;
        settle().await;
        assert!(matches!(primitives.request_answer(&dropped).await.expect("answer"), RequestAnswer::Failed { .. }));
        let delivered = request(&primitives, "delivered").await;
        answered(&primitives, &delivered).await;
        settle().await;
        assert!(logs.lines().is_empty(), "{}", logs.text());
    }
}
