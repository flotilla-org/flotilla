//! A host the dummy fleet runs crews on directly, with the dummy crew installed: its version
//! probe answers as the dummy vendor's containers answer it, the homes and private files of its
//! crews' accounts are real, as its terminal pool reads a crew's login from the disk, and every other
//! command runs through the host's own runner.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_dummy_fleet::{DUMMY_AGENT_VERSION, DUMMY_CREW_BINARY};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, ProcessCommandRunner};

/// `$0` of the script that asks Git for a `git-http-token` credential just delivered.
const GIT_CREDENTIAL_PREFLIGHT: &str = "flotilla-git-http-token-preflight";

/// A host with the dummy harness installed, and Claude Code where `claude_code`.
pub struct DummyCrewInstalled {
    pub host: Arc<dyn CommandRunner>,
    pub claude_code: bool,
}

/// What `claude --version` prints, of a version whose session log is recorded.
const CLAUDE_VERSION: &str = "2.1.354 (Claude Code)\n";

impl DummyCrewInstalled {
    /// What the host answers itself: its harnesses' versions, and Git that a delivered credential's
    /// helper answered.
    fn answer(&self, args: &[&str]) -> Option<String> {
        // A harness probe runs the harness's binary last in its arguments.
        if args.ends_with(&[DUMMY_CREW_BINARY, "--version"]) {
            return Some(format!("{DUMMY_CREW_BINARY} {DUMMY_AGENT_VERSION}\n"));
        }
        if self.claude_code && args.ends_with(&["claude", "--version"]) {
            return Some(CLAUDE_VERSION.to_owned());
        }
        matches!(args, ["-c", _, GIT_CREDENTIAL_PREFLIGHT, ..]).then(String::new)
    }

    /// Whether the command runs for real: the scripts that make the directories of a crew's account,
    /// and where Claude Code runs, those that look at its home and read it.
    fn runs(&self, cmd: &str, args: &[&str]) -> bool {
        match (cmd, args.get(2)) {
            (_, Some(&("flotilla-create-dir" | "flotilla-requester-home"))) => true,
            ("sh", Some(&("flotilla-stat" | "flotilla-is-file"))) | ("cat", None) => self.claude_code,
            _ => false,
        }
    }
}

#[async_trait]
impl CommandRunner for DummyCrewInstalled {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match self.answer(args) {
            Some(answer) => Ok(answer),
            None if self.runs(cmd, args) => ProcessCommandRunner.run(cmd, args, cwd, label).await,
            None => self.host.run(cmd, args, cwd, label).await,
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match self.answer(args) {
            Some(stdout) => Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) }),
            None => self.host.run_output(cmd, args, cwd, label).await,
        }
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.host.exists(cmd, args).await
    }

    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        self.host.path_exists(path).await
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        self.host.ensure_file(path, content).await
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        self.host.write_file(path, content).await
    }

    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        ProcessCommandRunner.write_file_with_mode(path, content, mode).await
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.host.read_file_to(source, destination).await
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.host.write_file_from(source, destination).await
    }
}
