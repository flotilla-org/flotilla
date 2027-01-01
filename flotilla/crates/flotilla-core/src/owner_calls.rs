//! Calls to the home that owns a command's subject: a command runs there, wherever it was typed,
//! and a message to an inbox there is admitted there. The daemon reaches another home through its
//! front door; this port is that way there.

use std::{io, sync::Arc};

use async_trait::async_trait;
use bytes::Bytes;
use flotilla_address::Address;
use flotilla_engine_messages::ports::{Delivery, Undelivered};
use flotilla_protocol::{
    call::{CallEvent, CommandCall},
    Command, CommandAction, CommandCaller, CommandValue,
};
use flotilla_schema::Tokens;
use futures::stream::BoxStream;

/// What came of a call to another home.
#[derive(Debug, Clone, PartialEq)]
pub enum Called {
    /// The home ran the command, with this outcome, and the position its commits moved each home
    /// to: a caller that must read what it wrote here waits for this host's copies to reach them
    /// (#5113).
    Answered(Box<CommandValue>, Tokens),
    /// The home is known unreachable, for this reason: nothing was sent.
    Unreachable(String),
    /// The call was sent, and its connection broke before any answer: the home was not reached behind
    /// its door, or it ran the command and ended.
    Unheard(String),
    /// The two hosts speak no common version of the call, or the home runs an older build that does
    /// not take the command: it did not run there.
    Incompatible(String),
    /// The home refused the call, for this reason: the command did not run there.
    Refused(String),
    /// The call was made, and ended before the home sent the command's outcome.
    Lost(String),
}

/// Another home's answer to a read, its body as it comes: an error in it is an answer cut short.
pub struct HomeAnswer {
    pub status: u16,
    pub content_type: String,
    pub body: BoxStream<'static, io::Result<Bytes>>,
}

/// Why another home gave no answer to a read, said for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoAnswer {
    Unreachable(String),
    /// The two hosts speak no common version.
    Incompatible(String),
}

/// The way to another home.
#[async_trait]
pub trait OwnerCalls: Send + Sync {
    /// Runs `call` at `home` until it finishes there, passing each event of its progress to
    /// `progress`. Dropping the returned future ends the call, which cancels the command there.
    async fn call(&self, home: &str, call: CommandCall, progress: &mut (dyn FnMut(CallEvent) + Send)) -> Called;

    /// GETs `target`, a path and query, at `home`, accepting `accept`; an error says why there is no
    /// answer. Dropping its body ends the read there.
    async fn get(&self, home: &str, target: &str, accept: &str) -> Result<HomeAnswer, NoAnswer>;

    /// The name this host's way there gives `home`, for when no Host record of it is held.
    async fn name_of(&self, _home: &str) -> Option<String> {
        None
    }
}

/// How long a session's home has to say whether the session was handed a message. The call has no
/// limit of its own, and a laptop put to sleep holds its connections open without answering: the
/// person would not hear the question while the judge waited on it.
const HANDED_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// Delivery of a message to its inbox's home, as a Message apply at that home.
pub(crate) struct CallDelivery(pub(crate) Arc<dyn OwnerCalls>);

#[async_trait]
impl Delivery for CallDelivery {
    async fn admit(&self, home: &str, namespace: &str, document: serde_json::Value) -> Result<flotilla_messaging::Admitted, Undelivered> {
        let command = Command::builder().action(CommandAction::ResourceApply { namespace: namespace.to_owned(), document }).build();
        match self.0.call(home, CommandCall { command, on_behalf_of: CommandCaller::asking() }, &mut |_| {}).await {
            Called::Answered(answer, _) => match *answer {
                CommandValue::ResourceObject(object) => admitted(&object.value).map_err(Undelivered::Refused),
                CommandValue::Error { message } => Err(Undelivered::Refused(message)),
                value => Err(Undelivered::Refused(format!("unexpected admission result: {value:?}"))),
            },
            Called::Incompatible(reason) | Called::Refused(reason) => Err(Undelivered::Refused(reason)),
            Called::Unreachable(reason) | Called::Unheard(reason) | Called::Lost(reason) => Err(Undelivered::Unreachable(reason)),
        }
    }

    async fn handed(&self, home: &str, message: &Address) -> bool {
        let command = Command::builder().action(CommandAction::QuerySessionHanded { message: message.to_string() }).build();
        let mut progress = |_| {};
        let call = self.0.call(home, CommandCall { command, on_behalf_of: None }, &mut progress);
        let Ok(called) = tokio::time::timeout(HANDED_WITHIN, call).await else { return false };
        matches!(called, Called::Answered(answer, _) if *answer == CommandValue::Ok)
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
