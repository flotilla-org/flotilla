//! The provisioning kinds as engine lifecycle kinds (ADR 0064 "Shared lifecycle",
//! #3629 Track A layer 1): Environment, ImageBuild, Clone and Checkout; and
//! TerminalSession (Track B layer 5), which names its Environment.
//!
//! Each kind's machine is the engine's shared [`Lifecycle`], so its stored
//! kind is `Resource<Lifecycle<K>>`: the request below as its spec (the
//! columns and child tables declared here), the lifecycle state the engine
//! supplies (`Requested { failures, last_failure } | Realised { identity } |
//! Gone | GaveUp { cause }`), and its edges, attempts among them, as entries
//! in the home's log. ADR 0064 has each lifecycle kind declare its spec
//! "beside its request, in the crate that owns that request"; this crate
//! realises all four, and it is the lowest owner the build graph allows
//! (`flotilla-resources` is reached by crew and admission, which must not
//! reach the engine).
//!
//! Only the request is stored. What the old statuses held besides the phase
//! is one of:
//! - the realised identity (a container id, an image digest, a path);
//! - the attempt tally the lifecycle keeps while Requested;
//! - an edge's arguments and gate reads, in its log entry (probes, build logs);
//! - an observation, which lives in the observed store and never in the log
//!   (runtime samples, configured limits, integration, degradations);
//! - a judgement (in progress, suspect, lost, next attempt).
//!
//! The daemon opens its decided store with these kinds registered beside the
//! engine's ([`register`], layer 2), and the provisioning controllers write
//! theirs through the engine.
//!
//! [`Lifecycle`]: flotilla_state_machines::machines::lifecycle::Lifecycle

pub mod account;
pub mod artifact;
pub mod checkout;
pub mod clone;
pub mod definition;
pub mod environment;
pub mod forge_observation;
pub mod hibernation;
pub mod host;
pub mod image_build;
pub mod launch_facts;
pub mod manifest_root;
pub mod placement;
pub mod power;
pub mod process;
pub mod process_facts;
pub mod project;
pub mod repository;
pub mod terminal_facts;
pub mod terminal_session;

use std::collections::BTreeMap;

use flotilla_schema::{IndexQuery, Kind, KindCode, KindRegistry, RegistryError, Stored, Text};
use flotilla_state_machines::{
    machines::{lifecycle::LifecycleKind, vessel::Vessel},
    Diagram, Machine, Resource,
};

/// Who a resource is held for: `convoy:<name>` or `vessel:<name>`. Interned text in its own domain (`hl`), indexed, with no
/// foreign key and no ownership semantics: nothing cascades from it and nothing
/// checks that the holder exists (owner's look-over, 2026-10-22, ruling 4). It
/// is one known field, not a label mechanism. Its text uses ADR 0066's segment
/// form, but it is not an Address: a vessel's address nests under its convoy.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Stored)]
#[store(intern = "hl")]
pub struct Holder(pub Text);

impl Holder {
    /// A convoy's: its checkouts.
    pub fn convoy(name: &str) -> Holder {
        Holder(format!("convoy:{name}").into())
    }

    /// A vessel's: its environment.
    pub fn vessel(name: &str) -> Holder {
        Holder(format!("vessel:{name}").into())
    }

    /// The vessel `holder`, a holder's text, names, if it is a vessel's.
    pub fn vessel_in(holder: &str) -> Option<&str> {
        holder.strip_prefix("vessel:")
    }
}

/// A lifecycle kind whose resources are launches of a name (`<of>#<n>`, owner's ruling, #3108):
/// Clone, Checkout and TerminalSession. `n` is the home sequence the launch's create took, which
/// its log assigns ([`flotilla_state_machines::Machine::launch`]), so it is unique for all time at
/// its home and rises with each launch of one name, with gaps. Numbers are ordered within one
/// home only: a name's newest launch is read at a home, through its `by_launch` index.
pub trait Launches: LifecycleKind {
    /// The kind's `by_launch` index for the launches of `of`, in launch order.
    fn by_launch(of: &str) -> IndexQuery<'_, Self::Request>;
}

/// One second, in the engine's microseconds: the unit of an `AttemptPolicy`'s delays.
const SECOND: i64 = 1_000_000;

/// The link of a record that is named and homed as another kind's is.
const SAME_RECORD: &[(&str, &str)] = &[("resource.home", "resource.home"), ("resource.name", "resource.name")];

