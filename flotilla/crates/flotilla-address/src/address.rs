use std::{fmt, str::FromStr};

use rigging_address::{Grammar, Kind as OpenKind, Qualifier};
use rigging_alloc::held::HeapBytes;
use serde::{de, Deserialize, Deserializer, Serialize};

use crate::{
    forge::{validate_forge_id, Forge, ForgeKind, GITHUB_FORGE_ID},
    Error, Kind,
};

/// One `kind:value` segment, holding the decoded value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Segment<'a> {
    kind: Kind,
    value: &'a str,
}

impl<'a> Segment<'a> {
    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn value(&self) -> &'a str {
        self.value
    }
}

/// flotilla's rules about addresses (ADR 0066 §4), which every [`Address`] was built or parsed
/// under.
struct Shape;

impl Grammar for Shape {
    type Error = Error;

    /// Shim `address-of-qualifier`: `of:`, which an earlier build wrote, is read as `about:`.
    fn held_as(&self, _read: Qualifier) -> Qualifier {
        Qualifier::About
    }

    fn held_subject(&self, subject: &str) -> Option<String> {
        held_subject(subject)
    }

    fn may_follow(&self, address: Option<&rigging_address::Address>, kind: OpenKind<'_>) -> Result<(), Error> {
        let kind = Kind::try_from(kind)?;
        let parent = address.map(kind_of);
        if !kind.may_follow(parent) {
            return Err(Error::Shape { kind, parent });
        }
        let above = || address.and_then(rigging_address::Address::parent).as_ref().map(kind_of);
        // A host's role is one of its daemon's inboxes: messages, not artifacts, sit under it.
        if kind == Kind::Artifact && above() == Some(Kind::Host) {
            return Err(Error::ArtifactUnderHostRole);
        }
        // A role's session is reached by the role's inbox; only one with no role has its own.
        if kind == Kind::Message && parent == Some(Kind::Session) && above() == Some(Kind::Role) {
            return Err(Error::Shape { kind, parent });
        }
        Ok(())
    }

    fn check_value(&self, address: Option<&rigging_address::Address>, kind: OpenKind<'_>, value: &str) -> Result<(), Error> {
        let kind = Kind::try_from(kind)?;
        if kind == Kind::Account && address.map(kind_of) == Some(Kind::Usage) && normalise_usage(value) != value {
            return Err(Error::InvalidValue { kind, value: value.to_string(), reason: "usage accounts are trimmed and lowercase" });
        }
        validate_value(kind, value)?;
        if kind == Kind::Repo && address.is_some_and(|forge| forge.name() == GITHUB_FORGE_ID) {
            validate_repository(ForgeKind::Github, value)?;
            if !ForgeKind::Github.is_normal_repository(value) {
                return Err(Error::InvalidValue { kind, value: value.to_string(), reason: "a GitHub repository is lowercase" });
            }
        }
        Ok(())
    }

    /// Only an artifact is qualified (ADR 0066 §8).
    fn may_qualify(&self, address: Option<&rigging_address::Address>, _qualifier: Qualifier) -> Result<(), Error> {
        if address.map(kind_of) == Some(Kind::Artifact) {
            Ok(())
        } else {
            Err(Error::AboutNotAfterArtifact)
        }
    }

    fn check_whole(&self, address: &rigging_address::Address) -> Result<(), Error> {
        if kind_of(address) == Kind::Artifact && address.about().is_none() {
            return Err(Error::ArtifactWithoutSubject);
        }
        Ok(())
    }
}

/// The one spelling of an artifact's `subject`, where it is another. A subject that is an
/// artifact's own address keeps the `of:` it was always held with: an artifact's record is named
/// by its subject's text ([`crate::record_name`]), in every build and in every store.
pub fn held_subject(subject: &str) -> Option<String> {
    // The text of a subject already so holds no `about`, unless in some value.
    if !subject.contains("about") {
        return None;
    }
    let address = subject.parse::<Address>().ok().filter(|address| address.about().is_some())?;
    // A canonical value has no bare `/`, so this is the qualifier.
    let held = address.as_str().replacen("/about:", "/of:", 1);
    (held != subject).then_some(held)
}

