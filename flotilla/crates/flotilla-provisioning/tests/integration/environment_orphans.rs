//! The orphan sweeps of two homes over one drydockd's inventory, each reading its own engine's records.

use std::sync::Mutex;

use async_trait::async_trait;
use flotilla_environment::environment::{
    EnvironmentBacking, EnvironmentHandle, EnvironmentProvider, EnvironmentProvisionError, PrepareOpts, PreparedEnvironment, ProvisionOpts,
};
use flotilla_protocol::EnvironmentId;
use flotilla_provisioning::{
    environment_orphans::{EnvironmentOrphanSweep, Leftover, ORPHAN_GRACE},
    reconcilers::environment::{EnvironmentProvisioning, EnvironmentRuntime},
};
use flotilla_provisioning_testkit::{Ending, EnvironmentFixture};
use flotilla_resources::{
    checkout_path::environment_name, environment_records::EnvironmentRecords, EnvironmentSpec, HostDirectEnvironmentSpec,
};
use tokio::time::Instant;

/// The vessels one drydockd holds, each under the label its maker gave it.
#[derive(Default)]
struct Drydockd(Mutex<Vec<EnvironmentBacking>>);

impl Drydockd {
    fn holding(backings: &[(&str, &str)]) -> Self {
        let backing =
            |(label, id): &(&str, &str)| EnvironmentBacking { environment_id: EnvironmentId::new(*label), backing_id: (*id).into() };
        Self(Mutex::new(backings.iter().map(backing).collect()))
    }

    fn running(&self) -> Vec<String> {
        self.0.lock().expect("vessels").iter().map(|backing| backing.backing_id.clone()).collect()
    }

    /// Sweeps it from `home` until well past the grace.
    async fn swept_from(&self, home: &EnvironmentFixture) {
        let mut sweep = EnvironmentOrphanSweep::default();
        sweep.mark_ready();
        for passes in 0..4 {
            let now = Instant::now() + ORPHAN_GRACE * passes;
            sweep.sweep(&*home.environments, self, self, &|_| Ok(Leftover::Grace), now).await.expect("sweep");
        }
    }
}

#[async_trait]
impl EnvironmentProvider for Drydockd {
    flotilla_discovery_testkit::injected_environment_provider!();
    fn inventory_is_shared(&self) -> bool {
        true
    }
    async fn prepare(&self, _: &EnvironmentSpec, _: &PrepareOpts) -> Result<PreparedEnvironment, EnvironmentProvisionError> {
        unreachable!("the sweep makes nothing")
    }
    async fn provision(
        &self,
        _: EnvironmentId,
        _: &PreparedEnvironment,
        _: ProvisionOpts,
    ) -> Result<EnvironmentHandle, EnvironmentProvisionError> {
        unreachable!("the sweep makes nothing")
    }
    async fn list(&self) -> Result<Vec<EnvironmentHandle>, String> {
        Ok(Vec::new())
    }
    async fn list_backings(&self) -> Result<Vec<EnvironmentBacking>, String> {
        Ok(self.0.lock().expect("vessels").clone())
    }
    async fn destroy(&self, _: &str) -> Result<(), String> {
        unreachable!("the sweep destroys through its runtime")
    }
}

#[async_trait]
impl EnvironmentRuntime for Drydockd {
    async fn provision_environment(&self, _: &str, _: &EnvironmentSpec) -> Result<EnvironmentProvisioning, EnvironmentProvisionError> {
        unreachable!("the sweep makes nothing")
    }
    async fn destroy(&self, _: &str, backing: &str) -> Result<(), String> {
        self.0.lock().expect("vessels").retain(|held| held.backing_id != backing);
        Ok(())
    }
    async fn cleanup(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

fn spec() -> EnvironmentSpec {
    EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    }
}

/// Launch `governor-work#4` of `home`, in an environment of `name` realised as `vessel`.
fn crewed(home: &str, name: &str, vessel: &str) -> EnvironmentFixture {
    let fixture = EnvironmentFixture::at(home);
    fixture.put_ready(name, &spec(), Some("governor-work#4"), vessel, Default::default());
    fixture
}

// Behaviour (#6053): two homes on one drydockd each hold a launch of one name, whose environments an
// earlier build gave one name. Once one home's ends, its sweep reclaims the vessel its record
// realised, and never the other home's, which runs on.
#[tokio::test(start_paused = true)]
async fn one_homes_sweep_leaves_the_others_vessel_of_the_same_name() {
    let name = "env-governor-work-4";
    let (alpha, _beta) = (crewed("alpha", name, "alphas"), crewed("beta", name, "betas"));
    let drydockd = Drydockd::holding(&[(name, "alphas"), (name, "betas")]);
    alpha.finish(name, Ending::Released);
    drydockd.swept_from(&alpha).await;
    assert_eq!(drydockd.running(), ["betas"]);
    drydockd.swept_from(&alpha).await;
    assert_eq!(drydockd.running(), ["betas"], "alpha's own vessel is gone, and its name is all that is left to go by");
}

// Behaviour (#6053): an environment that never recorded a vessel, whose name carries no home, does not
// say that a vessel of its name is its home's.
#[tokio::test(start_paused = true)]
async fn a_vessel_this_home_never_recorded_is_left_where_its_name_carries_no_home() {
    let name = "env-governor-work-4";
    let alpha = EnvironmentFixture::at("alpha");
    alpha.request(name, &spec(), Some("governor-work#4"));
    alpha.finish(name, Ending::GaveUp("no answer"));
    let drydockd = Drydockd::holding(&[(name, "betas")]);
    drydockd.swept_from(&alpha).await;
    assert_eq!(drydockd.running(), ["betas"]);
}

// Behaviour (#6053): an environment's name carries its home, so two homes' launches of one name give
// drydock two labels, and a vessel made and never recorded is still known for its home's.
#[tokio::test(start_paused = true)]
async fn a_vessel_never_recorded_is_reclaimed_by_the_home_its_name_carries() {
    let [alphas, betas] = ["alpha", "beta"].map(|home| environment_name("governor-work#4", home));
    assert_ne!(alphas, betas);
    let alpha = EnvironmentFixture::at("alpha");
    alpha.request(&alphas, &spec(), Some("governor-work#4"));
    alpha.finish(&alphas, Ending::GaveUp("no answer"));
    let drydockd = Drydockd::holding(&[(&alphas, "late"), (&betas, "betas")]);
    drydockd.swept_from(&alpha).await;
    assert_eq!(drydockd.running(), ["betas"]);
    assert!(!alpha.environments.made(&betas, "betas").expect("read"), "one of no record here was not made here");
}
