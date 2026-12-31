//! Flotilla process policy and helper scripts over Rigging's shared runtime.
pub mod blocking_probe;
pub mod observation_error;
pub mod reply_field;
pub mod weak_registry;
pub use observation_error::ObservationError;
pub mod execution_context;
pub mod host_environment;
mod lazy_http;
pub use lazy_http::LazyHttpClient;
pub mod ssh_runner;
/// How work moved to another thread or task keeps the operation it is part of.
pub use flotilla_schema::reads::{carry, carry_task, inherit};
pub use rigging_http_client::http_execute;
pub use rigging_http_client::{HttpClient, ReqwestHttpClient, StreamingBody};
pub use rigging_process::atomic_write;
pub use rigging_process::busy;
pub use rigging_process::check_working_directory;
pub use rigging_process::run;
pub use rigging_process::{
    available_space, command_channel_label, command_channel_label_with, command_timeout_message, default_channel_label, http_channel_label,
    http_channel_label_with, probe, rename_command_timeout, scan_cache, ChannelLabel, ChannelLabeler, ChannelRequest, CommandAttempt,
    CommandLines, CommandOutput, CommandRewrite, CommandRunner, DefaultLabeler, EnvVars, ProcessEnvVars, RefusableCall, TaskId,
    REPLAY_LABELS_ENABLED,
};
pub use rigging_process::{is_program_missing, program_missing};
use sha2::{Digest, Sha256};
use std::path::Path;

/// Why `program` cannot be run on `host`, where it is not installed there. One that did not answer
/// in time, or failed otherwise, is no evidence of that.
pub async fn missing_program(host: &dyn CommandRunner, program: &str) -> Option<String> {
    let label = default_channel_label();
    let started = host.run_output(program, &["--version"], Path::new("/"), &label);
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), started).await.ok()?.err()?;
    is_program_missing(program, &error).then_some(error)
}

/// Flotilla's process policy: its scratch namespace. Commands are not inspected;
/// host VCS operations on a clone a vessel can write never run host Git (#4567).
pub struct FlotillaProcessPolicy;
#[async_trait::async_trait]
impl rigging_process::CommandGuard for FlotillaProcessPolicy {
    fn scratch_namespace(&self) -> &str {
        "flotilla"
    }
    async fn check(&self, _cmd: &str, _args: &[&str], _cwd: &Path) -> Result<(), String> {
        Ok(())
    }
}
/// Rigging's runner with Flotilla's policy. The same-named value below preserves existing unit-struct-style call sites.
/// Callers can migrate to explicit `ProcessCommandRunner::new(FlotillaProcessPolicy)` construction;
/// retain the value shim until those call sites have migrated.
pub type ProcessCommandRunner = rigging_process::ProcessRunner<FlotillaProcessPolicy>;
/// Compatibility value for callers that previously constructed the unit struct as `ProcessCommandRunner`.
#[allow(non_upper_case_globals)]
pub const ProcessCommandRunner: ProcessCommandRunner = rigging_process::ProcessRunner::new(FlotillaProcessPolicy);
/// Consumer-owned replay namespace; GitHub fixtures have always used endpoint-only keys.
pub const GH_API_REPLAY_NAMESPACE: &str = "gh_api";

/// Construct a GitHub replay label, including explicit task labels.
pub fn gh_api_label(endpoint: String) -> ChannelLabel {
    ChannelLabel::Extra(GH_API_REPLAY_NAMESPACE.into(), endpoint)
}

