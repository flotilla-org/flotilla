//! Request and response bodies of the daemon's control API, served as JSON or
//! CBOR under `/v1` on the account's control socket.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    BindingState, Fingerprint, Label, PublicKey, Publication, PublicationId, Unnamed,
    hub::{HubAddress, Members},
    protection::Protection,
    reason::NoStream,
};

pub const IDENTITY: &str = "/v1/identity";
pub const PUBLICATIONS: &str = "/v1/publications";
pub const PUBLISH: &str = "/v1/publish";
pub const WITHDRAW: &str = "/v1/withdraw";
pub const AUDIENCE: &str = "/v1/audience";
pub const TRUSTED: &str = "/v1/trusted";
pub const UNTRUST: &str = "/v1/trusted/remove";
pub const INVITES: &str = "/v1/invites";
pub const OPEN_INVITE: &str = "/v1/invites/open";
pub const CONFIRM_INVITE: &str = "/v1/invites/confirm";
pub const READ_REPLY: &str = "/v1/replies/read";
pub const APPROVE_REPLY: &str = "/v1/replies/approve";
pub const DIAGNOSTICS: &str = "/v1/diagnostics";
pub const BINDINGS: &str = "/v1/bindings";
pub const SIGN_DEVICE: &str = "/v1/identity/sign-device";
/// The fleet's hub, where this instance is one of its homes: GET gives a
/// [`HubStatus`] or null, POST takes a [`SetHub`].
pub const HUB: &str = "/v1/hub";
pub const LEAVE_HUB: &str = "/v1/hub/leave";
pub const LET_BACK: &str = "/v1/hub/let-back";
/// Followed by a client socket's path: see [`caller_path`].
pub const CALLERS: &str = "/v1/callers";
/// A JSON Lines or CBOR sequence of [`Event`]s.
pub const EVENTS: &str = "/v1/events";

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Instance {
    pub key: PublicKey,
    pub fingerprint: Fingerprint,
    /// Where other instances reach this one on its own machine.
    pub peer_socket: PathBuf,
}

/// `POST /v1/identity/sign-device`: asks for this instance's signature on a Muster device's first
/// change, or on its offer of itself, that lists this instance's key among the device's. Tender
/// signs nothing else, and only its own account can ask.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct SignDevice {
    pub payload_type: String,
    /// The payload's bytes, in lowercase hex.
    pub payload: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct DeviceSignature {
    pub key: PublicKey,
    /// An Ed25519 signature over the payload's DSSE encoding, in lowercase hex.
    pub signature: String,
}

/// Publish an existing Unix socket on this machine. Tender never starts it.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct PublishEndpoint {
    pub id: PublicationId,
    pub label: Label,
    #[serde(default)]
    pub display: String,
    pub endpoint: PathBuf,
    /// `None` is this instance's Trusted Group.
    #[serde(default)]
    pub audience: Option<BTreeSet<Fingerprint>>,
    /// The service relies on [`CALLERS`] naming the caller of every connection
    /// Tender carries to it, so Tender refuses those it can't name. Without
    /// this, or with a Tender older than the field, such a connection is made
    /// with no caller recorded.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_caller: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Replace the audience asked for by a live publication this instance
/// published. The publication keeps its generation, its route and the streams
/// of every caller still admitted; those of the others close.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct SetAudience {
    pub id: PublicationId,
    pub audience: BTreeSet<Fingerprint>,
}

/// `GET /v1/publications`. The epoch changes whenever the daemon starts, and
/// a start withdraws every publication made through the API, so a publisher
/// that sees a new epoch publishes again.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct PublicationList {
    pub epoch: String,
    pub publications: Vec<PublicationEntry>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct PublicationEntry {
    pub publication: Publication,
    /// The local socket, for publications this instance publishes itself.
    pub endpoint: Option<PathBuf>,
    /// The audience asked for, for publications this instance publishes
    /// itself; `publication.audience` is the part of it now admitted. `None`
    /// is the Trusted Group, and what a Tender older than [`AUDIENCE`] lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_audience: Option<BTreeSet<Fingerprint>>,
    /// As asked for in [`PublishEndpoint`], for publications this instance
    /// publishes itself. A Tender older than the field never lists it.
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_caller: bool,
}

