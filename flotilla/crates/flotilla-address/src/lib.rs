//! Addresses: one way to name a thing by its natural key (ADR 0066).
//!
//! An [`Address`] names a thing whether or not flotilla keeps a record of it:
//! flotilla's own objects (`project:flotilla/convoy:demo/role:coder`) and
//! outside objects (`forge:github/repo:flotilla-org%2Fflotilla/cr:42`). It is
//! a list of typed `kind:value` segments over the closed [`Kind`] enum, each
//! value percent-encoded canonically, so one address has exactly one
//! spelling.
//!
//! The format itself is [`rigging_address`]'s, shared with every project; this
//! crate is flotilla's grammar over it: its kinds, which may follow which, what
//! each may hold, forges, lenient input and record names.
//!
//! - Canonical text parses with no lookups ([`Address::from_str`]) and refuses
//!   any other spelling, but for an artifact's `of:`, read as its `about:`.
//!   Text compared without parsing it goes through [`respell`] first.
//! - Typed input (short forms, URLs, hosts, mixed case) goes through
//!   [`resolve`], which may need a [`ForgeLookup`].
//! - Normalisation happens only in the constructors: a forge is named by its
//!   id, a repository takes its [`ForgeKind`]'s case, and numbers are refused
//!   with a sign or leading zero.
//! - A crew role in either spelling is read by [`RoleAddress`] alone.
//! - [`record_name`] is the only join from an address to a stored record.
//! - A [`Reference`] is an address plus a [`Revision`]; a [`Condition`] and a
//!   [`Template`] compare an addressed field with a literal.
//!
//! Addresses are namespace-relative: a flotilla object is named within the
//! namespace of whatever holds the address, and outside objects have no
//! namespace. This crate depends on no other flotilla crate.
//!
//! [`Address::from_str`]: std::str::FromStr

mod address;
mod completion;
mod condition;
mod forge;
mod kind;
mod lenient;
mod record;
mod reference;
mod respell;
mod role;
#[cfg(test)]
mod tests;

use std::fmt;

pub use address::{held_subject, Address, Segment};
pub use completion::{complete, CompletionError};
pub use condition::{Condition, FieldPath, Operator, Template, Variable};
pub use forge::{BuiltinForges, Forge, ForgeKind, ForgeLookup, GITHUB_FORGE_ID, GITHUB_HOSTS};
pub use kind::Kind;
pub use lenient::resolve;
pub use record::{message_record_name, record_name};
pub use reference::{Reference, Revision};
pub use respell::respell;
pub use rigging_address::encode;
pub use role::{convoy_segment, RoleAddress, RoleAddressError};

/// Why text did not parse or a value was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// No segments.
    Empty,
    /// Text that is not in the shared format, whatever its kinds.
    Format(rigging_address::Error),
    /// A segment kind outside the closed enum.
    UnknownKind(String),
    /// A segment whose kind may not follow the one before it.
    Shape {
        kind: Kind,
        parent: Option<Kind>,
    },
    /// A value the kind does not admit.
    InvalidValue {
        kind: Kind,
        value: String,
        reason: &'static str,
    },
    /// `about:` anywhere but directly after an `artifact:` segment.
    AboutNotAfterArtifact,
    /// A segment after an artifact's `about:` subject.
    AboutNotLast,
    /// An `artifact:` segment with no `about:` subject.
    ArtifactWithoutSubject,
    /// An `artifact:` segment under a host's role, which is an inbox with no artifact slots.
    ArtifactUnderHostRole,
    /// A `repo` segment built without its forge's case rule.
    RepositoryNeedsForge,
    /// A forge id or host that no Forge resolves.
    UnresolvedForge(String),
    /// Lenient input in no recognised form.
    Unrecognised(String),
    /// A reference without `@<revision>`.
    MissingRevision(String),
    EmptyRevision,
    UnknownOperator(String),
    InvalidVariable(String),
    /// A JSON string where a bare word would do, or not as `serde_json` prints it.
    NonCanonicalQuoting(String),
    Syntax {
        input: String,
        position: usize,
        expected: &'static str,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Empty => f.write_str("an address needs at least one segment"),
            Error::Format(error) => error.fmt(f),
            Error::UnknownKind(kind) => write!(f, "unknown address kind `{kind}`"),
            Error::Shape { kind, parent: None } => write!(f, "an address cannot start with `{kind}`"),
            Error::Shape { kind, parent: Some(parent) } => write!(f, "`{kind}` cannot follow `{parent}` in an address"),
            Error::InvalidValue { kind, value, reason } => write!(f, "invalid {kind} `{value}`: {reason}"),
            Error::AboutNotAfterArtifact => f.write_str("`about:` is valid only directly after an `artifact:` segment"),
            Error::AboutNotLast => f.write_str("an artifact's `about:` subject ends its address"),
            Error::ArtifactWithoutSubject => f.write_str("an artifact address ends with `about:<subject>`"),
            Error::ArtifactUnderHostRole => f.write_str("a host's role has no artifact slots"),
            Error::RepositoryNeedsForge => f.write_str("a repository is built with its forge, which decides its case"),
            Error::UnresolvedForge(name) => write!(f, "`{name}` does not resolve to a Forge"),
            Error::Unrecognised(input) => write!(f, "`{input}` is not an address, short form or URL"),
            Error::MissingRevision(input) => write!(f, "reference `{input}` has no `@<revision>`"),
            Error::EmptyRevision => f.write_str("a revision is non-empty"),
            Error::UnknownOperator(operator) => write!(f, "unknown operator `{operator}`; admitted operators: ==, !=, <, <=, >, >="),
            Error::InvalidVariable(name) => write!(f, "invalid template variable `${name}`"),
            Error::NonCanonicalQuoting(spelling) => write!(f, "{spelling} is not canonically quoted"),
            Error::Syntax { input, position, expected } => write!(f, "expected {expected} at byte {position} of `{input}`"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rigging_address::Error> for Error {
    /// The format's errors as flotilla has always told them: `about:` is its one qualifier, and
    /// every kind it reads is one of its own.
    fn from(error: rigging_address::Error) -> Self {
        match error {
            rigging_address::Error::InvalidKind(token) => Error::UnknownKind(token),
            rigging_address::Error::QualifierNotLast => Error::AboutNotLast,
            rigging_address::Error::InvalidValue { kind, value, reason } => match kind.parse() {
                Ok(kind) => Error::InvalidValue { kind, value, reason },
                Err(unknown) => unknown,
            },
            error => Error::Format(error),
        }
    }
}
