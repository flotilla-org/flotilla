//! `convoy.wait` (#4969): what started convoys have come to, for a caller that cannot be pushed a
//! turn, such as an outside harness. It is a bounded long poll over the convoys it names, called
//! again to keep waiting. It answers at once when one of them has ended or asks a question,
//! otherwise when one of them changes, and at its timeout with where they stand. A question counts
//! once the message it waits in exists, and is answered with that message's address, which
//! `message.answer` takes (#5060); until then the question is no change. It follows the convoys'
//! and those messages' changes rather than reading them again on a timer.
//!
//! A convoy's stall notes, which hold its question, are its home's memory and do not replicate
//! (#5089), so a convoy homed elsewhere is waited on at its home, through its front door, and that
//! home's answer is the convoy's. The verb itself runs where the caller connects (`here`), so one
//! wait may name convoys of several homes. While a convoy's home does not answer, the copy
//! replicated here stands in, and its answer says so in `unreached`, since a question asked there
//! does not show in the copy.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_address::Address;
use flotilla_messaging::QuestionStanding;
use flotilla_resources::{Artifact, Convoy, ResourceObject, ResourceProvenance};
use flotilla_store::{kind_ports::KindQueried, ConvoyName};
use flotilla_verbs::{Call, Failure, NativeVerb, Verb};
use futures::{stream::FuturesUnordered, StreamExt};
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

/// Waits for the convoys named, at most `timeout` (default 60 seconds, at most 180), and answers
/// with each one's phase, the unanswered question it asks, why its placement is refused, why it
/// failed, and its kept report inline up to 16 KiB. It answers early when one of them has ended,
/// asks a question or changes. A convoy whose home does not answer is answered from the copy held
/// here, with why in `unreached`.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.wait", subject = "convoy", effect = "read", idempotent, set, here, crew(own, started, supervised))]
pub(super) struct Wait {
    /// How long to wait at most: a duration such as `90s`, `2m` or `1m 30s`, or a plain number of
    /// seconds; 60 seconds unless given. One wait is never longer than 180 seconds: a longer
    /// timeout is cut to that, and the answer's `timeout_cut` says so. Call again to keep waiting.
    // Text, as the CLI sends every parameter and the verb route does not convert it to a declared
    // type.
    timeout: Option<String>,
}

