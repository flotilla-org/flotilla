//! Which vessels' agents answer this daemon, and telling a person of one that has not for a while.
//! A crew runs on while its vessel's agent link is down, but nothing keeps its credentials, its
//! checks or its terminal up, and the crew cannot see why (flotilla-org/flotilla#5522).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, MutexGuard, PoisonError},
};

use chrono::{DateTime, Utc};
use flotilla_resources::{
    attentions::{Attention, Attentions, Fact, Sender, Subject},
    convoy_reads,
    lifecycle_reads::LifecycleReads,
    vessel_reads,
};

/// How long a vessel's agent goes without answering before a person is told. A link that drops is
/// usually back within a minute or two: its supervisor and the retried look both reconnect.
pub(super) const TOLD_AFTER: chrono::Duration = chrono::Duration::minutes(10);

/// The agent of an environment, or of one vessel in an SSH host's, whose vessels each have one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AgentOf {
    environment: String,
    vessel: Option<String>,
}

#[derive(Clone, Debug)]
enum Link {
    Up,
    /// Every look from `since` to `last` failed, the last for `reason`.
    Down {
        since: DateTime<Utc>,
        last: DateTime<Utc>,
        reason: String,
    },
}

/// How each vessel agent last looked at answered: what this process saw, so a restart counts anew.
#[derive(Default)]
pub(super) struct AgentLinks {
    links: Mutex<BTreeMap<AgentOf, Link>>,
    /// Marked at each look that failed, and as a link comes back up or is forgotten: what
    /// [`tell`](Self::tell) tells may have changed.
    changed: tokio::sync::Notify,
}

impl AgentLinks {
    fn links(&self) -> MutexGuard<'_, BTreeMap<AgentOf, Link>> {
        self.links.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The agent answers: whether it was last seen not to.
    pub(super) fn up(&self, environment: &str, vessel: Option<&str>) -> bool {
        let known = self.links().insert(agent_of(environment, vessel), Link::Up);
        // One not seen before may have been told of by an earlier daemon.
        if !matches!(known, Some(Link::Up)) {
            self.changed.notify_one();
        }
        matches!(known, Some(Link::Down { .. }))
    }

    pub(super) fn down(&self, environment: &str, vessel: Option<&str>, reason: &str) {
        let now = flotilla_resources::clock::now();
        let mut links = self.links();
        let link = links.entry(agent_of(environment, vessel)).or_insert(Link::Up);
        let since = match link {
            Link::Down { since, .. } => *since,
            Link::Up => now,
        };
        *link = Link::Down { since, last: now, reason: reason.to_owned() };
        self.changed.notify_one();
    }

    /// Forgets the agent of an environment, or of a vessel, that is gone.
    pub(super) fn forget(&self, environment: &str, vessel: Option<&str>) {
        self.links().remove(&agent_of(environment, vessel));
        self.changed.notify_one();
    }

    pub(super) fn changed(&self) -> tokio::sync::futures::Notified<'_> {
        self.changed.notified()
    }

    /// Whether `vessel` has an agent of its own that was last seen not to answer.
    pub(super) fn is_down(&self, vessel: &str) -> bool {
        self.links().iter().any(|(agent, link)| agent.vessel.as_deref() == Some(vessel) && matches!(link, Link::Down { .. }))
    }

    /// Why `environment`'s agent did not answer when it was last looked at, if it did not.
    pub(super) fn silent(&self, environment: &str) -> Option<String> {
        match self.links().get(&agent_of(environment, None))? {
            Link::Up => None,
            Link::Down { reason, .. } => Some(reason.clone()),
        }
    }

    /// How `vessel`'s agent in `environment` last answered: its own, else its environment's.
    fn of(&self, environment: &str, vessel: &str) -> Option<Link> {
        let links = self.links();
        links.get(&agent_of(environment, Some(vessel))).or_else(|| links.get(&agent_of(environment, None))).cloned()
    }

    fn any_down(&self) -> bool {
        self.links().values().any(|link| matches!(link, Link::Down { .. }))
    }

    /// Tells a person of each vessel here whose agent has not answered for [`TOLD_AFTER`], once for
    /// each time its link goes down, and withdraws it when the agent answers or the vessel is gone.
    /// One told before this daemon started stands until its agent is looked at.
    pub(super) async fn tell(&self, attentions: &dyn Attentions, reads: &dyn LifecycleReads, namespace: &str) -> Result<(), String> {
        // The role's attentions about vessels are this writer's: one about a host is another's.
        let about_vessels = attentions.open(namespace, Some(Sender::Vessels), None).await?.into_iter().map(|open| open.subject);
        let open: BTreeSet<Subject> = about_vessels.filter(|subject| matches!(subject, Subject::Vessel { .. })).collect();
        if open.is_empty() && !self.any_down() {
            return Ok(());
        }
        let vessels = vessel_reads::of_launches(reads, vessel_reads::listed_launches_here(reads)?, [])?;
        // An SSH host's vessel is torn down with no look that says so.
        self.links().retain(|agent, _| agent.vessel.as_ref().is_none_or(|name| vessels.iter().any(|vessel| vessel.name() == name)));
        let mut standing = BTreeSet::new();
        for vessel in vessels {
            let Some(link) = vessel.environment_name().and_then(|environment| self.of(environment, vessel.name())) else {
                standing.insert(subject_of(&vessel));
                continue;
            };
            let Link::Down { since, last, reason } = link else { continue };
            if convoy_reads::is_over(reads, &vessel.launch.convoy)?.unwrap_or(true) {
                continue;
            }
            let subject = subject_of(&vessel);
            standing.insert(subject.clone());
            // Told once: the reason may differ at each look, and the episode is the same.
            if last - since < TOLD_AFTER || open.contains(&subject) {
                continue;
            }
            let fact = Fact::AgentUnreachable { convoy: vessel.launch.convoy.clone(), vessel: vessel.work().to_owned() };
            let reason = format!(
                "The vessel's agent has not answered since {}: {reason}. Its crew may still be running, but its credentials, checks and \
                 terminal are not kept up until it answers.",
                since.format("%Y-%m-%d %H:%M UTC")
            );
            attentions.raise(namespace, &Attention::new(fact, reason, since)).await?;
        }
        for subject in open.difference(&standing) {
            attentions.clear(namespace, Sender::Vessels, subject).await?;
        }
        Ok(())
    }
}

fn agent_of(environment: &str, vessel: Option<&str>) -> AgentOf {
    AgentOf { environment: environment.to_owned(), vessel: vessel.map(str::to_owned) }
}

fn subject_of(vessel: &vessel_reads::VesselRead) -> Subject {
    Subject::Vessel { convoy: vessel.launch.convoy.clone(), vessel: vessel.work().to_owned() }
}
