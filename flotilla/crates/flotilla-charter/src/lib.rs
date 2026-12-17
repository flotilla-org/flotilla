//! ADR 0060 Charter component: project declarations and operational entries,
//! read as immutable charter inputs through a [`charter_store::RevisionedTree`].

pub mod charter_heads;
pub mod charter_store;
pub mod ops_entry;
pub mod project_declaration;
