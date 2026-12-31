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
mod crew_identity;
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
    BuildSecretError, BuildSecretMaterial, CredentialReads, CredentialRefreshError, CredentialStore, GithubAppRefresh,
    GithubAppRefreshWake, GithubAppScope, CHARTER_CREDENTIAL,
};
pub use crew_identity::{crew_git_identity_environment, crew_git_identity_fragments};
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

/// Merge delivered credential and agent claims with the crew's Git identity: that of no App, unless a fragment
/// claims it.
pub fn compose_agent_environment(fragments: impl IntoIterator<Item = Fragment>) -> Result<AgentEnvironment, String> {
    let fragments = crew_identity::default_environment_fragments().chain(fragments);
    let composed = vessel_config::compose(vessel_config::TargetId::AgentEnvironment, fragments)
        .map_err(|error| format!("compose shared agent environment: {error}"))?;
    Ok(AgentEnvironment { contents: composed.contents, environment: composed.environment })
}
