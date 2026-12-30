//! A started convoy's result, question or refused placement, sent to who started it: a seat's as its
//! next turn (#4969), a session's flotilla did not start as a message it reads with `session.wait`
//! (#5459). The stall judge takes this step for each convoy it judges, so it follows the
//! convoys' changes and runs no loop of its own: a convoy that ends or asks is judged, and the
//! turn it owes its starter is delivered once, keyed by what it is about and when that began. A
//! crew's declaration asks a session itself, before the stall is noted, so a restart loses neither.
//!
//! A question goes to a session as the asking crew's, expecting a reply. A person hears it too unless
//! the session was listening: see [`super::LeafSubscriptionTable::session_has_it`].
use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};
use flotilla_address::Address;
use flotilla_messaging::{AskedSession, SessionQuestion};
use flotilla_resources::{
    child_ended_source,
    convoy_reads::{self, ConvoyRead},
    ConvoyPhase, TerminalAttention,
};
use flotilla_store::off_frame;
use sha2::{Digest, Sha256};

use super::{
    schedule::{StallSchedule, Waits},
    wake::ReconcilerWake,
};
use super::{CrewTurnIntent, Party};
use crate::children::{report_text, starter, ChildQuestion, ChildState, Starter, StartingSeat, REPORT_INLINE_LIMIT};

/// The fleet role a started convoy's news is sent as.
pub(super) const STARTED_CONVOYS_SENDER: &str = "started-convoys";

/// One turn a started convoy owes its starter: what it is about, and the instant that began.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Told {
    pub(super) namespace: String,
    pub(super) child: String,
    source: String,
    revision: String,
}

impl Told {
    /// That the question seat `<vessel>/<role>` of launch `child` asks since `began_at` was told.
    pub(super) fn question(namespace: &str, child: &str, seat: &str, began_at: DateTime<Utc>) -> Self {
        Self {
            namespace: namespace.to_owned(),
            child: child.to_owned(),
            source: question_source(child, seat),
            revision: began_at.timestamp_micros().to_string(),
        }
    }
}

/// A question asked of the session that started the convoy, as its home last heard of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Asked {
    /// When the stall it is began.
    pub(super) began_at: DateTime<Utc>,
    /// When the session was asked.
    pub(super) at: DateTime<Utc>,
    /// Its message, in the session's inbox; none when the session could not be asked.
    pub(super) message: Option<Address>,
}

/// How long a question a session was handed waits for it to be taken before a person hears it too.
const TAKING: chrono::Duration = super::stalls::RESUMED_TURN_GRACE;

/// What the starter is told, and the key it is told under.
struct News<'a> {
    source: String,
    revision: String,
    headline: String,
    question: Option<&'a ChildQuestion>,
    /// Why the child is not placed yet, when this says so.
    refusal: Option<&'a str>,
}

fn question_source(name: &str, seat: &str) -> String {
    format!("child-question:{name}:{seat}")
}

/// The turns `child` owes its starter now: its end; else the oldest question it asks, or each for a
/// session, and why it is not placed yet.
fn news<'a>(child: &'a ChildState, name: &str, to: &To<'_>) -> Vec<News<'a>> {
    let session = matches!(to, To::Session(_));
    let called = format!("{} {}", if session { "Convoy" } else { "Child" }, child.called);
    if child.ended {
        let headline = match child.phase {
            ConvoyPhase::Landed if child.report.is_some() => format!("{called} landed: report follows"),
            ConvoyPhase::Landed => format!("{called} landed"),
            ConvoyPhase::Failed => format!("{called} failed"),
            ConvoyPhase::Abandoned => format!("{called} was abandoned"),
            _ => format!("{called} ended"),
        };
        let revision = child.finished_at.map(|at| at.timestamp_micros().to_string());
        let ended = revision.map(|revision| News { source: child_ended_source(name), revision, headline, question: None, refusal: None });
        return ended.into_iter().collect();
    }
    let questions = child.questions.iter().take(if session { usize::MAX } else { 1 }).map(|question| News {
        source: question_source(name, &question.seat),
        revision: question.began_at.timestamp_micros().to_string(),
        headline: format!("{called} asks: {}", first_line(&question.text)),
        question: Some(question),
        refusal: None,
    });
    // One per reason, each a line: a refusal that comes back for the same reason names the same message.
    let refusals = child.refusal.iter().flat_map(|reasons| reasons.lines()).map(|reason| News {
        source: format!("child-refused:{name}"),
        revision: hex::encode(&Sha256::digest(reason.as_bytes())[..16]),
        headline: format!("{called} can't be placed yet: {}", first_line(reason)),
        question: None,
        refusal: Some(reason),
    });
    questions.chain(refusals).collect()
}

