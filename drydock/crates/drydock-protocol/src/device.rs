//! Devices lent to environments, and the choices an instance makes about what
//! its environments ask to share: how an amount is held, and how far the
//! amounts may add up past what there is.
use crate::validation;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;

/// A device an instance can lend, as a request names it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OfferedDevice {
    /// Opaque, in the module's own terms.
    pub name: String,
    /// The memory environments can share. Absent while no vessel has read it,
    /// and where the device has none of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    /// Whether an amount can be made a hard limit here ([`Hold::Limit`]).
    /// Absent while no vessel has looked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<bool>,
}
/// A device an environment asks for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceRequest {
    /// As the offer names it.
    #[serde(deserialize_with = "validation::nonempty_string")]
    #[schema(min_length = 1)]
    pub name: String,
    /// How much of its memory; absent, the whole device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    /// One the instance allows; absent, its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<Hold>,
    /// One the instance allows; absent, its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<Overcommit>,
}
/// A device an environment was given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GivenDevice {
    pub name: String,
    /// The amount it asked for; absent, the whole device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_bytes: Option<u64>,
    /// Whether the vessel saw a limit on its own use of the device. False
    /// until the vessel has looked.
    pub limited: bool,
}
impl GivenDevice {
    /// What [`DEVICES_TAG`] holds for an environment made with `asked`.
    pub fn tag(asked: &[DeviceRequest]) -> String {
        let given: Vec<_> = asked.iter().map(|d| Self { name: d.name.clone(), memory_bytes: d.memory_bytes, limited: false }).collect();
        serde_json::to_string(&given).expect("devices serialize")
    }
    /// The devices an environment's tags say it was made with.
    pub fn tagged(tags: Option<&BTreeMap<String, String>>) -> Vec<Self> {
        let tag = tags.and_then(|tags| tags.get(crate::DEVICES_TAG));
        tag.and_then(|tag| serde_json::from_str(tag).ok()).unwrap_or_default()
    }
}

/// How the amount an environment asks for is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    /// Counted, and a hard limit where the device can enforce one.
    Limit,
    /// Counted, and refused when it does not fit; nothing enforces it.
    Count,
    /// Passed through and reported: never refused for what others hold.
    None,
}
/// How far what environments ask for may add up past the total: `false`, not
/// at all; `true`, without end; a number, to that many times the total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "OvercommitForm", into = "OvercommitForm")]
pub enum Overcommit {
    #[default]
    No,
    Times(f64),
    Unbounded,
}
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum OvercommitForm {
    Whether(bool),
    Times(f64),
}
impl TryFrom<OvercommitForm> for Overcommit {
    type Error = String;
    fn try_from(form: OvercommitForm) -> Result<Self, String> {
        match form {
            OvercommitForm::Whether(false) => Ok(Self::No),
            OvercommitForm::Whether(true) => Ok(Self::Unbounded),
            OvercommitForm::Times(times) if times.is_finite() && times >= 1.0 => Ok(Self::Times(times)),
            OvercommitForm::Times(times) => Err(format!("overcommit is true, false or at least 1 times the total, not {times}")),
        }
    }
}
impl From<Overcommit> for OvercommitForm {
    fn from(overcommit: Overcommit) -> Self {
        match overcommit {
            Overcommit::No => Self::Whether(false),
            Overcommit::Unbounded => Self::Whether(true),
            Overcommit::Times(times) => Self::Times(times),
        }
    }
}
impl utoipa::PartialSchema for Overcommit {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::Schema> {
        use utoipa::openapi::schema::{ObjectBuilder, OneOfBuilder, Type};
        OneOfBuilder::new()
            .item(ObjectBuilder::new().schema_type(Type::Boolean))
            .item(ObjectBuilder::new().schema_type(Type::Number).minimum(Some(1.0)))
            .description(Some(
                "How far what environments ask for may add up past the total: `false`, not at all; `true`, without end; a number, to that many times the total.",
            ))
            .into()
    }
}
impl ToSchema for Overcommit {}
impl Overcommit {
    fn times(self) -> f64 {
        match self {
            Self::No => 1.0,
            Self::Times(times) => times,
            Self::Unbounded => f64::INFINITY,
        }
    }
    /// The most that may be asked for of `total`, all together.
    pub fn of(self, total: u64) -> u64 {
        match self {
            Self::No => total,
            // A float to integer cast saturates.
            _ => (total as f64 * self.times()) as u64,
        }
    }
}

/// The holds an instance allows a request to ask for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct HoldChoice {
    /// What a request that names none gets.
    pub default: Hold,
    /// What a request may name beside it.
    #[serde(default)]
    pub allow: Vec<Hold>,
}
impl HoldChoice {
    pub fn allows(&self, hold: Hold) -> bool {
        hold == self.default || self.allow.contains(&hold)
    }
}
/// How far an instance allows a request to overcommit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct OvercommitChoice {
    /// What a request that names none gets.
    pub default: Overcommit,
    /// The most a request may name, where that is more than the default.
    #[serde(default)]
    pub most: Overcommit,
}
impl OvercommitChoice {
    pub fn allows(&self, overcommit: Overcommit) -> bool {
        overcommit.times() <= self.default.times().max(self.most.times())
    }
}
/// A choice as an instance's configuration sets it: the one value every
/// request gets, or a default and what a request may ask for instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum HoldSetting {
    Only(Hold),
    Choice(HoldChoice),
}
impl Default for HoldSetting {
    fn default() -> Self {
        Self::Only(Hold::Count)
    }
}
impl HoldSetting {
    pub fn choice(&self) -> HoldChoice {
        match self {
            Self::Only(hold) => HoldChoice { default: *hold, allow: vec![] },
            Self::Choice(choice) => choice.clone(),
        }
    }
}
/// See [`HoldSetting`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum OvercommitSetting {
    Only(Overcommit),
    Choice(OvercommitChoice),
}
impl Default for OvercommitSetting {
    fn default() -> Self {
        Self::Only(Overcommit::No)
    }
}
impl OvercommitSetting {
    pub fn choice(self) -> OvercommitChoice {
        match self {
            Self::Only(overcommit) => OvercommitChoice { default: overcommit, most: Overcommit::No },
            Self::Choice(choice) => choice,
        }
    }
}
/// An instance's choices for the memory of the devices it lends. Absent, an
/// amount is held by `count`, and amounts are not overcommitted.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DeviceSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<HoldSetting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<OvercommitSetting>,
}
/// The choices in force on an instance, set or default, as its offer states
/// them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct DeviceChoices {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<HoldChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<OvercommitChoice>,
}
impl DeviceSettings {
    pub fn choices(&self) -> DeviceChoices {
        DeviceChoices {
            hold: Some(self.hold.clone().unwrap_or_default().choice()),
            overcommit: Some(self.overcommit.unwrap_or_default().choice()),
        }
    }
}
