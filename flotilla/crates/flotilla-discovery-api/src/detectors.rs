//! Generic host-probe detectors shared by discovery assembly and the provider
//! type crates: environment-variable presence, command version probes, binary
//! path resolution inside the runner's environment, and version parsing.
//! Provider crates compose these for their type-specific detectors; one
//! implementation keeps command arguments, path resolution, warnings and
//! version parsing identical everywhere (#3049).

use std::path::PathBuf;

use async_trait::async_trait;
use flotilla_provider_runtime::CommandRunner;
use flotilla_provider_runtime::EnvVars;

use crate::{EnvironmentAssertion, HostDetector, NoAnswer};

/// Asking the runner's environment a question, and extracting a version from its answer.
pub use rigging_process::discovery::{ask, parse_first_dotted_version, VersionParser};

/// Asserts an environment variable's value when the injected environment sets it.
pub struct EnvVarDetector {
    key: &'static str,
}

impl EnvVarDetector {
    pub fn new(key: &'static str) -> Self {
        Self { key }
    }
}

#[async_trait]
impl HostDetector for EnvVarDetector {
    fn describe(&self) -> String {
        format!("environment variable {}", self.key)
    }

    async fn detect(&self, _runner: &dyn CommandRunner, env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        Ok(env.get(self.key).map(|value| EnvironmentAssertion::env_var(self.key, value)).into_iter().collect())
    }
}

/// Runs `command args` from `/` and asserts the binary when the probe succeeds; a probe that did not
/// run to its end is no answer.
/// The asserted path is the command name unless [`CommandDetector::with_resolved_path`]
/// requests the absolute executable path resolved inside the runner's environment.
pub struct CommandDetector {
    command: &'static str,
    args: &'static [&'static str],
    version_parser: VersionParser,
    path_mode: BinaryPathMode,
}

enum BinaryPathMode {
    CommandName,
    ResolveAbsolute,
}

impl CommandDetector {
    pub fn new(command: &'static str, args: &'static [&'static str], version_parser: VersionParser) -> Self {
        Self { command, args, version_parser, path_mode: BinaryPathMode::CommandName }
    }

    pub fn with_resolved_path(mut self) -> Self {
        self.path_mode = BinaryPathMode::ResolveAbsolute;
        self
    }
}

#[async_trait]
impl HostDetector for CommandDetector {
    fn describe(&self) -> String {
        std::iter::once(self.command).chain(self.args.iter().copied()).collect::<Vec<_>>().join(" ")
    }

    fn binary(&self) -> Option<&str> {
        Some(self.command)
    }

