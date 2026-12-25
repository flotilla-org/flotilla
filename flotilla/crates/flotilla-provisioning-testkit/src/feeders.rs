//! Feeder processes on a real decided store, for the tests of their readers: each launch is
//! requested through the feeder port and stepped as the Process controller would step it.

use std::sync::Arc;

use flotilla_engine_store::{stream::Service, StoreLog};
use flotilla_provisioning::{
    engine::{feeders::EngineFeeders, LifecycleHome, Lifecycles, Step},
    stored::process::ProcessKind,
};
use flotilla_resources::{
    feeder_records::{FeederLaunchRequest, FeederRecords, FEEDER_EXITED},
    TerminalBrief,
};
use flotilla_schema::Timestamp;
use flotilla_state_machines::{machines::lifecycle::VanishCause, Home};

/// One home's feeders on a decided store. No AgentSession is made with a launch.
pub struct FeedersFixture {
    pub lifecycles: Arc<dyn Lifecycles<ProcessKind>>,
    pub feeders: Arc<EngineFeeders>,
}

impl FeedersFixture {
    pub fn over_service(service: &Arc<Service>) -> Self {
        let log = StoreLog::new(service.store());
        let home = Home::with_log(service.home().to_owned(), log).expect("feeders");
        let lifecycles: Arc<dyn Lifecycles<ProcessKind>> = Arc::new(LifecycleHome::new(service.home(), home));
        let feeders = Arc::new(EngineFeeders::over(Arc::clone(&lifecycles), Arc::clone(service), Arc::new(|_, _| Ok(()))));
        Self { lifecycles, feeders }
    }

    /// Requests the feeder of `vessel`'s crew `role` in `environment`, returning its launch.
    pub fn request(&self, vessel: &str, role: &str, environment: &str) -> String {
        let request = FeederLaunchRequest {
            process: format!("feeder-{vessel}-{role}"),
            environment: environment.to_owned(),
            vessel: vessel.to_owned(),
            role: role.to_owned(),
            cwd: format!("/work/{vessel}"),
            harness: "dummy".into(),
            model: None,
            shape: "feeder".into(),
            effort: None,
            brief: TerminalBrief { path: "BRIEF.md".into(), content: "do the work".into(), artifact_digest: None, copies: Vec::new() },
        };
        self.feeders.request(request).expect("feeder requested")
    }

    /// Realises launch `launch`: its server runs it.
    pub fn ready(&self, launch: &str) {
        self.step(launch, Step::Realised { identity: launch.to_owned() });
    }

    /// Ends realised launch `launch`: its feeder exited.
    pub fn exited(&self, launch: &str) {
        self.step(launch, Step::Vanished { cause: VanishCause::Lost { reason: Some(FEEDER_EXITED.into()) } });
    }

    fn step(&self, launch: &str, step: Step) {
        self.lifecycles.step(launch, &step, Timestamp::from_datetime(&flotilla_resources::clock::now())).expect("feeder step");
    }
}
