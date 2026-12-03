//! A checkout only its vessel may inspect (#4567).
//!
//! A vessel can write a private local clone's whole Git directory, so host Git
//! there would run what its configuration names (`core.fsmonitor`,
//! `core.sshCommand`, filters, hooks). The host runs nothing in it: the `Vcs`
//! trait's defaults refuse every inspection, so landing checks are unknown and
//! teardown preserves the clone, until inspection runs in the vessel (#4606).

use async_trait::async_trait;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{Checkout, CheckoutIntent};

use crate::vcs::{EnumeratedCheckout, Vcs};

const VESSEL_OWNED: &str = "a vessel-writable clone is inspected only in its vessel (#4606)";

/// Refuses every host-side operation on a clone a vessel can write.
pub struct VesselOwnedCheckout;

#[async_trait]
impl Vcs for VesselOwnedCheckout {
    async fn validate_target(&self, _branch: &str, _intent: CheckoutIntent) -> Result<(), String> {
        Err(VESSEL_OWNED.into())
    }

    async fn enumerate_checkouts(&self) -> Result<Vec<EnumeratedCheckout>, String> {
        Err(VESSEL_OWNED.into())
    }

    async fn list_checkouts(&self) -> Result<Vec<(ExecutionEnvironmentPath, Checkout)>, String> {
        Err(VESSEL_OWNED.into())
    }

    async fn create_checkout(&self, _branch: &str, _create_branch: bool) -> Result<(ExecutionEnvironmentPath, Checkout), String> {
        Err(VESSEL_OWNED.into())
    }

    async fn remove_checkout(&self, _branch: &str) -> Result<(), String> {
        Err(VESSEL_OWNED.into())
    }
}
