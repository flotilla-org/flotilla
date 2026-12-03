//! A checkout only its vessel may inspect (#4567).
//!
//! A vessel can write a private local clone's whole Git directory, so host Git
//! there would run what its configuration names (`core.fsmonitor`,
//! `core.sshCommand`, filters, hooks). The host runs nothing in it: every
//! inspection is unknown and teardown preserves the clone, until inspection
//! runs in the vessel (#4606).

use std::path::Path;

use async_trait::async_trait;
use flotilla_paths::path_context::ExecutionEnvironmentPath;
use flotilla_protocol::{Checkout, CheckoutIntent};

use crate::vcs::{EnumeratedCheckout, RepositoryRead, Vcs, VcsCheck};

const VESSEL_OWNED: &str = "a vessel-writable clone is inspected only in its vessel (#4606)";

/// Refuses every host-side operation on a clone a vessel can write.
pub struct VesselOwnedCheckout;

#[async_trait]
impl Vcs for VesselOwnedCheckout {
    async fn read_repository(&self, _path: &Path, _read: RepositoryRead<'_>) -> Result<String, String> {
        Err(VESSEL_OWNED.into())
    }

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

    async fn is_clean(&self) -> VcsCheck {
        VcsCheck::Unknown(vec![VESSEL_OWNED.into()])
    }

    async fn unpushed_commits(&self, _merged_head: Option<&str>) -> VcsCheck {
        VcsCheck::Unknown(vec![VESSEL_OWNED.into()])
    }

    async fn head_in_history_of(&self, _revision: &str) -> Result<bool, String> {
        Err(VESSEL_OWNED.into())
    }

    async fn local_clone_is_clean(&self, _target: &str) -> VcsCheck {
        VcsCheck::Unknown(vec![VESSEL_OWNED.into()])
    }

    async fn verify_local_clone_reclaimable(&self, target: &str) -> Result<(), String> {
        Err(format!("preserving local clone {target}: {VESSEL_OWNED}"))
    }

    async fn remote_ref_digest(&self, _remote: &str, _reference: &str) -> Result<Option<String>, String> {
        Err(VESSEL_OWNED.into())
    }

    async fn commits_beyond_base(&self, _base_ref: Option<&str>) -> Result<(String, usize), String> {
        Err(VESSEL_OWNED.into())
    }
}
