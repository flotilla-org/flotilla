//! The types a Purser driver needs without Purser itself: the control API's
//! bodies, the `host:port` rule both sides share, and [`Control`], a client
//! for the control socket.

use std::fmt;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

mod control;

pub use control::{Control, ControlError, Events};

pub const STATUS: &str = "/v1/status";
/// Followed by `/{id}`.
pub const CLIENTS: &str = "/v1/clients";
/// Followed by `/{id}`.
pub const CREDENTIALS: &str = "/v1/credentials";
/// Followed by `/{id}`.
pub const BINDINGS: &str = "/v1/bindings";
/// Followed by `?controller={id}`.
pub const EVENTS: &str = "/v1/events";
/// Followed by `/{id}/clients`.
pub const CONTROLLERS: &str = "/v1/controllers";

/// `GET /v1/status`. The boot id changes whenever the proxy starts, and a
/// start forgets every object.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Status {
    pub boot_id: String,
    pub version: String,
    /// The CA certificate harnesses trust for terminated destinations.
    pub ca_pem: String,
}

/// The first event of `GET /v1/events?controller={id}`, a JSON Lines stream
/// held open for as long as the controller wants its clients kept. A
/// controller that sees a new boot id puts its objects again.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Connected {
    pub boot_id: String,
}

/// `PUT /v1/controllers/{id}/clients`: every client the controller keeps.
/// The controller's other clients are deleted.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ClientSet {
    pub clients: Vec<String>,
}

/// `PUT /v1/clients/{id}`: one harness, the destinations it may reach and how.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Client {
    /// The controller keeping this client: while one of its event streams is
    /// open the client does not expire, and its lease runs from the moment
    /// the last one closes. A put is refused while none is open.
    pub controller: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Lowercase hex SHA-256 of the secret the client sends as the password
    /// of its `Proxy-Authorization`.
    pub credential_sha256: String,
    pub destinations: Vec<Destination>,
    /// `host:port` destinations allowed to resolve to private addresses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private: Vec<String>,
    /// What happens to a destination the client does not name. Absent, it
    /// is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unnamed: Option<Unnamed>,
    /// How long the client is honoured after its controller's last stream
    /// closes. Defaults to the proxy's configured lease.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_seconds: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    pub host: String,
    pub port: u16,
    pub action: Action,
}

/// Destinations a client does not name, on these ports, get this action.
/// Only `tunnel` is accepted, and a private address is still reached only
/// when the client lists the destination in `private`.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Unnamed {
    pub action: Action,
    #[serde(default = "https_port")]
    pub ports: Vec<u16>,
}

fn https_port() -> Vec<u16> {
    vec![443]
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Spliced as bytes, unread.
    Tunnel,
    /// TLS ended at the proxy under a leaf minted by its CA, so bound
    /// credentials can be injected.
    Terminate,
    Deny,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tunnel => "tunnel",
            Self::Terminate => "terminate",
            Self::Deny => "deny",
        }
    }
}

/// `PUT /v1/credentials/{id}`: a header value the proxy writes on requests to
/// its destinations from clients bound to it.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Credential {
    /// `host:port` destinations.
    pub destinations: Vec<String>,
    pub header: Header,
    pub material: Material,
    /// A put with a lower generation than the one held is refused.
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
}

/// Unknown fields are ignored here: serde cannot refuse them beside a flattened field.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct Header {
    pub name: String,
    #[serde(flatten)]
    pub form: Form,
}

/// How the material becomes the header's value.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case", tag = "form")]
pub enum Form {
    /// `Bearer <material>`.
    Bearer,
    /// `Basic base64(<username>:<material>)`.
    Basic { username: String },
    /// The material itself.
    Raw,
}

/// A secret. Its `Debug` and `Display` never show it.
#[derive(Serialize, Deserialize, Clone, Eq, PartialEq)]
#[serde(transparent)]
pub struct Material(pub String);

impl fmt::Debug for Material {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Material(<redacted>)")
    }
}

/// `PUT /v1/bindings/{id}`: the client's requests get the credential.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub client: String,
    pub credential: String,
}

/// Every refusal's body.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
}

/// A destination as `host:port`, the host lowercased and an IPv6 literal kept
/// in brackets, or `None` without a port.
pub fn destination(text: &str) -> Option<(String, u16)> {
    let (host, port) = text.rsplit_once(':')?;
    let port = port.parse().ok()?;
    if host.is_empty() || (host.contains(':') && !(host.starts_with('[') && host.ends_with(']'))) {
        return None;
    }
    Some((host.to_ascii_lowercase(), port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destinations_need_a_port_and_bracketed_ipv6() {
        assert_eq!(destination("API.Anthropic.com:443"), Some(("api.anthropic.com".into(), 443)));
        assert_eq!(destination("[::1]:8443"), Some(("[::1]".into(), 8443)));
        for refused in ["api.anthropic.com", "::1:443", ":443", "host:https"] {
            assert_eq!(destination(refused), None, "{refused}");
        }
    }

    #[test]
    fn unnamed_ports_default_to_https_only_when_absent() {
        let absent: Unnamed = serde_json::from_str(r#"{"action":"tunnel"}"#).expect("absent ports");
        let empty: Unnamed = serde_json::from_str(r#"{"action":"tunnel","ports":[]}"#).expect("empty ports");

        assert_eq!(absent.ports, [443]);
        assert!(empty.ports.is_empty());
    }

    #[test]
    fn material_is_never_debugged() {
        let credential = Credential {
            destinations: vec![],
            header: Header { name: "authorization".into(), form: Form::Bearer },
            material: Material("sekrit".into()),
            generation: 1,
            expires_at: None,
        };
        assert!(!format!("{credential:?}").contains("sekrit"));
    }
}
