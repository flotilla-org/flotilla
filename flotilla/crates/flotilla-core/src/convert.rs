//! Conversion functions from core types to protocol types.
//!
//! This module is the serialization boundary between the rich in-process
//! core types and the flat, serde-friendly protocol types.

use std::collections::HashMap;

use flotilla_discovery_api::{EnvironmentAssertion, EnvironmentBag, UnmetRequirement};
use flotilla_protocol::{DiscoveryEntry, DiscoveryFact, ToolInventory, UnmetRequirementInfo};

pub fn assertion_to_discovery_entry(assertion: &EnvironmentAssertion) -> DiscoveryEntry {
    let mut detail = HashMap::new();
    let kind = match assertion {
        EnvironmentAssertion::BinaryAvailable { name, path, version } => {
            detail.insert("name".into(), name.clone());
            detail.insert("path".into(), path.as_path().display().to_string());
            if let Some(v) = version {
                detail.insert("version".into(), v.clone());
            }
            "binary_available"
        }
        EnvironmentAssertion::BinaryUnanswered { name } => {
            detail.insert("name".into(), name.clone());
            "binary_unanswered"
        }
        EnvironmentAssertion::EnvVarSet { key, .. } => {
            detail.insert("key".into(), key.clone());
            detail.insert("value".into(), "<set>".into());
            "env_var_set"
        }
        EnvironmentAssertion::VcsCheckoutDetected { root, kind, is_main_checkout } => {
            detail.insert("root".into(), root.as_path().display().to_string());
            detail.insert("kind".into(), format!("{kind:?}"));
            detail.insert("is_main_checkout".into(), is_main_checkout.to_string());
            "vcs_checkout_detected"
        }
        EnvironmentAssertion::RemoteHost { host, owner, repo, remote_name } => {
            detail.insert("host".into(), host.clone());
            detail.insert("owner".into(), owner.clone());
            detail.insert("repo".into(), repo.clone());
            detail.insert("remote_name".into(), remote_name.clone());
            "remote_host"
        }
        EnvironmentAssertion::ForgeOverride { .. } => "forge_override",
        EnvironmentAssertion::GithubReader { credential } => {
            detail.insert("credential".into(), credential.clone());
            "github_reader"
        }
        EnvironmentAssertion::OriginForge { spec } => {
            detail.insert("forge_id".into(), spec.forge_id.clone());
            detail.insert("kind".into(), format!("{:?}", spec.kind));
            detail.insert("https_url".into(), spec.https_url.clone());
            detail.insert("git_ssh_host".into(), spec.git_ssh_host.clone());
            "origin_forge"
        }
        EnvironmentAssertion::AuthFileExists { provider, path } => {
            detail.insert("provider".into(), provider.clone());
            detail.insert("path".into(), path.as_path().display().to_string());
            "auth_file_exists"
        }
        EnvironmentAssertion::SocketAvailable { name, path } => {
            detail.insert("name".into(), name.clone());
            detail.insert("path".into(), path.as_path().display().to_string());
            "socket_available"
        }
        EnvironmentAssertion::ServiceEndpoint { name, endpoint, source, .. } => {
            detail.insert("name".into(), name.clone());
            detail.insert("endpoint".into(), endpoint.clone());
            detail.insert("source".into(), source.clone());
            "service_endpoint"
        }
    };
    DiscoveryEntry { kind: kind.into(), detail }
}

pub fn inventory_from_bag(bag: &EnvironmentBag) -> ToolInventory {
    let mut inventory = ToolInventory::default();

    for assertion in bag.assertions() {
        match assertion {
            EnvironmentAssertion::BinaryAvailable { name, path, version } => {
                let mut detail = vec![("path".into(), path.as_path().display().to_string())];
                if let Some(version) = version {
                    detail.push(("version".into(), version.clone()));
                }
                inventory.binaries.push(DiscoveryFact { name: name.clone(), detail });
            }
            EnvironmentAssertion::SocketAvailable { name, path } => {
                let detail = vec![("path".into(), path.as_path().display().to_string())];
                inventory.sockets.push(DiscoveryFact { name: name.clone(), detail });
            }
            EnvironmentAssertion::AuthFileExists { provider, path } => {
                let detail = vec![("path".into(), path.as_path().display().to_string())];
                inventory.auth.push(DiscoveryFact { name: provider.clone(), detail });
            }
            EnvironmentAssertion::EnvVarSet { key, .. } => {
                let detail = vec![("value".into(), "<set>".into())];
                inventory.env_vars.push(DiscoveryFact { name: key.clone(), detail });
            }
            EnvironmentAssertion::BinaryUnanswered { .. }
            | EnvironmentAssertion::ServiceEndpoint { .. }
            | EnvironmentAssertion::VcsCheckoutDetected { .. }
            | EnvironmentAssertion::RemoteHost { .. }
            | EnvironmentAssertion::OriginForge { .. }
            | EnvironmentAssertion::ForgeOverride { .. }
            | EnvironmentAssertion::GithubReader { .. } => {}
        }
    }

    inventory.binaries.sort_by(|a, b| a.name.cmp(&b.name));
    inventory.sockets.sort_by(|a, b| a.name.cmp(&b.name));
    inventory.auth.sort_by(|a, b| a.name.cmp(&b.name));
    inventory.env_vars.sort_by(|a, b| a.name.cmp(&b.name));

    inventory
}

pub fn unmet_requirement_to_proto(factory: &str, requirement: &UnmetRequirement) -> UnmetRequirementInfo {
    let (kind, value) = match requirement {
        UnmetRequirement::MissingBinary(binary) => ("missing_binary", Some(binary.clone())),
        UnmetRequirement::Unanswered(name) => ("unanswered", Some(name.clone())),
        UnmetRequirement::MissingEnvVar(key) => ("missing_env_var", Some(key.clone())),
        UnmetRequirement::MissingAuth(provider) => ("missing_auth", Some(provider.clone())),
        UnmetRequirement::MissingConfig(key) => ("missing_config", Some(key.clone())),
        UnmetRequirement::MissingRemoteHost(host) => ("missing_remote_host", Some(host.clone())),
        UnmetRequirement::NoVcsCheckout => ("no_vcs_checkout", None),
        UnmetRequirement::UnknownProviderPreference { key, .. } => ("unknown_provider_preference", Some(key.clone())),
    };

    UnmetRequirementInfo { factory: factory.to_string(), kind: kind.to_string(), value }
}