pub fn gh_api_channel_label(method: &'static str, endpoint: &str) -> ChannelLabel {
    gh_api_channel_label_with::<REPLAY_LABELS_ENABLED, _>(method, endpoint, &DefaultLabeler)
}
pub fn gh_api_channel_label_with<const ENABLED: bool, L: ChannelLabeler + ?Sized>(
    // Retained for invocation compatibility; historical GitHub labels intentionally ignore the method.
    _method: &'static str,
    endpoint: &str,
    labeler: &L,
) -> ChannelLabel {
    if ENABLED {
        labeler.label_for(&ChannelRequest::Extra { namespace: GH_API_REPLAY_NAMESPACE, key: endpoint })
    } else {
        default_channel_label()
    }
}
pub(crate) const INSTALL_MANAGED_SCRIPT: &str = include_str!("scripts/install_managed_script.sh");
pub(crate) const INSTALL_MANAGED_SCRIPT_BOOTSTRAP_NAME: &str = "flotilla-bootstrap-install-managed-script";
pub const FLOTILLA_HELPER_NAME: &str = "flotilla-helper";
pub const FLOTILLA_HELPER_SCRIPT: &str = include_str!("scripts/flotilla_helper.sh");
pub fn helper_exec_script(helper_path: &str, subcommand: &str, args: &[&str]) -> Result<String, String> {
    let helper_dir = Path::new(helper_path).parent().ok_or_else(|| format!("installed helper path has no parent: {helper_path}"))?;
    let mut parts = vec![
        format!("PATH={}:\"$PATH\"", flotilla_protocol::arg::shell_quote(&helper_dir.to_string_lossy())),
        "exec".to_string(),
        flotilla_protocol::arg::shell_quote("flotilla-helper"),
        flotilla_protocol::arg::shell_quote(subcommand),
    ];
    parts.extend(args.iter().map(|arg| flotilla_protocol::arg::shell_quote(arg)));
    Ok(parts.join(" "))
}

pub fn atomic_write_script(path: &Path, temp_suffix: &str, mode: Option<u32>) -> Result<String, String> {
    let parent = path.parent().ok_or_else(|| format!("file path has no parent: {}", path.display()))?;
    let target = path.to_string_lossy();
    let temporary = format!("{target}.flotilla-tmp-{temp_suffix}");
    if mode.is_some_and(|mode| mode > 0o777) {
        return Err("file mode must contain only permission bits".to_string());
    }
    let protect = mode.map(|mode| format!("chmod {mode:o} \"$tmp\"; ")).unwrap_or_default();
    let private_create = if mode.is_some() { "umask 077; " } else { "" };
    Ok(format!(
        "set -eu; mkdir -p {}; tmp={}; trap 'rm -f \"$tmp\"' EXIT; {private_create}cat > \"$tmp\"; {protect}mv \"$tmp\" {}; trap - EXIT",
        flotilla_protocol::arg::shell_quote(&parent.to_string_lossy()),
        flotilla_protocol::arg::shell_quote(&temporary),
        flotilla_protocol::arg::shell_quote(&target),
    ))
}

/// `shell_flag` follows the runner's shell policy: contained writes avoid
/// login files, while static SSH hosts retain their configured login path.
pub async fn install_managed_helper_script(
    runner: &dyn CommandRunner,
    command: &str,
    command_prefix: &[&str],
    shell_flag: &str,
    helper_name: &str,
    helper_content: &str,
) -> Result<String, String> {
    let mut owned_args: Vec<String> = command_prefix.iter().map(|arg| (*arg).to_string()).collect();
    owned_args.extend(managed_helper_install_words(shell_flag, helper_name, helper_content));
    let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
    let output = runner.run(command, &arg_refs, Path::new("/"), &ChannelLabel::Default).await?;
    managed_helper_path(&output, helper_name)
}

/// The `sh` invocation that installs a managed helper, as separate argv words.
/// Runners whose transport re-parses a command line (SSH) quote these words.
pub fn managed_helper_install_words(shell_flag: &str, helper_name: &str, helper_content: &str) -> Vec<String> {
    vec![
        "sh".to_string(),
        shell_flag.to_string(),
        INSTALL_MANAGED_SCRIPT.to_string(),
        // `sh -c` treats the next argument as `$0`; this is only a diagnostic
        // placeholder for the one-time bootstrap script text above.
        INSTALL_MANAGED_SCRIPT_BOOTSTRAP_NAME.to_string(),
        helper_name.to_string(),
        format!("{:x}", Sha256::digest(helper_content.as_bytes())),
        helper_content.to_string(),
    ]
}

