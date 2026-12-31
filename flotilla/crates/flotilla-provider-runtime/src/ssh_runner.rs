use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_protocol::arg::shell_quote;
use uuid::Uuid;

use crate::{
    atomic_write_script, helper_exec_script, host_environment::HostEnvironment, managed_helper_install_words, managed_helper_path,
    rename_command_timeout, ChannelLabel, CommandOutput, CommandRunner, FLOTILLA_HELPER_NAME, FLOTILLA_HELPER_SCRIPT,
};

/// Resolves the remote user's writable flotilla base, as `writable_*_base`
/// report it. Shared with agents on the same hosts (#3792), so one host keeps
/// one answer whichever path runs the command.
pub const REMOTE_WRITABLE_BASE_SCRIPT: &str = "if [ -n \"${XDG_RUNTIME_DIR:-}\" ] \
                                               && [ -d \"$XDG_RUNTIME_DIR\" ] \
                                               && [ -w \"$XDG_RUNTIME_DIR\" ] \
                                               && mkdir -p \"$XDG_RUNTIME_DIR/flotilla\"; then \
                                               base=$XDG_RUNTIME_DIR/flotilla; \
                                           elif [ -n \"${XDG_STATE_HOME:-}\" ] \
                                               && mkdir -p \"$XDG_STATE_HOME/flotilla\" 2>/dev/null \
                                               && [ -d \"$XDG_STATE_HOME/flotilla\" ] \
                                               && [ -w \"$XDG_STATE_HOME/flotilla\" ]; then \
                                               base=$XDG_STATE_HOME/flotilla; \
                                           elif [ -n \"${HOME:-}\" ] \
                                               && mkdir -p \"$HOME/.local/state/flotilla\" 2>/dev/null \
                                               && [ -d \"$HOME/.local/state/flotilla\" ] \
                                               && [ -w \"$HOME/.local/state/flotilla\" ]; then \
                                               base=$HOME/.local/state/flotilla; \
                                           else \
                                               exit 1; \
                                           fi; \
                                           printf '%s' \"$base\"";

/// Command runner that executes commands on a remote host over SSH.
///
/// This is intentionally narrow: it shells out to `ssh` for direct-environment
/// execution and discovery, but it does not model daemon-to-daemon transport.
///
/// #3722: every command runs in a non-login `sh -c` with the host's composed
/// environment (its declared supplies and the system tail); the remote user's
/// login profile is never read.
pub struct SshCommandRunner {
    destination: String,
    multiplex: bool,
    runner: Arc<dyn CommandRunner>,
    environment: HostEnvironment,
}

impl SshCommandRunner {
    pub fn new(destination: impl Into<String>, multiplex: bool, runner: Arc<dyn CommandRunner>) -> Self {
        Self { destination: destination.into(), multiplex, runner, environment: HostEnvironment::default() }
    }

    /// Run every command with `environment`'s supplies composed in.
    pub fn with_environment(mut self, environment: HostEnvironment) -> Self {
        self.environment = environment;
        self
    }

    fn ssh_prefix_args(&self) -> Vec<&str> {
        let mut args = vec!["-T", "-o", "BatchMode=yes"];
        if self.multiplex {
            args.extend(["-o", "ControlMaster=auto", "-o", "ControlPath=/tmp/flotilla-ssh-%C", "-o", "ControlPersist=60"]);
        }
        args.push(self.destination.as_str());
        args
    }

    /// `ssh` joins every argument after the destination with spaces, and the
    /// remote user's shell parses that string again. Send the remote command as
    /// one argument whose words are quoted, so the remote shell recovers exactly
    /// these words: a multi-line script stays one `sh -c` operand, and a script's
    /// own positional arguments reach it.
    fn ssh_remote_args(&self, words: &[&str]) -> Vec<String> {
        let mut args: Vec<String> = self.ssh_prefix_args().into_iter().map(str::to_string).collect();
        args.push(words.iter().map(|word| shell_quote(word)).collect::<Vec<_>>().join(" "));
        args
    }

    fn ssh_shell_args(&self, script: &str) -> Vec<String> {
        self.ssh_remote_args(&["sh", "-c", &format!("{}{script}", self.environment.shell_prelude())])
    }

