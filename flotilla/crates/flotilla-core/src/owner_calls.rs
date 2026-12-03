//! Calls to the home that owns a record: an operator command about the record runs there,
//! wherever it was typed, and a message to an inbox there is admitted there. The daemon reaches
//! another home through its front door; this port is that way there.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_engine_messages::ports::{Delivery, Undelivered};
use flotilla_protocol::{CommandAction, CommandValue};

/// How long a call waits for the owner's answer: the remote query bound.
pub const ANSWER_DEADLINE: Duration = Duration::from_secs(30);

/// What came of a call to another home.
#[derive(Debug, Clone, PartialEq)]
pub enum Called {
    /// The home answered.
    Answered(Box<CommandValue>),
    /// The home is known unreachable, for this reason: nothing was sent.
    Unreachable(String),
    /// It was sent, and no answer came by the deadline.
    Unanswered,
}

/// The way to another home.
#[async_trait]
pub trait OwnerCalls: Send + Sync {
    /// Runs `action` at `home`, waiting `deadline` for its answer.
    async fn call(&self, home: &str, action: CommandAction, deadline: Duration) -> Called;

    /// The name this host's way there gives `home`, for when no Host record of it is held.
    async fn name_of(&self, _home: &str) -> Option<String> {
        None
    }
}

/// Delivery of a message to its inbox's home, as a Message apply at that home.
pub(crate) struct CallDelivery(pub(crate) Arc<dyn OwnerCalls>);

#[async_trait]
impl Delivery for CallDelivery {
    async fn admit(&self, home: &str, namespace: &str, document: serde_json::Value) -> Result<flotilla_messaging::Admitted, Undelivered> {
        let action = CommandAction::ResourceApply { namespace: namespace.to_owned(), document };
        match self.0.call(home, action, ANSWER_DEADLINE).await {
            Called::Answered(answer) => match *answer {
                CommandValue::ResourceObject(object) => admitted(&object.value).map_err(Undelivered::Refused),
                CommandValue::Error { message } => Err(Undelivered::Refused(message)),
                value => Err(Undelivered::Refused(format!("unexpected admission result: {value:?}"))),
            },
            Called::Unreachable(reason) => Err(Undelivered::Unreachable(reason)),
            Called::Unanswered => {
                Err(Undelivered::Unreachable(format!("its front door did not answer within {}s", ANSWER_DEADLINE.as_secs())))
            }
        }
    }
}

/// The admitted Message an admission answered with, and the home holding it.
fn admitted(value: &serde_json::Value) -> Result<flotilla_messaging::Admitted, String> {
    let record = value.pointer("/metadata/name").and_then(serde_json::Value::as_str).ok_or("the admission named no message")?;
    let home = value
        .pointer("/metadata/annotations")
        .and_then(|annotations| annotations.get(flotilla_store::replica::ORIGIN_ROOT_ANNOTATION))
        .and_then(serde_json::Value::as_str)
        .ok_or("the admission named no home")?;
    Ok(flotilla_messaging::Admitted { record: record.to_owned(), home: home.to_owned() })
}
