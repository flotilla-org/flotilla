//! Host collaborators required by crew operations.
use std::collections::BTreeMap;

use async_trait::async_trait;

/// Stages a Work's credentials into its environment before crew delivery.
#[async_trait]
pub trait WorkCredentialReconciler: Send + Sync {
    async fn reconcile(&self, namespace: &str, environment_ref: &str) -> Result<(), String>;

    async fn ledger_delivery_environment(&self, _namespace: &str, _environment_ref: &str) -> Result<BTreeMap<String, String>, String> {
        Err("credential delivery record is unavailable".to_string())
    }
}

/// The engine's Messages ([`flotilla_messaging::EngineMessages`]), which every crew reader and
/// writer of a message goes through.
pub type MessagePath = std::sync::Arc<dyn flotilla_messaging::EngineMessages>;

/// A vessel's backing this home can suspend with its memory kept, and how long its crew may idle
/// waiting for a delivery before it is.
#[derive(Clone)]
pub struct Suspendable {
    /// The vessel's environment launch, whose power is recorded.
    pub environment: String,
    pub grace: chrono::Duration,
    pub power: std::sync::Arc<dyn flotilla_environment::environment::power::VesselPower>,
}

/// Finds which vessels may be suspended: those of a metered kind that sets a grace, whose
/// provider's suspend keeps memory, realised at this home.
#[async_trait]
pub trait VesselSuspension: Send + Sync {
    async fn suspendable(
        &self,
        namespace: &str,
        vessel: &flotilla_resources::ResourceObject<flotilla_resources::Vessel>,
    ) -> Result<Option<Suspendable>, String>;
}

/// No vessel is suspendable: a home without the provider runtime.
pub struct NoSuspension;

#[async_trait]
impl VesselSuspension for NoSuspension {
    async fn suspendable(
        &self,
        _: &str,
        _: &flotilla_resources::ResourceObject<flotilla_resources::Vessel>,
    ) -> Result<Option<Suspendable>, String> {
        Ok(None)
    }
}
