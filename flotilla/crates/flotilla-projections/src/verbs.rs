//! The verbs whose effects this crate performs (#4267 ruling 1): `convoy.explain`, over the
//! explanation projection, presented by `verbs/convoy.yaml`. The composition root registers them
//! with [`register_verbs`].
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{Command, CommandAction, CommandValue};

flotilla_verbs::baked!();

/// Registers this crate's verbs, each querying `daemon`, with their presentation.
pub fn register_verbs(registry: &mut VerbRegistry, daemon: Arc<dyn DaemonHandle>) -> Result<(), Duplicate> {
    registry.register(ExplainConvoy { daemon })?;
    registry.present(flotilla_verbs::presentations(VERBS))
}

/// Explains a convoy: why it is where it is, and what it waits on.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.explain", subject = "convoy", effect = "read", idempotent, crew(own, started, supervised))]
struct Explain {}

/// `convoy.explain`, the daemon's convoy explanation query.
struct ExplainConvoy {
    daemon: Arc<dyn DaemonHandle>,
}

#[async_trait]
impl NativeVerb for ExplainConvoy {
    type Params = Explain;

    async fn run(&self, call: Call<'_>, _params: &Explain) -> Result<Option<Value>, Failure> {
        let [subject] = call.subjects else { return Err("convoy.explain runs on one convoy at a time".into()) };
        let name = subject.row.get("metadata.name").and_then(Value::as_str).ok_or("the convoy row has no name")?;
        let namespace = subject.row.get("metadata.namespace").and_then(Value::as_str).map(str::to_owned);
        let query = Command::builder().action(CommandAction::QueryExplainConvoy { namespace, name: name.to_owned() }).build();
        let explanation = match self.daemon.execute_query(query, uuid::Uuid::nil()).await? {
            CommandValue::ConvoyExplanation(explanation) => explanation,
            CommandValue::Error { message } => return Err(message.into()),
            other => return Err(format!("convoy.explain answered {other:?}").into()),
        };
        serde_json::to_value(explanation).map(Some).map_err(|error| Failure::Failed(error.to_string()))
    }
}
