//! The ports the standing-convoy controller reaches the composition root through.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_protocol::CanonicalHostId;
use flotilla_resources::convoy::engine::RelaunchCause;
use flotilla_resources::lifecycle_reads::LifecycleReads;
use flotilla_resources::relaunches::CrewLaunch;
use flotilla_resources::{convoy_records::ConvoyRecord, ConvoyEnsure, ResourceObject};

use crate::convoy_admission::PreparedConvoyAdmission;

/// Admission and lifecycle operations used by the standing-convoy controller.
/// Preparation is read-only with respect to convoy creation; commit admits under
/// the admission transaction guard. The controller owns the ensure guard.
#[async_trait]
pub trait ConvoyEnsureAdmission: Send + Sync {
    fn local_host_id(&self) -> Option<CanonicalHostId>;
    async fn prepare(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
    ) -> Result<(ResourceObject<ConvoyEnsure>, PreparedConvoyAdmission), String>;
    async fn commit(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        admission: PreparedConvoyAdmission,
        annotations: BTreeMap<String, String>,
    ) -> Result<String, String>;
    /// Rolls standing convoy `convoy` onto `admission` in place (#4957): what admission froze is
    /// written under the convoy's name and its crew relaunched under it, for `changes`. Returns the
    /// crew launches started (`<work>#<n>`).
    async fn roll(
        &self,
        namespace: &str,
        ensure: &ResourceObject<ConvoyEnsure>,
        convoy: &str,
        admission: PreparedConvoyAdmission,
        annotations: BTreeMap<String, String>,
        changes: &str,
    ) -> Result<Vec<String>, String>;
    /// Relaunches `works` of standing convoy `convoy` in place, for `cause` and `reason` (#4957).
    /// Returns the crew launches started.
    async fn relaunch(&self, convoy: &ConvoyRecord, works: &[String], cause: RelaunchCause, reason: &str) -> Result<Vec<String>, String>;
    /// Each work of standing convoy `convoy` as its current crew launch runs; none when it is not
    /// held here.
    async fn crew_launches(&self, convoy: &ConvoyRecord) -> Result<Vec<CrewLaunch>, String>;
}

/// Verifies the provider backing of a terminal standing convoy before the
/// ensure controller may reclaim it. Implementations must fail closed: `Ok`
/// means the backing was positively observed dead, while any live, unknown,
/// or uninspectable state is an error that holds teardown.
#[async_trait]
pub trait StandingConvoyBackingInspector: Send + Sync {
    async fn verify_backing_dead(&self, convoy: &ConvoyRecord) -> Result<(), String>;
}

/// Default fail-closed inspection of a standing convoy's backing Environment records.
pub struct ResourceStandingConvoyBackingInspector {
    lifecycle_reads: Arc<dyn LifecycleReads>,
}

impl ResourceStandingConvoyBackingInspector {
    pub fn new(lifecycle_reads: Arc<dyn LifecycleReads>) -> Self {
        Self { lifecycle_reads }
    }
}

#[async_trait]
impl StandingConvoyBackingInspector for ResourceStandingConvoyBackingInspector {
    async fn verify_backing_dead(&self, convoy: &ConvoyRecord) -> Result<(), String> {
        // The convoy's environments are those held for its works' launches.
        let works = convoy.admission.workflow_snapshot.vessels.iter().map(|requirement| requirement.name.clone()).collect::<BTreeSet<_>>();
        let convoy_name = convoy.name.clone();
        let reads = Arc::clone(&self.lifecycle_reads);
        let (launched, environments) = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || {
            let environments = reads.environments()?;
            let vessels = reads.vessels()?.of_convoy(&convoy_name)?;
            let mut launched = false;
            let mut held = Vec::new();
            for vessel in vessels.iter().filter(|vessel| works.contains(vessel.work())).map(|vessel| &vessel.name) {
                launched = true;
                held.extend(environments.held(vessel)?);
            }
            Ok::<_, String>((launched, held))
        }))
        .await
        .map_err(|error| format!("could not inspect backing environments: {error}"))?
        .map_err(|error| format!("could not inspect backing environments: {error}"))?;
        if environments.is_empty() {
            // One that launched no vessel never began provisioning.
            if !launched {
                return Ok(());
            }
            return Err("no backing environment evidence is available".to_string());
        }
        let not_dead = environments
            .into_iter()
            // An ended environment is dead: released, given up, or observed gone (Lost, or Failed
            // when its home said why). Exhaustion is not yet GiveUp.
            .filter(|environment| !environment.reading.ended())
            .map(|environment| format!("Environment/{} is {}", environment.name, environment.reading.label()))
            .collect::<Vec<_>>();
        if not_dead.is_empty() {
            Ok(())
        } else {
            Err(format!("backing is not verified dead: {}", not_dead.join(", ")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flotilla_provisioning_testkit::{Ending, EngineReads};
    use flotilla_resources::{ConvoySpec, EnvironmentSpec, HostDirectEnvironmentSpec, VesselRequirement, WorkflowSnapshot};

    // Teardown accepts any ended environment: a release, a give-up, or one observed gone.
    #[tokio::test]
    async fn backing_inspection_reads_the_engine_without_a_status_copy() {
        for ending in [Ending::Lost("/work"), Ending::Failed("container is not running"), Ending::Released, Ending::GaveUp("失敗")] {
            let home = EngineReads::open("home");
            let snapshot = WorkflowSnapshot {
                cascade: None,
                exit: None,
                turn_delivery: Default::default(),
                stall_nudges: Default::default(),
                supervision: None,
                vessels: vec![VesselRequirement::builder().name("work".into()).crew(Vec::new()).build()],
            };
            // The convoy as the engine hands it to teardown; the inspector reads only its launches.
            let convoy = flotilla_engine_convoys_testkit::convoy(
                "convoy#1",
                ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build(),
                snapshot,
            );
            let engine = &home.engine;
            let fixture = &engine.environments;
            let inspector = ResourceStandingConvoyBackingInspector::new(engine.reads());
            assert!(inspector.verify_backing_dead(&convoy).await.is_ok(), "a convoy that launched no vessel never provisioned");
            let spec = EnvironmentSpec {
                host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host".into(), repo_default_dir: "/work".into() }),
                ..Default::default()
            };
            // The work's launch holds its environment.
            let launch = engine.vessels.request("convoy#1", "work", "host");
            assert!(inspector.verify_backing_dead(&convoy).await.is_err(), "a provisioning convoy with no environment has no evidence");
            fixture.request("env", &spec, Some(&launch));
            assert!(inspector.verify_backing_dead(&convoy).await.is_err());
            fixture.finish("env", ending);
            assert!(inspector.verify_backing_dead(&convoy).await.is_ok(), "an ended environment is verified dead");
        }
    }
}
