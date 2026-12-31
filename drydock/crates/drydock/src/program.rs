//! A managed host's program, run as drydock's helper: it ends with this process, says why it
//! failed, and what it writes goes to the log with secrets masked.
use crate::{
    config::{Config, credential_reference},
    credentials::{BuiltinCredentials, CredentialReference, CredentialSource},
};
use drydock_protocol::{DiagnosticMasker, ProviderConfiguration};
use rigging_process::{
    ProcessEnvVars,
    helper::{Ended, Helper, Log, Restart, Runs, Spec},
};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

/// The flag a managed host is given its Local Endpoint with: a Unix
/// socket, or on Windows a named pipe.
const ENDPOINT_FLAG: &str = if cfg!(unix) { "--unix" } else { "--pipe" };

/// Masks a host's settings and credentials in what it says.
#[derive(Clone, Default)]
pub(crate) struct Masker(Arc<Mutex<DiagnosticMasker>>);
impl Masker {
    /// Masks everything `config` names: what a host started to look at it could tell.
    pub async fn of(config: &Config) -> Self {
        let masker = Self::default();
        let mut references = Vec::new();
        for provider in config.providers.values() {
            masker.remember_settings(&provider.configuration());
            references.extend(provider.credential.as_ref().and_then(|source| credential_reference(source, &ProcessEnvVars).ok()));
        }
        masker.remember_credentials(&BuiltinCredentials::default(), &references).await;
        masker
    }
    pub fn text(&self, text: &str) -> String {
        self.0.lock().unwrap().text(text)
    }
    pub fn remember(&self, secret: &str) {
        let mut masker = self.0.lock().unwrap();
        masker.remember(secret);
        // A host's output is logged by the line, so a secret of several is masked in each.
        for line in secret.lines().filter(|line| line.len() < secret.len() && line.trim().len() >= 8) {
            masker.remember(line);
        }
    }
    /// Settings are not diagnostics. Mask string values even if a host
    /// mistakenly includes them in what it says.
    pub fn remember_settings(&self, provider: &ProviderConfiguration) {
        fn strings(value: &serde_json::Value, masker: &Masker) {
            match value {
                serde_json::Value::String(s) => masker.remember(s),
                serde_json::Value::Array(a) => a.iter().for_each(|v| strings(v, masker)),
                serde_json::Value::Object(o) => o.values().for_each(|v| strings(v, masker)),
                _ => {}
            }
        }
        provider.settings.values().for_each(|value| strings(value, self));
    }
    /// A host inherits this process's environment, so it can tell a credential it was never given.
    pub async fn remember_credentials(&self, source: &dyn CredentialSource, references: impl IntoIterator<Item = &CredentialReference>) {
        for reference in references {
            if let Ok(credential) = source.resolve(reference).await {
                self.remember(credential.value.expose());
            }
        }
    }
}

struct HostLog {
    host: String,
    masker: Masker,
}
impl Log for HostLog {
    fn output(&mut self, line: &str) {
        // As Debug, so that a host's control characters cannot forge a record.
        tracing::info!(host = %self.host, line = ?self.masker.text(line), "host output");
    }
    fn note(&mut self, note: &str) {
        tracing::warn!(host = %self.host, "host {note}");
    }
}

/// Start `command`, serving `endpoint`, as host `name`.
pub(crate) fn start(
    name: &str,
    command: &[String],
    endpoint: &Path,
    folder: Option<&Path>,
    restart: Option<Restart>,
    masker: &Masker,
) -> Result<(Helper, Runs), String> {
    let (program, args) = command.split_first().ok_or("empty host command")?;
    let mut spec = Spec::new(program);
    spec.args = args.iter().map(Into::into).chain([ENDPOINT_FLAG.into(), endpoint.into()]).collect();
    spec.folder = folder.map(Into::into);
    spec.restart = restart;
    if cfg!(unix) {
        spec.stale = vec![endpoint.into()];
    }
    Ok(Helper::start(spec, HostLog { host: name.into(), masker: masker.clone() }))
}

/// How a host ended and what it said last, `then` between them.
pub(crate) fn reason(ended: &Ended, then: &str, masker: &Masker) -> String {
    let said = if ended.output.is_empty() { String::new() } else { format!(": {}", masker.text(&ended.output)) };
    format!("host {}{then}{said}", ended.why)
}
