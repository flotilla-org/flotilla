//! `convoy.wait` (#4969): what started convoys have come to, for a caller that cannot be pushed a
//! turn, such as an outside harness. It is a bounded long poll over the convoys it names, called
//! again to keep waiting. It answers at once when one of them has ended or asks a question,
//! otherwise when one of them changes, and at its timeout with where they stand. A question counts
//! once the message it waits in exists, and is answered with that message's address, which
//! `message.answer` takes (#5060); until then the question is no change. It follows the convoys'
//! and those messages' changes rather than reading them again on a timer, and runs where the
//! caller connects (`here`), over the records replicated there, so the convoys may be homed
//! anywhere.
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_resources::{Artifact, Convoy};
use flotilla_store::{kind_ports::KindQueried, ConvoyName};
use flotilla_verbs::{Call, Failure, NativeVerb, Verb};
use futures::StreamExt;
use serde_json::{json, Value};

use super::ConvoyCommands;
use crate::children::{report_text, ArtifactBodies, ChildState, QuestionMessages, REPORT_INLINE_LIMIT};

/// How long a wait waits when it names no timeout.
const DEFAULT_WAIT: Duration = Duration::from_secs(60);
/// The longest a wait waits: past it, the caller calls again.
const LONGEST_WAIT: Duration = Duration::from_secs(180);

/// What a wait reads where it runs: the convoys and their artifacts, the artifacts' bodies, and
/// the messages questions wait in.
#[derive(Clone)]
pub struct WaitReads {
    pub convoys: Arc<dyn KindQueried<Convoy>>,
    pub artifacts: Arc<dyn KindQueried<Artifact>>,
    pub bodies: Arc<dyn ArtifactBodies>,
    pub questions: Arc<dyn QuestionMessages>,
}

/// Waits for the convoys named, at most `timeout` seconds (default 60, at most 180), and answers
/// with each one's phase, the question it asks, why its placement is refused, and its kept report
/// inline up to 16 KiB. It answers early when one of them has ended, asks a question or changes.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.wait", subject = "convoy", effect = "read", idempotent, set, here, crew(own, started, supervised))]
pub(super) struct Wait {
    /// Seconds to wait at most: 60 unless given, and never more than 180. It is text, as the
    /// CLI sends every parameter and the verb route does not convert it to a declared type.
    timeout: Option<String>,
}

impl Wait {
    fn timeout(&self) -> Result<Duration, Failure> {
        let Some(text) = self.timeout.as_deref() else { return Ok(DEFAULT_WAIT) };
        let seconds: u64 = text.parse().map_err(|_| Failure::Refused(format!("timeout: `{text}` is not a number of seconds")))?;
        Ok(Duration::from_secs(seconds).min(LONGEST_WAIT))
    }
}

pub(super) struct WaitConvoys {
    pub(super) commands: Arc<dyn ConvoyCommands>,
}

/// One named convoy, as last read: its record's name and what it has come to, or why it does not
/// read. Its question's message is its address, or none while that message does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Watched {
    address: Address,
    record: Option<String>,
    state: Result<ChildState, String>,
}

impl Watched {
    /// What it shows a caller: a question whose message does not exist yet is not shown, so its
    /// coming is no change until it can be answered.
    fn shown(&self) -> Result<ChildState, String> {
        self.state.clone().map(|mut state| {
            state.question = state.question.or(state.judged.take()).filter(|question| question.message.is_some());
            state
        })
    }

    fn wants_attention(&self) -> bool {
        self.shown().is_ok_and(|state| state.wants_attention())
    }
}

async fn read(reads: &WaitReads, namespace: &str, address: &Address) -> Watched {
    let found = ConvoyName::of(address).lookup(reads.convoys.as_ref(), namespace).await;
    let (record, state) = match found {
        Ok(Some(convoy)) => {
            let state = match ChildState::of(&convoy.object) {
                Ok(mut state) => match state.question.as_mut().or(state.judged.as_mut()) {
                    Some(question) => match reads.questions.address(namespace, &convoy.object, question).await {
                        Ok(message) => {
                            question.message = message.map(|message| message.to_string());
                            Ok(state)
                        }
                        Err(error) => Err(format!("the message its question waits in does not read: {error}")),
                    },
                    None => Ok(state),
                },
                Err(error) => Err(error),
            };
            (Some(convoy.object.metadata.name.clone()), state)
        }
        Ok(None) => (None, Err(format!("no convoy at `{address}`"))),
        Err(error) => (None, Err(error)),
    };
    Watched { address: address.clone(), record, state }
}

