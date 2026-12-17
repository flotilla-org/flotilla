//! Discovery-time Forgejo connection and credential resolution shared by
//! the change-request and issue-tracker factories.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use flotilla_config::provider_config::ForgejoIssueTrackerConfig;
use flotilla_discovery_api::provider_config::ProviderConfig;
use flotilla_discovery_api::provider_config::ProviderConfigView;
use flotilla_discovery_api::EnvironmentBag;
use flotilla_discovery_api::UnmetRequirement;
use flotilla_paths::path_context::DaemonHostPath;
use flotilla_provider_runtime::{HttpClient, ReqwestHttpClient};
use flotilla_resources::ForgeKind;

use crate::{ForgejoAuth, ForgejoIssueProviderConfig, FORGEJO_AUTH_PROVIDER};

/// The last Forgejo authentication failure one factory told, per forge: a standing failure is
/// probed again by every lookup, and is told once, again only when it changes, and once more when
/// it ends. A factory serves every forge, so each forge's failure is its own (#4853 D9): one
/// forge's success says nothing of another's failure, and the two do not take turns being told.
/// Held in memory by the factory; a restart tells it afresh.
#[derive(Clone, Debug, Default)]
pub struct AuthReport(Arc<Mutex<BTreeMap<String, String>>>);

impl AuthReport {
    fn failed(&self, forge: &str, error: &str) {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if last.get(forge).map(String::as_str) != Some(error) {
            tracing::warn!(%forge, %error, "Forgejo authentication unavailable");
            last.insert(forge.to_owned(), error.to_owned());
        }
    }

    fn resolved(&self, forge: &str) {
        if self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(forge).is_some() {
            tracing::info!(%forge, "Forgejo authentication available");
        }
    }
}

/// The forge a lookup is for, as its authentication is told: the Forge it names, else the
/// configured Forgejo service.
fn reported_forge(env: &EnvironmentBag, settings: &ProviderConfig) -> String {
    if let Some(flotilla_config::forge_override::ForgeOverride::Forgejo { endpoint_url, .. }) = env.forge_override() {
        return endpoint_url.trim_end_matches('/').to_owned();
    }
    env.find_origin_forge()
        .map(|forge| forge.https_url.trim_end_matches('/').to_owned())
        .or_else(|| {
            settings.issue_tracker.forgejo.as_ref().and_then(|forgejo| forgejo.service_url.as_deref()).map(|url| url.trim().to_owned())
        })
        .unwrap_or_else(|| "Forgejo".to_owned())
}

/// Resolve the Forgejo connection and its transport off the async runtime,
/// bounding the credential and CA file reads by the shared probe timeout. An
/// authentication failure is told through `report`.
pub async fn bounded_forgejo_provider_config(
    env: &EnvironmentBag,
    config: &dyn ProviderConfigView,
    settings: &ProviderConfig,
    http: Arc<dyn HttpClient>,
    report: &AuthReport,
) -> Result<(ForgejoIssueProviderConfig, Arc<dyn HttpClient>), Vec<UnmetRequirement>> {
    let forge = reported_forge(env, settings);
    let env = env.clone();
    let settings = settings.clone();
    let config = config.base_path().clone();
    let resolved =
        flotilla_provider_runtime::probe::blocking("Forgejo credential", flotilla_provider_runtime::probe::PROBE_TIMEOUT, move || {
            Ok(forgejo_provider_config(&env, &config, &settings)
                .and_then(|resolved| Ok((resolved, forgejo_transport(&env, http).map_err(Refused::from)?))))
        })
        .await
        .map_err(|error| vec![UnmetRequirement::MissingAuth(error)])?;
    // Told here, on the caller's task, rather than on the blocking thread that read the files.
    match resolved {
        Ok(resolved) => {
            report.resolved(&forge);
            Ok(resolved)
        }
        Err(Refused { unmet, auth }) => {
            if let Some(error) = auth {
                report.failed(&forge, &error);
            }
            Err(unmet)
        }
    }
}

/// Why the connection was not resolved, with the authentication failure's cause when that was it.
#[derive(Debug)]
struct Refused {
    unmet: Vec<UnmetRequirement>,
    auth: Option<String>,
}

impl From<Vec<UnmetRequirement>> for Refused {
    fn from(unmet: Vec<UnmetRequirement>) -> Self {
        Self { unmet, auth: None }
    }
}

