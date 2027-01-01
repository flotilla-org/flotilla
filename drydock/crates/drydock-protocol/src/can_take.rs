//! Whether an instance would take an environment, asked before any is
//! provisioned.
use crate::{Caller, DeviceRequest, Environment, MachineMemory, Overcommit, ProvisionRequest, Size};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What a provision request asks an instance for, as far as drydockd weighs
/// it. The fields are a provision request's own, so one of those can be sent
/// as it is; nothing need be prepared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CanTakeRequest {
    /// The environment's label, when it is known: one that is there already is
    /// always taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub size: Size,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overcommit: Option<Overcommit>,
    /// Environments the client means to have on this instance too, and has not
    /// provisioned: room is wanted for them all together.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub beside: Vec<Beside>,
    /// Who asks. drydockd takes it from the connection; it is never sent.
    #[serde(skip)]
    pub caller: Option<Caller>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Beside {
    pub size: Size,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceRequest>,
}
impl From<&ProvisionRequest> for CanTakeRequest {
    fn from(request: &ProvisionRequest) -> Self {
        Self {
            label: Some(request.label.clone()),
            size: request.size.clone(),
            devices: request.devices.clone(),
            overcommit: request.overcommit,
            beside: vec![],
            caller: request.caller.clone(),
        }
    }
}
impl CanTakeRequest {
    /// As [`ProvisionRequest::names`].
    pub fn names(&self, environment: &Environment) -> bool {
        self.label.is_some() && environment.label == self.label && self.owns(environment.caller.as_ref())
    }
    /// As [`ProvisionRequest::owns`].
    pub fn owns(&self, recorded: Option<&Caller>) -> bool {
        self.caller.as_ref().unwrap_or(&Caller::Local).owns(recorded)
    }
}
impl MachineMemory {
    /// The memory an environment of this size holds.
    pub fn held_by(&self, size: &Size) -> u64 {
        if self.whole { self.limit_bytes } else { size.memory_bytes }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// A provision now would not be refused here.
    Yes,
    /// A provision now would be refused here, for the reason given.
    No,
    /// drydockd does not count this, or could not read it.
    Unknown,
}
/// Whether an instance would take an environment now. Nothing is created or
/// held, so a yes can be out of date by the time of the provision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct CanTake {
    /// No when anything asked for is refused, else unknown when any of it is
    /// not known.
    pub answer: Answer,
    /// Why, unless it is yes. A no has the words the provision's refusal has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A no that no environment's end would change: the instance has less than
    /// is asked for, or does not allow it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lasting: bool,
    /// Each thing a no is for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refusals: Vec<RefusedDimension>,
}
/// One of the things asked of an instance that it has no room for, or does
/// not allow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RefusedDimension {
    /// The instance asked.
    pub provider: String,
    /// What was refused: `memory`, `cpu`, `disk`, `environments`, or the name
    /// of a device. Others may be added.
    pub dimension: String,
    /// How much was asked for, in bytes or a count; absent where no whole
    /// number says it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<u64>,
    /// How much there was, as `asked` counts it; absent when it is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free: Option<u64>,
    /// For a person, such as `memory: 4 GiB free, 6 GiB asked`.
    pub reason: String,
}
