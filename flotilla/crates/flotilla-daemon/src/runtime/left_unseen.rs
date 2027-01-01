//! The vessels kept for what a crew left in them that nobody could look at: each was lost under its crew,
//! which went on in another or whose convoy has ended. Each is started to be looked at, and stopped
//! again. It goes once it holds no work that exists nowhere else. Otherwise it is kept, and the crew that
//! went on is told of it once, or a person where there is no crew. One that a crew went on from and that
//! runs again is stopped, unless someone started it after they were told what it holds.

use std::{
    collections::BTreeMap,
    sync::{Arc, PoisonError},
};

use flotilla_crew::leaf_engine::{CrewTurnIntent, Party};
use flotilla_environment::environment::{EnvironmentBacking, EnvironmentHandle, EnvironmentProvider, ObservationState, StoppedCause};
use flotilla_provisioning::{
    checkout_runtime::RemovalOwner,
    engine::{
        checkout_actuator::{CheckoutInputs, HolderInputs, Left},
        controller::NOT_LOOKED_AT,
    },
    environment_orphans::Leftover,
};
use flotilla_resources::{
    attentions::{Attention, Fact, Sender},
    clone_records::launched,
    convoy_reads,
    lifecycle_reads::LifecycleReads,
    relaunches::{self, LeftUnseen, LostCheckout},
};
use tracing::{info, warn};

/// The looks that fail before what a vessel holds is said to be not known.
const LOOKS: u32 = 3;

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
    /// The paths of the checkouts that the look which found work found it in.
    unsaved: Vec<String>,
    /// The looks that failed since one last said what it holds.
    failed: u32,
    /// Why it still runs, where it should have been stopped.
    runs_on: Option<String>,
    /// What was told of what it holds: none while nobody looked.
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

/// What a crew that comes back to it no more left unseen in `environment`; none while its crew may yet go
/// on elsewhere, or while a checkout in it is being released, as its convoy's end has it, which withdraws
/// what it told of it as it ends.
fn left_for_good(reads: &dyn LifecycleReads, environment: &str) -> Result<Option<LeftUnseen>, String> {
    Ok(relaunches::left_unseen(reads, environment)?
        .filter(|left| left.abandoned() && left.checkouts.iter().all(|checkout| !checkout.over || checkout.record.reading.ended())))
}

impl UnseenVessels {
    fn held(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Unseen>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the backing of ended environment `environment` is kept for, as its records and the looks say;
    /// none where nothing is.
    /// One that holds nothing but the logs of its crew, which are not all `saved`, waits out its grace.
    pub(super) fn leftover(&self, reads: &dyn LifecycleReads, environment: &str, saved: bool) -> Result<Option<Leftover>, String> {
        let Some(left) = relaunches::left_unseen(reads, environment)? else { return Ok(None) };
        Ok(Some(match left.abandoned() && self.holds_nothing(environment) {
            true if saved || left.went_on.is_none() => Leftover::Nothing,
            true => Leftover::Grace,
            false => Leftover::Unseen,
        }))
    }

    /// Whether a look found `environment` to hold nothing.
    pub(super) fn holds_nothing(&self, environment: &str) -> bool {
        self.held().get(environment).is_some_and(|unseen| unseen.found == Some(Left::Nothing))
    }

    /// Whether `environment` is still to be looked into and told of.
    pub(super) fn untold(&self, reads: &dyn LifecycleReads, environment: &str) -> bool {
        self.held().get(environment).is_none_or(|unseen| unseen.told.is_none())
            && left_for_good(reads, environment).is_ok_and(|left| left.is_some())
    }

    /// Looks into each of `waiting` that a crew left for good unseen, and tells of it.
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
            let Some(left) = left_for_good(reads.as_ref(), environment).unwrap_or_default() else { continue };
            let mut unseen = self.held().get(environment).cloned().unwrap_or_default();
            let before = unseen.found;
            if let Err(error) = unseen.look(state, provider.as_ref(), &backing, &left).await {
                let again = unseen.failed < LOOKS;
                settled.again |= again;
                warn!(%environment, %error, again, "what a lost vessel's crew left in it could not be looked at");
                // Nobody is told that it is not known until then.
                if again {
                    self.held().insert(environment.to_owned(), unseen);
                    continue;
                }
            }
            settled.freed |= unseen.found != before && unseen.found == Some(Left::Nothing);
            if let Err(error) = unseen.tell(state, &backing, &left).await {
                settled.again = true;
                warn!(%environment, %error, "a vessel kept for what its crew left could not be told of; will retry");
            }
            self.held().insert(environment.to_owned(), unseen);
        }
        settled
    }
}

