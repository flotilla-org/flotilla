//! The call one host makes of another's front door: run a command at its home, streaming its
//! progress until it finishes. Closing the stream cancels the command there.

use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Command, CommandCaller, CommandValue, RepoIdentity, StepStatus};

/// The code of a home's refusal of a call whose command its build cannot read: the calling host's
/// build is newer.
pub const UNREADABLE_COMMAND: &str = "unreadable_command";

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
        /// The position the command's commits moved each home to (#5113): a calling host that
        /// follows those homes holds what the command wrote once its copies reach them. Empty when
        /// it wrote nothing, and from a home whose build does not say.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        written: BTreeMap<String, u64>,
    },
}

impl CallEvent {
    /// A command's outcome, with nothing it wrote named.
    pub fn finished(result: CommandValue) -> Self {
        Self::Finished { result, written: BTreeMap::new() }
    }
}
