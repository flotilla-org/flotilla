//! The Codex logins this host keeps fresh: the files its `codex-oauth` credentials name, each with
//! one refresher, as declarations are added, changed and withdrawn. A login that changes is pushed
//! to the crews bound to it by the provision controller.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

use flotilla_credentials::{CodexLoginRefreshers, CredentialStore};
use flotilla_resources::{credential_records::CredentialChange, ResourceError};
use futures::StreamExt;
use tokio::sync::mpsc;

use super::state::ControllerRuntimeState;

/// Runs the refreshers until the declarations can no longer be followed.
pub(super) async fn run(state: Arc<ControllerRuntimeState>) -> Result<(), ResourceError> {
    let Some(store) = state.credential_store.clone() else { return std::future::pending().await };
    let (rotations, rotated) = mpsc::unbounded_channel();
    let mut refreshers = CodexLoginRefreshers::new(&*state.daemon.discovery_runtime().env, rotations);
    let ended = follow(&state, &store, &mut refreshers, rotated).await;
    // The supervisor's next run starts its own: none of these may still hold a refresh token then.
    refreshers.follow(&BTreeSet::new()).await;
    ended.map_err(ResourceError::other)
}

async fn follow(
    state: &ControllerRuntimeState,
    store: &CredentialStore,
    refreshers: &mut CodexLoginRefreshers,
    mut rotated: mpsc::UnboundedReceiver<PathBuf>,
) -> Result<(), String> {
    let records = state.daemon.credential_records();
    // Followed before the declarations are read, so no change after the read is missed.
    let mut changes = records.changes().await?;
    let mut declared = store.codex_login_files().await?;
    refreshers.follow(&files(&declared)).await;
    loop {
        tokio::select! {
            change = changes.next() => match change {
                Some(Ok(CredentialChange::Spec { name, .. })) => {
                    declared = store.codex_login_files().await?;
                    refreshers.follow(&files(&declared)).await;
                    // It may name another file, or a new authorization epoch.
                    if declared.contains_key(&name) {
                        state.rotated_credentials.record([name]);
                    }
                }
                Some(Ok(CredentialChange::Grant { .. })) => {}
                Some(Err(error)) => return Err(error),
                None => return Err("credential changes closed".to_string()),
            },
            Some(path) = rotated.recv() => {
                state.rotated_credentials.record(declared.iter().filter(|(_, file)| **file == path).map(|(name, _)| name.clone()));
            }
        }
    }
}

fn files(declared: &BTreeMap<String, PathBuf>) -> BTreeSet<PathBuf> {
    declared.values().cloned().collect()
}