/// The kind of an address checked by [`Shape`].
fn kind_of(address: &rigging_address::Address) -> Kind {
    Kind::try_from(address.kind()).expect("flotilla's grammar admits only its own kinds")
}

/// The name of a thing by its natural key (ADR 0066).
///
/// An address is a list of typed segments, each valid after the one before
/// it (see [`Kind::may_follow`]). An artifact address ends with its subject,
/// `artifact:<kind>/about:<subject>`. The canonical text is computed once, when
/// the address is built, and is the address's identity: equality, ordering
/// and hashing all use it, so ordering matches the byte order a stored prefix
/// scan sees.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, HeapBytes)]
#[serde(transparent)]
pub struct Address(#[heap(with = rigging_address::Address::heap_bytes)] rigging_address::Address);

impl Address {
    /// A Project: `project:<name>`.
    pub fn project(name: &str) -> Result<Self, Error> {
        Self::root(Kind::Project, name)
    }

    /// A fleet: `fleet:<name>`.
    pub fn fleet(name: &str) -> Result<Self, Error> {
        Self::root(Kind::Fleet, name)
    }

    /// A convoy with no Project: `convoy:<name>`.
    pub fn convoy(name: &str) -> Result<Self, Error> {
        Self::root(Kind::Convoy, name)
    }

    /// A forge: `forge:<forge_id>`.
    pub fn forge(forge: &Forge) -> Self {
        Self::root(Kind::Forge, forge.id()).expect("a Forge holds a validated forge id")
    }

    /// A repository: `forge:<id>/repo:<owner/repo>`, in the forge kind's case.
    pub fn repository(forge: &Forge, repository: &str) -> Result<Self, Error> {
        validate_repository(forge.kind(), repository)?;
        Self::forge(forge).extend(Kind::Repo, &forge.kind().normalise_repository(repository))
    }

    /// A change request in a repository.
    pub fn change_request(forge: &Forge, repository: &str, number: u64) -> Result<Self, Error> {
        Self::repository(forge, repository)?.child(Kind::ChangeRequest, &number.to_string())
    }

    /// An issue in a repository.
    pub fn issue(forge: &Forge, repository: &str, number: u64) -> Result<Self, Error> {
        Self::repository(forge, repository)?.child(Kind::Issue, &number.to_string())
    }

    /// A usage account: `usage:<provider>/account:<account>`. Providers and
    /// accounts are compared trimmed and lowercased, as usage records always
    /// have been, so the constructor normalises both.
    pub fn usage(provider: &str, account: &str) -> Result<Self, Error> {
        Self::root(Kind::Usage, &normalise_usage(provider))?.child(Kind::Account, &normalise_usage(account))
    }

    /// A message under its inbox: `<inbox>/message:<id>`.
    pub fn message(inbox: &Address, id: &str) -> Result<Self, Error> {
        inbox.child(Kind::Message, id)
    }

    /// A one-segment address of a root kind.
    pub fn root(kind: Kind, value: &str) -> Result<Self, Error> {
        if kind == Kind::Repo {
            return Err(Error::RepositoryNeedsForge);
        }
        rigging_address::Address::root_with(kind.token(), value, &Shape).map(Self)
    }

    /// This address extended by one segment.
    ///
    /// A `repo` segment must be built with [`Address::repository`], which
    /// applies the forge's case rule; this refuses it.
    pub fn child(&self, kind: Kind, value: &str) -> Result<Self, Error> {
        if kind == Kind::Repo {
            return Err(Error::RepositoryNeedsForge);
        }
        self.extend(kind, value)
    }

    /// An artifact slot under this role: `…/artifact:<kind>/about:<subject>`.
    ///
    /// When the subject is itself an address, pass its canonical text; it is
    /// encoded as one value (ADR 0066 §8).
    pub fn artifact(&self, kind: &str, subject: &str) -> Result<Self, Error> {
        self.child(Kind::Artifact, kind)?.0.qualified_with(subject, &Shape).map(Self)
    }

    fn extend(&self, kind: Kind, value: &str) -> Result<Self, Error> {
        self.0.child_with(kind.token(), value, &Shape).map(Self)
    }

    /// The segments in order, excluding what an artifact is about.
    pub fn segments(&self) -> Vec<Segment<'_>> {
        let typed = |kind| Kind::try_from(kind).expect("flotilla's grammar admits only its own kinds");
        self.0.segments().into_iter().map(|segment| Segment { kind: typed(segment.kind()), value: segment.value() }).collect()
    }

    /// The kind of the last segment: what this address names.
    pub fn kind(&self) -> Kind {
        kind_of(&self.0)
    }

    /// The value of the last segment.
    pub fn name(&self) -> &str {
        self.0.name()
    }

    /// The value of the segment of `kind`, if the address has one.
    pub fn get(&self, kind: Kind) -> Option<&str> {
        self.0.get(kind.token())
    }

    /// The number of a change request or issue address.
    pub fn number(&self) -> Option<u64> {
        matches!(self.kind(), Kind::ChangeRequest | Kind::Issue).then(|| self.name().parse().expect("validated number"))
    }

    /// What an artifact's address says it is about, decoded.
    pub fn about(&self) -> Option<&str> {
        self.0.about()
    }

    /// The canonical text.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The address one segment up, or `None` at a root. An artifact's parent
    /// is its role.
    pub fn parent(&self) -> Option<Self> {
        self.0.parent().map(Self)
    }

    /// Whether this address is `prefix` or lies under it, on segment
    /// boundaries: `…/convoy:demo2` is not under `…/convoy:demo`.
    pub fn is_under(&self, prefix: &Address) -> bool {
        self.0.is_under(&prefix.0)
    }

    /// Byte-wise bounds `[low, high)` that select, in canonical text, exactly
    /// the addresses strictly under this one. Together with equality to this
    /// address they give the stored prefix query of ADR 0066 §4:
    /// `= P OR (>= P/ AND < P0)`, sound because `0` is the byte after `/`
    /// and no canonical value contains a bare `/`.
    pub fn descendant_bounds(&self) -> (String, String) {
        self.0.descendant_bounds()
    }
}

