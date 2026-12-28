//! Decided stores that last as long as the fixture holding them.

use std::sync::OnceLock;

use flotilla_engine_store::store::Store;
use flotilla_schema::KindRegistry;

/// An empty decided store with the production kinds, homed at `home`, gone once dropped.
pub fn memory_store(home: &str) -> Store {
    static KINDS: OnceLock<KindRegistry> = OnceLock::new();
    let kinds = KINDS.get_or_init(|| flotilla_provisioning::stored::production_kinds().expect("registry"));
    Store::in_memory(home, kinds.clone()).expect("store")
}
