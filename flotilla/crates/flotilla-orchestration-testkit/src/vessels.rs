//! This home's vessels run as the daemon runs them (#3108): the Vessel controller over the crew's
//! planner, which seats a realised vessel's crews, told of its convoys' changes by their rechecks.

use std::sync::Arc;

use flotilla_crew::reconcilers::vessel::{ConvoyVesselWake, VesselPlanning};
use flotilla_provisioning::engine::{controller::Controller, vessel_actuator::VesselActuator, Lifecycles};
use flotilla_resources::{account_access::AccountRecords, lifecycle_reads::LifecycleReads};
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::machines::vessel::VesselKind;
use tokio::task::JoinHandle;

/// The tasks running this home's vessels, stopped when dropped.
pub struct RunningVessels {
    tasks: Vec<JoinHandle<()>>,
}

impl RunningVessels {
    /// The tasks, for a harness that stops its loops itself.
    pub fn into_tasks(mut self) -> Vec<JoinHandle<()>> {
        std::mem::take(&mut self.tasks)
    }
}

impl Drop for RunningVessels {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

/// Runs the vessels of `lifecycles`, on `service`'s store, with `planning`: their controller, its
/// rechecks from the vessels' convoys, their crews' accounts read through `accounts` in
/// `namespace`.
pub fn run_vessels(
    accounts: Arc<dyn AccountRecords>,
    namespace: &str,
    planning: VesselPlanning,
    lifecycles: Arc<dyn Lifecycles<VesselKind>>,
    reads: Arc<dyn LifecycleReads>,
    service: Arc<Service>,
) -> RunningVessels {
    let planning = Arc::new(planning);
    let artifacts = Arc::new(flotilla_provisioning::engine::artifacts::EngineArtifactChanges::new(Arc::clone(&service)));
    let wake = ConvoyVesselWake::new(namespace, reads, artifacts, accounts);
    let (rechecks, recheck_events) = tokio::sync::mpsc::channel(64);
    let controller = Controller::start(
        lifecycles,
        Arc::new(VesselActuator::new(planning as _)),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
        service,
        &flotilla_provisioning::engine::controller::DoorChanges::default(),
    )
    .expect("vessel controller");
    RunningVessels {
        tasks: vec![
            tokio::spawn(async move {
                // No probe observes a vessel: its holdings' commits and its rechecks look at it.
                let (_unobserved, backings) = tokio::sync::mpsc::channel(1);
                controller.run_with(backings, recheck_events).await.expect("the controller runs")
            }),
            tokio::spawn(wake.recheck(namespace.to_owned(), rechecks)),
        ],
    }
}