/// Who `child`'s news goes to, as this pass reads them.
pub(super) enum To<'a> {
    Seat(&'a StartingSeat, &'a ConvoyRead),
    Session(&'a Address),
}

impl To<'_> {
    fn party(&self) -> Party {
        match self {
            Self::Seat(seat, parent) => {
                Party::Seat { project: parent.launch.project.clone(), convoy: parent.name().to_owned(), role: seat.role.clone() }
            }
            Self::Session(session) => Party::Session((*session).clone()),
        }
    }
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("(no question text)")
}

impl ReconcilerWake {
    /// Notes that local convoy `name` left the judge's view: a launch retires once it has ended
    /// and nothing holds it, and a retired launch is in no listing. It is read by name, which a
    /// retired launch still answers with how it ended; an ended one that names its starter is kept
    /// for the passes to tell, and one is due now. So a child that ends and retires before a pass
    /// reads it ended is told all the same.
    pub(super) async fn heard_gone(&self, namespace: &str, name: &str, now: DateTime<Utc>, schedule: &mut StallSchedule) {
        let reads = Arc::clone(&self.subscriptions.inner.lifecycle_reads);
        let launch = name.to_owned();
        let read = tokio::task::spawn_blocking(flotilla_store::load_metrics::carry(move || {
            let home = reads.convoys()?.home().to_owned();
            Ok::<_, String>(convoy_reads::named(reads.as_ref(), &launch, Some(&home))?.convoys.pop())
        }))
        .await
        .map_err(|error| error.to_string())
        .and_then(|read| read);
        let child = match read {
            Ok(Some(read)) => read,
            Ok(None) => return,
            Err(error) => {
                tracing::warn!(namespace, convoy = name, %error, "a convoy that left the view does not read by name");
                return;
            }
        };
        if starter(&child).is_none() || !child.is_over() {
            return;
        }
        self.subscriptions
            .inner
            .retired_children
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert((namespace.to_owned(), name.to_owned()), child);
        let mut due = Waits::default();
        due.due(now);
        schedule.namespace_waits(due);
    }

    /// Tells each started convoy's starter what the convoy came to, for every convoy held here:
    /// `convoys`, the judge's own, and the retired launches [`Self::heard_gone`] kept, each told
    /// once and then let go. A starter is read from `available`, the pass's listing of every
    /// home's convoys, or else from `convoys`. A failed delivery has the namespace judged again
    /// then.
    pub(super) async fn tell_starters(
        &self,
        namespace: &str,
        now: DateTime<Utc>,
        convoys: &HashMap<String, Arc<ConvoyRead>>,
        available: &[Arc<ConvoyRead>],
        waits: &std::sync::Mutex<Waits>,
    ) {
        let retired: Vec<ConvoyRead> = (self.subscriptions.inner.retired_children.lock())
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|((ns, _), _)| ns == namespace)
            .map(|(_, child)| child.clone())
            .collect();
        // A convoy no longer held here, nor retired untold, has nothing more to tell its starter.
        self.subscriptions.inner.children_told.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|told| {
            told.namespace != namespace || convoys.contains_key(&told.child) || retired.iter().any(|child| child.name() == told.child)
        });
        (self.subscriptions.inner.session_asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
            .retain(|(ns, child, _), _| ns != namespace || convoys.contains_key(child));
        let parent = |seat: &StartingSeat| {
            available.iter().find(|parent| parent.name() == seat.convoy).or_else(|| convoys.get(&seat.convoy)).map(Arc::as_ref)
        };
        let tell = |child| {
            off_frame(move || async move {
                match starter(child)? {
                    Starter::Seat(seat) => self.subscriptions.tell_starter(namespace, now, child, To::Seat(&seat, parent(&seat)?)).await,
                    Starter::Session(session) => self.subscriptions.tell_starter(namespace, now, child, To::Session(&session)).await,
                }
            })
        };
        for child in convoys.values() {
            if let Some(retry) = tell(child).await {
                waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).due(retry);
            }
        }
        for child in &retired {
            match tell(child).await {
                Some(retry) => waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).due(retry),
                None => {
                    let key = (namespace.to_owned(), child.name().to_owned());
                    self.subscriptions.inner.retired_children.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&key);
                }
            }
        }
    }
}

