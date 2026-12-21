//! The verbs whose effects this crate performs (#4267 ruling 1): `convoy.explain`, over the
//! explanation projection, presented by `verbs/convoy.yaml`. The composition root registers them
//! with [`register_verbs`].
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

use crate::projections_actions::ProjectionsActionPort;

flotilla_verbs::baked!();

/// Registers this crate's verbs, each over `port`, with their presentation.
pub fn register_verbs(registry: &mut VerbRegistry, port: Arc<dyn ProjectionsActionPort>) -> Result<(), Duplicate> {
    registry.register(ExplainConvoy { port })?;
    registry.present(flotilla_verbs::presentations(VERBS))
}

/// Explains a convoy: why it is where it is, and what it waits on.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.explain", subject = "convoy", effect = "read", idempotent, crew(own, started, supervised))]
struct Explain {}

/// `convoy.explain` over the explanation projection.
struct ExplainConvoy {
    port: Arc<dyn ProjectionsActionPort>,
}

#[async_trait]
impl NativeVerb for ExplainConvoy {
    type Params = Explain;

    async fn run(&self, call: Call<'_>, _params: &Explain) -> Result<Option<Value>, Failure> {
        let [subject] = call.subjects else { return Err("convoy.explain runs on one convoy at a time".into()) };
        let name = subject.row.get("metadata.name").and_then(Value::as_str).ok_or("the convoy row has no name")?;
        let namespace = subject.row.get("metadata.namespace").and_then(Value::as_str);
        let explanation = self.port.explain_convoy_internal(namespace, name).await?;
        serde_json::to_value(explanation).map(Some).map_err(|error| Failure::Failed(error.to_string()))
    }
}
