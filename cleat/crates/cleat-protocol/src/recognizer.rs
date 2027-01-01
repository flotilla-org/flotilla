//! What a recognizer reports about a screen. The rules that produce it run in the daemon.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::program_status::{ProgramKind, ProgramState, ProgramStatusSource};

/// Semantic dialog kinds; the first three variants retain ProgramKind wire order.
/// Approval maps to OSC 7501 permission status.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoleKind {
    Permission,
    Question,
    Auth,
    Approval,
}
impl RoleKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Auth => "auth",
        }
    }
    pub fn program_kind(self) -> ProgramKind {
        match self {
            Self::Approval | Self::Permission => ProgramKind::Permission,
            Self::Question => ProgramKind::Question,
            Self::Auth => ProgramKind::Auth,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Role {
    pub role: String,
    pub value: String,
    pub col: u16,
    pub row: u16,
    pub width: u16,
    pub height: u16,
    pub provenance: String,
    pub state: Option<ProgramState>,
    pub kind: Option<RoleKind>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explanation {
    pub rule: usize,
    pub matched: bool,
    pub captures: Vec<BTreeMap<String, String>>,
    pub provenance: Vec<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub roles: Vec<Role>,
    pub state: Option<ProgramState>,
    pub kind: Option<ProgramKind>,
    pub source: Option<ProgramStatusSource>,
    pub explanations: Vec<Explanation>,
    /// A matched screen rule (rather than an ambiguous title) establishes idle.
    pub visible: bool,
    /// First row and height of what rules marked as animation. Only the engine uses it.
    #[serde(skip)]
    pub animated: Vec<(u16, u16)>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inspect {
    pub id: String,
    pub revision: u64,
    pub error: Option<String>,
    pub observation: Observation,
}

#[cfg(all(test, feature = "packets"))]
mod tests {
    use super::*;

    // Protocol 15's existing permission/question/auth role payloads retain
    // their postcard encoding; semantic approval maps to permission status.
    #[test]
    fn role_kind_preserves_existing_wire_variants() {
        for (role, status) in [
            (RoleKind::Permission, ProgramKind::Permission),
            (RoleKind::Question, ProgramKind::Question),
            (RoleKind::Auth, ProgramKind::Auth),
        ] {
            assert_eq!(postcard::to_allocvec(&role).unwrap(), postcard::to_allocvec(&status).unwrap());
            assert_eq!(role.program_kind(), status);
        }
        assert_eq!(RoleKind::Approval.program_kind(), ProgramKind::Permission);
        assert_eq!(serde_json::to_string(&RoleKind::Approval).unwrap(), "\"approval\"");
    }
}
