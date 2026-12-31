//! `[drydock]` in `daemon.toml`: the drydockds this flotillad drives as a client, and flotilla's
//! own settings for their provider instances. Drydock's configuration is each drydockd's own.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::Ipv6Addr, path::PathBuf};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DrydockConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drydockd: Vec<Drydockd>,
    /// Flotilla's settings for a provider instance, by the instance's name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider: BTreeMap<String, InstanceSettings>,
}

/// A drydockd on this machine, reached through its API socket.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Drydockd {
    pub socket: PathBuf,
    /// The Tender publication its API is served under, which drydock kinds name it by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<Publication>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Publication {
    /// This host's Tender instance's own when absent, which Tender alone knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InstanceSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lab_reach: Option<LabReach>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<Capture>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "LabReachFields")]
pub struct LabReach {
    pub hostname: String,
    pub port: u16,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabReachFields {
    hostname: String,
    port: u16,
}
impl TryFrom<LabReachFields> for LabReach {
    type Error = String;
    fn try_from(LabReachFields { hostname, port }: LabReachFields) -> Result<Self, String> {
        if hostname.is_empty() || hostname.contains(['\n', '\r', ' ', '\t']) || port == 0 {
            return Err("lab reach requires a hostname and nonzero port".into());
        }
        Ok(Self { hostname, port })
    }
}

/// An instance whose vessels run captured: all their egress through the purser Tender publishes
/// `purser/proxy` and `purser/control` of under `purser`, a scope.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(try_from = "CaptureFields")]
pub struct Capture {
    pub purser: String,
    /// The private `host:port`s these vessels reach beside those of the credentials bound to them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub private: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaptureFields {
    purser: String,
    #[serde(default)]
    private: Vec<String>,
}
impl TryFrom<CaptureFields> for Capture {
    type Error = String;
    fn try_from(CaptureFields { purser, private }: CaptureFields) -> Result<Self, String> {
        if purser.trim().is_empty() {
            return Err("a captured instance names a nonempty purser scope".into());
        }
        if let Some(entry) = private.iter().find(|entry| !names_one_port(entry)) {
            return Err(format!("a captured instance's private host is one host:port, not `{entry}`"));
        }
        Ok(Self { purser, private })
    }
}

/// Whether `entry` is a hostname, an IPv4 address or a bracketed IPv6 one, and a nonzero port, in
/// the form a vessel's agent asks purser for it, which purser compares as text: no trailing dot, an
/// IPv6 address in its shortest form, and no pattern or range.
fn names_one_port(entry: &str) -> bool {
    let Some((host, port)) = entry.rsplit_once(':') else { return false };
    let named = match host.strip_prefix('[').and_then(|host| host.strip_suffix(']')) {
        Some(address) => address.parse::<Ipv6Addr>().is_ok_and(|parsed| parsed.to_string() == address),
        None => host.split('.').all(|label| !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))),
    };
    named && port.parse::<u16>().is_ok_and(|port| port != 0)
}

impl DrydockConfig {
    pub fn lab_reach(&self, instance: &str) -> Option<&LabReach> {
        self.provider.get(instance)?.lab_reach.as_ref()
    }

    pub fn capture(&self, instance: &str) -> Option<&Capture> {
        self.provider.get(instance)?.capture.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Deserialize)]
    struct Document {
        drydock: DrydockConfig,
    }

    fn parse(text: &str) -> Result<DrydockConfig, String> {
        toml::from_str::<Document>(text).map(|document| document.drydock).map_err(|error| error.to_string())
    }

    // Lab reach and capture are refused where they are written when they could name nothing.
    #[hegel::test]
    fn instance_settings_refuse_what_names_nothing(tc: hegel::TestCase) {
        let port = tc.draw(hegel::generators::integers::<u16>());
        let purser = tc.draw(hegel::generators::sampled_from(vec!["purser:lab", " ", ""]));
        let text = format!(
            "[drydock.provider.daytona]\nlab_reach = {{ hostname = 'forgejo.lab.flotilla.work', port = {port} }}\n\
             capture = {{ purser = '{purser}' }}\n"
        );
        let parsed = parse(&text);
        if port == 0 || purser.trim().is_empty() {
            assert!(parsed.is_err(), "{parsed:?}");
        } else {
            let config = parsed.expect("settings");
            assert_eq!(config.lab_reach("daytona").map(|reach| reach.port), Some(port));
            assert_eq!(config.capture("daytona"), Some(&Capture { purser: purser.into(), private: Vec::new() }));
        }
    }

    // A private host is refused where it is written unless it names one host and port, as purser
    // matches them.
    #[test]
    fn a_captured_instances_private_hosts_each_name_one_port() {
        let capture = |entry: &str| parse(&format!("[drydock.provider.feta]\ncapture = {{ purser = 'lab', private = ['{entry}'] }}\n"));
        for entry in ["cache.lab.flotilla.work:9092", "192.168.1.31:443", "[fd00::31]:443"] {
            let config = capture(entry).expect(entry);
            assert_eq!(config.capture("feta").expect("captured").private, [entry]);
        }
        for entry in [
            "cache.lab",
            "cache.lab.:443",
            "[fd00:0:0::31]:443",
            "cache.lab:0",
            "cache.lab:https",
            ":443",
            "*.lab:443",
            "192.168.1.0/24:443",
            "https://cache.lab:443",
            "fd00::31:443",
        ] {
            let refused = capture(entry).expect_err(entry);
            assert!(refused.contains(&format!("not `{entry}`")), "{refused}");
        }
    }
}
