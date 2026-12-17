//! The daemon's attentions: the engine Message path's, once it is installed. Every call before
//! then is refused, for attentions are attention Messages on the engine and have no other store.

use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_resources::attentions::{Attention, Attentions, OpenAttention, Sender, Subject};

const UNCOMPOSED: &str = "the engine's attentions are not composed on this daemon";

#[derive(Default)]
pub(crate) struct ComposedAttentions(RwLock<Option<Arc<dyn Attentions>>>);

impl ComposedAttentions {
    pub(crate) fn install(&self, attentions: Arc<dyn Attentions>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = Some(attentions);
    }

    fn engine(&self) -> Result<Arc<dyn Attentions>, String> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).clone().ok_or_else(|| UNCOMPOSED.to_owned())
    }
}

#[async_trait]
impl Attentions for ComposedAttentions {
    async fn raise(&self, namespace: &str, attention: &Attention) -> Result<(), String> {
        self.engine()?.raise(namespace, attention).await
    }

    async fn clear(&self, namespace: &str, sender: Sender, subject: &Subject) -> Result<(), String> {
        self.engine()?.clear(namespace, sender, subject).await
    }

    async fn clear_within(&self, namespace: &str, scope: &Subject) -> Result<(), String> {
        self.engine()?.clear_within(namespace, scope).await
    }

    async fn open(&self, namespace: &str, from: Option<Sender>, scope: Option<&Subject>) -> Result<Vec<OpenAttention>, String> {
        self.engine()?.open(namespace, from, scope).await
    }

    async fn acknowledged(
        &self,
        namespace: &str,
        sender: Sender,
        subject: &Subject,
        began_at: DateTime<Utc>,
    ) -> Result<Option<String>, String> {
        self.engine()?.acknowledged(namespace, sender, subject, began_at).await
    }

    fn changes(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        self.engine().ok()?.changes()
    }

    fn acknowledgements(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
        self.engine().ok()?.acknowledgements()
    }
}
