//! A host the dummy fleet runs crews on directly, with the dummy crew installed: its version
//! probe answers as the dummy vendor's containers answer it, and every other command runs
//! through the host's own runner.

use std::{path::Path, sync::Arc};

use async_trait::async_trait;
use flotilla_dummy_fleet::{DUMMY_AGENT_VERSION, DUMMY_CREW_BINARY};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};

pub struct DummyCrewInstalled(pub Arc<dyn CommandRunner>);

impl DummyCrewInstalled {
    /// A harness probe runs the harness's binary last in its arguments.
    fn probes_version(args: &[&str]) -> bool {
        args.ends_with(&[DUMMY_CREW_BINARY, "--version"])
    }
}

#[async_trait]
impl CommandRunner for DummyCrewInstalled {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match Self::probes_version(args) {
            true => Ok(format!("{DUMMY_CREW_BINARY} {DUMMY_AGENT_VERSION}\n")),
            false => self.0.run(cmd, args, cwd, label).await,
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match Self::probes_version(args) {
            true => Ok(CommandOutput {
                stdout: format!("{DUMMY_CREW_BINARY} {DUMMY_AGENT_VERSION}\n"),
                stderr: String::new(),
                exit_code: Some(0),
            }),
            false => self.0.run_output(cmd, args, cwd, label).await,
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
        self.0.write_file_with_mode(path, content, mode).await
    }

    async fn read_file_to(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.0.read_file_to(source, destination).await
    }

    async fn write_file_from(&self, source: &Path, destination: &Path) -> Result<(), String> {
        self.0.write_file_from(source, destination).await
    }
}