impl super::LeafSubscriptionTable {
    /// Tells who started `child` what became of it, when it ended, asks a question or cannot be
    /// placed and they have not been told. A starting convoy or session that has ended is not told.
    /// A failed delivery is retried at the instant returned.
    pub(super) async fn tell_starter(&self, namespace: &str, now: DateTime<Utc>, child: &ConvoyRead, to: To<'_>) -> Option<DateTime<Utc>> {
        // An ended seat has no next turn to be told: its convoy is let go, not retried while
        // something still holds its record.
        if matches!(to, To::Seat(_, parent) if parent.is_over()) {
            return None;
        }
        let state = match ChildState::of(child) {
            Ok(state) => state,
            Err(error) => {
                tracing::debug!(namespace, convoy = %child.name(), %error, "a started convoy's state does not read");
                return None;
            }
        };
        let mut retry = None;
        for news in news(&state, child.name(), &to) {
            let told = Told {
                namespace: namespace.to_owned(),
                child: child.name().to_owned(),
                source: news.source.clone(),
                revision: news.revision.clone(),
            };
            if self.inner.children_told.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&told) {
                continue;
            }
            let delivered = off_frame(|| self.deliver_news(namespace, child, &state, &news, &to)).await;
            if let (To::Session(session), Some(question)) = (&to, news.question) {
                let message =
                    delivered.as_ref().ok().and_then(|sent| sent.as_deref()).and_then(|sent| Address::message(session, sent).ok());
                let asked = Asked { began_at: question.began_at, at: now, message };
                let key = (namespace.to_owned(), child.name().to_owned(), question.role.clone());
                self.inner.session_asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(key, asked);
            }
            match delivered {
                Ok(_) => {
                    self.inner.children_told.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(told);
                }
                Err(error) => {
                    tracing::warn!(namespace, convoy = %child.name(), starter = ?to.party(), %error,
                        "a started convoy's news did not reach its starter; retrying");
                    retry = Some(now + super::schedule::RETRY_AFTER);
                }
            }
        }
        retry
    }

    /// Sends `news` of `child` to `to`: its message's record name, or none for a session that has
    /// ended, which nothing reaches.
    async fn deliver_news(
        &self,
        namespace: &str,
        child: &ConvoyRead,
        state: &ChildState,
        news: &News<'_>,
        to: &To<'_>,
    ) -> Result<Option<String>, String> {
        // The starting seat's vessel in its convoy; a seat no longer crewed is told at its role. A
        // session has neither, and the turn is of the convoy it is about.
        let (convoy, vessel, role) = match to {
            To::Seat(seat, parent) => {
                let vessel = parent.crew.iter().find(|(_, crew)| crew.contains_key(&seat.role)).map(|(vessel, _)| vessel.clone());
                (parent.name().to_owned(), vessel.unwrap_or_default(), seat.role.clone())
            }
            To::Session(session) => {
                if self.message_primitives().outside_session(session)?.is_some_and(|session| session.ended) {
                    return Ok(None);
                }
                (child.name().to_owned(), String::new(), String::new())
            }
        };
        let request = CrewTurnIntent::builder()
            .receiver(to.party())
            .namespace(namespace.to_owned())
            .convoy(convoy)
            .source(news.source.clone())
            .vessel(vessel)
            .role(role)
            .brief(self.child_brief(namespace, state, news, to).await)
            .subject_revision(news.revision.clone())
            .references(vec![super::stalls::convoy_reference(child)?]);
        // A crew answers a child's question by resuming the child. A session has the question from
        // the crew that asks, and its reply is that crew's next turn.
        let stall = news.question.filter(|_| matches!(to, To::Session(_))).and_then(|question| {
            let (vessel, role) = question.seat.rsplit_once('/')?;
            Some((role, child.notes.stalls.about(Some((vessel, role)))?))
        });
        let request = match stall {
            Some((role, stall)) => request
                .sender(Party::Seat { project: child.launch.project.clone(), convoy: child.name().to_owned(), role: role.to_owned() })
                .relation(flotilla_resources::MessageRelation::Supervisor)
                .expectation(flotilla_messaging::IntentExpectation::Reply)
                .stall_of(super::stalls::stall_of(child, stall))
                .build(),
            None => request.sender(Party::fleet(STARTED_CONVOYS_SENDER)).build(),
        };
        Ok(Some(self.deliver(&request).await?.message.name))
    }

    /// Whether the question seat role `role` of convoy `child` asks since `began_at` is with the
    /// session that started the convoy, so no person hears it yet, and when that is judged again
    /// (#5459). It is while the session was asked within [`TerminalAttention::DEBOUNCE_FOR`], the
    /// silence a quiet supervisor is given; and past it once the session took the question, or
    /// for [`TAKING`] when a wait of the session's was handed it. An open connection says nothing.
    pub(super) async fn session_has_it(
        &self,
        namespace: &str,
        child: &str,
        role: &str,
        began_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> (bool, Option<DateTime<Utc>>) {
        let key = (namespace.to_owned(), child.to_owned(), role.to_owned());
        let asked = self.inner.session_asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&key).cloned();
        let Some(Asked { at, message: Some(message), .. }) = asked.filter(|asked| asked.began_at == began_at) else {
            return (false, None);
        };
        let primitives = self.message_primitives();
        match primitives.asked_session(&message) {
            Ok(AskedSession::Taken | AskedSession::Answered) => return (true, None),
            Ok(AskedSession::Gone) => return (false, None),
            Ok(AskedSession::Waits | AskedSession::Unheld) => {}
            Err(error) => tracing::warn!(namespace, convoy = child, %message, %error, "a question asked of a session does not read"),
        }
        let (quiet, taking) = (at + TerminalAttention::DEBOUNCE_FOR, at + TAKING);
        if now < quiet {
            return (true, Some(quiet));
        }
        let listening = now < taking && off_frame(|| primitives.listening(&message)).await;
        (listening, listening.then_some(taking))
    }

    /// Notes that the question seat `seat` (`<vessel>/<role>`) of `child` asks since `began_at` was
    /// asked of the session as `question` before this home started.
    pub(super) fn asked_before(&self, namespace: &str, child: &str, seat: &str, began_at: DateTime<Utc>, question: &SessionQuestion) {
        let role = seat.rsplit_once('/').map_or(seat, |(_, role)| role).to_owned();
        let told = Told::question(namespace, child, seat, began_at);
        self.inner.children_told.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(told);
        let asked = Asked { began_at, at: question.asked_at, message: Some(question.message.clone()) };
        let key = (namespace.to_owned(), child.to_owned(), role);
        self.inner.session_asked.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(key, asked);
    }

    /// The turn's text: the headline, the child's address and state, then its question or report.
    async fn child_brief(&self, namespace: &str, state: &ChildState, news: &News<'_>, to: &To<'_>) -> String {
        let mut brief = format!("{}\n\nConvoy: {} ({:?})\n", news.headline, state.convoy, state.phase);
        if state.ended {
            if let Some(message) = state.message.as_deref().filter(|message| !message.trim().is_empty()) {
                brief.push_str(&format!("Why: {message}\n"));
            }
            if let Some(report) = &state.report {
                let bodies = self.inner.artifact_bodies.lock().await.clone();
                let read = report_text(self.inner.reads.artifacts.as_ref(), bodies.as_ref(), namespace, report, REPORT_INLINE_LIMIT).await;
                match read {
                    Ok(report) => {
                        brief.push_str(&format!("Report: {}\n\n{}\n", report.artifact, report.text));
                        if report.truncated {
                            brief.push_str(&format!(
                                "\n[report cut at {} KiB; read it whole with `flotilla artifact get {}`]\n",
                                REPORT_INLINE_LIMIT / 1024,
                                report.artifact
                            ));
                        }
                    }
                    Err(error) => brief.push_str(&format!("Report: artifact/{} ({error})\n", report.artifact)),
                }
            }
        } else if let Some(question) = news.question {
            brief.push_str(&format!("Seat: {}\n\n{}\n", question.seat, question.text));
            // A session answers the message itself, as `session.wait` tells it.
            if matches!(to, To::Seat(..)) {
                brief.push_str(&format!(
                    "\nThe child waits for your answer. To answer it, call the `convoy_resume` tool with subject `{convoy}`, role `{role}` and your answer as `prompt`. \
                     Without that tool, run `flotilla verb run convoy.resume --subject {convoy} --role {role} --prompt '<answer>'`. \
                     Either one answers the child, whose next turn is your answer. Answer once: `convoy_brief_delivered` says that the child has it, \
                     and `convoy_brief_queued` that it is kept and the child is given it as soon as it can take a turn.\n",
                    convoy = state.convoy,
                    role = question.role
                ));
            }
        } else if let Some(refusal) = news.refusal {
            brief.push_str(&format!("Why: {refusal}\nIt starts by itself once there is room.\n"));
        }
        brief
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#5506): each reason a convoy is not placed for is news of its own, the same whether
    // or not another holds with it, so its starter is told each once.
    #[test]
    fn each_reason_a_child_waits_for_is_news_once() {
        let session: Address = "fleet:lab/role:operator".parse().expect("an address");
        let told = |refusal: &str| {
            let child = ChildState {
                convoy: "project:fleet/convoy:child".into(),
                called: "child".into(),
                phase: ConvoyPhase::Active,
                ended: false,
                message: None,
                finished_at: None,
                question: None,
                questions: Vec::new(),
                judged: None,
                refusal: Some(refusal.into()),
                report: None,
            };
            let news = news(&child, "child", &To::Session(&session));
            news.iter().map(|news| (news.revision.clone(), news.refusal.map(str::to_owned))).collect::<Vec<_>>()
        };
        let (full, silent) = (told("feta is full"), told("brie is silent"));
        assert_eq!((full.len(), silent.len()), (1, 1));
        assert_eq!(told("feta is full\nbrie is silent"), [full, silent].concat());
    }
}
