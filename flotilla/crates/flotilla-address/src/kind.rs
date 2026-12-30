use std::{fmt, str::FromStr};

use rigging_address::Kind as OpenKind;

use crate::Error;

/// The closed set of segment kinds flotilla's own addresses use (ADR 0066 §4): a typed view of
/// the open [`rigging_address::Kind`], which names any publisher's ([`Kind::token`]).
///
/// Adding a kind changes the parser and the canonical printer, so it is a
/// stored-shape change made deliberately, never an extension point. `of` is
/// not a kind: it is the artifact address's subject segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A flotilla Project: `project:flotilla`.
    Project,
    /// A fleet, independent of its charter Project.
    Fleet,
    /// A host place that advertises provider instances.
    Host,
    /// An instance under a host or provider account.
    Provider,
    /// A convoy, at the root or under its project.
    Convoy,
    /// A convoy's vessel.
    Vessel,
    /// A standing role under a fleet, project or host, or a convoy role. A
    /// host's role is one of that host's daemon's own inboxes, such as its
    /// checkout inspector, and has no artifact slots (ADR 0066 amendment).
    Role,
    /// An artifact slot under its producing role; always followed by `about:`.
    Artifact,
    /// A message, under the inbox that receives it: a role, or a session
    /// directly under its host.
    Message,
    /// An agent session, under the role it acts for; attaching is how a
    /// terminal client opens it. One flotilla did not start acts for no role
    /// and sits directly under its host (#5323).
    Session,
    /// A forge, named by its `forge_id`.
    Forge,
    /// A repository on a forge: one value holding `owner/repo`.
    Repo,
    /// A change request (pull request) number.
    ChangeRequest,
    /// An issue number.
    Issue,
    /// A comment on a repository's issues or change requests.
    Comment,
    /// A commit, by its full SHA.
    Commit,
    /// A Git ref, by its full name (`refs/heads/main`).
    Ref,
    /// A usage provider; the root of an account's usage.
    Usage,
    /// A provider account place, or an account under a usage provider.
    Account,
    /// A checkout on its host, by the checkout's name: the subject a host's
    /// checkout inspector is asked about (ADR 0066 amendment).
    Checkout,
    /// A terminal session on its host, by the session's record name: the facet a viewer opens
    /// when no agent session holds the terminal.
    Terminal,
    /// A person of the fleet, by the name its designation lists: whom an agent session says it
    /// works for (#5323).
    Person,
}

impl Kind {
    pub const ALL: [Kind; 22] = [
        Kind::Host,
        Kind::Provider,
        Kind::Project,
        Kind::Fleet,
        Kind::Convoy,
        Kind::Vessel,
        Kind::Role,
        Kind::Artifact,
        Kind::Message,
        Kind::Session,
        Kind::Forge,
        Kind::Repo,
        Kind::ChangeRequest,
        Kind::Issue,
        Kind::Comment,
        Kind::Commit,
        Kind::Ref,
        Kind::Usage,
        Kind::Account,
        Kind::Checkout,
        Kind::Terminal,
        Kind::Person,
    ];

    /// The segment token, as printed before `:`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Kind::Host => "host",
            Kind::Provider => "provider",
            Kind::Project => "project",
            Kind::Fleet => "fleet",
            Kind::Convoy => "convoy",
            Kind::Vessel => "vessel",
            Kind::Role => "role",
            Kind::Artifact => "artifact",
            Kind::Message => "message",
            Kind::Session => "session",
            Kind::Forge => "forge",
            Kind::Repo => "repo",
            Kind::ChangeRequest => "cr",
            Kind::Issue => "issue",
            Kind::Comment => "comment",
            Kind::Commit => "commit",
            Kind::Ref => "ref",
            Kind::Usage => "usage",
            Kind::Account => "account",
            Kind::Checkout => "checkout",
            Kind::Terminal => "terminal",
            Kind::Person => "person",
        }
    }

    /// The open kind this is.
    pub const fn token(self) -> OpenKind<'static> {
        OpenKind::new(self.as_str())
    }

    /// Whether a segment of this kind may directly follow `parent`, or start
    /// an address when `parent` is `None`. This is the whole shape grammar.
    pub fn may_follow(self, parent: Option<Kind>) -> bool {
        match self {
            Kind::Fleet | Kind::Project | Kind::Forge | Kind::Usage | Kind::Host | Kind::Person => parent.is_none(),
            // A convoy without a Project is valid today (`ConvoySpec.project_ref`
            // is optional); a convoy with one sits under it. Under a host it is the
            // convoy homed there, as a checkout's holder names it (#3108).
            Kind::Convoy => matches!(parent, None | Some(Kind::Project | Kind::Host)),
            Kind::Vessel => parent == Some(Kind::Convoy),
            Kind::Role => matches!(parent, Some(Kind::Fleet | Kind::Project | Kind::Convoy | Kind::Host)),
            Kind::Artifact => parent == Some(Kind::Role),
            // A message sits under its inbox: a role, or a session no role has. `Address` refuses
            // one under a role's session, whose inbox is the role.
            Kind::Message => matches!(parent, Some(Kind::Role | Kind::Session)),
            // A session acts for a role: `…/convoy:fix-3774/role:coder/session:<id>`. One flotilla
            // did not start acts for none: `host:<home>/session:<id>` (#5323).
            Kind::Session => matches!(parent, Some(Kind::Role | Kind::Host)),
            Kind::Repo => parent == Some(Kind::Forge),
            Kind::ChangeRequest | Kind::Issue | Kind::Comment | Kind::Commit | Kind::Ref => parent == Some(Kind::Repo),
            Kind::Account => matches!(parent, None | Some(Kind::Usage)),
            Kind::Provider => matches!(parent, Some(Kind::Host | Kind::Account)),
            Kind::Checkout | Kind::Terminal => parent == Some(Kind::Host),
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<Kind> for OpenKind<'static> {
    fn from(kind: Kind) -> Self {
        kind.token()
    }
}

impl TryFrom<OpenKind<'_>> for Kind {
    type Error = Error;

    /// Refuses a kind that is not one of flotilla's.
    fn try_from(kind: OpenKind<'_>) -> Result<Self, Error> {
        kind.as_str().parse()
    }
}

impl FromStr for Kind {
    type Err = Error;

    fn from_str(token: &str) -> Result<Self, Self::Err> {
        Kind::ALL.into_iter().find(|kind| kind.as_str() == token).ok_or_else(|| Error::UnknownKind(token.to_string()))
    }
}
