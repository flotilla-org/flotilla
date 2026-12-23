//! The verbs whose effects this crate performs (#4267 ruling 1): `convoy.explain`, over the
//! explanation projection, presented by `verbs/convoy.yaml`. The composition root registers them
//! with [`register_verbs`].
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

use flotilla_protocol::ConvoyExplanation;

flotilla_verbs::baked!();

/// Explains a convoy held here, with the host's own facts beside the projection's.
#[async_trait]
pub trait ConvoyExplanations: Send + Sync {
    async fn explain(&self, namespace: Option<&str>, name: &str) -> Result<ConvoyExplanation, String>;
}

/// Registers this crate's verbs, reading `explanations`, with their presentation.
pub fn register_verbs(registry: &mut VerbRegistry, explanations: Arc<dyn ConvoyExplanations>) -> Result<(), Duplicate> {
    registry.register(ExplainConvoy { explanations })?;
    registry.present(flotilla_verbs::presentations(VERBS))
}

/// Explains a convoy: why it is where it is, and what it waits on.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.explain", subject = "convoy", effect = "read", idempotent, crew(own, started, supervised))]
struct Explain {}

/// `convoy.explain`, the host's explanation of the convoy.
struct ExplainConvoy {
    explanations: Arc<dyn ConvoyExplanations>,
}

#[async_trait]
impl NativeVerb for ExplainConvoy {
    type Params = Explain;

    async fn run(&self, call: Call<'_>, _params: &Explain) -> Result<Option<Value>, Failure> {
        let [subject] = call.subjects else { return Err("convoy.explain runs on one convoy at a time".into()) };
        let name = subject.row.get("metadata.name").and_then(Value::as_str).ok_or("the convoy row has no name")?;
        let namespace = subject.row.get("metadata.namespace").and_then(Value::as_str);
        let explanation = self.explanations.explain(namespace, name).await?;
        serde_json::to_value(explanation).map(Some).map_err(|error| Failure::Failed(error.to_string()))
    }
}
