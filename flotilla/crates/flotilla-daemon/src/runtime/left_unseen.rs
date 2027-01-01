//! The vessels kept for what a crew left in them that nobody could look at: each was lost under its
//! crew, whose convoy ended before the crew went on in another (#6141). A person is told of each once.
//! One that runs again, as they start it, is looked at: it goes once it holds no work that exists
//! nowhere else, and they are told where it does.

use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError},
};

use flotilla_environment::environment::{EnvironmentBacking, EnvironmentHandle, EnvironmentProvider, ObservationState};
use flotilla_provisioning::{
    checkout_runtime::RemovalOwner,
    engine::{
        checkout_actuator::{CheckoutInputs, HolderInputs, Left},
        controller::NOT_LOOKED_AT,
    },
    environment_orphans::Leftover,
};
use flotilla_resources::{
    attentions::{Attention, Fact},
    clone_records::launched,
    lifecycle_reads::LifecycleReads,
    relaunches::{self, LeftUnseen, LostCheckout},
};
use tracing::{info, warn};

use super::{
    checkouts::ConvoyHolderInputs,
    docker::probe_provisioned_environment,
    environments::{observe, unless_ended, ENVIRONMENT_ADOPTION_TIMEOUT},
    ports::{change_request_observations, RoutingCheckoutRuntime},
    state::ControllerRuntimeState,
};

/// What looks found in the vessels that may hold work nobody could look at, since this daemon started.
#[derive(Default)]
pub(super) struct UnseenVessels(std::sync::Mutex<BTreeMap<String, Unseen>>);

#[derive(Clone, Default)]
struct Unseen {
    /// Held while it is kept: its provider tells of a change to those held.
    handle: Option<EnvironmentHandle>,
    found: Option<Left>,
    /// What a person was told it holds: none while nobody looked.
    told: Option<Option<Left>>,
}

/// What a round of looks came to.
#[derive(Default)]
pub(super) struct Settled {
    /// One was found to hold nothing more: it may go now.
    pub(super) freed: bool,
    /// One could not be looked at or told of: to be tried again.
    pub(super) again: bool,
}

/// What an ended crew left unseen in `environment`; none while its crew may go on yet, or while a checkout
/// in it is being released, which withdraws what it told of it as it ends.
fn left_by_ended(reads: &dyn LifecycleReads, environment: &str) -> Result<Option<LeftUnseen>, String> {
    Ok(relaunches::left_unseen(reads, environment)?
        .filter(|left| left.checkouts.iter().all(|checkout| checkout.over && checkout.record.reading.ended())))
}

impl UnseenVessels {
    fn held(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Unseen>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the backing of ended environment `environment` is kept for, as its records and the looks say;
    /// none where nothing is.
    pub(super) fn leftover(&self, reads: &dyn LifecycleReads, environment: &str) -> Result<Option<Leftover>, String> {
        let Some(left) = relaunches::left_unseen(reads, environment)? else { return Ok(None) };
        let over = left.checkouts.iter().all(|checkout| checkout.over);
        let nothing = self.held().get(environment).is_some_and(|unseen| unseen.found == Some(Left::Nothing));
        Ok(Some(if over && nothing { Leftover::Nothing } else { Leftover::Unseen }))
    }

    /// Whether a person is still to be told of `environment`.
    pub(super) fn untold(&self, reads: &dyn LifecycleReads, environment: &str) -> bool {
        self.held().get(environment).is_none_or(|unseen| unseen.told.is_none())
            && left_by_ended(reads, environment).is_ok_and(|left| left.is_some())
    }

    /// Looks into each of `waiting` that an ended crew left unseen and that runs, and tells a person of it.
    pub(super) async fn settle(
        &self,
        state: &Arc<ControllerRuntimeState>,
        waiting: Vec<(Arc<dyn EnvironmentProvider>, EnvironmentBacking)>,
    ) -> Settled {
        let reads = state.daemon.lifecycle_reads();
        self.held().retain(|held, _| waiting.iter().any(|(_, backing)| backing.environment_id.as_str() == held));
        let mut settled = Settled::default();
        for (provider, backing) in waiting {
            let environment = backing.environment_id.as_str();
            // One whose records cannot be read is told of by the sweep.
            let Some(left) = left_by_ended(reads.as_ref(), environment).unwrap_or_default() else { continue };
            let mut unseen = self.held().get(environment).cloned().unwrap_or_default();
            let before = unseen.found;
            if let Err(error) = unseen.look(state, provider.as_ref(), &backing, &left).await {
                settled.again = true;
                warn!(%environment, %error, "what a lost vessel's crew left in it could not be looked at; will retry");
            }
            settled.freed |= unseen.found != before && unseen.found == Some(Left::Nothing);
            if let Err(error) = unseen.tell(state, &backing, &left).await {
                settled.again = true;
                warn!(%environment, %error, "a vessel kept for what its crew left could not be told to a person; will retry");
            }
            self.held().insert(environment.to_owned(), unseen);
        }
        settled
    }
}

impl Unseen {
    /// Looks into the vessel while it runs; one that does not keeps what was last found in it.
    async fn look(
        &mut self,
        state: &Arc<ControllerRuntimeState>,
        provider: &dyn EnvironmentProvider,
        backing: &EnvironmentBacking,
        left: &LeftUnseen,
    ) -> Result<(), String> {
        let handle = match &self.handle {
            Some(handle) => Arc::clone(handle),
            None => provider.inspect(&backing.environment_id).await?.ok_or("its provider does not hold it")?,
        };
        self.handle = Some(Arc::clone(&handle));
        let looking = async {
            match observe(handle.as_ref()).await.state {
                ObservationState::Running => {}
                ObservationState::Stopped { .. } | ObservationState::Gone { .. } => return Ok(None),
                ObservationState::Unknown { reason } => return Err(format!("its provider does not say: {reason:?}")),
            }
            let looks = async {
                // Registered while it is looked at, as an ended environment otherwise is not.
                let probed = probe_provisioned_environment(state, &backing.environment_id, &handle).await?;
                let (id, held) = (backing.environment_id.clone(), Arc::clone(&handle));
                state.daemon.register_provisioned_environment(id, held, probed.bag, Some(probed.registry))?;
                let routing =
                    RoutingCheckoutRuntime { state: Arc::clone(state), change_requests: Some(change_request_observations(state)) };
                for checkout in &left.checkouts {
                    let Some(path) = checkout.record.path() else { continue };
                    let owner = owner_of(state, checkout).await;
                    if routing.clone_holds_unsaved_in(backing.environment_id.as_str(), path, &owner).await? {
                        return Ok(Left::Unsaved);
                    }
                }
                Ok(Left::Nothing)
            };
            unless_ended(handle.as_ref(), looks).await.transpose()
        };
        let found = tokio::time::timeout(ENVIRONMENT_ADOPTION_TIMEOUT, looking).await;
        state.daemon.remove_provisioned_environment(&backing.environment_id);
        let found = found.map_err(|_| "it does not answer".to_owned())??;
        if found == Some(Left::Nothing) {
            info!(environment = %backing.environment_id, "a lost vessel holds no work that exists nowhere else; it is no longer kept");
        }
        self.found = found.or(self.found);
        Ok(())
    }