/// Numbers, forge ids, usage names and commits have stricter forms than any text.
fn validate_value(kind: Kind, value: &str) -> Result<(), Error> {
    let invalid = |reason| Err(Error::InvalidValue { kind, value: value.to_string(), reason });
    match kind {
        Kind::Forge => validate_forge_id(value),
        Kind::Usage if normalise_usage(value) != value => invalid("usage providers and accounts are trimmed and lowercase"),
        Kind::ChangeRequest | Kind::Issue => {
            let canonical = value.bytes().all(|byte| byte.is_ascii_digit()) && (value == "0" || !value.starts_with('0'));
            if canonical && value.parse::<u64>().is_ok() {
                Ok(())
            } else {
                invalid("a number is decimal digits with no sign or leading zero")
            }
        }
        Kind::Commit => {
            let hex = value.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
            if hex && matches!(value.len(), 40 | 64) {
                Ok(())
            } else {
                invalid("a commit is a full lowercase SHA")
            }
        }
        _ => Ok(()),
    }
}

pub(crate) fn normalise_usage(value: &str) -> String {
    value.trim().to_lowercase()
}

/// GitHub and Forgejo repositories are `owner/repo`.
fn validate_repository(kind: ForgeKind, repository: &str) -> Result<(), Error> {
    match kind {
        ForgeKind::Github | ForgeKind::Forgejo => match repository.split_once('/') {
            Some((owner, name)) if !owner.is_empty() && !name.is_empty() && !name.contains('/') => Ok(()),
            _ => Err(Error::InvalidValue { kind: Kind::Repo, value: repository.to_string(), reason: "a repository is owner/repo" }),
        },
    }
}

impl FromStr for Address {
    type Err = Error;

    /// Parses canonical text, with no lookups. Any other spelling is refused,
    /// but for an artifact's `of:`, read as its `about:`; lenient input goes
    /// through [`crate::resolve`].
    ///
    /// Without a lookup the parser knows only the built-in `github` forge's
    /// kind, so it refuses an uppercase GitHub repository but cannot check the
    /// case of another forge's. Such text is canonical only if it was printed
    /// from an address a constructor or [`crate::resolve`] built: store and
    /// exchange only printed addresses, and pass typed input through
    /// `resolve`, which applies every known forge's case rule.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        rigging_address::Address::parse_with(text, &Shape).map(Self)
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl<'de> Deserialize<'de> for Address {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(de::Error::custom)
    }
}
