//! What became of a convoy another seat started (#4969): its phase, the question it asks, why its
//! placement is refused, and its kept report, read the same way for the turn its starting seat is
//! pushed and for `convoy.wait`, which an outside harness polls instead.
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flotilla_messaging::QuestionStanding;
use flotilla_resources::{
    convoy_reads::ConvoyRead,
    promises::{artifact_reference_name, PromiseKind, PromiseState},
    Artifact, ConvoyPhase, ResourceError, StallCause, StallEvidenceSource, StallRung, StallSupervisor, StalledCondition,
};
use flotilla_store::kind_ports::KindKeyed;
use serde::Serialize;

use crate::convoy::failed_work_reason;

/// The most of a report's text a turn or a wait carries inline (#4969); the rest is read from its
/// artifact.
pub const REPORT_INLINE_LIMIT: usize = 16 * 1024;

/// An artifact's body by its digest, read where its bytes are held.
#[async_trait]
pub trait ArtifactBodies: Send + Sync {
    /// The bytes stored at `digest`; none when no store reached holds them.
    async fn bytes(&self, digest: &str) -> Result<Option<Vec<u8>>, String>;
}

/// No artifact body is held: a home without a blob store.
pub struct NoArtifactBodies;

#[async_trait]
impl ArtifactBodies for NoArtifactBodies {
    async fn bytes(&self, _digest: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
}

/// The seat that started a convoy, as its `started_by` names it: a role of a convoy record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartingSeat {
    pub convoy: String,
    pub role: String,
}

/// The seat whose session started `convoy`, when one did: a person's or an ensure's start names
/// none.
pub fn starting_seat(convoy: &ConvoyRead) -> Option<StartingSeat> {
    let starter = convoy.launch.started_by.as_ref()?;
    let session: flotilla_address::Address = starter.session.parse().ok()?;
    let parent = session.get(flotilla_address::Kind::Convoy)?;
    let role = session.get(flotilla_address::Kind::Role)?;
    // A convoy never reports to itself.
    (parent != convoy.name()).then(|| StartingSeat { convoy: parent.to_owned(), role: role.to_owned() })
}

/// Who is told what becomes of a convoy they started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Starter {
    /// A crew member, told as its next turn.
    Seat(StartingSeat),
    /// A session flotilla did not start, by its address, which reads its inbox with `session.wait`
    /// (#5459).
    Session(flotilla_address::Address),
}

/// Who started `convoy`: [`starting_seat`], or a session flotilla did not start.
pub fn starter(convoy: &ConvoyRead) -> Option<Starter> {
    if let Some(seat) = starting_seat(convoy) {
        return Some(Starter::Seat(seat));
    }
    let session: flotilla_address::Address = convoy.launch.started_by.as_ref()?.session.parse().ok()?;
    flotilla_resources::outside_session(&session).is_some().then_some(Starter::Session(session))
}

/// What a started convoy has come to, as its record says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildState {
    /// The convoy's address, as its start answered it: `project:<project>/convoy:<role>`.
    pub convoy: String,
    /// What the starter calls it: its title, else what it is a launch of.
    pub called: String,
    pub phase: ConvoyPhase,
    /// It has ended and its end is recorded.
    pub ended: bool,
    /// Why it failed or ended, when its status says.
    pub message: Option<String>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The oldest question its crew asks, by stalling.
    pub question: Option<ChildQuestion>,
    /// Every question its crew asks, oldest first.
    pub questions: Vec<ChildQuestion>,
    /// The oldest stall judged of a crew that declared none, once it waits on a person.
    pub judged: Option<ChildQuestion>,
    /// Why its vessels cannot be placed, while they wait for capacity.
    pub refusal: Option<String>,
    /// Its kept report.
    pub report: Option<KeptReport>,
}

/// A question a started convoy's crew asks: the stall it declared, or one judged of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChildQuestion {
    /// The asking seat, `<vessel>/<role>`.
    pub seat: String,
    pub text: String,
    #[serde(skip)]
    pub began_at: DateTime<Utc>,
    /// The message the question waits in, which `message.answer` answers. Its record name as the
    /// stall recorded the escalation, none for a stall told to a person by the stall-judge;
    /// `convoy.wait` answers it as the message's address (#5060).
    pub message: Option<String>,
    /// The asking seat's role.
    #[serde(skip)]
    pub role: String,
    /// The supervising seat the question was escalated to, when it reached one.
    #[serde(skip)]
    pub supervisor: Option<StallSupervisor>,
}

/// Where a started convoy's question waits to be answered (#5060): the message a person or a
/// supervising seat answers with `message.answer`.
#[async_trait]
pub trait QuestionMessages: Send + Sync {
    /// Where `question` of `convoy` stands: waiting in the escalation the stall recorded, or in
    /// the stall-judge's message about the asking seat; answered (#5152); or in no message this
    /// home's replica holds.
    async fn standing(&self, namespace: &str, convoy: &ConvoyRead, question: &ChildQuestion) -> Result<QuestionStanding, String>;

    /// A signal when such a message may have come or gone without its convoy changing; none when
    /// the convoy's own changes say so.
    fn changes(&self) -> Option<tokio::sync::broadcast::Receiver<()>>;
}

/// A kept `report` promise: the artifact the seat put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptReport {
    /// The artifact's record name.
    pub artifact: String,
}