    /// Run `words` as an argv in the composed environment.
    fn ssh_composed_args(&self, words: &[&str]) -> Vec<String> {
        let launcher = format!("{}exec \"$@\"", self.environment.shell_prelude());
        let mut composed = vec!["sh", "-c", launcher.as_str(), "flotilla-composed-environment"];
        composed.extend_from_slice(words);
        self.ssh_remote_args(&composed)
    }

    fn remote_exec_script(&self, cmd: &str, args: &[&str], cwd: &Path) -> String {
        let mut parts = Vec::with_capacity(args.len() + 4);
        parts.push(format!("cd {}", shell_quote(&cwd.to_string_lossy())));
        parts.push("&&".to_string());
        parts.push("exec".to_string());
        parts.push(shell_quote(cmd));
        parts.extend(args.iter().map(|arg| shell_quote(arg)));
        parts.join(" ")
    }

    async fn execute(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let script = self.remote_exec_script(cmd, args, cwd);
        let ssh_args = self.ssh_shell_args(&script);
        self.runner.run("ssh", &as_strs(&ssh_args), Path::new("/"), label).await
    }

    async fn writable_base(&self, purpose: &str) -> Result<PathBuf, String> {
        let base = self
            .run("sh", &["-c", REMOTE_WRITABLE_BASE_SCRIPT, purpose], Path::new("/"), &ChannelLabel::Default)
            .await
            .map_err(|error| format!("find writable directory on SSH host: {error}"))?;
        let base = base.trim();
        if base.is_empty() {
            return Err("find writable directory on SSH host: probe returned an empty path".to_string());
        }
        Ok(PathBuf::from(base))
    }
}

fn as_strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

