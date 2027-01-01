//! Checkout-scoped VCS services, Git implementations and discovery probes.
pub mod anonymous_reads;
pub mod checkout_integration;
pub mod factory;
pub mod forge_credentials;
pub mod providers;
pub mod vcs;

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchInfo {
    pub name: String,
    pub is_trunk: bool,
}

#[cfg(test)]
fn fixture_path(_provider_dir: &str, name: &str) -> String {
    format!("{}/src/providers/fixtures/{}", env!("CARGO_MANIFEST_DIR"), name)
}
