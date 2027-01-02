use std::collections::BTreeMap;

use flotilla_schema::{Stored, Text};
use serde::{Deserialize, Serialize};
use tender_types::hub::HubAddress;

use crate::{ApiPaths, InputMeta, NoStatusPatch, Project, ReplicationClass, Resource, ResourceError};

/// The fleet store authors this singleton; Definitions federation distributes it.
pub const FLEET_DESIGNATION_NAME: &str = "fleet";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FleetDesignation;

impl Resource for FleetDesignation {
    type Spec = FleetDesignationSpec;
    type Status = ();
    type StatusPatch = NoStatusPatch;
    const API_PATHS: ApiPaths =
        ApiPaths { group: "flotilla.work", version: crate::resource::API_VERSION, plural: "fleetdesignations", kind: "FleetDesignation" };
    const REPLICATION_CLASS: ReplicationClass = ReplicationClass::Definitions;

    fn validate_spec(meta: &InputMeta, spec: &Self::Spec) -> Result<(), ResourceError> {
        if meta.name != FLEET_DESIGNATION_NAME || spec.project.trim().is_empty() {
            return Err(ResourceError::invalid("FleetDesignation must be named fleet and have a nonempty Project name"));
        }
        if let Some(cache) = &spec.image_cache {
            cache.validate().map_err(ResourceError::invalid)?;
        }
        spec.validate_roster().map_err(ResourceError::invalid)?;
        spec.validate_hub().map_err(ResourceError::invalid)?;
        spec.validate_members().map_err(ResourceError::invalid)
    }

    fn required_records(spec: &Self::Spec) -> Vec<(&'static str, String)> {
        vec![(Project::API_PATHS.kind, spec.project.clone())]
    }
}

