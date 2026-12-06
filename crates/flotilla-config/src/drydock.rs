//! Flotilla-owned settings are split from Drydock's provider configuration.
use flotilla_protocol::provider::PublicationId;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LabReach {
    pub hostname: String,
    pub port: u16,
}
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Integration {
    #[serde(default)]
    provider: BTreeMap<String, Provider>,
    publication: Option<PublicationId>,
    #[serde(default)]
    drydockd: Vec<LocalDrydockd>,
}

/// A drydockd on this machine that this flotillad drives through its API socket.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LocalDrydockd {
    pub publication: PublicationId,
    pub socket: std::path::PathBuf,
}

/// Flotilla's settings beside drydock's provider configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrydockSettings {
    pub lab_reach: BTreeMap<String, LabReach>,
    /// The publication naming the drydockd this flotillad embeds.
    pub publication: Option<PublicationId>,
    /// The other drydockds this flotillad drives.
    pub drydockds: Vec<LocalDrydockd>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    lab_reach: Option<LabReach>,
}

pub fn split_configuration(text: &str) -> Result<(String, DrydockSettings), String> {
    let mut document: toml::Table = toml::from_str(text).map_err(|error| format!("invalid drydock TOML configuration: {error}"))?;
    #[derive(Deserialize)]
    struct Settings {
        #[serde(default)]
        flotilla: Integration,
    }
    let integration = toml::from_str::<Settings>(text).map_err(|error| format!("invalid Flotilla Drydock settings: {error}"))?.flotilla;
    document.remove("flotilla");
    // Drydock's table was `provider` before its configuration document became
    // `providers` (drydock#129). Accept the old name for one roll; remove after it.
    if let Some(providers) = document.remove("provider") {
        if document.contains_key("providers") {
            return Err("drydock configuration names both `provider` and `providers`".into());
        }
        document.insert("providers".into(), providers);
    }
    let mut reach = BTreeMap::new();
    for (name, provider) in integration.provider {
        if let Some(lab) = provider.lab_reach {
            if lab.hostname.is_empty() || lab.hostname.contains(['\n', '\r', ' ', '\t']) || lab.port == 0 {
                return Err("lab reach requires a hostname and nonzero port".into());
            }
            reach.insert(name, lab);
        }
    }
    let settings = DrydockSettings { lab_reach: reach, publication: integration.publication, drydockds: integration.drydockd };
    Ok((toml::to_string(&document).map_err(|_| "invalid drydock configuration")?, settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::generators as gs;
    #[test]
    fn errors_preserve_source_location() {
        for text in ["[provider\n", "[flotilla.provider.daytona.lab_reach]\nhostname='host'\nport='wrong'\n"] {
            let error = split_configuration(text).unwrap_err();
            assert!(error.contains("line ") && error.contains("column "), "{error}");
        }
    }

    // #3765 B2: controller reach is host-local and never becomes provider or
    // guest settings. Generated ports cover invalid zero and the valid range.
    // The provider table's earlier name is read as drydock's current one.
    #[hegel::test]
    fn lab_reach_is_split_from_provider_settings(tc: hegel::TestCase) {
        let port = tc.draw(hegel::generators::integers::<u16>());
        let table = tc.draw(gs::sampled_from(vec!["provider", "providers"]));
        let text = format!("[{table}.daytona]\nmodule='daytona'\n[flotilla.provider.daytona.lab_reach]\nhostname='forgejo.lab.flotilla.work'\nport={port}\n");
        let result = split_configuration(&text);
        if port == 0 {
            assert!(result.is_err());
        } else {
            let (provider, settings) = result.unwrap();
            assert!(!provider.contains("flotilla"));
            assert!(provider.contains("[providers.daytona]"), "{provider}");
            assert_eq!(settings.lab_reach["daytona"].port, port);
        }
    }

    // A flotillad names the drydockd it embeds, and the others it drives by socket, by their
    // publications; drydock's own configuration never sees them.
    #[test]
    fn drydockds_are_named_by_their_publications() {
        let text = "[providers.feta-docker]\nmodule='docker_engine'\n[flotilla]\npublication={scope='drydock:lab', name='drydock/api'}\n\
                    [[flotilla.drydockd]]\npublication={scope='drydock:lab', name='drydock/feta-2'}\nsocket='/run/drydock/api.sock'\n";
        let (provider, settings) = split_configuration(text).unwrap();
        assert!(!provider.contains("publication") && provider.contains("[providers.feta-docker]"), "{provider}");
        let lab = |name: &str| PublicationId { scope: "drydock:lab".into(), name: name.into() };
        assert_eq!(settings.publication, Some(lab("drydock/api")));
        assert_eq!(settings.drydockds, vec![LocalDrydockd { publication: lab("drydock/feta-2"), socket: "/run/drydock/api.sock".into() }]);
    }
}