/// A report's text, inline up to [`REPORT_INLINE_LIMIT`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReportText {
    /// The reference `flotilla artifact get` reads the whole report by: `artifact/<name>`.
    pub artifact: String,
    pub text: String,
    pub truncated: bool,
}

impl ChildState {
    /// What `convoy`'s record says it has come to.
    pub fn of(convoy: &ConvoyRead) -> Result<Self, String> {
        // Its address as its start answered it: its role in its project.
        let address = flotilla_address::Address::project(&convoy.launch.project)
            .and_then(|project| project.child(flotilla_address::Kind::Convoy, convoy.role()))
            .map_err(|error| format!("convoy `{}`: {error}", convoy.name()))?;
        let title = convoy.launch.title.clone().filter(|title| !title.trim().is_empty());
        let called = title.unwrap_or_else(|| convoy.role().to_owned());
        let (phase, finished_at) = (convoy.phase, convoy.finished_at());
        let asked = |waits: fn(&StalledCondition) -> bool| {
            let mut asked: Vec<_> = convoy
                .stalls()
                .filter(|stall| waits(stall))
                .filter_map(|stall| {
                    let (work, role) = stall.seat()?;
                    let text = convoy.stall_report(stall).map_or_else(|| stall.evidence.clone(), str::to_owned);
                    let message = stall.supervision_message.as_ref().map(|message| message.name.clone());
                    Some(ChildQuestion {
                        seat: format!("{work}/{role}"),
                        text,
                        began_at: stall.began_at,
                        message,
                        role: role.to_owned(),
                        supervisor: stall.supervisor.clone(),
                    })
                })
                .collect();
            asked.sort_by_key(|question| question.began_at);
            asked
        };
        let questions = asked(|stall| stall.source == StallEvidenceSource::Crew);
        let judged =
            asked(|stall| stall.source != StallEvidenceSource::Crew && stall.rung == StallRung::Operator && stall.supervision_exhausted);
        let refusal = convoy.stalls().find(|stall| stall.cause == Some(StallCause::Capacity)).map(|stall| stall.evidence.clone());
        let report = convoy.promises().find_map(|promise| {
            let kept = promise.kind == PromiseKind::Report && promise.state == PromiseState::Kept;
            let submission = promise.submissions.last().filter(|_| kept)?;
            Some(KeptReport { artifact: artifact_reference_name(&submission.reference).to_owned() })
        });
        Ok(Self {
            convoy: address.to_string(),
            called,
            phase,
            ended: convoy.launch.ended.is_some(),
            // Its end records why it failed, a moment after its work's failure shows it Failed.
            message: convoy
                .message()
                .map(str::to_owned)
                .or_else(|| (phase == ConvoyPhase::Failed && convoy.launch.ended.is_none()).then(|| failed_work_reason(convoy))),
            finished_at,
            question: questions.first().cloned(),
            questions,
            judged: judged.into_iter().next(),
            refusal,
            report,
        })
    }

    /// Whether the starter's attention is wanted: it ended, or asks a question.
    pub fn wants_attention(&self) -> bool {
        self.ended || self.question.is_some()
    }
}

/// `report`'s text, read from its artifact in `namespace`: inline up to `limit` bytes, cut at a
/// character boundary. The artifact's record is read here or, replicated from another home, as
/// that home's copy. `Err` says why it could not be read.
pub async fn report_text(
    artifacts: &dyn KindKeyed<Artifact>,
    bodies: &dyn ArtifactBodies,
    namespace: &str,
    report: &KeptReport,
    limit: usize,
) -> Result<ReportText, String> {
    let reference = format!("artifact/{}", report.artifact);
    let artifact = match artifacts.get_read(namespace, &report.artifact).await {
        Ok(artifact) => artifact.object,
        // Absence here says nothing of the homes this one holds no copies of.
        Err(ResourceError::NotFound { .. }) => return Err(format!("report {reference} has no record here, nor a copy of another home's")),
        Err(error) => return Err(format!("report {reference}: {error}")),
    };
    let read = bodies.bytes(&artifact.spec.digest).await.map_err(|error| format!("report {reference}'s body was not read: {error}"))?;
    let bytes = read.ok_or_else(|| format!("report {reference}'s body is not held here"))?;
    let (text, truncated) = inline(&bytes, limit);
    Ok(ReportText { artifact: reference, text, truncated })
}

/// `bytes` as text, at most `limit` bytes of it, cut at a character boundary, and whether it was
/// cut.
pub fn inline(bytes: &[u8], limit: usize) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    if text.len() <= limit {
        return (text.into_owned(), false);
    }
    let end = (0..=limit).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0);
    (text[..end].to_owned(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[hegel::test]
    fn inline_text_is_a_prefix_within_the_limit(tc: hegel::TestCase) {
        let text: String = tc.draw(hegel::generators::text());
        // The limit lands near the text's own length, so the boundary is drawn.
        let slack: usize = tc.draw(hegel::generators::integers::<usize>().max_value(4));
        let limit = (text.len() + 2).saturating_sub(slack);
        let (inlined, truncated) = inline(text.as_bytes(), limit);
        assert!(inlined.len() <= limit || !truncated);
        assert!(text.starts_with(&inlined), "{inlined:?} is not a prefix of {text:?}");
        assert_eq!(truncated, text.len() > limit);
        if !truncated {
            assert_eq!(inlined, text);
        }
    }
}
