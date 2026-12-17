//! The call one host makes of another's front door: run a command at its home, streaming its
//! progress until it finishes. Closing the stream cancels the command there.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{Command, CommandCaller, CommandValue, RepoIdentity, StepStatus};

/// The body of a call: `POST /v1/commands` accepting a sequence (`application/cbor-seq` or JSON Lines).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandCall {
    pub command: Command,
    /// The person or crew the calling host acts for. A home accepts it only from an authenticated host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_behalf_of: Option<CommandCaller>,
}

/// One item of a call's response sequence: the command's start, each step, then its outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CallEvent {
    Started {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
        description: String,
    },
    Step {
        repo_identity: RepoIdentity,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        repo: Option<PathBuf>,
        step_index: usize,
        step_count: usize,
        description: String,
        status: StepStatus,
    },
    Finished {
        result: CommandValue,
    },
}