/// The installed helper path printed by the installer.
pub fn managed_helper_path(output: &str, helper_name: &str) -> Result<String, String> {
    let helper_path = output.trim();
    if helper_path.is_empty() {
        return Err(format!("managed helper installer returned empty path for {helper_name}"));
    }
    Ok(helper_path.to_string())
}

pub use rigging_process::run_output;

#[cfg(test)]
mod test_support {
    pub use rigging_replay_testkit::testing::TimeoutOnlyRunner;
}

#[cfg(test)]
mod channel_tests {
    use super::*;

    // Glue: GitHub fixtures require the historical namespace and endpoint-only key, independent of HTTP method.
    #[test]
    fn github_labels_preserve_fixture_channel_identity() {
        let expected = ChannelLabel::Extra("gh_api".into(), "repos/team/repo/pulls".into());
        assert_eq!(gh_api_label("repos/team/repo/pulls".into()), expected);
        for method in ["GET", "POST"] {
            assert_eq!(gh_api_channel_label(method, "repos/team/repo/pulls"), expected);
        }
    }
}

#[cfg(all(test, unix))]
mod guarded_process_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // Credentials require secret publication at 0600. This single call-through
    // exercises the actual Rigging implementation with Flotilla's guard injected.
    #[tokio::test]
    async fn guarded_runner_publishes_secret_with_requested_permissions() {
        let directory = tempfile::tempdir().expect("secret directory");
        let path = directory.path().join("credential");
        ProcessCommandRunner.write_file_with_mode(&path, "secret", 0o600).await.expect("publish secret");
        assert_eq!(std::fs::read_to_string(&path).expect("secret contents"), "secret");
        assert_eq!(std::fs::metadata(&path).expect("secret metadata").permissions().mode() & 0o777, 0o600);
    }
}

/// The caller a forge call is made for, as its `forge_call` trace names it (#3710, #4853 D11): the
/// traced span current where the call is made, else the read caller current there (which spawned work
/// inherits where a span does not follow it), else `unattributed`.
pub fn forge_caller() -> std::sync::Arc<str> {
    flotilla_tracing::in_traced_span(|_, metadata, _| metadata.name())
        .map_or_else(flotilla_schema::reads::current_name, std::sync::Arc::from)
}

/// Who made a forge call: the caller it is attributed to, as whom, and against which budget.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ForgeCaller {
    pub caller: std::sync::Arc<str>,
    pub identity: String,
    pub budget: String,
}

static FORGE_CALLS: std::sync::Mutex<std::collections::BTreeMap<ForgeCaller, u64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Counts one call to a forge.
pub fn count_forge_call(caller: ForgeCaller) {
    *FORGE_CALLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(caller).or_default() += 1;
}

/// The calls this process has made to forges, by who made them.
pub fn forge_calls() -> std::collections::BTreeMap<ForgeCaller, u64> {
    FORGE_CALLS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

#[cfg(test)]
mod forge_caller_tests {
    use flotilla_schema::reads;

    use super::forge_caller;

    // A named scope's own span only counts what the scope allocates: it names no caller, and hides
    // neither the scope's name nor a span the scope runs in.
    #[test]
    fn a_named_scope_is_the_caller_unless_it_runs_in_a_span() {
        tracing::subscriber::with_default(tracing_subscriber::registry(), || {
            let scoped = || reads::within(&reads::caller("a loop"), forge_caller);
            assert_eq!(&*forge_caller(), reads::UNATTRIBUTED);
            assert_eq!(&*scoped(), "a loop");
            assert_eq!(&*reads::operation("GET /a").in_scope(forge_caller), reads::UNATTRIBUTED);
            tracing::info_span!("pass").in_scope(|| {
                assert_eq!(&*forge_caller(), "pass");
                assert_eq!(&*scoped(), "pass");
            });
            let nearest = || tracing::info_span!("call").in_scope(forge_caller);
            assert_eq!(&*reads::within(&reads::caller("a loop"), nearest), "call");
        });
    }
}