    async fn detect(&self, runner: &dyn CommandRunner, _env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        let Some(output) = ask(runner, self.command, self.args).await? else {
            return Ok(Vec::new());
        };
        let path = match self.path_mode {
            BinaryPathMode::CommandName => PathBuf::from(self.command),
            BinaryPathMode::ResolveAbsolute => match resolve_binary_path(runner, self.command).await? {
                Some(path) => path,
                None => {
                    tracing::warn!(binary = self.command, "a binary that answered its version probe has no usable path");
                    return Ok(Vec::new());
                }
            },
        };
        Ok(vec![match (self.version_parser)(&output) {
            Some(version) => EnvironmentAssertion::versioned_binary(self.command, path, version),
            None => EnvironmentAssertion::binary(self.command, path),
        }])
    }
}

/// Resolve a command that already passed its probe to the absolute executable
/// path inside the runner's environment.
///
/// This is deliberately a second runner call, not a `which`-style lookup on
/// the daemon host: the runner may be remote or provisioned, so the daemon's
/// own `PATH` can name a different binary or none.
pub async fn resolve_binary_path(runner: &dyn CommandRunner, command: &str) -> Result<Option<PathBuf>, NoAnswer> {
    rigging_process::discovery::resolve_binary_path_with_marker(runner, command, "flotilla-binary-discovery").await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use flotilla_paths::path_context::ExecutionEnvironmentPath;
    use flotilla_provider_runtime::CommandOutput;
    use flotilla_replay_testkit::testing::{capture_logs, MockRunner};

    use super::*;

    const RESOLVE_ARGS: [&str; 4] = ["-c", "command -v \"$1\"", "flotilla-binary-discovery", "codex"];

    #[derive(Default)]
    struct TestEnvVars(HashMap<String, String>);

    impl TestEnvVars {
        fn new<const N: usize>(values: [(&str, &str); N]) -> Self {
            Self(values.into_iter().map(|(key, value)| (key.to_string(), value.to_string())).collect())
        }
    }

    impl EnvVars for TestEnvVars {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
    }

    fn call(cmd: &str, args: &[&str]) -> (String, Vec<String>) {
        (cmd.to_string(), args.iter().map(|arg| arg.to_string()).collect())
    }

    #[test]
    fn parse_first_dotted_version_handles_supported_outputs() {
        let cases = [
            ("git version 2.43.0\n", Some("2.43.0")),
            ("gh version 2.49.0 (2024-05-13)\nhttps://github.com/cli/cli\n", Some("2.49.0")),
            ("1.0.20 (Claude Code)\n", Some("1.0.20")),
            ("zellij 0.40.1\n", Some("0.40.1")),
            ("0.1.0\n", Some("0.1.0")),
            ("no version here\n", None),
        ];

        for (output, expected) in cases {
            assert_eq!(parse_first_dotted_version(output).as_deref(), expected);
        }
    }

    #[tokio::test]
    async fn env_var_detector_reads_from_env_source() {
        let detector = EnvVarDetector::new("CURSOR_API_KEY");
        let runner = MockRunner::new(vec![]);
        let env = TestEnvVars::new([("CURSOR_API_KEY", "secret")]);

        let assertions = detector.detect(&runner, &env).await.expect("answered");

        assert_eq!(assertions, vec![EnvironmentAssertion::env_var("CURSOR_API_KEY", "secret")]);
        assert!(detector.detect(&runner, &TestEnvVars::default()).await.expect("answered").is_empty());
        assert!(runner.calls().is_empty(), "environment detection never runs commands");
    }

    #[tokio::test]
    async fn command_detector_uses_command_name_for_assertion() {
        let detector = CommandDetector::new("gh", &["--version"], parse_first_dotted_version);
        let runner = MockRunner::new(vec![Ok("gh version 2.49.0\n".into())]);

        let assertions = detector.detect(&runner, &TestEnvVars::default()).await.expect("answered");

        assert!(matches!(
            assertions.as_slice(),
            [EnvironmentAssertion::BinaryAvailable { name, path, version }]
            if name == "gh"
                && *path == ExecutionEnvironmentPath::new("gh")
                && version.as_deref() == Some("2.49.0")
        ));
        assert_eq!(runner.calls(), vec![call("gh", &["--version"])]);
    }

    #[tokio::test]
    async fn command_detector_without_version_asserts_unversioned_binary() {
        let detector = CommandDetector::new("cleat", &["--version"], parse_first_dotted_version);
        let runner = MockRunner::new(vec![Ok("cleat development build\n".into())]);

        assert_eq!(
            detector.detect(&runner, &TestEnvVars::default()).await.expect("answered"),
            vec![EnvironmentAssertion::binary("cleat", "cleat")]
        );
    }

    #[tokio::test]
    async fn resolved_path_detector_issues_probe_then_resolution_in_runner_environment() {
        let detector = CommandDetector::new("codex", &["--version"], parse_first_dotted_version).with_resolved_path();
        let runner = MockRunner::new(vec![Ok("codex-cli 0.5.0\n".into()), Ok("/tools/codex\n".into())]);

        let assertions = detector.detect(&runner, &TestEnvVars::default()).await.expect("answered");

        assert_eq!(assertions, vec![EnvironmentAssertion::versioned_binary("codex", "/tools/codex", "0.5.0")]);
        assert_eq!(runner.calls(), vec![call("codex", &["--version"]), call("sh", &RESOLVE_ARGS)]);
    }

    #[tokio::test]
    async fn resolved_path_detector_warns_when_lookup_fails_after_successful_probe() {
        let detector = CommandDetector::new("codex", &["--version"], parse_first_dotted_version).with_resolved_path();
        let runner = MockRunner::new(vec![Ok("codex-cli 0.5.0\n".into()), Err("sh is unavailable".into())]);
        let (assertions, logs) = capture_logs(tracing::Level::WARN, detector.detect(&runner, &TestEnvVars::default())).await;

        assert!(assertions.expect("answered").is_empty());
        assert!(logs.contains("codex"), "warning should name the rejected binary: {logs}");
    }

    #[tokio::test]
    async fn resolved_path_detector_warns_when_lookup_returns_relative_path() {
        let detector = CommandDetector::new("codex", &["--version"], parse_first_dotted_version).with_resolved_path();
        let runner = MockRunner::new(vec![Ok("codex-cli 0.5.0\n".into()), Ok("bin/codex\n".into())]);
        let (assertions, logs) = capture_logs(tracing::Level::WARN, detector.detect(&runner, &TestEnvVars::default())).await;

        assert!(assertions.expect("answered").is_empty());
        assert!(logs.contains("codex"), "warning should name the rejected binary: {logs}");
        assert!(logs.contains("bin/codex"), "warning should include the rejected relative path: {logs}");
    }

    #[tokio::test]
    async fn resolved_path_detector_keeps_missing_binary_quiet() {
        let detector = CommandDetector::new("codex", &["--version"], parse_first_dotted_version).with_resolved_path();
        let runner = MockRunner::new(vec![Err("command not found".into())]);
        let (assertions, logs) = capture_logs(tracing::Level::WARN, detector.detect(&runner, &TestEnvVars::default())).await;

        assert!(assertions.expect("answered").is_empty());
        assert!(logs.is_empty(), "ordinary missing-binary detection should remain quiet: {logs}");
        assert_eq!(runner.calls(), vec![call("codex", &["--version"])], "a failed probe never resolves a path");
    }

    // Behaviour (#4378): a binary whose probe did not run to its end is not known to be absent,
    // whichever of the detector's commands that was. The mock stands in for the process boundary.
    #[tokio::test]
    async fn a_killed_probe_is_no_answer_rather_than_a_missing_binary() {
        let detector = CommandDetector::new("codex", &["--version"], parse_first_dotted_version).with_resolved_path();
        let ended = |exit_code, stdout: &str| Ok(CommandOutput { stdout: stdout.into(), stderr: String::new(), exit_code });
        for outputs in [vec![ended(None, "")], vec![ended(Some(0), "codex-cli 0.5.0\n"), ended(Some(137), "")]] {
            let runner = MockRunner::with_outputs(outputs);
            assert!(detector.detect(&runner, &TestEnvVars::default()).await.is_err());
            assert_eq!(runner.remaining(), 0);
        }
    }
}
