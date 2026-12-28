use std::{error, fmt};

/// Why text is no address, or a segment was refused. Kinds are carried as their tokens, so a
/// [`Grammar`](crate::Grammar) can say the same of kinds of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A segment without `kind:value`.
    MalformedSegment(String),
    /// A token that cannot be a kind.
    InvalidKind(String),
    /// A segment whose kind may not follow the one before it, or start an address.
    Shape { kind: String, parent: Option<String> },
    /// A value the kind does not admit.
    InvalidValue { kind: String, value: String, reason: &'static str },
    /// A truncated or non-hex escape, or one that decodes to invalid UTF-8.
    InvalidEscape(String),
    /// Valid escapes that are not the canonical spelling.
    NonCanonicalEncoding(String),
    /// A qualifier with no segment before it.
    QualifiesNothing,
    /// Anything after a qualifier.
    QualifierNotLast,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::MalformedSegment(segment) => write!(f, "address segment `{segment}` is not `kind:value`"),
            Error::InvalidKind(token) => write!(f, "`{token}` is not an address kind"),
            Error::Shape { kind, parent: None } => write!(f, "an address cannot start with `{kind}`"),
            Error::Shape { kind, parent: Some(parent) } => write!(f, "`{kind}` cannot follow `{parent}` in an address"),
            Error::InvalidValue { kind, value, reason } => write!(f, "invalid {kind} `{value}`: {reason}"),
            Error::InvalidEscape(value) => write!(f, "invalid percent-encoding in `{value}`"),
            Error::NonCanonicalEncoding(value) => {
                write!(f, "`{value}` is not canonically encoded: only `A-Z a-z 0-9 - . _ ~` stay bare, escapes use uppercase hex")
            }
            Error::QualifiesNothing => f.write_str("`about:` follows the segment it qualifies"),
            Error::QualifierNotLast => f.write_str("`about:` ends its address"),
        }
    }
}

impl error::Error for Error {}