/// How this instance reaches a Trusted Group member: over SSH with `ssh`,
/// through a hub with `hub`, else at its peer socket on this machine.
#[derive(Serialize, Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct PeerRoute {
    /// An SSH destination on the member's machine, whose own `tender bridge`
    /// finds the peer socket there. It is an ssh_config destination or, with
    /// `pinned`, `user@host` or `user@host:port`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<String>,
    /// The peer socket. Over SSH only an instance older than `tender bridge`
    /// is reached with it. Written as an empty path when there is none: those
    /// instances cannot read a route, or start, without one.
    #[serde(default, with = "empty_path")]
    pub socket: Option<PathBuf>,
    /// How the far side's shell runs `tender`, where its PATH does not say. A
    /// restricted key runs its own command instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tender: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<PinnedSsh>,
    /// The fleet's place on a hub that the member is connected to, in place of
    /// the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<HubAddress>,
}

impl PeerRoute {
    /// A member on this machine.
    pub fn local(socket: PathBuf) -> Self {
        Self { socket: Some(socket), ..Self::default() }
    }

    pub fn ssh(destination: String) -> Self {
        Self { ssh: Some(destination), ..Self::default() }
    }

    pub fn hub(address: HubAddress) -> Self {
        Self { hub: Some(address), ..Self::default() }
    }
}

/// A route's own SSH key and the one host key it accepts, so that it depends
/// on nothing in the person's ssh_config, agent or known hosts.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct PinnedSsh {
    /// An absolute path to the private key, which ssh reads.
    pub identity_file: PathBuf,
    /// The machine's public host key, as `ssh-ed25519 AAAA…`.
    pub host_key: String,
}

mod empty_path {
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(path: &Option<PathBuf>, serializer: S) -> Result<S::Ok, S::Error> {
        path.as_deref().unwrap_or(Path::new("")).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<PathBuf>, D::Error> {
        let path = PathBuf::deserialize(deserializer)?;
        Ok((!path.as_os_str().is_empty()).then_some(path))
    }
}

/// A member with no route is trusted but not followed: it may reach this
/// instance, while this one has no way to reach it.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct TrustedInstance {
    pub key: PublicKey,
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<PeerRoute>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct TrustedMember {
    pub fingerprint: Fingerprint,
    #[serde(flatten)]
    pub instance: TrustedInstance,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Untrust {
    pub fingerprint: Fingerprint,
}

/// What a program built on Tender adds to an invite or a reply: printable text
/// of its own, under a name of `a-z` and `-`. Tender carries it, and the check
/// number covers it, but nothing here reads it.
///
/// Whoever sent the message wrote it. A program that shows it beside a check
/// number must keep the two apart, or it can pass for another number.
pub type Parts = BTreeMap<String, String>;

/// `POST /v1/invites`: make an [`Invite`] to this instance.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct MakeInvite {
    /// Where the new machine reaches this one's sshd: a host, with a port if
    /// it isn't 22, and `user@` if it isn't this account by its own name.
    pub address: String,
    /// What this machine is called.
    pub name: String,
    /// This machine's public SSH host key. Default: the one in `/etc/ssh`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: Parts,
}

/// What an invite says. Nothing in it is secret, and nothing in it is proved:
/// the check number is what shows that it came unaltered.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Invite {
    /// The message itself, `tender://invite/1/…`.
    pub link: String,
    pub name: String,
    /// `user@host:port`.
    pub address: String,
    /// The inviting machine's public SSH host key.
    pub host_key: String,
    pub key: PublicKey,
    pub fingerprint: Fingerprint,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: Parts,
}

/// `POST /v1/invites/open`: make this machine's [`Reply`] to an invite, and
/// its SSH key if it has none. It trusts nobody until [`ConfirmInvite`].
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct OpenInvite {
    pub invite: String,
    /// Whose machine this is, for the person who approves.
    pub name: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: Parts,
}