    /// Tells a person what the vessel is kept for, or withdraws it once it is kept no longer.
    async fn tell(&mut self, state: &ControllerRuntimeState, backing: &EnvironmentBacking, left: &LeftUnseen) -> Result<(), String> {
        if self.told == Some(self.found) {
            return Ok(());
        }
        let (attentions, namespace) = (state.daemon.attentions(), state.namespace.as_str());
        for LostCheckout { convoy, record, .. } in &left.checkouts {
            let (host, checkout) = (record.home.clone(), record.checkout_name().to_owned());
            let fact = Fact::CheckoutKept { convoy: convoy.clone(), host, checkout };
            let (sender, subject) = (fact.sender(), fact.subject());
            if self.found == Some(Left::Nothing) {
                attentions.clear(namespace, sender, &subject).await?;
                continue;
            }
            let (name, environment, backing) = (&record.name, &backing.environment_id, &backing.backing_id);
            let path = record.path().unwrap_or("its path");
            let holds = match self.found {
                Some(_) => format!(
                    "the checkout at {path} holds work that exists nowhere else. Push it, or remove it there: while the vessel runs it is \
                     looked at again every 10 minutes, and it goes once it holds none"
                ),
                None => {
                    let why = left.loss.reason.clone().unwrap_or_else(|| "it stopped, and its provider did not say why".to_owned());
                    format!("it stopped under its crew, which went on in no other: {why}. Its files are kept. {NOT_LOOKED_AT}")
                }
            };
            let reason = format!(
                "Checkout {name} could not be removed from vessel {environment} ({backing}): {holds}. \
                 The vessel is kept for a week, until its record is archived."
            );
            // Before a restart a person may have been told more than is known since, or have answered.
            let open = attentions.open(namespace, Some(sender), Some(&subject)).await?.into_iter().find(|open| open.subject == subject);
            let told = match open {
                Some(open) => Some(open.reason),
                None => attentions.acknowledged(namespace, sender, &subject, left.loss.at).await?,
            };
            if told.is_some_and(|told| told == reason || self.found.is_none() && !told.contains(NOT_LOOKED_AT)) {
                continue;
            }
            // What a look found is news to one who acknowledged that nobody had looked.
            let began_at = if self.found.is_some() { flotilla_resources::clock::now() } else { left.loss.at };
            attentions.raise(namespace, &Attention::new(fact, reason, began_at)).await?;
        }
        self.told = Some(self.found);
        Ok(())
    }
}

/// Whose checkout `checkout` is. With its convoy's records unread its commits are judged against its
/// remote alone, and so more of them are kept rather than fewer.
async fn owner_of(state: &ControllerRuntimeState, checkout: &LostCheckout) -> RemovalOwner {
    let inputs = ConvoyHolderInputs {
        forges: state.daemon.resource_reads().queried(),
        namespace: state.namespace.clone(),
        lifecycle_reads: state.daemon.lifecycle_reads(),
    };
    let inputs = inputs.inputs(checkout.record.holder.as_ref(), &checkout.record.spec).await.unwrap_or_else(|error| {
        warn!(checkout = %checkout.record.name, %error, "a lost checkout's holder inputs could not be read");
        CheckoutInputs::default()
    });
    RemovalOwner {
        owner: inputs.owner.or_else(|| Some(launched(&checkout.convoy).to_owned())),
        checkout: checkout.record.checkout_name().to_owned(),
        repository_url: inputs.repository_url,
        change_request: inputs.change_request,
    }
}
