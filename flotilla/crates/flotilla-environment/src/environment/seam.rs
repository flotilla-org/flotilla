//! Runtime-only provider vocabulary. Persisted Docker inputs remain at the
//! legacy boundary until the generated Environment table move (ADR 0058).

use async_trait::async_trait;
use flotilla_protocol::EnvironmentExitCause;
use serde::{Deserialize, Serialize};

pub use flotilla_protocol::provider::{
    CheckoutStrategy, EgressEnforcement, EgressRoute, EnvironmentClass, MaterialMode, ProviderAdvertisement, ProviderCapabilities,
    ProviderKind, ProviderReadiness,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedCause {
    SuspendedByRequest,
    PausedByProvider,
    GuestHalted,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoneCause {
    LifetimeCapReached,
    EvictedByProvider,
    HostOutOfMemory,
    /// The environment exceeded its own memory allocation.
    MemoryLimitReached,
    /// The backing process ended. Docker reports signal exits as 128 + signal;
    /// the runtime termination retains the signal separately for diagnostics.
    BackingExited {
        code: i32,
    },
    GuestPoweredOff,
    MissingOnList,
    DestroyedByRequest,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    HostUnreachable,
    ProviderApiError { message: String },
    GuestUnresponsive,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ObservationState {
    Running,
    /// `cause` is none where the provider states none: it is not known, and never guessed.
    Stopped {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<StoppedCause>,
    },
    /// `cause` is none as for `Stopped`.
    Gone {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<GoneCause>,
    },
    Unknown {
        reason: UnknownReason,
    },
}

/// Runtime-only observation payload; not a wire or stored resource shape.
/// Keep all existing Docker memory/exit evidence without changing stored facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderObservation {
    pub state: ObservationState,
    pub runtime: Option<flotilla_protocol::EnvironmentRuntimeObservation>,
}
impl ProviderObservation {
    pub fn new(state: ObservationState) -> Self {
        Self { state, runtime: None }
    }

    /// Whether what a stopped backing ran ended by itself, so that another would stop alike: it exited
    /// with an error of its own, which no signal from outside gives, or its provider says it halted
    /// and no more.
    pub fn stopped_of_itself(&self) -> bool {
        use EnvironmentExitCause::{CgroupOom, HostOomd, KernelOom};
        let ObservationState::Stopped { cause } = &self.state else { return false };
        let runtime = self.runtime.as_ref();
        let ended = runtime.and_then(|runtime| runtime.termination.as_ref());
        let for_memory = runtime.is_some_and(|runtime| runtime.out_of_memory == Some(true))
            || ended.is_some_and(|ended| ended.oom_killed || matches!(ended.cause, CgroupOom | HostOomd | KernelOom));
        let code = ended.map(|ended| i64::from(ended.exit_code)).or_else(|| runtime.and_then(|runtime| runtime.exit_code));
        let halted = ended.is_none() && *cause == Some(StoppedCause::GuestHalted);
        !for_memory && (halted || code.is_some_and(|code| (1..128).contains(&code)))
    }
}

/// Read-only tool detection, separate from required lifecycle operations.
/// The observed command inherits only the prepared base layer in `context`.
/// Providers isolate HOME, XDG configuration/cache/state and each family's
/// account home, clear ambient authentication, and clean observation state
/// after cancellation. `scratch` identifies the caller workspace, never the
/// harness home or CWD. `devices` are the host's, by CDI name, that an
/// environment with none of its own is given; a host-direct one already has them.
/// A command that did not run to its end is [`VesselError::Unanswered`](super::VesselError), never
/// an exit: it says nothing of whether the binary is there.
#[async_trait]
pub trait EnvironmentDetection: Send + Sync {
    async fn detect(
        &self,
        image: Option<&str>,
        devices: &[String],
        context: &flotilla_provider_runtime::execution_context::ObservationContext,
        binary: &str,
        args: &[&str],
        scratch: &std::path::Path,
    ) -> Result<flotilla_provider_runtime::CommandOutput, super::VesselError>;

    /// Makes this instance's detections from now on those of `owner`, the host whose daemon this
    /// is, and removes what `owner`'s detections in an earlier run of its daemon left behind. What
    /// another host's left is untouched. Once it has succeeded, asking again does nothing.
    async fn clear_earlier_runs(&self, _owner: &str) -> Result<(), String> {
        Ok(())
    }
}
