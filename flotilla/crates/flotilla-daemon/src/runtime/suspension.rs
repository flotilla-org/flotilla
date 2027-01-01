//! Which of this home's vessels may be suspended while their crews wait, and how.
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use flotilla_crew::ports::{Suspendable, VesselSuspension};
use flotilla_environment::environment::{ObservationState, ProvisionedEnvironment, StoppedCause};
use flotilla_protocol::EnvironmentId;
use flotilla_resources::{
    convoy::vessel_fulfilment_kind, convoy_reads, vessel_reads::VesselRead, FulfilmentCostClass, VesselPower, VesselPowerState,
};

use super::state::ControllerRuntimeState;
use crate::kind_reads::card_records;

pub(super) struct RuntimeVesselSuspension {
    pub(super) state: Weak<ControllerRuntimeState>,
}

#[async_trait]
impl VesselSuspension for RuntimeVesselSuspension {
    async fn suspendable(&self, namespace: &str, vessel: &VesselRead) -> Result<Option<Suspendable>, String> {
        let state = self.state.upgrade().ok_or("the provider runtime has stopped")?;
        let Some(environment) = vessel.environment_name().map(str::to_owned) else { return Ok(None) };
        let Some(record) = state.environment(&environment).await? else { return Ok(None) };
        // Only the environment's home holds its handle.
        if record.home != state.daemon.lifecycle_reads().home()? {
            return Ok(None);
        }
        // Most environments' providers cannot suspend one: no convoy is read for those.
        if cached(&state, &environment).await.is_some_and(|handle| handle.power().is_none()) {
            return Ok(None);
        }
        let records = card_records(&state.daemon.resource_reads());
        let Ok(convoy) = convoy_reads::held(state.daemon.lifecycle_reads().as_ref(), &vessel.launch.convoy) else { return Ok(None) };
        let kind = vessel_fulfilment_kind(&convoy, vessel.work());
        let kind = records.fulfilment_kinds.get_read(namespace, &kind).await;
        let Ok(kind) = kind else { return Ok(None) };
        let (FulfilmentCostClass::Metered, Some(grace)) = (kind.object.spec.cost_class, kind.object.spec.idle_suspend_grace_seconds) else {
            return Ok(None);
        };
        // A grace longer than any duration is never reached.
        let Some(grace) = i64::try_from(grace).ok().and_then(chrono::Duration::try_seconds) else { return Ok(None) };
        let Some(handle) = handle(&state, &environment).await? else { return Ok(None) };
        Ok(handle.power().map(|power| Suspendable { environment, grace, power }))
    }
}

/// This home's handle of environment `name`: the provisioned one, else its provider's inventory's.
pub(super) async fn handle(state: &Arc<ControllerRuntimeState>, name: &str) -> Result<Option<Arc<dyn ProvisionedEnvironment>>, String> {
    match cached(state, name).await {
        Some(handle) => Ok(Some(handle)),
        None => state.provider_for_environment(name).await?.inspect(&EnvironmentId::new(name)).await,
    }
}

/// The handle of environment `name` this home provisioned, while it holds it.
pub(super) async fn cached(state: &ControllerRuntimeState, name: &str) -> Option<Arc<dyn ProvisionedEnvironment>> {
    let id = EnvironmentId::new(name);
    state.provisioned_environments.lock().await.values().find(|active| active.handle.id() == &id).map(|active| active.handle.clone())
}

/// Whether `handle`'s vessel, observed as `observed`, stopped because its home suspended it with its
/// memory kept, to be resumed: then it is not lost. `before` is its power as recorded before that
/// look.
pub(super) async fn is_suspended(
    state: &Arc<ControllerRuntimeState>,
    handle: &dyn ProvisionedEnvironment,
    before: Option<&VesselPower>,
    observed: &ObservationState,
) -> Result<bool, String> {
    let ObservationState::Stopped { cause } = observed else { return Ok(false) };
    if handle.power().is_none() {
        return Ok(false);
    }
    match cause {
        Some(cause) => Ok(*cause == StoppedCause::SuspendedByRequest),
        // A suspend is recorded before it is made, and a resume after: a suspend made during the look
        // is in the record as it is now, and one resumed since is in the record as it was.
        None => Ok(records_suspended(before) || records_suspended(recorded_power(state, handle.id().as_str()).await?.as_ref())),
    }
}

fn records_suspended(power: Option<&VesselPower>) -> bool {
    power.is_some_and(|power| power.state == VesselPowerState::Suspended)
}

/// Environment `name`'s power as recorded now.
pub(super) async fn recorded_power(state: &Arc<ControllerRuntimeState>, name: &str) -> Result<Option<VesselPower>, String> {
    Ok(state.environment(name).await?.and_then(|environment| environment.power))
}
