//! The one client model of a service's verbs (flotilla-org/binnacle#289, ruling
//! 11), shared by binnacle-described, Wheelhouse, the flotilla TUI and agent
//! tools so that `when` is evaluated in one place.
//!
//! - [`wire`]: the invoke request, its answer, and the `202` answer that
//!   continues as a command.
//! - [`Catalogue`]: verbs and their parameters from rows of a service's `verbs`
//!   and `verbs_params` tables, kept by upsert and delete.
//! - [`applies`]: whether a verb's `when` holds of a subject's row, evaluated
//!   through `rigging-condition`.
//! - [`confirm_text`]: a verb's confirm template filled from a row.
//!
//! A service serves its verbs with `rigging-verbs-serve`, on the same wire and
//! `when` reader. Transport is the caller's: it watches the tables, sends the request and
//! reads the answer. No I/O and no project dependencies (flotilla ADR 0068 §3).

mod catalogue;
mod confirm;
mod legacy;
pub mod wire;

pub use catalogue::{Catalogue, Effect, Note, Param, Picks, Verb};
pub use confirm::confirm_text;
pub use legacy::{Applicability, When, applies, for_person};

/// One row of a table, as its column names and JSON values. Dotted column
/// names (`status.phase`) are single keys.
pub type Fields = serde_json::Map<String, serde_json::Value>;