impl Wait {
    /// How long to wait, and what to tell a caller whose timeout was cut to it.
    fn timeout(&self) -> Result<(Duration, Option<String>), Failure> {
        let Some(text) = self.timeout.as_deref() else { return Ok((DEFAULT_WAIT, None)) };
        let asked = match text.parse() {
            Ok(seconds) => Duration::from_secs(seconds),
            Err(_) => humantime::parse_duration(text).map_err(|error| {
                Failure::Refused(format!("timeout: `{text}` is no duration such as `90s` or `2m`, nor a number of seconds: {error}"))
            })?,
        };
        let cut = (asked > LONGEST_WAIT).then(|| {
            format!("asked {text}, cut to {} seconds, the longest one wait waits; call again to keep waiting", LONGEST_WAIT.as_secs())
        });
        Ok((asked.min(LONGEST_WAIT), cut))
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
    /// The other home holding it, where its question is known; none for one homed here.
    home: Option<String>,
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

/// `state` with its question and its judged stall as they stand: each with the address of the
/// message it waits in, or gone once answered.
async fn standing(
    reads: &WaitReads,
    namespace: &str,
    convoy: &ResourceObject<Convoy>,
    mut state: ChildState,
) -> Result<ChildState, String> {
    for asked in [&mut state.question, &mut state.judged] {
        let Some(question) = asked else { continue };
        let standing = reads.questions.standing(namespace, convoy, question).await;
        match standing.map_err(|error| format!("the message its question waits in does not read: {error}"))? {
            QuestionStanding::Waits(message) => question.message = Some(message.to_string()),
            QuestionStanding::Untold => question.message = None,
            QuestionStanding::Answered => *asked = None,
        }
    }
    Ok(state)
}

async fn read(reads: &WaitReads, namespace: &str, address: &Address) -> Watched {
    let found = ConvoyName::of(address).lookup(reads.convoys.as_ref(), namespace).await;
    let (record, home, state) = match found {
        Ok(Some(convoy)) => {
            let state = match ChildState::of(&convoy.object) {
                Ok(state) => standing(reads, namespace, &convoy.object, state).await,
                Err(error) => Err(error),
            };
            let home = match &convoy.provenance {
                ResourceProvenance::Local => None,
                ResourceProvenance::Replica { origin_root, .. } => Some(origin_root.to_string()),
            };
            (Some(convoy.object.metadata.name.clone()), home, state)
        }
        Ok(None) => (None, None, Err(format!("no convoy at `{address}`"))),
        Err(error) => (None, None, Err(error)),
    };
    Watched { address: address.clone(), record, home, state }
}

/// What came of asking a convoy's home about it: the home's answer, or why it gave none.
enum Told {
    Answer(Value),
    Unreached(String),
}

impl Told {
    /// What came of each of `convoys`, asked of one home, which answered `answers`.
    fn each(convoys: Vec<Address>, answers: Result<Vec<Value>, String>) -> Vec<(Address, Self)> {
        let of = |address: &Address| match &answers {
            Ok(answers) => match answers.iter().find(|answer| answer["convoy"] == json!(address.to_string())) {
                Some(answer) => Self::Answer(answer.clone()),
                None => Self::Unreached("its home answered nothing about it".into()),
            },
            Err(reason) => Self::Unreached(reason.clone()),
        };
        convoys.into_iter().map(|address| (address.clone(), of(&address))).collect()
    }
}

/// The convoys of `watched` homed elsewhere, by their home.
fn by_home<'a>(watched: impl IntoIterator<Item = &'a Watched>) -> BTreeMap<String, Vec<Address>> {
    let mut homes: BTreeMap<String, Vec<Address>> = BTreeMap::new();
    for one in watched {
        if let Some(home) = &one.home {
            homes.entry(home.clone()).or_default().push(one.address.clone());
        }
    }
    homes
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
        let (timeout, cut) = params.timeout()?;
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
        let ask = |home: String, convoys: Vec<Address>, timeout: Duration| {
            let (commands, caller, namespace) = (&self.commands, call.caller, &namespace);
            async move {
                let answered = commands.wait_at(caller, &home, namespace, &convoys, timeout).await;
                (convoys, answered)
            }
        };
        let mut asked: FuturesUnordered<_> = by_home(&watched).into_iter().map(|(home, convoys)| ask(home, convoys, timeout)).collect();
        // What came of each convoy asked of its home. While its home is being asked (`asking`), a
        // convoy's changes here end no wait: its home says them.
        let mut told: BTreeMap<Address, Told> = BTreeMap::new();
        let mut asking: BTreeSet<Address> = watched.iter().filter(|one| one.home.is_some()).map(|one| one.address.clone()).collect();
        let first: Vec<_> = watched.iter().map(Watched::shown).collect();
        let mut answered = false;
        while !answered
            && !watched
                .iter()
                .zip(&first)
                .any(|(one, first)| !asking.contains(&one.address) && (one.wants_attention() || one.shown() != *first))
        {
            tokio::select! {
                Some((convoys, answers)) = asked.next(), if !asked.is_empty() => {
                    answered = answers.is_ok();
                    asking.retain(|address| !convoys.contains(address));
                    told.extend(Told::each(convoys, answers));
                }
                changed = next_change(deadline, &mut changes, &mut messages) => {
                    let Some(changed) = changed else { break };
                    for one in watched.iter_mut() {
                        if changed.is_none() || one.record.is_none() || one.record == changed {
                            *one = read(&reads, &namespace, &one.address).await;
                        }
                    }
                }
            }
        }
        // At the deadline every home's answer is due too. Before it, the wait is over.
        if tokio::time::Instant::now() < deadline {
            asked.clear();
        }
        while let Some((convoys, answers)) = asked.next().await {
            told.extend(Told::each(convoys, answers));
        }
        // A home whose wait was cut short says where its convoys stand now.
        let untold = watched.iter().filter(|one| !told.contains_key(&one.address));
        let mut asked: FuturesUnordered<_> =
            by_home(untold).into_iter().map(|(home, convoys)| ask(home, convoys, Duration::ZERO)).collect();
        while let Some((convoys, answers)) = asked.next().await {
            told.extend(Told::each(convoys, answers));
        }
        let mut answers = Vec::new();
        for one in &watched {
            answers.push(match told.remove(&one.address) {
                Some(Told::Answer(answer)) => answer,
                Some(Told::Unreached(reason)) => {
                    let mut answer = answer(&reads, &namespace, one).await;
                    answer["unreached"] = json!(reason);
                    answer
                }
                None => answer(&reads, &namespace, one).await,
            });
        }
        let mut answered = json!({ "convoys": answers });
        if let Some(cut) = cut {
            answered["timeout_cut"] = json!(cut);
        }
        Ok(Some(answered))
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
    if state.phase.is_terminal() {
        fields.insert("message", json!(state.message));
    }
    json!(fields)
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;
    use crate::{children::NoArtifactBodies, engine_home::EngineHome};

    /// Convoys read at `home`, whose crews ask nothing.
    struct Read(EngineHome);

    struct NoQuestions;

    #[async_trait]
    impl QuestionMessages for NoQuestions {
        async fn standing(
            &self,
            _: &str,
            _: &flotilla_resources::ResourceObject<Convoy>,
            question: &crate::children::ChildQuestion,
        ) -> Result<QuestionStanding, String> {
            panic!("no crew asks: {question:?}")
        }

        fn changes(&self) -> Option<tokio::sync::broadcast::Receiver<()>> {
            None
        }
    }

    #[async_trait]
    impl ConvoyCommands for Read {
        async fn run(
            &self,
            _: &flotilla_protocol::CommandCaller,
            action: flotilla_protocol::CommandAction,
        ) -> Result<flotilla_protocol::CommandValue, String> {
            Err(format!("a wait runs no command: {action:?}"))
        }

        async fn wait_reads(&self) -> Result<WaitReads, String> {
            let reads = self.0.surface();
            Ok(WaitReads {
                convoys: reads.queried(),
                artifacts: reads.queried(),
                bodies: Arc::new(NoArtifactBodies),
                questions: Arc::new(NoQuestions),
            })
        }
    }

    // Behaviour (#5152): an answer that says a convoy Failed says why, though its end is not
    // recorded yet. A convoy is Failed from its work's failure on, and its controller, which runs
    // nowhere here, ends it afterwards, so a wait may answer between the two.
    #[tokio::test(start_paused = true)]
    async fn a_failed_convoy_says_why_before_its_end_is_recorded() {
        let home = EngineHome::open("flotilla", "test-host");
        let spec = flotilla_resources::ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
        let launch = home.admit("failing", spec, flotilla_engine_convoys_testkit::single_agent("coder")).await;
        home.engine().fail_seat(&home.view(&launch).await, "work", "coder", "alice", "cannot reach the forge").await.expect("failed");
        assert!(home.view(&launch).await.status.is_some_and(|status| status.finished_at.is_none()), "its end is not recorded");
        let address = Address::root(flotilla_address::Kind::Convoy, &launch).expect("the convoy's address");
        let row = serde_json::from_value(json!({ "metadata.namespace": "flotilla" })).expect("a row");
        let caller = flotilla_protocol::CommandCaller {
            principal_ref: flotilla_protocol::PrincipalRef::implicit_for_namespace("flotilla"),
            process: None,
            crew: None,
            host: None,
            via: None,
        };
        let call = Call { caller: &caller, subjects: &[flotilla_verbs::Subject { address, row }], invocation: "wait" };
        let wait = WaitConvoys { commands: Arc::new(Read(home)) };
        let answered = wait.run(call, &Wait { timeout: Some("1s".into()) }).await.expect("an answer").expect("a value");
        let answer = &answered["convoys"][0];
        assert_eq!(answer["phase"], json!("Failed"), "{answer}");
        assert!(answer["message"].as_str().unwrap_or_default().contains("cannot reach the forge"), "{answer}");
    }

    // Behaviour (#5152): a timeout says the same as plain seconds and as a duration; a wait is
    // that long up to the longest, and says it was cut exactly when more was asked.
    // Generator: seconds across the longest wait, so its boundary and its neighbours are drawn,
    // written plain, in seconds, or in minutes and seconds.
    #[hegel::test]
    fn a_timeout_is_kept_or_cut_and_said(tc: hegel::TestCase) {
        let longest = LONGEST_WAIT.as_secs();
        let seconds = match tc.draw(gs::booleans()) {
            true => longest - 1 + tc.draw(gs::integers::<u64>().max_value(2)),
            false => tc.draw(gs::integers::<u64>().max_value(2 * longest)),
        };
        for text in [seconds.to_string(), format!("{seconds}s"), format!("{}m {}s", seconds / 60, seconds % 60)] {
            let (waits, cut) = Wait { timeout: Some(text.clone()) }.timeout().unwrap_or_else(|_| panic!("`{text}` is a timeout"));
            assert_eq!(waits.as_secs(), seconds.min(longest), "{text}");
            assert_eq!(cut.is_some(), seconds > longest, "{text}: {cut:?}");
        }
    }
}
