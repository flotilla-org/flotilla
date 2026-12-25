use cleat_protocol::protocol::{ControllerFenceCause, ControllerFenceClearance};
use serde::{Deserialize, Serialize};

/// Controller history carried across live host transfers. A new child activation starts fresh.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControllerInputHistory {
    pub generation: u64,
    pub last_input_at: Option<u64>,
    pub pending_output: bool,
    pub expected_echo: Option<Vec<u8>>,
    #[serde(default)]
    pub echo_matched: usize,
    #[serde(default)]
    pub fence_since: Option<u64>,
    #[serde(default)]
    pub observed_output_at: Option<u64>,
    #[serde(default)]
    pub fence_cause: Option<ControllerFenceCause>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fence_cleared_by: Option<ControllerFenceClearance>,
}

impl ControllerInputHistory {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalTarget {
    Foreground = 0,
    Leader = 1,
    Tree = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitCondition {
    ProgramState { states: Vec<cleat_protocol::program_status::ProgramState> },
    OutputIdle { quiet_ms: u64 },
    TextMatch { text: String },
    ScreenStable { stable_ms: u64 },
    Select { select: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitStatus {
    Ready = 0,
    Timeout = 1,
    SessionGone = 2,
}