/// `POST /v1/invites/confirm`: a person has compared the check number with the
/// one the inviting machine shows. The machine that invited is then trusted,
/// with its route, and answered as a [`TrustedMember`].
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct ConfirmInvite {
    /// The number the inviting machine shows. Only its digits count.
    pub check: String,
}

/// What a reply says, read on either machine. As in [`Invite`], nothing in it
/// is proved until a person has compared `check`.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Reply {
    /// The message itself, `tender://reply/1/…`.
    pub link: String,
    /// Whose machine it says it is.
    pub name: String,
    pub key: PublicKey,
    pub fingerprint: Fingerprint,
    /// The machine's public SSH key, for this route alone.
    pub ssh_key: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parts: Parts,
    /// Six groups of four digits, made from the whole of both messages. The
    /// other machine shows the same if neither was altered.
    pub check: String,
    /// The invite it answers, as this machine has it.
    pub invite: Invite,
}

/// `POST /v1/replies/read`: the [`Reply`] a link holds, on the machine that
/// made the invite. Changes nothing.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct ReadReply {
    pub reply: String,
}

/// `POST /v1/replies/approve`: trust the reply's instance and let its SSH key
/// open this Tender, or do neither. Answers the [`TrustedMember`].
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct ApproveReply {
    pub reply: String,
    /// The number a person compared with the new machine's.
    pub check: String,
    /// The `tender` sshd runs. Default: the one on the daemon's PATH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tender: Option<PathBuf>,
}

/// One of this machine's Bindings. Its Local Endpoint is
/// [`crate::paths::binding_path`] of its identity, whatever its state.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct BindingEntry {
    pub publication: PublicationId,
    pub label: Label,
    pub display: String,
    pub local_endpoint: PathBuf,
    pub state: BindingState,
    /// Why its publisher's Tender refuses every connection, while it does:
    /// see [`Publication::unnamed`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unnamed: Option<Unnamed>,
    /// How a connection opened now is protected. `None` when it is not known:
    /// no route leads there, or this Tender is older than the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection: Option<Protection>,
}

/// How this instance's following of one Trusted Group member stands.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum PeerState {
    /// The member has no route from here, so it is trusted but not followed.
    NoRoute,
    Connecting,
    Following {
        publications: usize,
    },
    Unreachable {
        reason: String,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct PeerStatus {
    pub fingerprint: Fingerprint,
    pub name: String,
    pub state: PeerState,
}

/// How this instance reaches another, learned from live links: the next hop
/// of the primary route, which is the instance itself over a direct link, how
/// many hops that route takes, and the other next hops it could fall back to,
/// best first.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct RouteStatus {
    pub instance: Fingerprint,
    pub next_hop: Fingerprint,
    pub hops: usize,
    pub fallbacks: Vec<Fingerprint>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Diagnostics {
    pub instance: Instance,
    pub publications: usize,
    pub trusted: usize,
    pub bindings: usize,
    pub peers: Vec<PeerStatus>,
    #[serde(default)]
    pub routes: Vec<RouteStatus>,
}

/// `GET /v1/callers/<client socket>`: who is behind one open connection the
/// daemon made to a published endpoint. The service reads the client socket
/// with `getpeername`; Tender adds nothing to the stream.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Caller {
    /// The calling instance, authenticated end to end.
    pub instance: Fingerprint,
    /// The relay that delivered the caller, if any.
    pub via: Option<Fingerprint>,
    /// The publication the caller connected to.
    pub publication: PublicationId,
    /// How the connection is protected, from this instance's end. `None` from
    /// a Tender older than the field: not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection: Option<Protection>,
}

/// The control API path that asks who is behind `socket`, the peer address of
/// a connection to a published endpoint: [`CALLERS`] then the socket's path,
/// with every byte outside `[A-Za-z0-9._~/-]` written `%XX`.
pub fn caller_path(socket: &Path) -> String {
    let mut path = String::from(CALLERS);
    if !socket.as_os_str().as_encoded_bytes().starts_with(b"/") {
        path.push('/');
    }
    for &byte in socket.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"._~/-".contains(&byte) {
            path.push(char::from(byte));
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    path
}

/// The client socket a [`caller_path`] names, or `None` for a path no
/// [`caller_path`] gives.
pub fn caller_socket(path: &str) -> Option<Vec<u8>> {
    let encoded = path.strip_prefix(CALLERS)?;
    if !encoded.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = tail.get(..2).filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))?;
            bytes.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    Some(bytes)
}

