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

pub struct DummyCrewInstalled(pub Arc<dyn CommandRunner>);

impl DummyCrewInstalled {
    /// What the host answers itself: its harness's version, and Git that a delivered credential's
    /// helper answered.
    fn answer(args: &[&str]) -> Option<String> {
        // A harness probe runs the harness's binary last in its arguments.
        if args.ends_with(&[DUMMY_CREW_BINARY, "--version"]) {
            return Some(format!("{DUMMY_CREW_BINARY} {DUMMY_AGENT_VERSION}\n"));
        }
        matches!(args, ["-c", _, GIT_CREDENTIAL_PREFLIGHT, ..]).then(String::new)
    }

    /// The scripts that make the directories of a crew's account.
    fn makes_home(args: &[&str]) -> bool {
        args.get(2).is_some_and(|script| ["flotilla-create-dir", "flotilla-requester-home"].contains(script))
    }
}

#[async_trait]
impl CommandRunner for DummyCrewInstalled {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match Self::answer(args) {
            Some(answer) => Ok(answer),
            None if Self::makes_home(args) => ProcessCommandRunner.run(cmd, args, cwd, label).await,
            None => self.0.run(cmd, args, cwd, label).await,
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match Self::answer(args) {
            Some(stdout) => Ok(CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) }),
            None => self.0.run_output(cmd, args, cwd, label).await,
        }
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.0.exists(cmd, args).await
    }

    async fn path_exists(&self, path: &Path) -> Result<bool, String> {
        self.0.path_exists(path).await
    }

    async fn ensure_file(&self, path: &Path, content: &str) -> Result<String, String> {
        self.0.ensure_file(path, content).await
    }

    async fn write_file(&self, path: &Path, content: &str) -> Result<(), String> {
        self.0.write_file(path, content).await
    }

    async fn write_file_with_mode(&self, path: &Path, content: &str, mode: u32) -> Result<(), String> {
        ProcessCommandRunner.write_file_with_mode(path, content, mode).await
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.0.read_file_to(source, destination).await
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.0.write_file_from(source, destination).await
    }
}
