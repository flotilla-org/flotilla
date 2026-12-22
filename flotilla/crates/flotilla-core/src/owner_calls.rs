//! Calls to the home that owns a command's subject: a command runs there, wherever it was typed,
//! and a message to an inbox there is admitted there. The daemon reaches another home through its
//! front door; this port is that way there.

use std::sync::Arc;

use async_trait::async_trait;
use flotilla_engine_messages::ports::{Delivery, Undelivered};
use flotilla_protocol::{
    call::{CallEvent, CommandCall},
    Command, CommandAction, CommandValue,
};
use flotilla_schema::Tokens;

/// What came of a call to another home.
#[derive(Debug, Clone, PartialEq)]
pub enum Called {
    /// The home ran the command, with this outcome, and the position its commits moved each home
    /// to: a caller that must read what it wrote here waits for this host's copies to reach them
    /// (#5113).
    Answered(Box<CommandValue>, Tokens),
    /// The home is known unreachable, for this reason: nothing was sent.
    Unreachable(String),
    /// The two hosts speak no common version of the call: nothing was sent.
    Incompatible(String),
    /// The home refused the call, for this reason: the command did not run there.
    Refused(String),
    /// The call was made, and ended before the home sent the command's outcome.
    Lost(String),
}

/// The way to another home.
#[async_trait]
pub trait OwnerCalls: Send + Sync {
    /// Runs `call` at `home` until it finishes there, passing each event of its progress to
    /// `progress`. Dropping the returned future ends the call, which cancels the command there.
    async fn call(&self, home: &str, call: CommandCall, progress: &mut (dyn FnMut(CallEvent) + Send)) -> Called;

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
        let command = Command::builder().action(CommandAction::ResourceApply { namespace: namespace.to_owned(), document }).build();
        match self.0.call(home, CommandCall { command, on_behalf_of: None }, &mut |_| {}).await {
            Called::Answered(answer, _) => match *answer {
                CommandValue::ResourceObject(object) => admitted(&object.value).map_err(Undelivered::Refused),
                CommandValue::Error { message } => Err(Undelivered::Refused(message)),
                value => Err(Undelivered::Refused(format!("unexpected admission result: {value:?}"))),
            },
            Called::Incompatible(reason) | Called::Refused(reason) => Err(Undelivered::Refused(reason)),
            Called::Unreachable(reason) | Called::Lost(reason) => Err(Undelivered::Unreachable(reason)),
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
