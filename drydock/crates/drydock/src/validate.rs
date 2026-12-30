//! Checking a configuration document before a daemon runs it. Loading it makes
//! drydock's own checks; then each provider is configured, one at a time, on
//! the host that would load its module, as drydockd would configure it, so
//! the module checks its settings. No credential is delivered and no daemon
//! starts. A managed host is started for the check and stopped after it; on
//! an external host each provider is added by merge patch under a name of its
//! own and removed again, so the host's live providers are untouched.
use crate::{
    api::{ConfigUpdate, ProviderApi},
    config::Config,
    daemon::{HostOption, Opened, open_host},
    program::Masker,
};
use drydock_protocol::*;
use rigging_process::helper::Helper;
use serde::Serialize;
use std::{collections::BTreeMap, path::Path};

/// Each configured provider's verdict. The document is valid when every one is.
#[derive(Debug, Serialize)]
pub struct Report {
    pub valid: bool,
    pub providers: BTreeMap<String, Verdict>,
}
#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Verdict {
    Valid,
    /// Its host, drydockd's checks, or a contradiction refused its configuration.
    Refused {
        reason: String,
    },
    /// No host can load its module, so its settings went unchecked.
    MissingTool {
        reason: String,
    },
}

/// Check `config` against the hosts `options` name, in routing order. `run`
/// is a private directory for the hosts' sockets.
pub async fn validate(config: &Config, run: &Path, options: Vec<HostOption>) -> Result<Report, String> {
    crate::local::private_dir(run)?;
    let masker = Masker::of(config).await;
    let mut verdicts = BTreeMap::new();
    let mut unchecked: BTreeMap<&String, &crate::config::Provider> = config.providers.iter().collect();
    let scratch = uuid::Uuid::new_v4().simple().to_string();
    for (i, option) in options.iter().enumerate() {
        let socket = crate::local::endpoint(run, &format!("validate-{i}"));
        let Opened { client: host, hello, program } = match open_host(option, &socket, &masker).await {
            Ok(opened) => opened,
            Err(_) if option.optional => continue,
            Err(error) => return Err(format!("host {}: {error}", option.name)),
        };
        let loads = |p: &crate::config::Provider| hello.loadable_modules.iter().any(|m| m.name == p.module);
        let mine: BTreeMap<_, _> = unchecked.iter().filter(|(_, p)| loads(p)).map(|(name, p)| ((*name).clone(), *p)).collect();
        unchecked.retain(|_, p| !loads(p));
        if mine.is_empty() {
            stop(program).await;
            continue;
        }
        // Each provider under a name of its own, added by merge patch to an
        // external host, so the host's live providers are untouched.
        let prefix = format!("validate-{scratch}-");
        let named = |name: &str| format!("{prefix}{name}");
        let configuration = Configuration {
            providers: mine
                .iter()
                .map(|(name, p)| {
                    let mut configuration = p.configuration();
                    if p.parent.is_some() {
                        configuration.endpoint = Some(Local::Unix(run.join(format!("{name}.endpoint")).to_string_lossy().into_owned()));
                    }
                    (named(name), configuration)
                })
                .collect(),
        };
        let runtime = crate::runtime::Runtime::new(crate::runtime::remote::registry(host.clone(), &hello));
        let kept = Default::default();
        let document = if program.is_some() { crate::Document::Owned { kept: &kept } } else { crate::Document::Shared };
        let result = match crate::configure_each(&host, &runtime, &configuration, document).await {
            Ok(refused) => runtime.providers().await.map(|declarations| (refused, declarations)).map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        runtime.stop();
        if program.is_none() {
            let removed: serde_json::Map<_, _> =
                configuration.providers.keys().map(|name| (name.clone(), serde_json::Value::Null)).collect();
            let _ = host.configure(ConfigUpdate::MergePatch(serde_json::json!({ "providers": removed }))).await;
        }
        stop(program).await;
        let (refused, declarations) = result.map_err(|error| format!("host {}: {error}", option.name))?;
        for name in mine.keys() {
            let verdict = match refused.get(&named(name)) {
                Some(reason) => Verdict::Refused { reason: reason.replace(&prefix, "") },
                None => declarations
                    .iter()
                    .find(|d| d.provider == named(name))
                    .and_then(|d| config.pull_contradiction(name, &d.capabilities))
                    .map_or(Verdict::Valid, |reason| Verdict::Refused { reason }),
            };
            verdicts.insert(name.clone(), verdict);
        }
    }
    for (name, p) in unchecked {
        verdicts.insert(name.clone(), Verdict::MissingTool { reason: format!("no installed host can load module {:?}", p.module) });
    }
    Ok(Report { valid: verdicts.values().all(|v| *v == Verdict::Valid), providers: verdicts })
}
async fn stop(program: Option<Helper>) {
    if let Some(program) = program {
        program.stop().await;
    }
}
