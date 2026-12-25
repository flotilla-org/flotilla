use serde::{Deserialize, Serialize};

/// Whether a session's rendered screen is changing within a stability window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScreenActivity {
    Active,
    #[default]
    Stable,
}