#[async_trait]
impl CommandRunner for SshCommandRunner {
    async fn same_filesystem(&self, _source: &Path, _destination: &Path) -> Result<bool, String> {
        Err("host clone filesystem comparison must run on the owning host, not through SSH".into())
    }

    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.execute(cmd, args, cwd, label).await
    }

    async fn run_with_timeout(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        timeout: std::time::Duration,
    ) -> Result<String, String> {
        let script = self.remote_exec_script(cmd, args, cwd);
        let ssh_args = self.ssh_shell_args(&script);
        self.runner
            .run_with_timeout("ssh", &as_strs(&ssh_args), Path::new("/"), label, timeout)
            .await
            .map_err(|error| rename_command_timeout(error, "ssh", cmd, timeout))
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let script = self.remote_exec_script(cmd, args, cwd);
        let ssh_args = self.ssh_shell_args(&script);
        self.runner.run_output("ssh", &as_strs(&ssh_args), Path::new("/"), label).await
    }

    async fn run_with_input(
        &self,
        cmd: &str,
        args: &[&str],
        cwd: &Path,
        label: &ChannelLabel,
        input: Cow<'_, [u8]>,
    ) -> Result<String, String> {
        let script = self.remote_exec_script(cmd, args, cwd);
        let ssh_args = self.ssh_shell_args(&script);
        self.runner.run_with_input("ssh", &as_strs(&ssh_args), Path::new("/"), label, input).await
    }

    async fn run_from_file(&self, cmd: &str, args: &[&str], cwd: &Path, source: &Path) -> Result<(), String> {
        let script = self.remote_exec_script(cmd, args, cwd);
        let ssh_args = self.ssh_shell_args(&script);
        self.runner.run_from_file("ssh", &as_strs(&ssh_args), Path::new("/"), source).await
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.execute(cmd, args, Path::new("/"), &ChannelLabel::Default).await.is_ok()
    }

    async fn writable_scratch_base(&self, _preferred: Option<&Path>, _fallback: &Path) -> Result<PathBuf, String> {
        self.writable_base("flotilla-ssh-scratch-base").await
    }

    async fn writable_config_base(&self, _preferred: Option<&Path>, _fallback: &Path) -> Result<PathBuf, String> {
        self.writable_base("flotilla-ssh-config-base").await
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        let temp_suffix = Uuid::new_v4().to_string();
        let path_str = path.to_string_lossy().into_owned();
        let install_words = managed_helper_install_words("-c", FLOTILLA_HELPER_NAME, FLOTILLA_HELPER_SCRIPT);
        let install_args = self.ssh_composed_args(&as_strs(&install_words));
        let output = self.runner.run("ssh", &as_strs(&install_args), Path::new("/"), &ChannelLabel::Default).await?;
        let helper_path = managed_helper_path(&output, FLOTILLA_HELPER_NAME)?;
        let helper_script = helper_exec_script(&helper_path, "ensure-file-if-absent", &[&path_str, content, &temp_suffix])?;
        let ssh_args = self.ssh_shell_args(&helper_script);
        self.runner.run("ssh", &as_strs(&ssh_args), Path::new("/"), &ChannelLabel::Default).await
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        let script = atomic_write_script(path, &Uuid::new_v4().to_string(), None)?;
        let ssh_args = self.ssh_shell_args(&script);
        self.runner
            .run_with_input("ssh", &as_strs(&ssh_args), Path::new("/"), &ChannelLabel::Default, Cow::Borrowed(content.as_bytes()))
            .await
            .map(|_| ())
    }

    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        let script = atomic_write_script(path, &Uuid::new_v4().to_string(), Some(mode))?;
        let ssh_args = self.ssh_shell_args(&script);
        self.runner
            .run_with_input("ssh", &as_strs(&ssh_args), Path::new("/"), &ChannelLabel::Default, Cow::Borrowed(content.as_bytes()))
            .await
            .map(|_| ())
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        let source = source.to_string_lossy();
        let script = self.remote_exec_script("cat", &[&source], Path::new("/"));
        let args = self.ssh_shell_args(&script);
        self.runner.run_to_file("ssh", &as_strs(&args), Path::new("/"), destination).await
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        let script = atomic_write_script(destination, &Uuid::new_v4().to_string(), None)?;
        let args = self.ssh_shell_args(&script);
        self.runner.run_from_file("ssh", &as_strs(&args), Path::new("/"), source).await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        borrow::Cow,
        collections::VecDeque,
        path::{Path, PathBuf},
        sync::Mutex,
        time::Duration,
    };

    use async_trait::async_trait;

    use flotilla_protocol::arg::shell_quote;

    use super::{SshCommandRunner, REMOTE_WRITABLE_BASE_SCRIPT};
    use crate::command_timeout_message;
    use crate::host_environment::{HostEnvironment, HostSupply};
    use crate::test_support::TimeoutOnlyRunner;
    use crate::ChannelLabel;
    use crate::CommandOutput;
    use crate::CommandRunner;
    use crate::ProcessCommandRunner;

    #[tokio::test]
    async fn timeout_is_forwarded_to_ssh_client() {
        let inner = std::sync::Arc::new(TimeoutOnlyRunner::new(Ok("done".into())));
        let runner = SshCommandRunner::new("user@host", false, inner.clone());
        let result = runner.run_with_timeout("cmd", &["arg"], Path::new("/work"), &ChannelLabel::Default, Duration::from_secs(4)).await;
        assert_eq!(result.expect("command result"), "done");
        let calls = inner.calls.lock().expect("calls mutex");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "ssh");
        assert_eq!(calls[0].2, Path::new("/"));
        assert_eq!(calls[0].3, Duration::from_secs(4));
        let script = calls[0].1.last().expect("remote script");
        assert!(script.contains("exec"));
        assert!(script.contains("cmd"));
        assert!(script.contains("arg"));
    }

    #[tokio::test]
    async fn ssh_timeout_names_the_requested_command() {
        let timeout = Duration::from_millis(500);
        let inner = std::sync::Arc::new(TimeoutOnlyRunner::new(Err(command_timeout_message("ssh", timeout))));
        let runner = SshCommandRunner::new("user@host", false, inner);
        let result = runner.run_with_timeout("zellij", &["action"], Path::new("/work"), &ChannelLabel::Default, timeout).await;
        assert_eq!(result.expect_err("deadline"), "zellij timed out after 500ms");
    }

    struct RecordingRunner {
        calls: Mutex<Vec<(String, Vec<String>, PathBuf)>>,
        inputs: Mutex<Vec<Vec<u8>>>,
        run_results: Mutex<VecDeque<Result<String, String>>>,
        run_output_result: Mutex<Option<Result<CommandOutput, String>>>,
    }

    impl RecordingRunner {
        fn with_run_result(result: Result<String, String>) -> Self {
            Self::with_run_results(vec![result])
        }

        fn with_run_results(results: Vec<Result<String, String>>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                inputs: Mutex::new(Vec::new()),
                run_results: Mutex::new(results.into()),
                run_output_result: Mutex::new(None),
            }
        }

        fn with_run_output_result(result: Result<CommandOutput, String>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                inputs: Mutex::new(Vec::new()),
                run_results: Mutex::new(VecDeque::new()),
                run_output_result: Mutex::new(Some(result)),
            }
        }

        fn calls(&self) -> Vec<(String, Vec<String>, PathBuf)> {
            self.calls.lock().expect("calls mutex").clone()
        }

        fn inputs(&self) -> Vec<Vec<u8>> {
            self.inputs.lock().expect("inputs mutex").clone()
        }
    }

    #[async_trait]
    impl CommandRunner for RecordingRunner {
        async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            self.calls.lock().expect("calls mutex").push((
                cmd.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd.to_path_buf(),
            ));
            self.run_results.lock().expect("run_results mutex").pop_front().expect("run result not configured")
        }

        async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
            self.calls.lock().expect("calls mutex").push((
                cmd.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd.to_path_buf(),
            ));
            self.run_output_result.lock().expect("run_output_result mutex").take().expect("run output result not configured")
        }

        async fn run_with_input(
            &self,
            cmd: &str,
            args: &[&str],
            cwd: &Path,
            _label: &ChannelLabel,
            input: Cow<'_, [u8]>,
        ) -> Result<String, String> {
            self.calls.lock().expect("calls mutex").push((
                cmd.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd.to_path_buf(),
            ));
            self.inputs.lock().expect("inputs mutex").push(input.into_owned());
            self.run_results.lock().expect("run_results mutex").pop_front().expect("run result not configured")
        }

        async fn run_to_file(&self, cmd: &str, args: &[&str], cwd: &Path, _destination: &Path) -> Result<(), String> {
            self.calls.lock().expect("calls mutex").push((
                cmd.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd.to_path_buf(),
            ));
            Ok(())
        }

        async fn run_from_file(&self, cmd: &str, args: &[&str], cwd: &Path, _source: &Path) -> Result<(), String> {
            self.calls.lock().expect("calls mutex").push((
                cmd.to_string(),
                args.iter().map(|arg| (*arg).to_string()).collect(),
                cwd.to_path_buf(),
            ));
            Ok(())
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            true
        }
    }

    /// The remote command for `script` on a host with no declared supplies:
    /// a non-login `sh -c` that composes `PATH` before the script.
    fn remote(script: &str) -> String {
        let script = format!("{}{script}", HostEnvironment::default().shell_prelude());
        ["sh", "-c", script.as_str()].map(shell_quote).join(" ")
    }

    fn ssh_call_args(calls: &[(String, Vec<String>, PathBuf)]) -> &Vec<String> {
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "ssh");
        &calls[0].1
    }

    #[tokio::test]
    async fn run_builds_ssh_command_with_working_directory() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_result(Ok("stdout".into())));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());

        let output = runner.run("git", &["status", "--short"], Path::new("/repo with space"), &ChannelLabel::Default).await;

        assert_eq!(output.unwrap(), "stdout");
        let calls = inner.calls();
        let args = ssh_call_args(&calls);
        assert_eq!(args[0], "-T");
        assert_eq!(args[1], "-o");
        assert_eq!(args[2], "BatchMode=yes");
        assert_eq!(args[3], "alice@feta.local");
        assert_eq!(args.len(), 5, "the remote command is one argument");
        assert_eq!(args[4], remote("cd '/repo with space' && exec 'git' 'status' '--short'"));
    }

    #[tokio::test]
    async fn run_output_preserves_stdout_and_stderr() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_output_result(Ok(CommandOutput {
            stdout: "out".into(),
            stderr: "err".into(),
            exit_code: Some(17),
        })));
        let runner = SshCommandRunner::new("alice@feta.local", true, inner.clone());

        let output = runner.run_output("git", &["status"], Path::new("/repo"), &ChannelLabel::Default).await.unwrap();

        assert_eq!(output.stdout, "out");
        assert_eq!(output.stderr, "err");
        assert!(!output.success());
        assert_eq!(output.exit_code, Some(17));

        let calls = inner.calls();
        let args = ssh_call_args(&calls);
        assert_eq!(args[0], "-T");
        assert_eq!(args[1], "-o");
        assert_eq!(args[2], "BatchMode=yes");
        assert_eq!(&args[3..9], ["-o", "ControlMaster=auto", "-o", "ControlPath=/tmp/flotilla-ssh-%C", "-o", "ControlPersist=60"]);
        assert_eq!(args[9], "alice@feta.local");
        assert_eq!(args.len(), 11, "the remote command is one argument");
        assert_eq!(args[10], remote("cd '/repo' && exec 'git' 'status'"));
    }

    #[tokio::test]
    async fn exists_uses_remote_command_lookup() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_result(Ok(String::new())));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());

        assert!(runner.exists("cleat", &["--version"]).await);

        let calls = inner.calls();
        let args = ssh_call_args(&calls);
        assert_eq!(args[0], "-T");
        assert_eq!(args[1], "-o");
        assert_eq!(args[2], "BatchMode=yes");
        assert_eq!(args[3], "alice@feta.local");
        assert_eq!(args.len(), 5, "the remote command is one argument");
        assert_eq!(args[4], remote("cd '/' && exec 'cleat' '--version'"));
    }

    #[tokio::test]
    async fn writable_bases_are_derived_from_the_remote_environment() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_results(vec![
            Ok("/remote/runtime/flotilla".into()),
            Ok("/remote/runtime/flotilla".into()),
        ]));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());

        let scratch =
            runner.writable_scratch_base(Some(Path::new("/local/runtime")), Path::new("/local/state")).await.expect("remote scratch base");
        let config =
            runner.writable_config_base(Some(Path::new("/local/runtime")), Path::new("/local/state")).await.expect("remote config base");

        assert_eq!(scratch, Path::new("/remote/runtime/flotilla"));
        assert_eq!(config, Path::new("/remote/runtime/flotilla"));
        let calls = inner.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().flat_map(|(_, args, _)| args).all(|arg| !arg.contains("/local/runtime") && !arg.contains("/local/state")));
        assert!(calls.iter().all(|(_, args, _)| {
            let script = args.last().expect("remote execution script");
            script.contains("XDG_RUNTIME_DIR") && script.contains("XDG_STATE_HOME") && script.contains("HOME")
        }));
    }

    #[tokio::test]
    async fn unusable_remote_state_home_falls_through_to_home() {
        let home = tempfile::tempdir().expect("remote home");
        let home_assignment = format!("HOME={}", home.path().display());

        let base = ProcessCommandRunner
            .run(
                "env",
                &[
                    "-u",
                    "XDG_RUNTIME_DIR",
                    "XDG_STATE_HOME=/proc/flotilla-unwritable",
                    &home_assignment,
                    "sh",
                    "-c",
                    REMOTE_WRITABLE_BASE_SCRIPT,
                    "flotilla-ssh-config-base",
                ],
                Path::new("/"),
                &ChannelLabel::Default,
            )
            .await
            .expect("fall through unusable XDG state home");

        assert_eq!(Path::new(base.trim()), home.path().join(".local/state/flotilla"));
    }

    #[tokio::test]
    #[ignore = "requires batch-mode SSH access to localhost"]
    async fn writable_bases_resolve_in_a_real_ssh_environment() {
        let runner = SshCommandRunner::new("localhost", false, std::sync::Arc::new(ProcessCommandRunner));

        let remote_base = runner
            .writable_scratch_base(Some(Path::new("/daemon-only/runtime")), Path::new("/daemon-only/state"))
            .await
            .expect("resolve scratch base over real SSH");
        let config_base = runner
            .writable_config_base(Some(Path::new("/daemon-only/runtime")), Path::new("/daemon-only/state"))
            .await
            .expect("resolve config base over real SSH");

        assert_eq!(config_base, remote_base);
        assert!(remote_base.is_absolute());
        assert!(!remote_base.starts_with("/daemon-only"));
        eprintln!("real SSH writable base: {}", remote_base.display());
        runner
            .run(
                "test",
                &["-d", &remote_base.to_string_lossy(), "-a", "-w", &remote_base.to_string_lossy()],
                Path::new("/"),
                &ChannelLabel::Default,
            )
            .await
            .expect("selected remote base is writable");
    }

    #[tokio::test]
    async fn ensure_file_writes_remote_file() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_results(vec![
            Ok("/remote/state/flotilla/helpers/helper-hash/flotilla-helper\n".into()),
            Ok(String::new()),
        ]));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());

        let content = runner.ensure_file(Path::new("/etc/flotilla/config.toml"), "key = true\n").await.expect("ensure_file");
        assert_eq!(content, String::new());

        let calls = inner.calls();
        assert_eq!(calls.len(), 2);

        let install_args = &calls[0].1;
        assert_eq!(&install_args[..4], ["-T", "-o", "BatchMode=yes", "alice@feta.local"]);
        assert_eq!(install_args.len(), 5, "the installer is one remote command argument");
        assert!(install_args[4].starts_with("'sh' '-c' 'PATH="), "{}", install_args[4]);
        assert!(install_args[4].contains("helpers/$helper_hash"));
        assert!(install_args[4].contains("'flotilla-bootstrap-install-managed-script' 'flotilla-helper' '"));

        let args = &calls[1].1;
        assert_eq!(&args[..4], ["-T", "-o", "BatchMode=yes", "alice@feta.local"]);
        assert_eq!(args.len(), 5, "the helper call is one remote command argument");
        assert!(args[4].starts_with("'sh' '-c' 'PATH="), "{}", args[4]);
        assert!(args[4].contains("flotilla-helper"));
        assert!(args[4].contains("ensure-file-if-absent"));
        assert!(args[4].contains("/etc/flotilla/config.toml"));
    }

    /// Stands in for `ssh` and the remote sshd: everything after the
    /// destination is joined with spaces and run with `sh -c`, which is what
    /// sshd does with the command string. The "remote" home is a temporary
    /// directory.
    struct LoopbackSsh {
        home: PathBuf,
    }

    impl LoopbackSsh {
        fn remote_command(args: &[&str]) -> String {
            // Skips the prefix SshCommandRunner emits: bare flags and `-o X`.
            // A new flag that takes a separate value must be added here.
            let mut index = 0;
            while index < args.len() && args[index].starts_with('-') {
                index += if args[index] == "-o" { 2 } else { 1 };
            }
            // Skip the destination; sshd receives the rest as one string.
            args[index + 1..].join(" ")
        }

        async fn shell(&self, args: &[&str], input: Option<Cow<'_, [u8]>>) -> Result<String, String> {
            let command = Self::remote_command(args);
            let home = self.home.to_string_lossy().into_owned();
            let home_assignment = format!("HOME={home}");
            let state_assignment = format!("XDG_STATE_HOME={home}/.local/state");
            let env_args = ["-u", "XDG_RUNTIME_DIR", "-u", "FLOTILLA_ROOT", &home_assignment, &state_assignment, "sh", "-c", &command];
            match input {
                Some(input) => ProcessCommandRunner.run_with_input("env", &env_args, &self.home, &ChannelLabel::Default, input).await,
                None => ProcessCommandRunner.run("env", &env_args, &self.home, &ChannelLabel::Default).await,
            }
        }
    }

    #[async_trait]
    impl CommandRunner for LoopbackSsh {
        async fn run(&self, cmd: &str, args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<String, String> {
            assert_eq!(cmd, "ssh");
            self.shell(args, None).await
        }

        async fn run_with_input(
            &self,
            cmd: &str,
            args: &[&str],
            _cwd: &Path,
            _label: &ChannelLabel,
            input: Cow<'_, [u8]>,
        ) -> Result<String, String> {
            assert_eq!(cmd, "ssh");
            self.shell(args, Some(input)).await
        }

        async fn run_output(&self, _cmd: &str, _args: &[&str], _cwd: &Path, _label: &ChannelLabel) -> Result<CommandOutput, String> {
            unimplemented!("loopback tests use run and run_with_input")
        }

        async fn exists(&self, _cmd: &str, _args: &[&str]) -> bool {
            true
        }
    }

    /// #3722: a remote home whose login profile prepends a directory holding a
    /// `gh`, and a declared supply holding another.
    fn profiled_loopback(environment: HostEnvironment) -> (tempfile::TempDir, SshCommandRunner) {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().expect("remote home");
        for directory in ["profile-bin", "supplied/bin"] {
            let directory = home.path().join(directory);
            std::fs::create_dir_all(&directory).expect("tool directory");
            let gh = directory.join("gh");
            std::fs::write(&gh, "#!/bin/sh\n").expect("gh");
            std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).expect("executable gh");
        }
        std::fs::write(
            home.path().join(".profile"),
            "PATH=\"$HOME/profile-bin:$PATH\"; export PATH\nPROFILE_READ=1; export PROFILE_READ\n",
        )
        .expect("login profile");
        let runner = SshCommandRunner::new("alice@feta.local", false, std::sync::Arc::new(LoopbackSsh { home: home.path().to_path_buf() }))
            .with_environment(environment);
        (home, runner)
    }

    fn supplied_tool() -> HostEnvironment {
        HostEnvironment::new(vec![HostSupply {
            name: "tool".into(),
            path: vec!["~/supplied/bin".into()],
            env: vec![("TOOL_HOME".into(), "~/supplied".into())],
        }])
        .expect("valid supply")
    }

    // #3722: no remote command reads the login profile. Mutation check:
    // `sh -lc` in `ssh_shell_args` puts `profile-bin` first and fails this.
    #[tokio::test]
    async fn remote_commands_compose_supplies_and_never_read_the_login_profile() {
        let (home, runner) = profiled_loopback(supplied_tool());
        let home_text = home.path().display().to_string();

        let report = runner
            .run(
                "sh",
                &["-c", "printf '%s\\n' \"$PATH\" \"$(command -v gh)\" \"${PROFILE_READ:-no}\" \"$TOOL_HOME\""],
                home.path(),
                &ChannelLabel::Default,
            )
            .await
            .expect("remote report");

        assert_eq!(
            report.lines().collect::<Vec<_>>(),
            [
                format!("{home_text}/supplied/bin:/usr/local/bin:/usr/bin:/bin"),
                format!("{home_text}/supplied/bin/gh"),
                "no".to_string(),
                format!("{home_text}/supplied"),
            ]
        );
    }

    // #3722: file writes and the managed helper go through the same
    // composed, profile-free shell.
    #[tokio::test]
    async fn helper_installation_runs_without_the_login_profile() {
        let (home, runner) = profiled_loopback(HostEnvironment::default());
        std::fs::write(home.path().join(".profile"), "exit 7\n").expect("failing login profile");
        let target = home.path().join(".local/state/flotilla/host-id");

        assert_eq!(runner.ensure_file(&target, "id\n").await.expect("ensure file"), "id\n");
        runner.write_file(&home.path().join("brief.md"), "brief\n").await.expect("write file");
        assert_eq!(std::fs::read_to_string(home.path().join("brief.md")).expect("brief"), "brief\n");
    }

    fn loopback_runner() -> (tempfile::TempDir, SshCommandRunner) {
        let home = tempfile::tempdir().expect("remote home");
        let runner = SshCommandRunner::new("alice@feta.local", false, std::sync::Arc::new(LoopbackSsh { home: home.path().to_path_buf() }));
        (home, runner)
    }

    #[tokio::test]
    async fn remote_commands_run_in_the_requested_directory() {
        let (home, runner) = loopback_runner();
        let work = home.path().join("repo with space");
        std::fs::create_dir(&work).expect("remote work directory");

        let pwd = runner.run("pwd", &[], &work, &ChannelLabel::Default).await.expect("remote pwd");

        assert_eq!(Path::new(pwd.trim()).canonicalize().unwrap(), work.canonicalize().unwrap());
    }

    #[tokio::test]
    async fn remote_arguments_survive_the_remote_shell() {
        let (home, runner) = loopback_runner();
        let awkward = ["two words", "it's", "$HOME", "`date`", "line\nbreak", "", "a;b"];
        let mut args = vec!["%s|"];
        args.extend(awkward);

        let output = runner.run("printf", &args, home.path(), &ChannelLabel::Default).await.expect("remote printf");

        assert_eq!(output, format!("{}|", awkward.join("|")));
    }

    #[tokio::test]
    async fn ensure_file_installs_its_helper_through_the_remote_shell() {
        let (home, runner) = loopback_runner();
        let target = home.path().join(".local/state/flotilla/host-id");

        let first = runner.ensure_file(&target, "first-id\n").await.expect("create remote file");
        let second = runner.ensure_file(&target, "second-id\n").await.expect("keep existing remote file");

        assert_eq!(first, "first-id\n");
        assert_eq!(second, "first-id\n");
        assert_eq!(std::fs::read_to_string(&target).expect("remote file"), "first-id\n");
    }

    #[tokio::test]
    async fn write_file_lands_through_the_remote_shell() {
        let (home, runner) = loopback_runner();
        let target = home.path().join("briefs dir/coder.md");

        runner.write_file(&target, "assignment\nwith 'quotes'\n").await.expect("remote write");

        assert_eq!(std::fs::read_to_string(&target).expect("remote file"), "assignment\nwith 'quotes'\n");
    }

    #[tokio::test]
    async fn run_propagates_runner_errors() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_result(Err("ssh failed".into())));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());

        let error = runner.run("git", &["status"], Path::new("/repo"), &ChannelLabel::Default).await;

        assert_eq!(error.unwrap_err(), "ssh failed");
    }

    #[tokio::test]
    async fn write_file_transports_content_on_stdin_not_argv() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_result(Ok(String::new())));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());

        runner.write_file(Path::new("/repo/.flotilla/briefs/coder.md"), "secret assignment").await.expect("write_file");

        let calls = inner.calls();
        let args = ssh_call_args(&calls);
        assert!(args.iter().all(|arg| !arg.contains("secret assignment")));
        assert_eq!(inner.inputs(), vec![b"secret assignment".to_vec()]);
        assert!(args.last().expect("remote script").contains("cat > \"$tmp\""));
        assert!(!args.last().expect("remote script").contains("umask 077"), "ordinary writes retain the environment umask");
    }

    #[tokio::test]
    async fn protected_write_sets_mode_before_remote_rename() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_result(Ok(String::new())));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());
        runner.write_file_with_mode(Path::new("/repo/token"), "secret token", 0o600).await.expect("write token");
        let calls = inner.calls();
        let args = ssh_call_args(&calls);
        let script = args.last().expect("remote script");
        assert!(script.contains("chmod 600 \"$tmp\"; mv"), "script: {script}");
        assert!(args.iter().all(|arg| !arg.contains("secret token")));
        assert_eq!(inner.inputs(), vec![b"secret token".to_vec()]);
    }

    #[tokio::test]
    async fn binary_file_transfer_uses_ssh_streams() {
        let inner = std::sync::Arc::new(RecordingRunner::with_run_results(vec![]));
        let runner = SshCommandRunner::new("alice@feta.local", false, inner.clone());
        let host_path = Path::new("/tmp/daemon-body");
        let crew_path = Path::new("/work/body.bin");

        runner.read_file_to(crew_path, host_path).await.expect("read binary file");
        runner.write_file_from(host_path, crew_path).await.expect("write binary file");

        let calls = inner.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].0, "ssh");
        assert!(calls[0].1.last().expect("read script").contains(r#"'\''cat'\'' '\''/work/body.bin'\''"#));
        assert_eq!(calls[1].0, "ssh");
        assert!(calls[1].1.last().expect("write script").contains("cat > \"$tmp\""));
    }
}
