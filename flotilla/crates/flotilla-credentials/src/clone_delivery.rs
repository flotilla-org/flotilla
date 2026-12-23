//! Credential delivery for a cloud vessel's fresh clone (#4218).
//!
//! A cloud vessel clones its repositories before any crew session exists. The
//! clone takes the material the session later receives, through the same
//! delivery path, and runs Git with the delivered environment.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_provider_runtime::{ChannelLabel, CommandRewrite, CommandRunner, RefusableCall};
use flotilla_resources::CloneCredentials;
use futures::future::BoxFuture;
use sha2::{Digest, Sha256};

use crate::credential::{shell_single_quote, CredentialStore};

/// Sources the delivered environment, then runs Git with the remaining
/// arguments. Only Git's messages take the C locale, so its sign-in refusals
/// read as the daemon matches them; paths and names keep the vessel's locale.
const GIT_WITH_ENVIRONMENT: &str = "set -a; . \"$0\" || exit; set +a; LC_ALL= LC_MESSAGES=C exec git \"$@\"";

impl CredentialStore {
    /// Deliver a clone's granted credentials into `environment_ref` and return a
    /// runner whose Git commands see the delivered environment. The environment
    /// reaches Git through a private file in the delivery directory, never argv,
    /// since an adapter such as `gh` delivers its token as a variable. A digest
    /// of `target` names the file, so concurrent clones in one vessel keep their
    /// own; [`CloneDelivery::finish`] removes it once the clone's Git is done.
    pub fn prepare_clone<'a>(
        &'a self,
        environment_ref: &'a str,
        target: &'a str,
        credentials: &'a CloneCredentials,
        runner: Arc<dyn CommandRunner>,
    ) -> BoxFuture<'a, Result<CloneDelivery, String>> {
        Box::pin(async move {
            let env = self
                .prepare_scoped_with_permissions(
                    environment_ref,
                    &credentials.refs,
                    &credentials.scopes,
                    &credentials.permissions,
                    Arc::clone(&runner),
                )
                .await?;
            if env.is_empty() {
                return Ok(CloneDelivery { runner, env_file: None });
            }
            let contents = environment_file(&env);
            let digest = Sha256::digest(target.as_bytes()).iter().take(12).map(|byte| format!("{byte:02x}")).collect::<String>();
            let env_file = self.delivery_paths(&*runner).await?.base.join("credentials").join(format!("clone-{digest}.env"));
            let env_file =
                env_file.into_os_string().into_string().map_err(|path| format!("clone credential path {path:?} is not UTF-8"))?;
            runner
                .write_file_with_mode(Path::new(&env_file), &contents, 0o600)
                .await
                .map_err(|error| format!("write clone credential environment: {error}"))?;
            Ok(CloneDelivery {
                runner: Arc::new(CloneCredentialRunner { inner: runner, env_file: env_file.clone() }),
                env_file: Some(env_file),
            })
        })
    }
}

/// The delivered environment as `sh` sources it: each value single-quoted, so
/// none of its characters are interpreted.
fn environment_file(env: &[(String, String)]) -> String {
    debug_assert!(
        env.iter().all(|(name, _)| name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')),
        "delivered variable names are shell identifiers"
    );
    env.iter().map(|(name, value)| format!("{name}={}\n", shell_single_quote(value))).collect()
}

/// A clone's delivered credentials: the runner its Git runs through, and the
/// private environment file to remove once that Git is done. A clone whose
/// future is dropped mid-Git leaves the file until the next attempt for that
/// target removes it, or the vessel is torn down: it lives in the vessel's
/// own delivery directory, beside the token files a session's delivery keeps
/// for the vessel's life.
pub struct CloneDelivery {
    pub runner: Arc<dyn CommandRunner>,
    env_file: Option<String>,
}

impl CloneDelivery {
    /// Remove the clone's environment file. The session's own delivery is
    /// unaffected: it keeps the material the clone shared with it.
    pub async fn finish(self) -> Result<(), String> {
        let Some(env_file) = self.env_file else { return Ok(()) };
        let args = ["-f", "--", env_file.as_str()];
        self.runner.run("rm", &args, Path::new("/"), &ChannelLabel::Default).await.map(drop)
    }
}

/// Runs `git` with a delivered environment file sourced; every other command
/// and operation goes to the vessel's runner unchanged.
struct CloneCredentialRunner {
    inner: Arc<dyn CommandRunner>,
    env_file: String,
}

#[async_trait]
impl CommandRewrite for CloneCredentialRunner {
    // A clone runs its Git for output or with input. The other ways of running
    // a command stay refused, so none of them reaches Git with the delivered
    // credentials until a clone needs it to.
    const REFUSED: &'static [RefusableCall] =
        &[RefusableCall::SpawnLongLived, RefusableCall::StreamLines, RefusableCall::RunToFile, RefusableCall::RunFromFile];

    fn inner(&self) -> &dyn CommandRunner {
        &*self.inner
    }

    async fn rewrite(&self, cmd: &str, args: &[&str]) -> Result<(String, Vec<String>), String> {
        let (cmd, delivered) =
            if cmd == "git" { ("sh", vec!["-c", GIT_WITH_ENVIRONMENT, self.env_file.as_str()]) } else { (cmd, Vec::new()) };
        Ok((cmd.to_owned(), delivered.iter().chain(args).map(|arg| (*arg).to_owned()).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::CredentialReads;
    use flotilla_discovery_api::EnvironmentBag;
    use flotilla_provider_runtime::ProcessCommandRunner;
    use flotilla_provisioning_testkit::EngineReads;

    #[tokio::test]
    async fn the_environment_file_gives_git_each_value_exactly() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("clone.env");
        let values = [("QUOTED", "it's"), ("MULTILINE", "first\nsecond"), ("EXPANDED", "$HOME `id` $(id) \\ \"")];
        let env = values.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect::<Vec<_>>();
        std::fs::write(&file, environment_file(&env)).expect("write");

        // The clone's own script, with Git replaced by a print of what it would see.
        let script = GIT_WITH_ENVIRONMENT.replace("exec git \"$@\"", "printf '%s\\0' \"$QUOTED\" \"$MULTILINE\" \"$EXPANDED\"");
        assert_ne!(script, GIT_WITH_ENVIRONMENT);
        let output = std::process::Command::new("sh").args(["-c", &script]).arg(&file).output().expect("sh");

        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let read = String::from_utf8(output.stdout).expect("utf8");
        assert_eq!(read.split_terminator('\0').collect::<Vec<_>>(), values.iter().map(|(_, value)| *value).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn a_clone_without_grants_runs_on_the_vessel_runner_and_leaves_nothing_to_remove() {
        let state = tempfile::tempdir().expect("state");
        let engine = EngineReads::open_in("root-a", "test");
        let store = CredentialStore::new(
            CredentialReads {
                credential_specs: engine.listed(),
                credential_grants: engine.listed(),
                hosts: engine.keyed(),
                projects: engine.keyed(),
                forges: engine.listed(),
                repositories: engine.listed(),
            },
            "test",
            Arc::new(flotilla_provider_runtime::ProcessEnvVars),
            EnvironmentBag::new(),
            Arc::new(ProcessCommandRunner),
            state.path().to_path_buf(),
        );
        let runner: Arc<dyn CommandRunner> = Arc::new(ProcessCommandRunner);

        let delivery =
            store.prepare_clone("vessel", "/work/widgets", &CloneCredentials::default(), Arc::clone(&runner)).await.expect("deliver");

        assert!(Arc::ptr_eq(&delivery.runner, &runner));
        delivery.finish().await.expect("nothing to remove");
    }
}