/// Registers the kinds declared here into `registry`, each under the code it
/// holds for good: Environment `ev`, ImageBuild `ib`, Clone `cl`, Checkout
/// `ck`, TerminalSession `ts` and its launch facts `tf`, and Process `pc` and its launch facts
/// `pf`, and Hibernation `hb`.
pub fn register(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    register_provisioning(registry)?;
    registry.register::<Resource<terminal_session::TerminalSession>>()?;
    registry.register::<terminal_facts::TerminalLaunchFacts>()?;
    registry.describe_kind::<terminal_facts::TerminalLaunchFacts>(terminal_facts::TerminalLaunchFacts::DESCRIBED);
    registry.register::<Resource<process::Process>>()?;
    registry.register::<process_facts::ProcessLaunchFacts>()?;
    registry.describe_kind::<process_facts::ProcessLaunchFacts>(process_facts::ProcessLaunchFacts::DESCRIBED);
    registry.register::<hibernation::Hibernation>()?;
    registry.describe_kind::<hibernation::Hibernation>(hibernation::Hibernation::DESCRIBED);
    account::register(registry)?;
    manifest_root::register(registry)?;
    definition::register(registry)?;
    repository::register(registry)?;
    project::register(registry)?;
    artifact::register(registry)?;
    forge_observation::register(registry)?;
    placement::register(registry)?;
    host::register(registry)?;
    registry.register::<flotilla_resources::AccessDeliverySpec>()?;
    registry.describe_kind::<flotilla_resources::AccessDeliverySpec>(flotilla_resources::AccessDeliverySpec::DESCRIBED);
    // ConvoyEnsure and StandingRole (#5633): a standing role is the convoy that holds it.
    for retired in ["ce", "sr"] {
        registry.retire_kind(KindCode::new(retired))?;
    }
    Ok(())
}

fn register_provisioning(registry: &mut KindRegistry) -> Result<(), RegistryError> {
    registry.register::<Resource<environment::Environment>>()?;
    registry.register::<launch_facts::EnvironmentLaunchFacts>()?;
    registry.describe_kind::<launch_facts::EnvironmentLaunchFacts>(launch_facts::EnvironmentLaunchFacts::DESCRIBED);
    registry.register::<power::EnvironmentPower>()?;
    registry.describe_kind::<power::EnvironmentPower>(power::EnvironmentPower::DESCRIBED);
    registry.register::<Resource<image_build::ImageBuild>>()?;
    registry.register::<image_build::ImageBuildDemand>()?;
    registry.describe_kind::<image_build::ImageBuildDemand>(image_build::ImageBuildDemand::DESCRIBED);
    registry.register::<Resource<clone::Clone>>()?;
    registry.register::<clone::CloneFacts>()?;
    registry.describe_kind::<clone::CloneFacts>(clone::CloneFacts::DESCRIBED);
    registry.register::<Resource<checkout::Checkout>>()?;
    registry.register::<checkout::CheckoutFacts>()?;
    registry.describe_kind::<checkout::CheckoutFacts>(checkout::CheckoutFacts::DESCRIBED);
    registry.register::<checkout::CheckoutIntegration>()?;
    registry.describe_kind::<checkout::CheckoutIntegration>(checkout::CheckoutIntegration::DESCRIBED);
    Ok(())
}

/// The Mermaid diagram of each kind's machine registered by [`register`], by
/// kind name, for the decided store's table views. A plain kind (AccountProvision) has none.
pub fn diagrams() -> BTreeMap<String, String> {
    fn diagram<M: Machine>() -> (String, String)
    where
        Resource<M>: Kind,
    {
        (<Resource<M> as Kind>::KIND.to_owned(), M::definition().mermaid(Diagram::Full))
    }
    BTreeMap::from([
        diagram::<environment::Environment>(),
        diagram::<image_build::ImageBuild>(),
        diagram::<clone::Clone>(),
        diagram::<checkout::Checkout>(),
        diagram::<terminal_session::TerminalSession>(),
        diagram::<process::Process>(),
        diagram::<account::AccountBinding>(),
        diagram::<manifest_root::ManifestRoot>(),
    ])
}

/// The four provisioning kinds alone, for their DDL snapshot and benchmark.
/// The daemon's decided store registers them through [`register`].
pub fn registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    register_provisioning(&mut registry)?;
    Ok(registry)
}

/// The crew kinds (Track B): Vessel, declared by the engine, TerminalSession with its launch
/// facts, Process with its launch facts, and Hibernation, for their DDL snapshot.
pub fn crew_registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = KindRegistry::new();
    registry.register::<Resource<Vessel>>()?;
    registry.register::<Resource<terminal_session::TerminalSession>>()?;
    registry.register::<terminal_facts::TerminalLaunchFacts>()?;
    registry.register::<Resource<process::Process>>()?;
    registry.register::<process_facts::ProcessLaunchFacts>()?;
    registry.register::<hibernation::Hibernation>()?;
    Ok(registry)
}

/// The production registry (`flotilla_state_machines::kinds`) with the
/// provisioning kinds registered beside the engine's: a code the engine
/// already holds is refused, so the two never share one (#3373 ruling 6).
pub fn production_kinds() -> Result<KindRegistry, RegistryError> {
    let mut registry = flotilla_state_machines::kinds()?;
    register(&mut registry)?;
    Ok(registry)
}

/// Every kind the daemon's decided store holds (ADR 0064, #3108): Message and AgentSession
/// (#3317), the kinds registered by [`register`], and the engine's Vessel (#3629), each under its
/// production code.
pub fn decided_registry() -> Result<KindRegistry, RegistryError> {
    let mut registry = flotilla_engine_store::registry()?;
    register(&mut registry)?;
    flotilla_engine_store::register_crew(&mut registry)?;
    Ok(registry)
}

/// The machine diagram of each kind in [`decided_registry`], by kind name.
pub fn decided_diagrams() -> Result<BTreeMap<String, String>, RegistryError> {
    let mut all = flotilla_engine_store::machine_registry()?.diagrams;
    all.extend(diagrams());
    all.extend(flotilla_engine_store::crew_diagrams());
    Ok(all)
}
