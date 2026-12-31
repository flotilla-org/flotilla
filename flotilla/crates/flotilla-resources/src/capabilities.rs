//! What a release declares of each capability beyond its name: what gives it, the unit a vessel
//! needing it holds, and the command that finds it. The shipped declarations are
//! `stdlib/capabilities.yaml`; admission, leasing and the fulfilment probe read them and name no
//! capability themselves (#5563).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

use serde::Deserialize;

use crate::{CapabilityFinding, CapabilityNeed, ConditionValue, FulfilmentFacts};

/// What gives a capability to a crew.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Giver {
    /// A layer of the crew's image.
    Image,
    /// The crew's host, as its probe finds it.
    Host,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityDeclaration {
    /// All of these must give it.
    pub met_by: BTreeSet<Giver>,
    /// The unit a vessel needing it holds, where hosts have few of what gives it.
    #[serde(default)]
    pub takes: Option<String>,
    /// A cheap command run on the host first. Where it fails, nothing is there to probe for, and
    /// no image is built to probe in.
    #[serde(default)]
    pub look: Vec<String>,
    /// The command that finds it in a kind's crew environment: it prints what it found, or fails
    /// and says why.
    #[serde(default)]
    pub probe: Vec<String>,
    /// For a unit: the host's devices, by CDI name, that a vessel holding it is given. A vessel
    /// that holds none of it has none of them.
    #[serde(default)]
    pub devices: Vec<String>,
}

/// One capability a probe looks for, and how.
#[derive(Debug, Clone, Copy)]
pub struct SoughtCapability<'a> {
    pub name: &'a str,
    /// Whether an image layer gives it, so that it is looked for in an image that has the layer.
    pub image_gives: bool,
    /// [`CapabilityDeclaration::look`], empty where it declares none.
    pub look: &'a [String],
    pub program: &'a str,
    pub arguments: &'a [String],
    /// The devices of the unit it takes, which the probe is given as a vessel holding it is.
    pub devices: &'a [String],
}

/// The declared capabilities, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilityDeclarations(BTreeMap<String, CapabilityDeclaration>);

impl CapabilityDeclarations {
    /// The declarations `document` makes, refused where one could never be met.
    pub fn parse(document: &str) -> Result<Self, String> {
        let declarations = Self(serde_yml::from_str(document).map_err(|error| error.to_string())?);
        for (name, declaration) in &declarations.0 {
            let invalid = |reason: &str| Err(format!("capability `{name}`: {reason}"));
            crate::validate_capability(name)?;
            if name.contains(['@', '>']) {
                return invalid("a declaration names no version");
            }
            if declaration.met_by.is_empty() {
                return invalid("nothing gives it");
            }
            if let Some(unit) = &declaration.takes {
                match declarations.0.get(unit) {
                    None => return invalid(&format!("the unit `{unit}` it takes is not declared")),
                    // A unit found by what takes it takes itself, or a need for it would hold nothing.
                    Some(of) if of.takes.as_ref() != Some(unit) => {
                        return invalid(&format!("the unit `{unit}` it takes does not take itself"));
                    }
                    Some(_) => {}
                }
            }
            if !declaration.devices.is_empty() && declaration.takes.as_ref() != Some(name) {
                return invalid("only a unit has devices to give");
            }
            if !declaration.look.is_empty() && declaration.probe.is_empty() {
                return invalid("it has a look, and no probe to follow it");
            }
            if declaration.met_by.contains(&Giver::Host) && !declarations.found_by_a_probe(name) {
                return invalid("the host gives it, and no probe finds it");
            }
        }
        Ok(declarations)
    }

    /// This release's declarations, parsed once.
    pub fn shipped() -> Arc<Self> {
        static SHIPPED: OnceLock<Arc<CapabilityDeclarations>> = OnceLock::new();
        let shipped = || Self::parse(include_str!("../../../stdlib/capabilities.yaml")).expect("the shipped capabilities parse");
        Arc::clone(SHIPPED.get_or_init(|| Arc::new(shipped())))
    }

    /// Whether a probe finds `name`, by looking for it or for something that takes it.
    fn found_by_a_probe(&self, name: &str) -> bool {
        self.probed().any(|sought| sought.name == name || self.0[sought.name].takes.as_deref() == Some(name))
    }

    /// The declaration of `capability`, which may name a version.
    fn of(&self, capability: &str) -> Option<(&str, &CapabilityDeclaration)> {
        let name = crate::unversioned_capability(capability);
        self.0.get_key_value(name).map(|(name, declaration)| (name.as_str(), declaration))
    }

