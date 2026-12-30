//! Environment facts and typed queries shared by detectors and providers.
use crate::UnmetRequirement;
use flotilla_paths::path_context::{DaemonHostPath, ExecutionEnvironmentPath};
use flotilla_resources::ForgeSpec;
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
};

// ---------------------------------------------------------------------------
// Environment assertion types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum VcsKind {
    Git,
    Jujutsu,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EnvironmentAssertion {
    BinaryAvailable {
        name: String,
        path: ExecutionEnvironmentPath,
        version: Option<String>,
    },
    /// The probe for this binary has given no answer: not known to be there, or to be absent.
    BinaryUnanswered {
        name: String,
    },
    EnvVarSet {
        key: String,
        value: String,
    },
    VcsCheckoutDetected {
        root: ExecutionEnvironmentPath,
        kind: VcsKind,
        is_main_checkout: bool,
    },
    RemoteHost {
        host: String,
        owner: String,
        repo: String,
        remote_name: String,
    },
    OriginForge {
        spec: ForgeSpec,
    },
    /// Execution binding only: the origin identity and remote remain unchanged.
    ForgeOverride {
        binding: flotilla_config::forge_override::ForgeOverride,
    },
    /// The named credential the origin's GitHub is read with, in place of the host's `gh` login.
    GithubReader {
        credential: String,
    },
    AuthFileExists {
        provider: String,
        path: ExecutionEnvironmentPath,
    },
    SocketAvailable {
        name: String,
        path: DaemonHostPath,
    },
    /// Where the commands of the program `name` reach its server, and what chose it, in words an
    /// operator can look up.
    ServiceEndpoint {
        name: String,
        endpoint: String,
        source: String,
        /// The endpoint is reached with certificates that only the account's own configuration of
        /// the program holds.
        account_certificates: bool,
    },
}

impl EnvironmentAssertion {
    pub fn binary(name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self::BinaryAvailable { name: name.into(), path: ExecutionEnvironmentPath::new(path.into()), version: None }
    }

    pub fn versioned_binary(name: impl Into<String>, path: impl Into<PathBuf>, version: impl Into<String>) -> Self {
        Self::BinaryAvailable { name: name.into(), path: ExecutionEnvironmentPath::new(path.into()), version: Some(version.into()) }
    }

    pub fn env_var(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self::EnvVarSet { key: key.into(), value: value.into() }
    }

    pub fn vcs_checkout(root: impl Into<PathBuf>, kind: VcsKind, is_main_checkout: bool) -> Self {
        Self::VcsCheckoutDetected { root: ExecutionEnvironmentPath::new(root.into()), kind, is_main_checkout }
    }

    pub fn remote_host(host: impl Into<String>, owner: impl Into<String>, repo: impl Into<String>, remote_name: impl Into<String>) -> Self {
        Self::RemoteHost { host: host.into(), owner: owner.into(), repo: repo.into(), remote_name: remote_name.into() }
    }

    pub fn origin_forge(spec: ForgeSpec) -> Self {
        Self::OriginForge { spec }
    }

    pub fn auth_file(provider: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self::AuthFileExists { provider: provider.into(), path: ExecutionEnvironmentPath::new(path.into()) }
    }

    pub fn socket(name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self::SocketAvailable { name: name.into(), path: DaemonHostPath::new(path.into()) }
    }
}

// ---------------------------------------------------------------------------
// EnvironmentBag — typed query over collected assertions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnvironmentBag {
    assertions: Vec<EnvironmentAssertion>,
    // Only provisioned discovery supplies this baseline. Keep its provenance
    // separate from observations subsequently merged into the bag.
    provisioned_environment: Option<HashMap<String, String>>,
    /// The probes, as [`HostDetector::describe`](crate::HostDetector::describe) names them, that
    /// have not answered: what they look for is unknown, not missing.
    unanswered: BTreeSet<String>,
}

