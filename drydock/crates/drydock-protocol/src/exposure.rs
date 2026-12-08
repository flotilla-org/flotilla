//! Standing exposures: endpoints drydock makes between its own machine and a
//! vessel. Each is named, lives with the vessel until removed, and is carried
//! by whatever mechanism the provider allows. No type here names SSH, a token,
//! a key or how the bytes travel.
use crate::{HostAddress, Port, Secret};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use utoipa::ToSchema;

/// Which way an exposure's connections go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// An endpoint on drydock's machine reaches a target in the vessel.
    Inward,
    /// An endpoint in the vessel reaches a destination on drydock's machine.
    Outward,
}

/// Where an inward exposure's connections go, in the vessel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InwardTarget {
    /// An absolute Unix socket path in the vessel.
    Unix(String),
    /// A numeric `ip:port` in the vessel.
    #[schema(value_type = String)]
    Tcp(SocketAddr),
}

/// How a client is handed an end drydock makes on its machine: an exposure's,
/// or an instance's endpoint carried by its parent. Drydock chooses it; only a
/// Unix socket for now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Local {
    Unix(String),
}

/// `PUT …/exposures/inward/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct InwardRequest {
    pub target: InwardTarget,
}

/// An inward exposure as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Inward {
    pub name: String,
    pub target: InwardTarget,
    /// The endpoint on drydock's machine, under drydock's runtime directory.
    pub local: Local,
    pub ready: bool,
    /// Why the exposure is not working, when `ready` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ExposureError>,
}

/// The endpoint an outward exposure makes in the vessel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged, deny_unknown_fields)]
pub enum Guest {
    /// An absolute Unix socket path in the vessel. The agent makes its
    /// directory, which must not exist as anyone else's.
    Unix {
        unix: String,
        /// Who may connect to it, `uid:gid`, besides root in the vessel;
        /// absent, only the agent's user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(value_type = Option<String>, pattern = "^[0-9]+:[0-9]+$")]
        user: Option<crate::User>,
    },
    /// A DNS name in the vessel: drydock gives it a free loopback address and
    /// its hosts-file line, and listens there on `port`.
    Name { name: HostAddress, port: Port },
}

/// Where an outward exposure's connections go, on drydock's machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutwardDestination {
    /// An absolute Unix socket path on drydock's machine.
    Unix(String),
    /// `host:port`, where host is a DNS name or IP literal (IPv6 in brackets).
    /// A name is resolved once, when the exposure is set.
    Tcp(String),
}

/// `PUT …/exposures/outward/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OutwardRequest {
    pub guest: Guest,
    pub destination: OutwardDestination,
}

/// An outward exposure as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Outward {
    pub name: String,
    pub guest: Guest,
    pub destination: OutwardDestination,
    /// For a guest name: the loopback address and port it was given in the vessel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub address: Option<SocketAddr>,
    /// For a TCP destination: the address it resolved to when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub resolved: Option<SocketAddr>,
    pub ready: bool,
    /// Why the exposure is not working, when `ready` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ExposureError>,
}

/// Where a vessel's captured egress goes, on drydock's machine: a CONNECT
/// proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum EgressUpstream {
    /// An absolute Unix socket path on drydock's machine.
    Unix(String),
    /// `host:port`, where host is a DNS name or IP literal (IPv6 in brackets).
    /// A name is resolved once, when capture is set.
    Tcp(String),
}

/// `PUT …/egress`: capture the vessel's egress and send it to `upstream`.
/// Its TCP goes there as `CONNECT host:port`, DNS answers with addresses that
/// stand for names, and its explicit proxy (`http://127.0.0.1:15002`) leads
/// there too. Linux vessels only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct EgressCaptureRequest {
    pub upstream: EgressUpstream,
    /// The proxy's CA, which the vessel trusts beside its public roots, not
    /// in their place: the agent's fetches trust both, and
    /// `/opt/drydock/ca.pem` holds this followed by those roots.
    pub ca_pem: String,
    /// The client credential as `user:secret`, sent as Basic
    /// `Proxy-Authorization` on every CONNECT, replacing any a client in the
    /// vessel sends. drydock keeps it in memory and in a file in the vessel
    /// only the agent can read; it is never echoed or logged.
    pub proxy_authorization: Secret,
}

/// Whether `text` is a credential capture can send: `user:secret`, on one line.
pub fn is_proxy_credential(text: &str) -> bool {
    text.contains(':') && !text.bytes().any(|b| b.is_ascii_control())
}

/// A vessel's egress capture as it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct EgressCapture {
    pub upstream: EgressUpstream,
    /// For a TCP upstream: the address it resolved to when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Option<String>)]
    pub resolved: Option<SocketAddr>,
    /// Whether the vessel's agent is capturing to `upstream` now. Until it
    /// is, the vessel's connections fail rather than leave uncaptured. The
    /// agent reads the credential file when configured and again for every
    /// connection, so a file lost since (`/run` cleared) fails connections
    /// while this stays true.
    pub ready: bool,
    /// Why capture is not working, when `ready` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ExposureError>,
}

/// Why an exposure is not working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ExposureError {
    pub code: ExposureErrorCode,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExposureErrorCode {
    /// The vessel is not running. The exposure is set up when it runs again.
    NotRunning,
    /// The vessel is running but drydock cannot reach it yet; it keeps trying.
    VesselUnreachable,
    /// The vessel refused the exposure, or its destination is missing; drydock
    /// tries again whenever it re-establishes the vessel's exposures.
    Refused,
    /// The destination's name did not resolve when set. Set it again to retry.
    Unresolved,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Only a Unix guest takes a user; a guest name given one is refused, not
    // taken with the user silently dropped.
    #[test]
    fn only_a_unix_guest_takes_a_user() {
        let unix: Guest = serde_json::from_value(serde_json::json!({ "unix": "/run/crew.sock", "user": "1:2" })).unwrap();
        assert_eq!(unix, Guest::Unix { unix: "/run/crew.sock".into(), user: Some(crate::User { uid: 1, gid: 2 }) });
        assert!(serde_json::from_value::<Guest>(serde_json::json!({ "name": "forge.test", "port": 443, "user": "1:2" })).is_err());
    }
}
