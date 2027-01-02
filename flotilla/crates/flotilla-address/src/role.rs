use std::{fmt, str::FromStr};

use crate::{Address, Kind};

/// A crew role by its address: the one reader of both spellings. A project's role is
/// `project:P/role:R`, and a convoy's `project:P/convoy:C/role:R`.
///
/// Shim `slash-role-address`: the same two are also read as `P/R` and `P/C/V/R`, where `V` is the
/// vessel seating the role and [`convoy_segment`] escapes the convoy.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RoleAddress {
    pub project: String,
    /// The convoy as the address names it: a launch, or the role a convoy holds in the project.
    pub convoy: Option<String>,
    /// The vessel, which only the older spelling names.
    pub vessel: Option<String>,
    pub role: String,
}

/// Why text is no role address. Its message names the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleAddressError {
    address: String,
    reason: String,
}

impl fmt::Display for RoleAddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a role address: {}", self.address, self.reason)
    }
}

impl std::error::Error for RoleAddressError {}

const EXPECTED: &str = "expected `project:<project>/role:<role>` or `project:<project>/convoy:<convoy>/role:<role>`";

impl FromStr for RoleAddress {
    type Err = RoleAddressError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        // Only the canonical spelling opens with a kind.
        let canonical = text.split('/').next().is_some_and(|first| first.contains(':'));
        let read = if canonical { read_canonical(text) } else { read_slashed(text) };
        read.map_err(|reason| RoleAddressError { address: text.to_owned(), reason })
    }
}

fn read_canonical(text: &str) -> Result<RoleAddress, String> {
    let address: Address = text.parse().map_err(|error: crate::Error| error.to_string())?;
    RoleAddress::of(&address).ok_or_else(|| EXPECTED.to_owned())
}

fn read_slashed(text: &str) -> Result<RoleAddress, String> {
    if text.chars().any(|character| character.is_whitespace() || character.is_control()) {
        return Err("it holds a space or a control character".into());
    }
    let parts: Vec<&str> = text.split('/').collect();
    if parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
        return Err(EXPECTED.into());
    }
    match parts.as_slice() {
        [project, role] => Ok(RoleAddress { project: (*project).into(), convoy: None, vessel: None, role: (*role).into() }),
        [project, convoy, vessel, role] => Ok(RoleAddress {
            project: (*project).into(),
            convoy: Some(convoy_of_segment(convoy)),
            vessel: Some((*vessel).into()),
            role: (*role).into(),
        }),
        _ => Err(EXPECTED.into()),
    }
}

impl RoleAddress {
    /// The role `address` names; `None` for the address of anything else.
    pub fn of(address: &Address) -> Option<Self> {
        let segments = address.segments();
        let kinds: Vec<Kind> = segments.iter().map(|segment| segment.kind()).collect();
        let value = |index: usize| segments[index].value().to_owned();
        match kinds.as_slice() {
            [Kind::Project, Kind::Role] => Some(Self { project: value(0), convoy: None, vessel: None, role: value(1) }),
            [Kind::Project, Kind::Convoy, Kind::Role] => {
                Some(Self { project: value(0), convoy: Some(value(1)), vessel: None, role: value(2) })
            }
            _ => None,
        }
    }
}

/// Convoy `convoy` as one segment of the older spelling: `%` and `/` escaped, as a standing
/// launch's name holds its own address.
pub fn convoy_segment(convoy: &str) -> String {
    convoy.replace('%', "%25").replace('/', "%2F")
}

/// The convoy a segment written by [`convoy_segment`] names.
fn convoy_of_segment(segment: &str) -> String {
    segment.replace("%2F", "/").replace("%25", "%")
}
