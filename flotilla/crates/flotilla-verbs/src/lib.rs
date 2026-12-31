//! Native verbs (#4182, #4197, #4267): what a crate that performs a verb's effect needs to
//! declare the whole verb and register it. Declarations, handlers and their checks are
//! `rigging-verbs-serve`'s, which any service serves verbs with; this is flotilla's use of it.
//!
//! - [`Flotilla`]: the service: a [`CommandCaller`] calls, and subjects are flotilla addresses.
//! - [`Terms`]: what a flotilla verb also declares: how a crew reaches its subjects, and where it
//!   runs.
//! - [`baked`]: presentation entries from `verbs/<kind>.yaml` beside the declaring crate, baked by
//!   its build script (`flotilla-presentation`).
//! - [`VerbRegistry`]: the verbs a composition root collects from each declaring crate's
//!   `register_verbs`, as `register_crew` collects kinds (#4267 ruling 1).
//! - [`SubjectTable`]: the table holding a subject kind's rows and each row's canonical address,
//!   registered by the crate owning the kind (#4355).
//!
//! The daemon serves what is registered here: the `verbs` table, invocation and the route. The
//! handler trait serves in-process verbs only; another service serving verbs shares the HTTP
//! protocol, not this trait, so a registry is never assumed to be the only source of verbs
//! (#4267 ruling 2).
//!
//! ```
//! use flotilla_verbs::{serve::Verb as _, CrewGrant, Terms, Verb};
//!
//! #[derive(Verb)]
//! #[verb(name = "convoy.abandon", subject = "convoy", effect = "destructive", crew(started, supervised), here)]
//! struct Abandon {}
//!
//! let terms = Abandon::declaration().terms;
//! assert_eq!(terms, Terms { crew: vec![CrewGrant::Started, CrewGrant::Supervised], here: true, ..Terms::default() });
//! ```

// The derive names `::flotilla_verbs` paths; this lets the crate's own tests use it.
extern crate self as flotilla_verbs;

mod registry;
mod subject;
mod terms;

use flotilla_address::Address;
pub use flotilla_presentation::{baked, presentations, BakedVerbs};
use flotilla_protocol::CommandCaller;
pub use flotilla_verbs_derive::Verb;
pub use registry::{Duplicate, VerbRegistry};
pub use rigging_verbs_serve as serve;
pub use rigging_verbs_serve::{
    Failure, Kind, NativeVerb, Param, ParamDeclaration, ParamPresentation, ParamType, Params, Picks, Presentation, VerbEffect,
};
pub use subject::{Fields, SubjectTable};
pub use terms::{CrewGrant, Terms};

/// flotilla as a service of verbs.
pub struct Flotilla;

impl serve::Service for Flotilla {
    type Caller = CommandCaller;
    type Terms = Terms;
    type Address = Address;

    fn address(text: &str) -> Result<Address, String> {
        text.parse().map_err(|error: flotilla_address::Error| error.to_string())
    }

    fn kind(address: &Address) -> Kind<'_> {
        address.kind().token()
    }

    /// A declaration takes any publisher's kind, but the daemon reads addresses of flotilla's alone.
    fn reads_kind(kind: Kind<'static>) -> Result<(), String> {
        flotilla_address::Kind::try_from(kind).map(|_| ()).map_err(|_| format!("`{kind}` is no kind of flotilla's"))
    }
}

/// The declaration of one of flotilla's verbs, from the parameter struct `#[derive(Verb)]` is on.
pub trait Verb: serve::Verb<Service = Flotilla> {}

impl<V: serve::Verb<Service = Flotilla>> Verb for V {}

pub type VerbDeclaration = serve::VerbDeclaration<Terms>;
pub type Call<'a> = serve::Call<'a, Flotilla>;
pub type Subject = serve::Subject<Address>;