/// The next change a wait follows, before `deadline`: a convoy's, by its record name (none when
/// changes were missed, so any may have changed), or a question's message, which any convoy may
/// wait on. `None` at the deadline or when the convoys' changes end.
async fn next_change(
    deadline: tokio::time::Instant,
    changes: &mut futures::stream::BoxStream<'static, Result<String, flotilla_resources::ResourceError>>,
    messages: &mut Option<tokio::sync::broadcast::Receiver<()>>,
) -> Option<Option<String>> {
    let message = async {
        match messages.as_mut() {
            // A lagged receiver missed signals, which is a signal too.
            Some(messages) => match messages.recv().await {
                Ok(()) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => std::future::pending().await,
            },
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        changed = tokio::time::timeout_at(deadline, changes.next()) => match changed {
            Err(_) | Ok(None) => None,
            Ok(Some(Ok(name))) => Some(Some(name)),
            Ok(Some(Err(_))) => Some(None),
        },
        () = message => Some(None),
    }
}

#[async_trait]
impl NativeVerb for WaitConvoys {
    type Params = Wait;

    async fn run(&self, call: Call<'_>, params: &Wait) -> Result<Option<Value>, Failure> {
        let timeout = params.timeout()?;
        let reads = self.commands.wait_reads().await.map_err(Failure::Failed)?;
        let namespace = call
            .subjects
            .iter()
            .find_map(|subject| subject.row.get("metadata.namespace").and_then(Value::as_str))
            .or_else(|| call.caller.crew.as_ref().map(|crew| crew.namespace.as_str()))
            .ok_or_else(|| Failure::Failed("the convoys' namespace is not known".into()))?
            .to_owned();
        let deadline = tokio::time::Instant::now() + timeout;
        // Followed from before the first read, so no change between them is missed.
        let mut changes = reads.convoys.changed_names(&namespace).await.map_err(|error| Failure::Failed(error.to_string()))?;
        let mut messages = reads.questions.changes();
        let mut watched = Vec::new();
        for subject in call.subjects {
            watched.push(read(&reads, &namespace, &subject.address).await);
        }
        let shown = |watched: &[Watched]| watched.iter().map(Watched::shown).collect::<Vec<_>>();
        let first = shown(&watched);
        while !watched.iter().any(Watched::wants_attention) && shown(&watched) == first {
            let Some(changed) = next_change(deadline, &mut changes, &mut messages).await else { break };
            for one in watched.iter_mut() {
                if changed.is_none() || one.record.is_none() || one.record == changed {
                    *one = read(&reads, &namespace, &one.address).await;
                }
            }
        }
        let mut answers = Vec::new();
        for one in &watched {
            answers.push(answer(&reads, &namespace, one).await);
        }
        Ok(Some(json!({ "convoys": answers })))
    }
}

/// One convoy's answer: its phase, question, refusal and report, or why it does not read.
async fn answer(reads: &WaitReads, namespace: &str, watched: &Watched) -> Value {
    let state = match &watched.state {
        Ok(state) => state,
        Err(error) => return json!({ "convoy": watched.address.to_string(), "error": error }),
    };
    let report = match &state.report {
        Some(report) => match report_text(reads.artifacts.as_ref(), reads.bodies.as_ref(), namespace, report, REPORT_INLINE_LIMIT).await {
            Ok(text) => serde_json::to_value(text).unwrap_or(Value::Null),
            Err(error) => json!({ "artifact": format!("artifact/{}", report.artifact), "error": error }),
        },
        None => Value::Null,
    };
    let judged = state.judged.as_ref().filter(|stall| stall.message.is_some());
    let question = state.question.as_ref().or(judged);
    let mut fields = BTreeMap::from([
        ("convoy", json!(watched.address.to_string())),
        ("phase", serde_json::to_value(state.phase).unwrap_or(Value::Null)),
        ("question", serde_json::to_value(question).unwrap_or(Value::Null)),
        ("refusal", json!(state.refusal)),
        ("report", report),
    ]);
    if state.ended {
        fields.insert("message", json!(state.message));
    }
    json!(fields)
}
