//! The types a Tender client needs without Tender itself: publication
//! identity, Binding state, the control API's bodies and the rule that turns
//! an identity into its Binding's Local Endpoint. Consumers call the control
//! API with their own HTTP client.

use std::{
    collections::BTreeSet,
    error::Error,
    fmt,
    str::{FromStr, from_utf8},
};

use serde::{Deserialize, Serialize};

pub mod api;
pub mod hub;
pub mod paths;
pub mod protection;
pub mod reason;

/// Fingerprint of a persisted instance key, independent of its current route.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Fingerprint(pub String);

/// An instance's Ed25519 public key in lowercase hex. A Trusted Group is a
/// list of these, much like `authorized_keys`.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PublicKey(pub String);

impl PublicKey {
    pub fn from_bytes(key: &[u8; 32]) -> Self {
        Self(key.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// `None` unless the key is 32 bytes of hex.
    pub fn fingerprint(&self) -> Option<Fingerprint> {
        use sha2::{Digest, Sha256};
        let bytes = self.0.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let key: Vec<u8> =
            bytes.chunks(2).map(|pair| from_utf8(pair).ok().and_then(|pair| u8::from_str_radix(pair, 16).ok())).collect::<Option<_>>()?;
        Some(Fingerprint(Sha256::digest(key).iter().map(|byte| format!("{byte:02x}")).collect()))
    }
}

/// A vessel, or the publishing instance for a host endpoint. Who may publish
/// under a scope is the publishing instance's grant.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Scope(pub String);

impl Scope {
    /// `tender/<fingerprint>`: the scope of one instance's own endpoints,
    /// published by and followed from that instance alone.
    pub fn instance(fingerprint: &Fingerprint) -> Self {
        Self(format!("tender/{}", fingerprint.0))
    }

    /// The instance whose scope this is, for a `tender/<fingerprint>` scope.
    /// Any other `tender/…` scope names no instance, and nobody publishes
    /// under it without a grant.
    pub fn owner(&self) -> Option<Fingerprint> {
        let fingerprint = self.0.strip_prefix("tender/")?;
        (!fingerprint.is_empty() && !fingerprint.contains('/')).then(|| Fingerprint(fingerprint.to_owned()))
    }

    /// A `vessel/…` scope, which whichever host holds the vessel publishes under.
    pub fn is_vessel(&self) -> bool {
        self.0.starts_with("vessel/")
    }
}

/// A publication's identity. The name is chosen by whoever asks and is opaque
/// to Tender; the publisher and its route are not part of the identity, so a
/// publisher that moves keeps its publications (flotilla#3995).
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PublicationId {
    pub scope: Scope,
    pub name: String,
}

impl PublicationId {
    pub fn new(scope: impl Into<String>, name: impl Into<String>) -> Self {
        Self { scope: Scope(scope.into()), name: name.into() }
    }
}

impl fmt::Display for PublicationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.scope.0, self.name)
    }
}

/// Text that is not a publication, written `<scope>:<name>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotAPublication(pub String);

impl fmt::Display for NotAPublication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} isn't a Tender publication, <scope>:<name>", self.0)
    }
}

impl Error for NotAPublication {}

/// `<scope>:<name>`, as [`PublicationId`] displays and `tender bindings` prints it. A scope has no
/// `:`; a name may.
impl FromStr for PublicationId {
    type Err = NotAPublication;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.split_once(':') {
            Some((scope, name)) if !scope.is_empty() && !name.is_empty() => Ok(Self::new(scope, name)),
            _ => Err(NotAPublication(text.to_owned())),
        }
    }
}

/// The protocol a publication claims to speak (`cleat`, `agent-view`, `http`,
/// …). Tender never checks it; the application's own handshake does.
#[derive(Serialize, Deserialize, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Label(pub String);

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
pub enum Availability {
    Available,
    Unavailable,
    Withdrawn,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Publication {
    pub id: PublicationId,
    pub label: Label,
    pub display: String,
    pub publisher: Fingerprint,
    pub audience: BTreeSet<Fingerprint>,
    pub generation: u64,
    pub availability: Availability,
    /// Why its instance refuses every connection to it, while it does: its
    /// service needs its callers named, and they can't be. It is then
    /// `Unavailable`, which is all a Tender older than the field reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unnamed: Option<Unnamed>,
}

/// Why an instance can't name the callers of a service it publishes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Unnamed {
    /// Its runtime directory's path leaves no room for a caller's socket.
    NoRoom,
    /// No caller can be named on its platform.
    Platform,
    /// A cause newer than this version.
    #[serde(other)]
    Unknown,
}

/// Said of the instance: "it can't name its callers: ".
impl fmt::Display for Unnamed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NoRoom => {
                "the path of its runtime directory is too long. There, set a shorter XDG_RUNTIME_DIR, or move TENDER_ROOT where that is \
                 set, for Tender and the programs that use it, and start them again"
            }
            Self::Platform => "Tender names no callers on its platform, such as Windows. Publish the service from a Unix machine",
            Self::Unknown => "that Tender is newer than this one, which can't read why. Its log says",
        })
    }
}

/// The instance carrying a Binding's streams, and the relay in between if any.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Route {
    pub instance: Fingerprint,
    pub via: Option<Fingerprint>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    /// The publisher went away; another may take the identity over.
    PublisherUnavailable,
    Withdrawn,
    /// No route currently reaches an instance carrying the publication.
    RouteUnavailable,
}

/// For display and diagnostics only: clients connect to the Local Endpoint
/// whatever the state, and an unavailable Binding refuses or closes promptly.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum BindingState {
    Available {
        route: Route,
    },
    Unavailable {
        reason: UnavailableReason,
        route: Option<Route>,
    },
    /// The publication's audience or grant no longer admits this machine.
    Revoked,
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};

    use super::*;

    // Each cause reads back as it was sent, and one from a newer Tender still
    // reads as one.
    #[test]
    fn a_newer_cause_of_unnamed_callers_still_reads() {
        for (written, cause) in [("no_room", Unnamed::NoRoom), ("platform", Unnamed::Platform)] {
            assert_eq!(serde_json::to_value(cause).expect("written"), written);
            assert_eq!(serde_json::from_value::<Unnamed>(written.into()).expect("read"), cause);
        }
        assert_eq!(serde_json::from_value::<Unnamed>("not_yet_known".into()).expect("read"), Unnamed::Unknown);
    }

    // Only `tender/<fingerprint>` names an instance.
    #[test]
    fn instance_scopes_name_one_instance() {
        let fingerprint = Fingerprint("ab12".into());
        assert_eq!(Scope::instance(&fingerprint).owner(), Some(fingerprint));
        for other in ["tender/", "tender/a/b", "vessel/7", "tenderab12"] {
            assert_eq!(Scope(other.into()).owner(), None, "{other}");
        }
        assert!(Scope("vessel/7".into()).is_vessel() && !Scope("vessels/7".into()).is_vessel());
    }

    // A publication reads back as it is written, a `:` in its name included; text missing either
    // part names none.
    #[hegel::test]
    fn publications_read_as_written(tc: TestCase) {
        let scope = tc.draw(gs::text().min_size(1).max_size(20)).replace(':', "_");
        let id = PublicationId::new(scope, tc.draw(gs::text().min_size(1).max_size(20)));
        assert_eq!(id.to_string().parse(), Ok(id));
        for text in ["", "tender/ab12", ":flotilla/http", "tender/ab12:"] {
            assert_eq!(text.parse::<PublicationId>(), Err(NotAPublication(text.to_owned())));
        }
    }
}