/// One item of `GET /v1/events`. The stream gives the current state first:
/// the `Epoch`, then a `Peer` for each Trusted Group member, a `Publication`
/// for each publication this instance hosts and a `Binding` for each of this
/// machine's Bindings, then `Current`. After that it gives each change, as
/// the same events, and ends when the daemon stops. Changes in quick
/// succession may arrive as one, but the latest state of each thing always
/// arrives.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "event")]
pub enum Event {
    /// Always first. A daemon that starts again has a new epoch, and has
    /// withdrawn every publication made through the API.
    Epoch { epoch: String },
    /// A member's state, new or changed. It is reachable while
    /// [`PeerState::Following`].
    Peer { peer: PeerStatus },
    /// A member no longer trusted.
    PeerRemoved { fingerprint: Fingerprint },
    /// A publication this instance hosts, new or changed: published,
    /// unavailable, withdrawn or taken over at a new generation.
    Publication { entry: PublicationEntry },
    /// A hosted publication the authority has forgotten.
    PublicationRemoved { id: PublicationId },
    /// A Binding on this machine, new or changed, for a publication this
    /// instance follows or hosts.
    Binding { binding: BindingEntry },
    /// A Binding removed, its grace over.
    BindingRemoved { publication: PublicationId },
    /// The state above is current; changes follow.
    Current,
}

/// The `{"code", "message"}` shape of every error body.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

#[cfg(all(test, unix))]
mod tests {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    use hegel::{TestCase, generators as gs};

    use super::*;

    // Any absolute socket path, whatever its bytes, survives the trip
    // through the URL path, and the URL path needs no further escaping.
    #[hegel::test]
    fn caller_paths_round_trip(tc: TestCase) {
        let tail = tc.draw(gs::vecs(gs::integers::<u8>().min_value(1)).max_size(120));
        let socket = [b"/".as_slice(), &tail].concat();
        let path = caller_path(Path::new(OsStr::from_bytes(&socket)));
        assert!(path.bytes().all(|byte| byte.is_ascii_graphic() && !b"?#".contains(&byte)), "{path}");
        assert_eq!(caller_socket(&path), Some(socket));
    }

    #[test]
    fn caller_paths_name_the_socket_below_callers() {
        assert_eq!(caller_path(Path::new("/run/user/1000/tender/c/0a1b")), "/v1/callers/run/user/1000/tender/c/0a1b");
        assert_eq!(caller_path(Path::new("/tmp/a b%")), "/v1/callers/tmp/a%20b%25");
        for unknown in ["/v1/callers", "/v1/callersx", "/v1/callers/%2", "/v1/callers/%+1", "/v1/other/x"] {
            assert_eq!(caller_socket(unknown), None, "{unknown}");
        }
    }
}

/// Be a home of the fleet whose place on a hub is `address`: stay connected to
/// it, take the streams that others ask for there, and keep it told of `members`.
/// It is kept across a restart, and replaces what was set before.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct SetHub {
    pub address: HubAddress,
    /// The fleet's homes, this instance among them, and its devices.
    pub members: Members,
}

/// A person says that a key which was taken out may come back.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct LetBack {
    /// The fingerprint of a key that the fleet lists.
    pub key: Fingerprint,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct HubStatus {
    pub address: HubAddress,
    pub state: HubState,
    /// Whether the hub has been told of all the members.
    pub told: bool,
    /// Keys that the fleet lists and the hub keeps out, because someone took them
    /// out before. [`LetBack`] is the remedy, where that was not meant to last.
    #[serde(default)]
    pub kept_out: BTreeSet<Fingerprint>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum HubState {
    Connecting,
    Connected,
    /// It tries again by itself.
    Unconnected {
        cause: NoStream,
    },
}