fn forgejo_provider_config(
    env: &EnvironmentBag,
    config: &DaemonHostPath,
    settings: &ProviderConfig,
) -> Result<ForgejoIssueProviderConfig, Refused> {
    if let Some(binding) = env.forge_override() {
        binding.validate().map_err(|error| vec![UnmetRequirement::MissingConfig(error)])?;
        let identity = env.repo_identity().ok_or_else(|| vec![UnmetRequirement::MissingRemoteHost("origin".into())])?;
        let flotilla_config::forge_override::ForgeOverride::Forgejo { endpoint_url, token_path, .. } = binding;
        let auth_bag =
            EnvironmentBag::new().with(flotilla_discovery_api::EnvironmentAssertion::auth_file(FORGEJO_AUTH_PROVIDER, token_path));
        let auth = resolve_forgejo_auth(&auth_bag, config, &ForgejoIssueTrackerConfig::default())
            .map_err(|error| vec![UnmetRequirement::MissingAuth(error)])?;
        let mut resolved = ForgejoIssueProviderConfig::new(
            format!("https://{}", identity.authority),
            Some(format!("{}/api/v1", endpoint_url.trim_end_matches('/'))),
            auth,
        );
        resolved.kind = env.find_origin_forge().map_or_else(
            || if identity.authority.eq_ignore_ascii_case("github.com") { ForgeKind::Github } else { ForgeKind::Forgejo },
            |forge| forge.kind,
        );
        return Ok(resolved);
    }
    let forge = env.find_origin_forge().filter(|forge| forge.kind == ForgeKind::Forgejo);
    let forgejo = settings.issue_tracker.forgejo.clone().unwrap_or_default();
    let service_url = forge
        .map(|forge| forge.https_url.as_str())
        .or_else(|| forgejo.service_url.as_deref().map(str::trim).filter(|url| !url.is_empty()))
        .ok_or_else(|| vec![UnmetRequirement::MissingConfig("[issue_tracker.forgejo].service_url or Forge".into())])?;
    let auth = resolve_forgejo_auth(env, config, &forgejo)
        .map_err(|error| Refused { unmet: vec![UnmetRequirement::MissingAuth(FORGEJO_AUTH_PROVIDER.into())], auth: Some(error) })?;
    Ok(ForgejoIssueProviderConfig::new(service_url.into(), forgejo.api_base_url, auth))
}

/// The given transport, or for a forge override with `ca_path` one that also
/// trusts that file's roots; a CA that cannot build a client refuses the provider.
fn forgejo_transport(env: &EnvironmentBag, http: Arc<dyn HttpClient>) -> Result<Arc<dyn HttpClient>, Vec<UnmetRequirement>> {
    let Some(flotilla_config::forge_override::ForgeOverride::Forgejo { ca_path: Some(path), .. }) = env.forge_override() else {
        return Ok(http);
    };
    let refuse = |error: String| vec![UnmetRequirement::MissingConfig(format!("forge override ca_path {path}: {error}"))];
    let pem = std::fs::read(path).map_err(|error| refuse(error.to_string()))?;
    let transport = ReqwestHttpClient::restricted(None, Some(&pem)).map_err(refuse)?;
    Ok(Arc::new(transport))
}

fn resolve_forgejo_auth(env: &EnvironmentBag, config: &DaemonHostPath, forgejo: &ForgejoIssueTrackerConfig) -> Result<ForgejoAuth, String> {
    if env.find_origin_forge().is_some_and(|forge| forge.kind == ForgeKind::Forgejo) && env.find_auth_path(FORGEJO_AUTH_PROVIDER).is_none()
    {
        return Err("no explicit daemon credential configured for Forgejo Forge".into());
    }
    // Credential sources are host paths that may start with `~/`, as in
    // project-map manifests; expand them like a configured token_path.
    let path = env
        .find_auth_path(FORGEJO_AUTH_PROVIDER)
        .map(|path| config_path(&config_parent(config), &path.as_path().to_string_lossy()))
        .map_or_else(|| resolve_forgejo_token_path(config, forgejo), Ok)?;
    let token =
        std::fs::read_to_string(&path).map_err(|error| format!("forgejo token file {}: {error}", path.display()))?.trim().to_string();
    if token.is_empty() {
        return Err(format!("forgejo token file {} is empty", path.display()));
    }
    Ok(ForgejoAuth { token, token_path: path })
}

fn config_parent(config: &DaemonHostPath) -> PathBuf {
    config.as_path().parent().map(PathBuf::from).unwrap_or_else(|| config.as_path().to_path_buf())
}

