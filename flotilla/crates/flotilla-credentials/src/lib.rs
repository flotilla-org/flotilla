//! Host-local credential delivery, agent material, and vessel configuration.
//!
//! The daemon owns scheduling and resource reconciliation. This crate owns
//! credential minting/staging, agent homes/skills, and configuration composition;
//! callers supply resource storage, environment access, and command runners.
// async_trait's generated futures trigger Clippy 1.99's redundant must-use lint.
// Remove when async_trait or Clippy stops producing this warning.
#![allow(clippy::double_must_use)]

mod agent_material;
pub mod capture;
mod clone_delivery;
mod codex_central;
mod credential;
mod skill_archive;
mod skill_trees;
mod vessel_config;

pub use agent_material::{
    AgentMaterialDelivery, AgentMaterialPreflight, AgentMaterialRegistry, HarnessHome, HarnessLogin, CONTAINER_CODEX_HOME,
    FLOTILLA_SKILLS_DIR_ENV,
};
pub use clone_delivery::CloneDelivery;
pub use codex_central::{
    codex_central_auth_path, has_codex_central_login, CodexCentralRefresher, CodexRefreshFailure, CodexRefreshSuccess,
};
pub use credential::{
    BuildSecretError, BuildSecretMaterial, CredentialReads, CredentialRefreshError, CredentialStore, FlotillaWorkRelay, GithubAppRefresh,
    GithubAppRefreshWake, GithubAppScope,
};
pub use skill_archive::{ArchiveFile, SkillArchive};
pub use skill_trees::{
    validate_frozen_vessel_skills, SkillSourceTokens, SkillTree, SkillTreeError, SkillTrees, TokenFiles, SKILL_TREE_MANIFEST,
};
pub use vessel_config::Fragment;

/// Validated shell configuration and the values used to launch the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentEnvironment {
    pub contents: String,
    pub environment: Vec<(String, String)>,
}

/// Merge delivered credential and agent claims with the fixed crew Git identity.
pub fn compose_agent_environment(fragments: impl IntoIterator<Item = Fragment>) -> Result<AgentEnvironment, String> {
    let fragments = vessel_config::crew_git_identity_environment_fragments().into_iter().chain(fragments);
    let composed = vessel_config::compose(vessel_config::TargetId::AgentEnvironment, fragments)
        .map_err(|error| format!("compose shared agent environment: {error}"))?;
    Ok(AgentEnvironment { contents: composed.contents, environment: composed.environment })
}

/// The fixed Git identity values for a crew launch without delivered claims.
pub fn crew_git_identity_environment() -> Vec<(String, String)> {
    vessel_config::compose(vessel_config::TargetId::AgentEnvironment, vessel_config::crew_git_identity_environment_fragments())
        .expect("crew Git identity environment must compose")
        .environment
}