impl EnvironmentBag {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a bag with the configured baseline for provisioned discovery.
    /// Subsequent observations do not replace this baseline.
    pub fn provisioned(environment: HashMap<String, String>) -> Self {
        Self { assertions: Vec::new(), provisioned_environment: Some(environment), unanswered: BTreeSet::new() }
    }

    /// Public read access to the raw assertions, for conversion to protocol types.
    pub fn assertions(&self) -> &[EnvironmentAssertion] {
        &self.assertions
    }

    pub fn with(mut self, assertion: EnvironmentAssertion) -> Self {
        self.assertions.push(assertion);
        self
    }

    pub fn extend<I: IntoIterator<Item = EnvironmentAssertion>>(mut self, assertions: I) -> Self {
        self.assertions.extend(assertions);
        self
    }

    /// This bag with the facts one probe gave before replaced by those it gives now.
    pub fn replace(mut self, before: &[EnvironmentAssertion], now: Vec<EnvironmentAssertion>) -> Self {
        for fact in before {
            if let Some(position) = self.assertions.iter().position(|held| held == fact) {
                self.assertions.remove(position);
            }
        }
        self.extend(now)
    }

    /// Whether the probe for `binary` has given no answer.
    pub fn is_unanswered(&self, binary: &str) -> bool {
        self.assertions.iter().any(|fact| matches!(fact, EnvironmentAssertion::BinaryUnanswered { name } if name == binary))
    }

    /// What a provider that needs `binary`, which this bag does not hold, lacks.
    pub fn lacks_binary(&self, binary: &str) -> UnmetRequirement {
        if self.is_unanswered(binary) {
            UnmetRequirement::Unanswered(binary.to_owned())
        } else {
            UnmetRequirement::MissingBinary(binary.to_owned())
        }
    }

    /// This bag with `probes` as the ones that have not answered.
    pub fn with_unanswered(mut self, probes: BTreeSet<String>) -> Self {
        self.unanswered = probes;
        self
    }

    /// The probes that have not answered.
    pub fn unanswered(&self) -> &BTreeSet<String> {
        &self.unanswered
    }