/// Why a host of fleet `own` (`None` where the daemon is given no fleet) does not take the
/// FleetDesignation `document` as authored, in a charter or by `manifest apply`: it names another
/// fleet or none (#4980), or no homes, which would leave the fleet's front doors shut (#5372).
/// The reason follows "the FleetDesignation".
pub fn designation_refusal(document: &serde_json::Value, own: Option<&str>) -> Option<String> {
    let host = own.map(|own| format!(", and this host's fleet is `{own}`")).unwrap_or_default();
    let Some(named) = document.pointer("/spec/fleet").and_then(serde_json::Value::as_str) else {
        return Some(format!("names no fleet{host}"));
    };
    if own.is_some_and(|own| own != named) {
        return Some(format!("names fleet `{named}`{host}"));
    }
    let homes = document.pointer("/spec/homes").and_then(serde_json::Value::as_array);
    homes.is_none_or(Vec::is_empty).then(|| {
        format!("for fleet `{named}` names no homes: list each home's Tender instance fingerprint (`tender identity`) under `spec.homes`")
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetDesignationSpec {
    /// Fleet identity, independent of its charter Project.
    /// ADR 0047: absence decodes for one roll; role resolution refuses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fleet: Option<String>,
    /// Project name in the designation's namespace.
    pub project: String,
    /// Optional shared OCI cache; ADR 0047 default may retire after one roll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_cache: Option<ImageCacheBinding>,
    /// The fleet's homes, by Tender instance fingerprint: the daemons that hold fleet state, each
    /// a host caller of the others' front doors (#4981). A charter naming none is refused, as one
    /// naming no fleet is; absent and empty are the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub homes: Vec<String>,
    /// The fleet's people, each with the Tender instances that act for them: a caller from one of
    /// them is that person, with the full control of the fleet any person has (#4981). A home's
    /// instance may be listed here too: the account that home runs under is then that person's.
    ///
    /// Shim `charter-people`: a fleet whose people are in Muster names its `roster` instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<FleetPerson>,
    /// The Muster roster that holds the fleet's people, by the id of its first change: 64 hex
    /// digits (#5370). Instead of `people`, never beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roster: Option<String>,
    /// Whom the names in the fleet's records from before `roster` meant: each name `people` had,
    /// with that person's Muster id. Written once, as `roster` replaces `people`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names_before: BTreeMap<String, String>,
    /// The fleet's place on a hub, for machines that can only dial out: every home's Tender keeps
    /// connected to it (rigging#123). It is the line that `tender hub address` prints on the
    /// fleet's first home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub: Option<String>,
}

/// One person of the fleet: a principal with a name, independent of machines, and the Tender
/// instances (one OS account on one machine each) that act for them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FleetPerson {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<String>,
}

impl FleetDesignationSpec {
    /// The person `instance` acts for. A home's own instance may be a person's too: what is done
    /// from the account that home runs under is then done by them.
    pub fn person_of(&self, instance: &str) -> Option<&str> {
        self.people.iter().find(|person| person.instances.iter().any(|listed| listed == instance)).map(|person| person.name.as_str())
    }

    /// Every instance the designation lists: its homes, then each person's instances.
    pub fn instances(&self) -> impl Iterator<Item = &str> {
        self.homes.iter().chain(self.people.iter().flat_map(|person| person.instances.iter())).map(String::as_str)
    }

    /// Each fingerprint is an instance key's: 64 lowercase hex digits. No instance is two homes or
    /// two people's, and no person is listed twice.
    fn validate_members(&self) -> Result<(), String> {
        for instance in self.instances() {
            if !is_hex_id(instance) {
                return Err(format!(
                    "FleetDesignation instance `{instance}` is not a Tender instance fingerprint (64 lowercase hex digits)"
                ));
            }
        }
        let homes: Vec<&String> = self.homes.iter().collect();
        let people: Vec<&String> = self.people.iter().flat_map(|person| person.instances.iter()).collect();
        for listed in [homes, people] {
            let mut seen = std::collections::BTreeSet::new();
            if let Some(twice) = listed.into_iter().find(|instance| !seen.insert(*instance)) {
                return Err(format!("FleetDesignation lists instance `{twice}` twice; an instance is one home, and one person's"));
            }
        }
        let mut names = std::collections::BTreeSet::new();
        for person in &self.people {
            if person.name.is_empty() || !person.name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
                return Err(format!("FleetDesignation person `{}` needs a name of letters, digits, `.`, `_` and `-`", person.name));
            }
            if !names.insert(person.name.as_str()) {
                return Err(format!("FleetDesignation lists person `{}` twice", person.name));
            }
        }
        Ok(())
    }

    fn validate_hub(&self) -> Result<(), String> {
        let Some(hub) = &self.hub else { return Ok(()) };
        hub.parse::<HubAddress>().map(|_| ()).map_err(|error| format!("FleetDesignation `hub`: {error}, as `tender hub address` prints it"))
    }

    /// The fleet's people are in its charter or in Muster, never both, and each id is one.
    fn validate_roster(&self) -> Result<(), String> {
        let Some(roster) = &self.roster else {
            return match self.names_before.is_empty() {
                true => Ok(()),
                false => Err("FleetDesignation has `names_before` and no `roster`: it says whom a fleet's names meant before its people \
                              moved to that roster"
                    .into()),
            };
        };
        if !self.people.is_empty() {
            return Err(
                "FleetDesignation has both `people` and `roster`: the fleet's people are in its charter or in Muster, not both".into()
            );
        }
        for id in self.names_before.values().chain([roster]) {
            if !is_hex_id(id) {
                return Err(format!("FleetDesignation id `{id}` is not a Muster id (64 lowercase hex digits)"));
            }
        }
        Ok(())
    }
}

/// Whether `id` is a Tender fingerprint's or a Muster id's 64 lowercase hex digits.
fn is_hex_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Stored)]
pub struct ImageCacheBinding {
    /// Registry host and repository prefix, without a tag or digest.
    pub repository: Text,
    pub pull_credential: Text,
    pub push_credential: Text,
}
impl ImageCacheBinding {
    pub fn validate(&self) -> Result<(), String> {
        if self.repository.split('/').count() < 2
            || self.repository.contains(['@', '?', '#'])
            || self.repository.contains("://")
            || self.repository.split('/').any(|part| part.is_empty() || part == "." || part == "..")
            || self.repository.split('/').skip(1).any(|part| part.contains(':'))
            || self.repository.chars().any(char::is_whitespace)
            || self.pull_credential.is_empty()
            || self.push_credential.is_empty()
        {
            return Err("image cache needs a registry/repository and declared pull/push credential references".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(homes: &[&str], people: &[(&str, &[&str])]) -> FleetDesignationSpec {
        FleetDesignationSpec {
            fleet: Some("lab".into()),
            project: "fleet".into(),
            image_cache: None,
            homes: homes.iter().map(|home| (*home).to_owned()).collect(),
            people: people
                .iter()
                .map(|(name, instances)| FleetPerson {
                    name: (*name).to_owned(),
                    instances: instances.iter().map(|instance| (*instance).to_owned()).collect(),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn validated(spec: &FleetDesignationSpec) -> Result<(), String> {
        let meta = InputMeta::builder().name(FLEET_DESIGNATION_NAME.into()).build();
        FleetDesignation::validate_spec(&meta, spec).map_err(|error| error.to_string())
    }

    // Behaviour (#4981): an instance is one home, one person's or both (#5696), and a person is
    // listed once; each instance is a Tender fingerprint. A designation listing someone twice, or an
    // instance that is no fingerprint, is refused naming it.
    #[hegel::test(test_cases = 50)]
    fn a_designation_lists_each_instance_and_person_once(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let (home, studio, kiwi) = ("a".repeat(64), "b".repeat(64), "c".repeat(64));
        let valid = spec(&[&home], &[("james", &[&studio]), ("robert", &[&kiwi])]);
        assert_eq!(validated(&valid), Ok(()));
        assert_eq!(valid.person_of(&home), None);
        assert_eq!(valid.person_of(&kiwi), Some("robert"));
        assert_eq!(valid.person_of(&"d".repeat(64)), None);
        assert_eq!(valid.person_of(&home), None);
        let owned = spec(&[&home], &[("james", &[&studio, &home])]);
        assert_eq!(validated(&owned), Ok(()));
        assert_eq!(owned.person_of(&home), Some("james"));

        let refused = match tc.draw(gs::integers::<usize>().max_value(4)) {
            0 => (spec(&[&home], &[("james", &[&home, &home])]), home.clone()),
            1 => (spec(&[&home], &[("james", &[&studio]), ("robert", &[&studio])]), studio.clone()),
            2 => (spec(&[&home, &home], &[]), home.clone()),
            3 => (spec(&[&home], &[("james", &[]), ("james", &[&kiwi])]), "james".to_owned()),
            _ => {
                let short = home[..tc.draw(gs::integers::<usize>().max_value(63))].to_owned();
                (spec(&[&home], &[("james", &[&short])]), short)
            }
        };
        let error = validated(&refused.0).expect_err("refused");
        assert!(error.contains(&format!("`{}`", refused.1)), "{error}");
    }

    #[test]
    fn a_hub_is_a_fleets_place_on_one() {
        let (home, place) = ("a".repeat(64), "5".repeat(64));
        let on = |hub: String| validated(&FleetDesignationSpec { hub: Some(hub), ..spec(&[&home], &[]) });
        assert_eq!(on(format!("https://hub.example/{place}")), Ok(()));
        for bad in ["https://hub.example".to_owned(), format!("http://hub.example/{place}"), String::new()] {
            assert!(on(bad).expect_err("no place").contains("is not a place on a hub"));
        }
    }

    // A fleet's people are in its charter or in the roster it names, so one with both is refused.
    #[test]
    fn a_designation_names_a_roster_or_lists_people() {
        let (home, kiwi, roster) = ("a".repeat(64), "c".repeat(64), "e".repeat(64));
        let moved = FleetDesignationSpec {
            roster: Some(roster.clone()),
            names_before: [("ada".to_owned(), "f".repeat(64))].into(),
            ..spec(&[&home], &[])
        };
        assert_eq!(validated(&moved), Ok(()));
        let with_people = FleetDesignationSpec { people: spec(&[], &[("ada", &[&kiwi])]).people, ..moved.clone() };
        assert!(validated(&with_people).expect_err("both").contains("both `people` and `roster`"));
        let no_roster = FleetDesignationSpec { roster: None, ..moved.clone() };
        assert!(validated(&no_roster).expect_err("names alone").contains("no `roster`"));
        for bad in [
            FleetDesignationSpec { roster: Some("lab".into()), ..moved.clone() },
            FleetDesignationSpec { names_before: [("ada".to_owned(), "ADA".to_owned())].into(), ..moved },
        ] {
            assert!(validated(&bad).expect_err("no id").contains("is not a Muster id"));
        }
    }
}