    /// The capabilities a probe looks for, by name.
    pub fn probed(&self) -> impl Iterator<Item = SoughtCapability<'_>> {
        self.0.iter().filter_map(|(name, declaration)| {
            let (program, arguments) = declaration.probe.split_first()?;
            let image_gives = declaration.met_by.contains(&Giver::Image);
            Some(SoughtCapability {
                name,
                image_gives,
                look: &declaration.look,
                program,
                arguments,
                devices: self.unit_devices(declaration.takes.as_deref()),
            })
        })
    }

    /// Whether an image layer must give `need`. An undeclared name is told by its namespace.
    pub fn image_gives(&self, need: &CapabilityNeed) -> bool {
        match self.of(&need.capability_string()) {
            Some((_, declaration)) => declaration.met_by.contains(&Giver::Image),
            None => need.is_image_need(),
        }
    }

    /// Whether `need` is met only where its host was found to have it.
    pub fn host_gives(&self, need: &CapabilityNeed) -> bool {
        self.of(&need.capability_string()).is_some_and(|(_, declaration)| declaration.met_by.contains(&Giver::Host))
    }

    /// The units a vessel with `needs` holds. Needs that take one unit take it together.
    pub fn units<'a>(&self, needs: impl IntoIterator<Item = &'a CapabilityNeed>) -> BTreeMap<String, u32> {
        needs.into_iter().filter_map(|need| self.of(&need.capability_string())?.1.takes.clone()).map(|unit| (unit, 1)).collect()
    }

    fn unit_devices(&self, unit: Option<&str>) -> &[String] {
        unit.and_then(|unit| self.0.get(unit)).map_or(&[], |unit| &unit.devices)
    }

    /// The units a vessel is given devices for, each with its devices.
    pub fn lent(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.0.iter().filter(|(_, declaration)| !declaration.devices.is_empty()).map(|(name, unit)| (name.as_str(), &unit.devices[..]))
    }

    /// The devices of its host a vessel holding `units` is given.
    pub fn devices(&self, units: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<String> {
        units.into_iter().flat_map(|unit| self.unit_devices(Some(unit.as_ref())).to_vec()).collect()
    }

    /// `found`, with each unit that has no probe of its own found by those that take it.
    pub fn with_units(&self, found: BTreeMap<String, CapabilityFinding>) -> BTreeMap<String, CapabilityFinding> {
        let mut every = found.clone();
        for (name, finding) in &found {
            let Some(unit) = self.0.get(name).and_then(|declaration| declaration.takes.as_ref()).filter(|unit| !found.contains_key(*unit))
            else {
                continue;
            };
            let shown = every.entry(unit.clone()).or_insert_with(|| finding.clone());
            if shown.value != ConditionValue::True && finding.value == ConditionValue::True {
                *shown = finding.clone();
            }
        }
        every
    }

    /// The finding that settles `need` in `facts`, where its host gives it; one that names a
    /// version nothing found settles nothing.
    pub fn finding<'a>(&self, need: &CapabilityNeed, facts: Option<&'a FulfilmentFacts>) -> Option<&'a CapabilityFinding> {
        let need = need.capability_string();
        let (name, _) = self.of(&need)?;
        facts?.capabilities.get(name).filter(|_| crate::capability_satisfies(name, &need))
    }

    /// Why a kind whose host was found to have `facts` does not meet `need`, which it gives.
    pub fn unmet(&self, need: &CapabilityNeed, facts: Option<&FulfilmentFacts>) -> String {
        self.finding(need, facts).map_or_else(|| "this host has not looked for it".to_owned(), |finding| finding.message.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOM: &str = "
test:loom: {met_by: [host], takes: test:loom}
test:weave: {met_by: [image, host], takes: test:loom, probe: [weave, --check]}
test:dye: {met_by: [image]}
";

    fn finding(value: ConditionValue, message: &str) -> CapabilityFinding {
        CapabilityFinding { value, reason: "Test".into(), message: message.into() }
    }

    // A release cannot ship declarations that do not parse: every host would read none.
    #[test]
    fn shipped_declarations_parse() {
        CapabilityDeclarations::parse(include_str!("../../../stdlib/capabilities.yaml")).expect("shipped declarations");
    }

    // A declaration that could never be met, or whose unit no lease would hold, is refused.
    #[test]
    fn declarations_that_cannot_be_met_are_refused() {
        for (refused, why) in [
            ("test:loom: {met_by: []}", "nothing gives it"),
            ("test:loom: {met_by: [host]}", "no probe finds it"),
            ("test:weave: {met_by: [image], takes: test:loom}", "not declared"),
            ("{test:weave: {met_by: [image], takes: test:dye}, test:dye: {met_by: [image]}}", "does not take itself"),
            ("test:loom@2: {met_by: [image]}", "no version"),
            ("test:loom: {met_by: [image], devices: [example/loom=0]}", "only a unit"),
            ("test:loom: {met_by: [image], look: [ls]}", "no probe to follow"),
            ("loom: {met_by: [image]}", "invalid namespaced"),
        ] {
            let error = CapabilityDeclarations::parse(refused).expect_err(refused);
            assert!(error.contains(why), "{refused}: {error}");
        }
    }

    // Two names for one thing hold one unit, not two, and the probe of either's taker shows both.
    #[test]
    fn needs_for_one_thing_share_its_unit_and_its_finding() {
        let declared = CapabilityDeclarations::parse(LOOM).expect("declarations");
        let need = |name: &str| name.parse::<CapabilityNeed>().expect("need");
        let both = [need("test:loom"), need("test:weave"), need("test:dye"), need("test:undeclared")];
        assert_eq!(declared.units(&both), BTreeMap::from([("test:loom".to_owned(), 1)]));
        for value in [ConditionValue::True, ConditionValue::False, ConditionValue::Unknown] {
            let found = declared.with_units(BTreeMap::from([("test:weave".to_owned(), finding(value, "Jacquard"))]));
            assert_eq!(found["test:loom"], found["test:weave"]);
        }
    }

    // Work that needs a card, by either name for it, holds one card and is given it.
    #[test]
    fn both_names_for_a_card_hold_the_one_card() {
        let declared = CapabilityDeclarations::shipped();
        for needs in [&["gpu"][..], &["gpu:vulkan"], &["gpu", "gpu:vulkan"]] {
            let needs = needs.iter().map(|need| need.parse::<CapabilityNeed>().expect("need")).collect::<Vec<_>>();
            assert!(needs.iter().all(|need| declared.host_gives(need)));
            let units = declared.units(&needs);
            assert_eq!(units, BTreeMap::from([("hardware:gpu".to_owned(), 1)]));
            assert_eq!(declared.devices(units.keys()), ["nvidia.com/gpu=0"]);
        }
    }

    // The shipped probe names the first Vulkan device that is not software, and finds none where
    // Mesa's software device is all there is. `vulkaninfo` (the process boundary) is a script that
    // prints what the real one does.
    #[cfg(unix)]
    #[test]
    fn a_card_that_can_draw_is_a_vulkan_device_that_is_not_software() {
        use std::os::unix::fs::PermissionsExt;
        let device = |kind: &str, name: &str| {
            format!(
                "GPU:\n\tapiVersion         = 1.4.1\n\tdeviceType         = PHYSICAL_DEVICE_TYPE_{kind}\n\tdeviceName         = {name}\n"
            )
        };
        let software = device("CPU", "llvmpipe (LLVM 20.1.2, 256 bits)");
        let card = device("DISCRETE_GPU", "NVIDIA GeForce RTX 4090");
        let declared = CapabilityDeclarations::shipped();
        let probe = declared.probed().find(|sought| sought.name == "gpu:vulkan").expect("a probe");
        for (listed, found) in [
            (format!("{card}{software}"), Some("NVIDIA GeForce RTX 4090")),
            (format!("{software}{card}"), Some("NVIDIA GeForce RTX 4090")),
            (software.clone(), None),
            (String::new(), None),
        ] {
            let bin = tempfile::tempdir().expect("directory");
            let vulkaninfo = bin.path().join("vulkaninfo");
            std::fs::write(bin.path().join("listed"), format!("Devices:\n========\n{listed}")).expect("listing");
            std::fs::write(&vulkaninfo, format!("#!/bin/sh\ncat {}/listed\n", bin.path().display())).expect("script");
            std::fs::set_permissions(&vulkaninfo, std::fs::Permissions::from_mode(0o755)).expect("executable");
            let path = format!("{}:{}", bin.path().display(), std::env::var("PATH").expect("PATH"));
            let output =
                std::process::Command::new(probe.program).args(probe.arguments).env("PATH", path).output().expect("the probe runs");
            let said = String::from_utf8_lossy(if found.is_some() { &output.stdout } else { &output.stderr }).trim().to_owned();
            assert_eq!(output.status.success(), found.is_some(), "{listed}: {said}");
            assert_eq!(said, found.unwrap_or("vulkaninfo lists no card that can draw"), "{listed}");
        }
    }
}
