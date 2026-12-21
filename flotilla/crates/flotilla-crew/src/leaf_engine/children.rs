//! A started convoy's result or question, pushed to the seat that started it as that seat's next
//! turn (#4969). The stall judge takes this step for each convoy it judges, so it follows the
//! convoys' changes and runs no loop of its own: a convoy that ends or asks is judged, and the
//! turn it owes its starter is delivered once, keyed by what it is about and when that began.
use std::collections::HashSet;

use chrono::{DateTime, Utc};
use flotilla_resources::{Convoy, ConvoyPhase, ResourceObject, ResourceProvenance};
use flotilla_store::off_frame;

use super::wake::ReconcilerWake;
use super::{CrewTurnIntent, Party};
use crate::children::{report_text, starting_seat, ChildState, StartingSeat, REPORT_INLINE_LIMIT};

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

/// What the starter is told, and the key it is told under.
struct News {
    source: String,
    revision: String,
    headline: String,
}

/// The turn `child` owes its starter now, if any: its end, else the oldest question it asks.
fn news(child: &ChildState, name: &str) -> Option<News> {
    let called = &child.called;
    if child.ended {
        let headline = match child.phase {
            ConvoyPhase::Landed if child.report.is_some() => format!("Child {called} landed: report follows"),
            ConvoyPhase::Landed => format!("Child {called} landed"),
            ConvoyPhase::Failed => format!("Child {called} failed"),
            ConvoyPhase::Abandoned => format!("Child {called} was abandoned"),
            _ => format!("Child {called} ended"),
        };
        let revision = child.finished_at.map(|at| at.timestamp_micros().to_string())?;
        return Some(News { source: format!("child-ended:{name}"), revision, headline });
    }
    let question = child.question.as_ref()?;
    Some(News {
        source: format!("child-question:{name}:{}", question.seat),
        revision: question.began_at.timestamp_micros().to_string(),
        headline: format!("Child {called} asks: {}", first_line(&question.text)),
    })
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("(no question text)")
}

impl ReconcilerWake {
    /// Tells each started convoy's starter what the convoy came to, for every convoy held here in
    /// `convoys`, the pass's own reading of them: the judge's convoys are those its rows follow,
    /// and an ended launch is no longer among them. A failed delivery has the namespace judged
    /// again then.
    pub(super) async fn tell_starters(
        &self,
        namespace: &str,
        now: DateTime<Utc>,
        convoys: &flotilla_resources::ReadResourceList<Convoy>,
        waits: &std::sync::Mutex<super::schedule::Waits>,
    ) {
        let held = |convoy: &&flotilla_resources::ReadResourceObject<Convoy>| convoy.provenance == ResourceProvenance::Local;
        // A convoy no longer held here has nothing more to tell its starter.
        let names: HashSet<&str> = convoys.items.iter().filter(held).map(|convoy| convoy.object.metadata.name.as_str()).collect();
        self.subscriptions
            .inner
            .children_told
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|told| told.namespace != namespace || names.contains(told.child.as_str()));
        for child in convoys.items.iter().filter(held) {
            let Some(seat) = starting_seat(&child.object) else { continue };
            let parent = convoys.items.iter().find(|parent| parent.object.metadata.name == seat.convoy);
            let parent = parent.map(|parent| (&seat, &parent.object));
            if let Some(retry) = off_frame(|| self.tell_starter(namespace, now, &child.object, parent)).await {
                waits.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).due(retry);
            }
        }
    }

    /// Tells the seat that started `child` what became of it, when it ended or asks a question
    /// the seat has not been told: `parent` is the starting convoy, as the judge's replica view
    /// reads it. A failed delivery is retried at the instant returned.
    async fn tell_starter(
        &self,
        namespace: &str,
        now: DateTime<Utc>,
        child: &ResourceObject<Convoy>,
        parent: Option<(&StartingSeat, &ResourceObject<Convoy>)>,
    ) -> Option<DateTime<Utc>> {
        let (seat, parent) = parent?;
        let state = match ChildState::of(child) {
            Ok(state) => state,
            Err(error) => {
                tracing::debug!(namespace, convoy = %child.metadata.name, %error, "a started convoy's state does not read");
                return None;
            }
        };
        let news = news(&state, &child.metadata.name)?;
        let told = Told {
            namespace: namespace.to_owned(),
            child: child.metadata.name.clone(),
            source: news.source.clone(),
            revision: news.revision.clone(),
        };
        if self.subscriptions.inner.children_told.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains(&told) {
            return None;
        }
        // The starting seat's vessel in its convoy; a seat no longer crewed is told at its role.
        let vessel = parent
            .status
            .iter()
            .flat_map(|status| &status.crew_work)
            .find(|(_, crew)| crew.contains_key(&seat.role))
            .map(|(vessel, _)| vessel.clone())
            .unwrap_or_default();
        let brief = self.child_brief(namespace, &state, &news).await;
        let request = super::stalls::convoy_reference(child).map(|reference| {
            CrewTurnIntent::builder()
                .receiver(Party::Seat {
                    project: parent.spec.project_ref.clone(),
                    convoy: parent.metadata.name.clone(),
                    role: seat.role.clone(),
                })
                .namespace(namespace.to_owned())
                .convoy(parent.metadata.name.clone())
                .source(news.source.clone())
                .vessel(vessel)
                .role(seat.role.clone())
                .brief(brief)
                .subject_revision(news.revision.clone())
                .sender(Party::fleet(STARTED_CONVOYS_SENDER))
                .references(vec![reference])
                .build()
        });
        let delivered = match request {
            Ok(request) => self.subscriptions.deliver(&request).await,
            Err(error) => Err(error),
        };
        match delivered {
            Ok(_) => {
                self.subscriptions.inner.children_told.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(told);
                None
            }
            Err(error) => {
                tracing::warn!(namespace, convoy = %child.metadata.name, starter = %parent.metadata.name, role = %seat.role, %error,
                    "a started convoy's news did not reach its starter; retrying");
                Some(now + super::schedule::RETRY_AFTER)
            }
        }
    }

    /// The turn's text: the headline, the child's address and state, then its question or report.
    async fn child_brief(&self, namespace: &str, state: &ChildState, news: &News) -> String {
        let mut brief = format!("{}\n\nConvoy: {} ({:?})\n", news.headline, state.convoy, state.phase);
        if state.ended {
            if let Some(message) = state.message.as_deref().filter(|message| !message.trim().is_empty()) {
                brief.push_str(&format!("Why: {message}\n"));
            }
            if let Some(report) = &state.report {
                let bodies = self.subscriptions.inner.artifact_bodies.lock().await.clone();
                let read =
                    report_text(self.subscriptions.inner.reads.artifacts.as_ref(), bodies.as_ref(), namespace, report, REPORT_INLINE_LIMIT)
                        .await;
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
        } else if let Some(question) = &state.question {
            brief.push_str(&format!("Seat: {}\n\n{}\n", question.seat, question.text));
            let role = question.seat.rsplit_once('/').map_or(question.seat.as_str(), |(_, role)| role);
            brief.push_str(&format!(
                "\nAnswer with `flotilla verb run convoy.resume --subject {} --role {role} --prompt '<answer>'`: it reaches the child as its next turn.\n",
                state.convoy
            ));
        }
        brief
    }
}
