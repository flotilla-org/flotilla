//! The store's own positions as what reads have reached: every read made on a connection taken
//! after a commit sees it.

use std::sync::Arc;

use flotilla_resources::reached::Reached;
use flotilla_schema::Tokens;
use flotilla_schema_sqlite::stream::Service;

/// [`Reached`] at the store's position of each home.
#[derive(Clone)]
pub struct StoreReached(pub Arc<Service>);

#[async_trait::async_trait]
impl Reached for StoreReached {
    async fn at_least(&self, tokens: &Tokens) {
        flotilla_engine_store::watch::at_least(&self.0, tokens).await
    }
}