fn resolve_forgejo_token_path(config: &DaemonHostPath, forgejo: &ForgejoIssueTrackerConfig) -> Result<PathBuf, String> {
    let config_parent = config_parent(config);
    if let Some(path) = &forgejo.token_path {
        return Ok(config_path(&config_parent, path));
    }
    if let Some(agent) = &forgejo.token_agent {
        return Ok(config_parent.join(format!("lab-forgejo-{agent}-token")));
    }
    let mut candidates = std::fs::read_dir(&config_parent)
        .map_err(|error| format!("read {}: {error}", config_parent.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("lab-forgejo-") && name.ends_with("-token"))
        })
        .collect::<Vec<_>>();
    candidates.sort();
    match candidates.as_slice() {
        [path] => Ok(path.clone()),
        [] => Err(format!(
            "no lab Forgejo token file found; set [issue_tracker.forgejo].token_path or create {}/lab-forgejo-<agent>-token",
            config_parent.display()
        )),
        _ => Err("multiple lab Forgejo token files found; set [issue_tracker.forgejo].token_path or token_agent".into()),
    }
}

fn config_path(config_parent: &Path, path: &str) -> PathBuf {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix("~/.config/") {
        return config_parent.join(rest);
    }
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    let path = PathBuf::from(path);
    if path.is_absolute() {
        path
    } else {
        config_parent.join(path)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use flotilla_config::provider_config::{ForgejoIssueTrackerConfig, IssueTrackerConfig};
    use flotilla_discovery_api::provider_config::ProviderConfig;
    use flotilla_discovery_api::EnvironmentAssertion;
    use flotilla_discovery_api::EnvironmentBag;
    use flotilla_paths::path_context::DaemonHostPath;
    use flotilla_resources::{ForgeKind, ForgeSpec};

    use super::{config_path, forgejo_provider_config, resolve_forgejo_auth};

    fn write_token(base: &std::path::Path, name: &str) {
        std::fs::create_dir_all(base).expect("create config parent");
        std::fs::write(base.join(name), "test-token\n").expect("write token");
    }

    #[test]
    fn forgejo_origin_overrides_conflicting_configured_service_url() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_token(dir.path(), "lab-forgejo-coder-token");
        let config_base = DaemonHostPath::new(dir.path().join("flotilla"));
        let forge = ForgeSpec::builder()
            .forge_id("lab".into())
            .kind(ForgeKind::Forgejo)
            .hosts(BTreeSet::from(["forgejo.lab.flotilla.work".into()]))
            .https_url("https://forgejo.lab.flotilla.work".into())
            .git_ssh_host("forgejo.lab.flotilla.work".into())
            .build();
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::origin_forge(forge))
            .with(EnvironmentAssertion::auth_file("forgejo", dir.path().join("lab-forgejo-coder-token")));
        let configured = ForgejoIssueTrackerConfig { service_url: Some("https://forgejo.example.test".into()), ..Default::default() };

        let resolved = forgejo_provider_config(
            &bag,
            &config_base,
            &ProviderConfig { issue_tracker: IssueTrackerConfig { forgejo: Some(configured), ..Default::default() }, ..Default::default() },
        )
        .expect("Forgejo config");
        assert_eq!(resolved.service_url, "https://forgejo.lab.flotilla.work");
    }

    #[test]
    fn config_path_expands_home_relative_token_paths() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let resolved = config_path(std::path::Path::new("/tmp/config-parent"), "~/lab-token");

        assert_eq!(resolved, home.join("lab-token"));
    }

    #[test]
    fn forgejo_auth_uses_discovered_credential_before_config_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let selected = dir.path().join("selected-token");
        std::fs::write(&selected, "selected\n").expect("selected token");
        let config_base = DaemonHostPath::new(dir.path().join("flotilla"));
        let bag = EnvironmentBag::new().with(EnvironmentAssertion::auth_file("forgejo", &selected));

        let auth = resolve_forgejo_auth(&bag, &config_base, &ForgejoIssueTrackerConfig::default()).expect("discovered auth");
        assert_eq!(auth.token_path, selected);
        assert_eq!(auth.token, "selected");
    }

    #[test]
    fn forgejo_auth_expands_a_home_relative_credential_source() {
        // Manifest credential sources are `~/.config/flotilla/credentials/...`;
        // the daemon must read them relative to its config, not as a literal `~`.
        let dir = tempfile::tempdir().expect("tempdir");
        let credentials = dir.path().join("flotilla").join("credentials");
        std::fs::create_dir_all(&credentials).expect("credentials dir");
        std::fs::write(credentials.join("lab-forgejo-daemon.token"), "daemon\n").expect("daemon token");
        let config_base = DaemonHostPath::new(dir.path().join("flotilla"));
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::auth_file("forgejo", "~/.config/flotilla/credentials/lab-forgejo-daemon.token"));

        let auth = resolve_forgejo_auth(&bag, &config_base, &ForgejoIssueTrackerConfig::default()).expect("expanded daemon credential");
        assert_eq!(auth.token_path, credentials.join("lab-forgejo-daemon.token"));
        assert_eq!(auth.token, "daemon");
    }
}

