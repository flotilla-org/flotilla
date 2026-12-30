//! Why a step on a vessel failed, and whether what was asked answered.
use std::fmt;

/// A failure of a step on a vessel, asked of its provider or its agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VesselError {
    /// The step failed: it was refused, or could not be asked at all. Asked again, it fails again.
    Refused(String),
    /// No answer came, or one that the step cannot be served now. It may have been done all the
    /// same, and asking again may succeed.
    Unanswered(String),
}

impl VesselError {
    /// The same failure, described by what `describe` makes of its message.
    pub fn map(self, describe: impl FnOnce(String) -> String) -> Self {
        match self {
            Self::Refused(message) => Self::Refused(describe(message)),
            Self::Unanswered(message) => Self::Unanswered(describe(message)),
        }
    }
    /// The same failure, as one of `step`.
    pub fn within(self, step: impl fmt::Display) -> Self {
        self.map(|message| format!("{step}: {message}"))
    }
}

impl fmt::Display for VesselError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(message) | Self::Unanswered(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for VesselError {}
impl From<String> for VesselError {
    fn from(message: String) -> Self {
        Self::Refused(message)
    }
}
impl From<&str> for VesselError {
    fn from(message: &str) -> Self {
        Self::Refused(message.into())
    }
}
/// An I/O error made of a [`VesselError`] is that one; any other is a failure of its own.
impl From<std::io::Error> for VesselError {
    fn from(error: std::io::Error) -> Self {
        match error.get_ref().and_then(|source| source.downcast_ref::<Self>()) {
            Some(failure) => failure.clone(),
            None => Self::Refused(error.to_string()),
        }
    }
}
/// For a caller that only reports it.
impl From<VesselError> for String {
    fn from(error: VesselError) -> Self {
        error.to_string()
    }
}
