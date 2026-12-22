//! Where a launch's decision document is kept (#5047): the fleet's blob stores, beside the session
//! logs, at [`flotilla_protocol::decisions::decision_key`]. Admission writes through this port, and
//! `convoy explain` and other clients read through it; the daemon composes the stores.

use flotilla_protocol::decisions::DecisionDocument;

/// The blob stores a launch's decision document is written to and read from.
#[async_trait::async_trait]
pub trait DecisionDocuments: Send + Sync {
    /// Whether this host keeps decision documents at all: false with no store to keep them in.
    fn keeps(&self) -> bool {
        true
    }
    /// Writes `document` under its launch's key in every store. `Err` names each store that
    /// refused it; a store that took it keeps it.
    async fn write(&self, document: &DecisionDocument) -> Result<(), String>;
    /// The document of `launch` from the first store holding it; none when no store holds one.
    /// `Err` when no store could be read and none held it.
    async fn read(&self, launch: &str) -> Result<Option<DecisionDocument>, String>;
}

/// No store: nothing is kept, and a read says why.
pub struct NoDecisionDocuments;

/// Why a host without a store has no document.
pub const NO_DECISION_STORE: &str = "this host has no [[blob_stores]] store, so it keeps no decision documents";

#[async_trait::async_trait]
impl DecisionDocuments for NoDecisionDocuments {
    fn keeps(&self) -> bool {
        false
    }
    async fn write(&self, _document: &DecisionDocument) -> Result<(), String> {
        Err(NO_DECISION_STORE.to_owned())
    }
    async fn read(&self, _launch: &str) -> Result<Option<DecisionDocument>, String> {
        Err(NO_DECISION_STORE.to_owned())
    }
}
