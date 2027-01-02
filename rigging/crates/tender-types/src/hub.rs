//! Where a fleet's place on a hub is, and who may use it.

use std::{
    collections::BTreeSet,
    error::Error,
    fmt::{self, Display, Formatter},
    str::FromStr,
};

use serde::{Deserialize, Serialize};

use crate::Fingerprint;

/// A fleet's place on a hub: `https://<host>[:<port>]/<64 hex digits>`. The
/// digits are the fingerprint of the key that the hub proves there, so they say
/// which fleet is meant and who must answer.
///
/// It is not encrypted where it is `http`, which only this machine's own
/// addresses may be: `127.0.0.1`, `[::1]` and `localhost`.
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
#[serde(try_from = "String", into = "String")]
pub struct HubAddress {
    hub: String,
    place: Fingerprint,
}

/// Text that is no [`HubAddress`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NotAHubAddress(String);

impl Display for NotAHubAddress {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a place on a hub, https://<host>/<64 lowercase hex digits>", self.0)
    }
}

impl Error for NotAHubAddress {}

impl HubAddress {
    /// The fleet's place at `hub`, as `https://hub.example`.
    pub fn new(hub: &str, place: &Fingerprint) -> Result<Self, NotAHubAddress> {
        format!("{}/{}", hub.trim_end_matches('/'), place.0).parse()
    }

    /// The fingerprint of the key that must answer there.
    pub fn place(&self) -> &Fingerprint {
        &self.place
    }

    /// The same place as a WebSocket's address.
    pub fn web_socket(&self) -> String {
        format!("ws{}/{}", self.hub.trim_start_matches("http"), self.place.0)
    }
}

impl FromStr for HubAddress {
    type Err = NotAHubAddress;

    fn from_str(text: &str) -> Result<Self, NotAHubAddress> {
        read(text).ok_or_else(|| NotAHubAddress(text.to_owned()))
    }
}

fn read(text: &str) -> Option<HubAddress> {
    let (hub, place) = text.rsplit_once('/')?;
    let (scheme, authority) = hub.split_once("://")?;
    let (host, port) = match authority.strip_prefix('[') {
        Some(rest) => rest.split_once(']').map(|(host, port)| (host, port.strip_prefix(':').or(port.is_empty().then_some("443"))))?,
        None => authority.split_once(':').map_or((authority, Some("443")), |(host, port)| (host, Some(port))),
    };
    let named = !host.is_empty() && host.bytes().all(|byte| byte.is_ascii_alphanumeric() || b".-:".contains(&byte));
    let allowed = scheme == "https" || (scheme == "http" && ["127.0.0.1", "::1", "localhost"].contains(&host));
    let digits = place.len() == 64 && place.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    (named && allowed && digits && port?.parse::<u16>().is_ok())
        .then(|| HubAddress { hub: hub.to_owned(), place: Fingerprint(place.to_owned()) })
}

impl TryFrom<String> for HubAddress {
    type Error = NotAHubAddress;

    fn try_from(text: String) -> Result<Self, NotAHubAddress> {
        text.parse()
    }
}

impl From<HubAddress> for String {
    fn from(address: HubAddress) -> Self {
        address.to_string()
    }
}

impl Display for HubAddress {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.hub, self.place.0)
    }
}

/// Whose keys belong to a fleet. A home's key may speak for it and be reached;
/// a device's may reach its homes.
#[derive(Serialize, Deserialize, Clone, Debug, Default, Eq, PartialEq)]
pub struct Members {
    pub homes: BTreeSet<Fingerprint>,
    #[serde(default)]
    pub devices: BTreeSet<Fingerprint>,
}

impl Members {
    pub fn contains(&self, key: &Fingerprint) -> bool {
        self.homes.contains(key) || self.devices.contains(key)
    }

    pub fn is_empty(&self) -> bool {
        self.homes.is_empty() && self.devices.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &Fingerprint> {
        self.homes.iter().chain(&self.devices)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_reads_as_it_is_written() {
        let place = "5e".repeat(32);
        for (hub, web_socket) in [
            ("https://hub.example", "wss://hub.example"),
            ("https://hub.example:8443", "wss://hub.example:8443"),
            ("http://127.0.0.1:80", "ws://127.0.0.1:80"),
            ("http://[::1]:80", "ws://[::1]:80"),
        ] {
            let text = format!("{hub}/{place}");
            let address: HubAddress = text.parse().expect("an address");
            assert_eq!((address.to_string(), address.web_socket()), (text, format!("{web_socket}/{place}")));
            assert_eq!(HubAddress::new(&format!("{hub}/"), address.place()), Ok(address));
        }
    }

    #[test]
    fn what_is_no_address_is_refused() {
        let place = "5e".repeat(32);
        for text in [
            format!("http://hub.example/{place}"),
            format!("https:///{place}"),
            format!("https://hub.example/x/{place}"),
            format!("https://someone@hub.example/{place}"),
            format!("https://hub.example:port/{place}"),
            format!("https://hub.example/{}", "5E".repeat(32)),
            "https://hub.example/5e".to_owned(),
            "https://hub.example".to_owned(),
        ] {
            assert!(text.parse::<HubAddress>().is_err(), "{text}");
        }
    }
}