    pub fn find_binary(&self, name: &str) -> Option<&ExecutionEnvironmentPath> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::BinaryAvailable { name: n, path, .. } if n == name => Some(path),
            _ => None,
        })
    }

    /// Configured vessel environment, absent for host-direct discovery.
    pub fn provisioned_environment(&self) -> Option<&HashMap<String, String>> {
        self.provisioned_environment.as_ref()
    }

    pub fn find_env_var(&self, key: &str) -> Option<&str> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::EnvVarSet { key: k, value } if k == key => Some(value.as_str()),
            _ => None,
        })
    }

    /// Find a remote matching a host, preferring origin.
    pub fn find_remote_host(&self, host: &str) -> Option<(&str, &str, &str)> {
        let mut first_match = None;
        for a in &self.assertions {
            if let EnvironmentAssertion::RemoteHost { host: candidate, owner, repo, remote_name } = a {
                if candidate.eq_ignore_ascii_case(host) {
                    if remote_name == "origin" {
                        return Some((owner.as_str(), repo.as_str(), remote_name.as_str()));
                    }
                    if first_match.is_none() {
                        first_match = Some((owner.as_str(), repo.as_str(), remote_name.as_str()));
                    }
                }
            }
        }
        first_match
    }

    pub fn find_origin_remote(&self) -> Option<(&str, &str, &str)> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::RemoteHost { host, owner, repo, remote_name } if remote_name == "origin" => {
                Some((host.as_str(), owner.as_str(), repo.as_str()))
            }
            _ => None,
        })
    }

    pub fn forge_override(&self) -> Option<&flotilla_config::forge_override::ForgeOverride> {
        self.assertions.iter().find_map(|assertion| match assertion {
            EnvironmentAssertion::ForgeOverride { binding } => Some(binding),
            _ => None,
        })
    }

    /// The credential GitHub is read with; `None` is the host's `gh` login.
    pub fn github_reader(&self) -> Option<&str> {
        self.assertions.iter().find_map(|assertion| match assertion {
            EnvironmentAssertion::GithubReader { credential } => Some(credential.as_str()),
            _ => None,
        })
    }

    /// Provider selection may differ from the logical forge kind in rehearsal.
    pub fn uses_forgejo(&self) -> bool {
        self.forge_override().is_some()
            || self.find_origin_forge().is_some_and(|forge| forge.kind == flotilla_resources::ForgeKind::Forgejo)
    }

    pub fn find_origin_forge(&self) -> Option<&ForgeSpec> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::OriginForge { spec } => Some(spec),
            _ => None,
        })
    }

    pub fn remote_hosts(&self) -> Vec<&EnvironmentAssertion> {
        self.assertions.iter().filter(|a| matches!(a, EnvironmentAssertion::RemoteHost { .. })).collect()
    }

    pub fn has_auth(&self, provider: &str) -> bool {
        self.find_auth_path(provider).is_some()
    }

    pub fn find_auth_path(&self, provider: &str) -> Option<&ExecutionEnvironmentPath> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::AuthFileExists { provider: p, path } if p == provider => Some(path),
            _ => None,
        })
    }

    pub fn find_socket(&self, name: &str) -> Option<&DaemonHostPath> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::SocketAvailable { name: n, path, .. } if n == name => Some(path),
            _ => None,
        })
    }

    /// The endpoint the program `name` reaches its server at, what chose it, and whether it needs
    /// the account's own certificates.
    pub fn find_service_endpoint(&self, name: &str) -> Option<(&str, &str, bool)> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::ServiceEndpoint { name: n, endpoint, source, account_certificates } if n == name => {
                Some((endpoint.as_str(), source.as_str(), *account_certificates))
            }
            _ => None,
        })
    }

    pub fn find_vcs_checkout(&self, kind: VcsKind) -> Option<(&ExecutionEnvironmentPath, bool)> {
        self.assertions.iter().find_map(|a| match a {
            EnvironmentAssertion::VcsCheckoutDetected { root, kind: k, is_main_checkout } if *k == kind => Some((root, *is_main_checkout)),
            _ => None,
        })
    }

    /// Return `owner/repo` from origin.
    pub fn repo_slug(&self) -> Option<String> {
        self.repo_identity().map(|identity| identity.path)
    }

    /// Create a new bag containing assertions from both `self` and `other`.
    /// The first provisioned baseline wins: use `self`'s, or `other`'s if absent.
    pub fn merge(&self, other: &EnvironmentBag) -> EnvironmentBag {
        let mut merged = self.clone();
        merged.assertions.extend(other.assertions.clone());
        if merged.provisioned_environment.is_none() {
            merged.provisioned_environment.clone_from(&other.provisioned_environment);
        }
        merged
    }

    /// Derive a `RepoIdentity` from the environment bag.
    ///
    /// Uses the origin remote, whose authority is independent of the forge kind.
    pub fn repo_identity(&self) -> Option<flotilla_protocol::RepoIdentity> {
        self.find_origin_remote().map(|(host, owner, repo)| {
            let forge_identity = self.find_origin_forge().and_then(|forge| {
                forge.repository_path(&format!("https://{host}/{owner}/{repo}")).ok().flatten().map(|(owner, repo)| {
                    (forge.https_url.trim_start_matches("https://").trim_end_matches('/').to_string(), format!("{owner}/{repo}"))
                })
            });
            let (authority, path) = forge_identity.unwrap_or_else(|| (host.to_string(), format!("{owner}/{repo}")));
            flotilla_protocol::RepoIdentity { authority, path }
        })
    }
}

const HOST_ENVIRONMENT_KEYS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
];

/// Host variables preserved when constructing provider execution environments.
pub fn host_environment_keys() -> &'static [&'static str] {
    HOST_ENVIRONMENT_KEYS
}