#[cfg(test)]
mod rehearsal_tests {
    use super::*;
    use flotilla_config::forge_override::ForgeOverride;
    use flotilla_discovery_api::EnvironmentAssertion;

    // The identity survives adapter substitution, while endpoint and credential
    // are selected exclusively from the explicit override, including mount paths.
    #[test]
    fn rehearsal_config_separates_identity_endpoint_and_credentials() {
        let temp = tempfile::tempdir().expect("token dir");
        let token = temp.path().join("fake-token");
        std::fs::write(&token, "fake-token\n").expect("fake credential");
        let bag = EnvironmentBag::new()
            .with(EnvironmentAssertion::remote_host("github.com", "team", "repo", "origin"))
            .with(EnvironmentAssertion::auth_file("forgejo", "/must-not-read-real-token"))
            .with(EnvironmentAssertion::ForgeOverride {
                binding: ForgeOverride::Forgejo {
                    endpoint_url: "https://fake:3443/github/".into(),
                    token_path: token.to_string_lossy().into_owned(),
                    ca_path: None,
                },
            });
        let resolved =
            forgejo_provider_config(&bag, &DaemonHostPath::new(temp.path()), &ProviderConfig::default()).expect("rehearsal config");
        assert_eq!(resolved.service_url, "https://github.com");
        assert_eq!(resolved.api_base_url, "https://fake:3443/github/api/v1");
        assert_eq!(resolved.auth.token_path, token);
        assert_eq!(resolved.auth.token, "fake-token");
        assert_eq!(resolved.change_request_url("team/repo", "17"), "https://github.com/team/repo/pull/17");
        std::fs::remove_file(&token).expect("remove fake credential");
        assert!(
            forgejo_provider_config(&bag, &DaemonHostPath::new(temp.path()), &ProviderConfig::default()).is_err(),
            "missing fake credentials cannot fall back to real ones"
        );
    }

    // Without `ca_path` the injected transport serves the override; with one, a
    // transport trusting that file's roots does. A file that is not a certificate
    // refuses the provider rather than falling back to platform roots.
    #[test]
    fn rehearsal_ca_selects_the_transport_and_a_bad_one_refuses_it() {
        let temp = tempfile::tempdir().expect("scratch dir");
        let not_a_certificate = temp.path().join("not-a-certificate");
        std::fs::write(&not_a_certificate, "fake-token\n").expect("scratch file");
        let ca = concat!(env!("CARGO_MANIFEST_DIR"), "/../flotilla-fake-forge/tests/fixtures/ca.pem");
        let bag = |ca_path: Option<&str>| {
            EnvironmentBag::new().with(EnvironmentAssertion::ForgeOverride {
                binding: ForgeOverride::Forgejo {
                    endpoint_url: "https://fake:3443/github".into(),
                    token_path: "/tokens/fake".into(),
                    ca_path: ca_path.map(Into::into),
                },
            })
        };
        let injected: Arc<dyn HttpClient> = Arc::new(ReqwestHttpClient::new());
        let transport = |ca_path| forgejo_transport(&bag(ca_path), Arc::clone(&injected));
        assert!(Arc::ptr_eq(&transport(None).expect("no CA"), &injected));
        assert!(!Arc::ptr_eq(&transport(Some(ca)).expect("override CA"), &injected));
        let Err(unmet) = transport(Some(&not_a_certificate.to_string_lossy())) else { panic!("a bad CA must refuse the provider") };
        assert!(matches!(unmet.as_slice(), [UnmetRequirement::MissingConfig(message)] if message.contains("ca_path")), "{unmet:?}");
    }
}