impl Unseen {
    /// Looks into the vessel, started for it where it is stopped and nobody has looked. It is stopped again
    /// after, as is one its crew went on from that was found running, unless it was started for what it is
    /// known to hold. One that cannot be looked at keeps what was last found in it.
    async fn look(
        &mut self,
        state: &Arc<ControllerRuntimeState>,
        provider: &dyn EnvironmentProvider,
        backing: &EnvironmentBacking,
        left: &LeftUnseen,
    ) -> Result<(), String> {
        match self.try_look(state, provider, backing, left).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.failed += 1;
                Err(error)
            }
        }
    }

    async fn try_look(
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
        let woke = match observe(handle.as_ref()).await.state {
            ObservationState::Running => true,
            ObservationState::Gone { .. } => return Ok(()),
            // Where its provider keeps a paused one's memory its crew would work on in it, once started.
            ObservationState::Stopped { cause: Some(StoppedCause::PausedByProvider) } if handle.power().is_some() => return Ok(()),
            ObservationState::Stopped { .. } if self.found.is_some() || self.failed >= LOOKS => return Ok(()),
            ObservationState::Stopped { .. } => false,
            // A drydock says so of a running one whose agent does not answer.
            ObservationState::Unknown { reason } => {
                if self.failed + 1 >= LOOKS && left.went_on.is_some() {
                    self.runs_on = handle.stop().await.err();
                }
                return Err(format!("its provider does not say: {reason:?}"));
            }
        };
        if woke {
            // Whoever works in it may leave something there yet.
            self.found = self.found.filter(|found| *found != Left::Nothing);
        } else {
            handle.start().await?;
        }
        let looked = tokio::time::timeout(ENVIRONMENT_ADOPTION_TIMEOUT, self.look_inside(state, provider, backing, &handle, left)).await;
        state.daemon.remove_provisioned_environment(&backing.environment_id);
        let looked = looked.unwrap_or_else(|_| Err("it does not answer".to_owned()));
        let found_unsaved = matches!(&looked, Ok(Some(unsaved)) if !unsaved.is_empty());
        let wanted = woke && (left.went_on.is_none() || found_unsaved && self.knows_it_holds_work(state, backing, left).await?);
        self.runs_on = if wanted { None } else { handle.stop().await.err() };
        if let Some(error) = &self.runs_on {
            warn!(environment = %backing.environment_id, %error, "a vessel that no crew works in any more could not be stopped; it runs on");
        }
        // It ended as it was looked at.
        let Some(unsaved) = looked? else { return Err("it stopped as it was looked at".into()) };
        self.failed = 0;
        self.found = Some(if unsaved.is_empty() { Left::Nothing } else { Left::Unsaved });
        self.unsaved = unsaved;
        if self.found == Some(Left::Nothing) {
            info!(environment = %backing.environment_id, "a lost vessel holds no work that exists nowhere else; it is no longer kept");
        }
        Ok(())
    }

    /// The paths of the checkouts in the vessel `handle` runs that hold work that exists nowhere else; none
    /// where it ends meanwhile.
    async fn look_inside(
        &self,
        state: &Arc<ControllerRuntimeState>,
        provider: &dyn EnvironmentProvider,
        backing: &EnvironmentBacking,
        handle: &EnvironmentHandle,
        left: &LeftUnseen,
    ) -> Result<Option<Vec<String>>, String> {
        let id = &backing.environment_id;
        let looks = async {
            let record = state.daemon.lifecycle_reads().environments()?.get(id.as_str(), None)?;
            let launched = record.as_ref().filter(|record| record.spec.cloud_sandbox.is_some());
            // What a drydock lists reaches no agent until it is adopted.
            let handle = match launched.and_then(|record| Some((&record.spec, record.launch.as_ref()?))) {
                Some((spec, launched)) => provider.adopt(id, spec, launched).await?,
                None => Arc::clone(handle),
            };
            // Registered while it is looked at, as an ended environment otherwise is not.
            let probed = probe_provisioned_environment(state, id, &handle).await?;
            state.daemon.register_provisioned_environment(id.clone(), handle, probed.bag, Some(probed.registry))?;
            let routing = RoutingCheckoutRuntime { state: Arc::clone(state), change_requests: Some(change_request_observations(state)) };
            let mut unsaved = Vec::new();
            for checkout in &left.checkouts {
                let Some(path) = checkout.record.path() else { continue };
                let owner = owner_of(state, checkout).await;
                if routing.clone_holds_unsaved_in(id.as_str(), path, &owner).await? {
                    unsaved.push(path.to_owned());
                }
            }
            Ok(unsaved)
        };
        unless_ended(handle.as_ref(), looks).await.transpose()
    }

    /// Whether anyone was told that the vessel holds work, before this daemon started too: one that runs
    /// since was started for it.
    async fn knows_it_holds_work(
        &self,
        state: &ControllerRuntimeState,
        backing: &EnvironmentBacking,
        left: &LeftUnseen,
    ) -> Result<bool, String> {
        if let Some(told) = self.told {
            return Ok(told == Some(Left::Unsaved));
        }
        if let Some(turn) = self.turn(state, backing, left, Some(Left::Unsaved))? {
            if state.daemon.crew().crew_was_told(&turn).await? {
                return Ok(true);
            }
        }
        for checkout in &left.checkouts {
            let told = person_was_told(state, backing, checkout, left).await?;
            if told.is_some_and(|told| !told.contains(NOT_LOOKED_AT)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Tells the crew that went on, or a person where there is none, what the vessel is kept for, or
    /// withdraws it once it is kept no longer.
    async fn tell(&mut self, state: &ControllerRuntimeState, backing: &EnvironmentBacking, left: &LeftUnseen) -> Result<(), String> {
        if self.told == Some(self.found) {
            return Ok(());
        }
        // That nobody can look at it now is no news to one who knows what it holds.
        if self.found.is_none() && self.knows_it_holds_work(state, backing, left).await? {
            self.told = Some(Some(Left::Unsaved));
            return Ok(());
        }
        let turn = if self.found == Some(Left::Nothing) { None } else { self.turn(state, backing, left, self.found)? };
        if let Some(turn) = turn {
            // A crew that was told has it, whether or not its convoy has ended since.
            if state.daemon.crew().crew_was_told(&turn).await? {
                self.told = Some(self.found);
                return Ok(());
            }
            if !left.over() {
                match state.daemon.crew().tell_crew(&turn).await {
                    Ok(_) => {
                        self.told = Some(self.found);
                        return Ok(());
                    }
                    Err(error) => {
                        warn!(environment = %backing.environment_id, %error, "the crew that went on cannot be told of the vessel it left; a person is");
                    }
                }
            }
        }
        self.tell_person(state, backing, left).await?;
        self.told = Some(self.found);
        Ok(())
    }

    /// The turn that tells the crew that went on that the vessel is kept as `found`; none where it went on
    /// in no other.
    fn turn(
        &self,
        state: &ControllerRuntimeState,
        backing: &EnvironmentBacking,
        left: &LeftUnseen,
        found: Option<Left>,
    ) -> Result<Option<CrewTurnIntent>, String> {
        let Some(vessel) = &left.went_on else { return Ok(None) };
        let reads = state.daemon.lifecycle_reads();
        let Some(convoy) = convoy_reads::get(reads.as_ref(), &vessel.convoy)? else { return Ok(None) };
        // One of those that worked in it, the first its workflow names.
        let crew = convoy.workflow().vessels.iter().find(|requirement| requirement.name == vessel.work());
        let named = crew.and_then(|work| work.crew.iter().map(|crew| &crew.role).find(|role| left.crew.contains(*role)));
        let Some(role) = named.or(left.crew.first()) else { return Ok(None) };
        let environment = &backing.environment_id;
        let paths = match found {
            Some(_) => self.unsaved.clone(),
            None => left.checkouts.iter().filter_map(|checkout| checkout.record.path().map(str::to_owned)).collect(),
        };
        let brief = format!(
            "Your earlier vessel {environment} ({}) on {} stopped under you at {}, and you went on in another: {}. {} \
             Nothing in your vessel reaches it: where you need something from it, or know that nothing in it is needed, ask a person.",
            backing.backing_id,
            vessel_host(left),
            left.loss.at.to_rfc3339(),
            why(left),
            self.kept_for(found, left, &paths.join(", ")),
        );
        Ok(Some(
            CrewTurnIntent::builder()
                .namespace(state.namespace.clone())
                .convoy(vessel.convoy.clone())
                .source(format!("left-vessel:{environment}"))
                .vessel(vessel.work().to_owned())
                .role(role.clone())
                .brief(brief)
                .subject_revision(if found.is_some() { "holds-work" } else { "not-looked-at" }.to_owned())
                .sender(Party::fleet(Sender::Vessels.role()))
                .build(),
        ))
    }

    /// Why the vessel is kept, what frees it, and how to drop it sooner. `checkouts` are the paths it is
    /// about.
    fn kept_for(&self, found: Option<Left>, left: &LeftUnseen, checkouts: &str) -> String {
        let holds = match found {
            Some(_) => {
                let runs = match (&self.runs_on, &left.went_on) {
                    (Some(error), _) => format!("It runs on, as it could not be stopped ({error}): push that work"),
                    (None, Some(_)) => "It is stopped: start it, then push that work".to_owned(),
                    (None, None) => "Push it".to_owned(),
                };
                format!(
                    "Its files are kept. The checkout at {checkouts} holds work that exists nowhere else. {runs}, or remove it there: while the vessel runs it \
                     is looked at again every 10 minutes, and it goes once it holds none."
                )
            }
            None => format!("Its files are kept, with the checkout at {checkouts}. {NOT_LOOKED_AT}."),
        };
        let removal = self.handle.as_ref().and_then(|handle| handle.removal_command());
        let removal = removal.map(|command| format!(" To drop it with all it holds, run `{command}` on that host."));
        format!("{holds}{} The vessel is kept for a week, until its record is archived.", removal.unwrap_or_default())
    }

    /// Tells a person what the vessel is kept for, or withdraws it once it is kept no longer.
    async fn tell_person(&self, state: &ControllerRuntimeState, backing: &EnvironmentBacking, left: &LeftUnseen) -> Result<(), String> {
        let (attentions, namespace) = (state.daemon.attentions(), state.namespace.as_str());
        for checkout in &left.checkouts {
            let fact = kept(checkout);
            let path = checkout.record.path().unwrap_or("its path");
            let holds_none = self.found == Some(Left::Unsaved) && !self.unsaved.iter().any(|unsaved| unsaved == path);
            if self.found == Some(Left::Nothing) || holds_none {
                attentions.clear(namespace, fact.sender(), &fact.subject()).await?;
                continue;
            }
            // Before a restart a person may have been told more than is known since, or have answered.
            let told = person_was_told(state, backing, checkout, left).await?;
            if told.is_some_and(|told| self.found.is_none() || !told.contains(NOT_LOOKED_AT)) {
                continue;
            }
            let reason = format!(
                "Checkout {} could not be removed from vessel {} ({}) on {}: it stopped under its crew, which went on in {}: {}. {}",
                checkout.record.name,
                backing.environment_id,
                backing.backing_id,
                vessel_host(left),
                if left.went_on.is_some() { "another" } else { "no other" },
                why(left),
                self.kept_for(self.found, left, path),
            );
            // What a look found is news to one who acknowledged that nobody had looked.
            let began_at = if self.found.is_some() { flotilla_resources::clock::now() } else { left.loss.at };
            attentions.raise(namespace, &Attention::new(fact, reason, began_at)).await?;
        }
        Ok(())
    }
}

/// The fact that `checkout` is kept. Each launch of a checkout was in a vessel of its own.
fn kept(checkout: &LostCheckout) -> Fact {
    let LostCheckout { convoy, record, .. } = checkout;
    Fact::CheckoutKept { convoy: convoy.clone(), host: record.home.clone(), checkout: record.name.clone() }
}

/// What a person was told that `checkout` is kept for, whether or not they answered since.
async fn person_was_told(
    state: &ControllerRuntimeState,
    backing: &EnvironmentBacking,
    checkout: &LostCheckout,
    left: &LeftUnseen,
) -> Result<Option<String>, String> {
    let (attentions, namespace) = (state.daemon.attentions(), state.namespace.as_str());
    let fact = kept(checkout);
    let (sender, subject) = (fact.sender(), fact.subject());
    let open = attentions.open(namespace, Some(sender), Some(&subject)).await?.into_iter().find(|open| open.subject == subject);
    let told = match open {
        Some(open) => Some(open.reason),
        None => attentions.acknowledged(namespace, sender, &subject, left.loss.at).await?,
    };
    Ok(told.filter(|told| told.contains(backing.environment_id.as_str())))
}

fn why(left: &LeftUnseen) -> String {
    left.loss.reason.clone().unwrap_or_else(|| "its provider did not say why".to_owned())
}

/// The host the vessel is on: its checkouts' home.
fn vessel_host(left: &LeftUnseen) -> &str {
    left.checkouts.first().map_or("its host", |checkout| &checkout.record.home)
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
