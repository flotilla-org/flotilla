//! Which subjects a crew caller reaches (#4967). A user's caller reaches every subject. A crew
//! reaches a subject only through a grant its verb declares ([`CrewGrant`]):
//!
//! - `own`: its own convoy.
//! - `started`: a convoy its seat started, or one started from such a convoy, to any depth,
//!   followed down each convoy's `started_by` (#4959). The crew's own convoy is not one it started.
//! - `project`: the project its convoy works in.
//! - `supervised`: a convoy or project of the project it currently supervises, as stall
//!   supervision of that project is routed to its seat ([`supervised_project`]).
//! - `inbox`: a message addressed to an inbox its session holds here, its seat or the standing
//!   role it holds, as role routing reads them (#5002).
//!
//! A refusal names why, and the route answers `403 unauthorized` naming the subject. A call
//! forwarded by another host is checked at the host the crew called, and is not checked again at
//! the subject's home. That host need not be its convoy's home (#5078): a crew runs where its
//! vessel is placed, so every record a grant reads is read with the copies of the other homes
//! this host follows, and a convoy it holds no copy of is refused as one not held here. A call
//! this host forwards to a home answers once this host holds what it wrote there, so a convoy the
//! crew just started is held here when it calls next (#5113).
use std::{collections::BTreeSet, sync::Arc};

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_messaging::MessageReceiverSnapshot;
use flotilla_protocol::{CallerCrew, CommandCaller};
use flotilla_resources::{Convoy, Project, ReadResourceObject, StallSupervisor, TerminalSession, CONVOY_LABEL, VESSEL_LABEL};
use flotilla_store::{CascadeDeclarations, ConvoyName};
use flotilla_verbs::{CrewGrant, VerbDeclaration};

use super::invoke::Policy;

/// The crew policy over this daemon's records.
pub(crate) struct CrewPolicy {
    pub daemon: Arc<InProcessDaemon>,
}

#[async_trait]
impl Policy for CrewPolicy {
    async fn allows(&self, caller: &CommandCaller, namespace: &str, verb: &VerbDeclaration, subject: &Address) -> Result<(), String> {
        let Some(crew) = caller.crew.as_ref() else { return Ok(()) };
        if caller.host.is_some() {
            // Checked where the crew called, before the call was forwarded here.
            return Ok(());
        }
        if verb.crew.is_empty() {
            return Err(format!("`{}` is not available to a crew", verb.name));
        }
        if crew.namespace != namespace {
            return Err("foreign namespace".into());
        }
        Subjects { daemon: &self.daemon, crew }.allows(&verb.crew, subject).await
    }
}

struct Subjects<'a> {
    daemon: &'a InProcessDaemon,
    crew: &'a CallerCrew,
}

impl Subjects<'_> {
    async fn allows(&self, grants: &[CrewGrant], subject: &Address) -> Result<(), String> {
        match subject.kind() {
            Kind::Convoy => {
                let convoy = self.convoy(subject).await?.ok_or_else(|| NOT_HELD.to_string())?;
                self.convoy_allows(grants, &convoy).await
            }
            Kind::Project => self.project_allows(grants, subject.name()).await,
            Kind::Message => self.message_allows(grants, subject).await,
            kind => Err(format!("a crew reaches no {kind} subject")),
        }
    }

    /// The first grant that admits `convoy`, else the reason the most specific one gives.
    async fn convoy_allows(&self, grants: &[CrewGrant], convoy: &ReadResourceObject<Convoy>) -> Result<(), String> {
        let mut reasons = Vec::new();
        for grant in grants {
            let reason = match grant {
                CrewGrant::Own if convoy.object.metadata.name == self.crew.convoy => return Ok(()),
                CrewGrant::Own => "not this crew's convoy",
                CrewGrant::Started => match self.started(convoy).await? {
                    Started::Yes => return Ok(()),
                    Started::No => NOT_STARTED,
                    Started::Unknown => STARTER_NOT_HELD,
                },
                CrewGrant::Project => match self.own_project().await? {
                    Some(project) if project == convoy.object.spec.project_ref => return Ok(()),
                    Some(_) => "foreign project",
                    None => OWN_NOT_HELD,
                },
                CrewGrant::Supervised => match supervised_project(self.daemon, self.crew, Some(&convoy.object.metadata.name)).await {
                    Some(project) if project == convoy.object.spec.project_ref => return Ok(()),
                    Some(_) => "foreign project",
                    None => "not the project's current supervisor",
                },
                CrewGrant::Inbox => continue,
            };
            reasons.push(reason);
        }
        Err(refusal(grants, reasons))
    }

    async fn project_allows(&self, grants: &[CrewGrant], project: &str) -> Result<(), String> {
        let mut reasons = Vec::new();
        for grant in grants {
            let reason = match grant {
                CrewGrant::Project => match self.own_project().await? {
                    Some(own) if own == project => return Ok(()),
                    Some(_) => "not this crew's project",
                    None => OWN_NOT_HELD,
                },
                CrewGrant::Supervised => match supervised_project(self.daemon, self.crew, None).await {
                    Some(supervised) if supervised == project => return Ok(()),
                    Some(_) => "not this crew's project",
                    None => "not the project's current supervisor",
                },
                CrewGrant::Own | CrewGrant::Started | CrewGrant::Inbox => continue,
            };
            reasons.push(reason);
        }
        Err(refusal(grants, reasons))
    }

    /// A message is reached through `inbox` alone: it is addressed to an inbox this crew's
    /// session holds here, its seat or the standing role it holds, as role routing reads them.
    async fn message_allows(&self, grants: &[CrewGrant], message: &Address) -> Result<(), String> {
        if !grants.contains(&CrewGrant::Inbox) {
            return Err("a crew reaches a message only in its own inbox".into());
        }
        let inbox = message.parent().ok_or("a message is under its inbox")?;
        let inboxes = self.daemon.message_primitives().crew_inboxes(&self.crew.namespace, &self.crew.crew_id).await?;
        if inboxes.contains(&inbox) {
            return Ok(());
        }
        Err("not addressed to this crew's seat or inbox".into())
    }

    /// Whether `convoy` was started by this crew's seat, or from a convoy it started, to any
    /// depth: each convoy's starter is a session of a seat (its convoy and role), and the chain
    /// ends at a convoy no seat started. The seat's own convoy is not one it started. A convoy's
    /// starter is fixed when it is admitted, so a held convoy with none was started by no seat;
    /// a convoy up the chain that this host holds no copy of yet leaves it unknown (#5113).
    async fn started(&self, convoy: &ReadResourceObject<Convoy>) -> Result<Started, String> {
        let mut seen = BTreeSet::from([convoy.object.metadata.name.clone()]);
        let mut current = convoy.object.clone();
        // Followed to any depth: a convoy seen twice is a cycle in damaged records, and ends it.
        loop {
            if current.metadata.name == self.crew.convoy {
                return Ok(Started::No);
            }
            let Some(starter) = current.spec.started_by.as_ref() else { return Ok(Started::No) };
            let Ok(session) = starter.session.parse::<Address>() else { return Ok(Started::No) };
            let Some(parent) = session.get(Kind::Convoy) else { return Ok(Started::No) };
            if parent == self.crew.convoy {
                // The chain reaches the crew's convoy: the convoy at its top was started by this
                // seat, or by another of its convoy's crew, which this one did not start.
                return Ok(if session.get(Kind::Role) == Some(self.crew.role.as_str()) { Started::Yes } else { Started::No });
            }
            if !seen.insert(parent.to_owned()) {
                return Ok(Started::No);
            }
            let reads = self.daemon.resource_reads();
            match reads.keyed::<Convoy>().get_read(&self.crew.namespace, parent).await {
                Ok(parent) => current = parent.object,
                // Its starter's convoy is not held here: who started that one is not known here.
                Err(flotilla_resources::ResourceError::NotFound { .. }) => return Ok(Started::Unknown),
                Err(error) => return Err(error.to_string()),
            }
        }
    }

    async fn convoy(&self, address: &Address) -> Result<Option<ReadResourceObject<Convoy>>, String> {
        let convoys = self.daemon.resource_reads().queried::<Convoy>();
        ConvoyName::of(address).lookup(convoys.as_ref(), &self.crew.namespace).await
    }

    /// The project this crew's convoy works in, as this host holds the convoy: its own record or
    /// its home's copy. None where it holds neither.
    async fn own_project(&self) -> Result<Option<String>, String> {
        let reads = self.daemon.resource_reads();
        match reads.keyed::<Convoy>().get_read(&self.crew.namespace, &self.crew.convoy).await {
            Ok(convoy) => Ok(Some(convoy.object.spec.project_ref)),
            Err(flotilla_resources::ResourceError::NotFound { .. }) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }
}

/// Whether a crew's seat started a convoy, as this host's records say.
enum Started {
    Yes,
    No,
    /// A convoy up its chain of starters is not held here yet.
    Unknown,
}

/// A subject convoy this host holds no record or copy of.
const NOT_HELD: &str = "no such convoy held here";
/// A subject convoy no chain of starters leads from this crew's seat to.
const NOT_STARTED: &str = "not started by this crew";
/// A subject convoy whose chain of starters passes through a convoy this host holds no record or
/// copy of: whether this crew started it is not known here (#5113).
const STARTER_NOT_HELD: &str = "a convoy it was started from is not held here";
/// The crew's own convoy, which this host holds no record or copy of: what it may reach through it
/// is not known here.
const OWN_NOT_HELD: &str = "this crew's convoy is not held here";

/// The reason a crew is refused, from the grants the verb declares: a verb a crew reaches only
/// through what it started says so, whatever else it might have been, or says that this host
/// cannot tell yet.
fn refusal(grants: &[CrewGrant], reasons: Vec<&str>) -> String {
    if reasons.contains(&STARTER_NOT_HELD) {
        return STARTER_NOT_HELD.into();
    }
    if grants.contains(&CrewGrant::Started) {
        return NOT_STARTED.into();
    }
    reasons.first().map_or_else(|| "not available to a crew".into(), |reason| (*reason).to_owned())
}

/// The project `crew` supervises: its own convoy's, when stall supervision of that project
/// reaches the crew's seat as supervision turns are routed, or reached it for a stall in convoy
/// `target`. None when it supervises none, or the records that say so do not read; a denied
/// crew learns nothing about them.
pub(crate) async fn supervised_project(daemon: &InProcessDaemon, crew: &CallerCrew, target: Option<&str>) -> Option<String> {
    match binding(daemon, crew, target).await {
        Ok(project) => project,
        Err(error) => {
            tracing::debug!(%error, crew = %crew.crew_id, "a crew's supervisor binding did not read");
            None
        }
    }
}

async fn binding(daemon: &InProcessDaemon, crew: &CallerCrew, target: Option<&str>) -> Result<Option<String>, String> {
    let reads = daemon.resource_reads();
    // The crew's convoy and session as this host holds them, their homes' copies included: the
    // crew runs where its vessel is placed, which need not be either's home (#5078).
    let convoy = reads.keyed::<Convoy>().get_read(&crew.namespace, &crew.convoy).await.map_err(|e| e.to_string())?.object;
    let project = convoy.spec.project_ref;
    let Some(terminal) = crew.terminal_session.as_ref() else { return Ok(None) };
    let session = reads.keyed::<TerminalSession>().get_read(&crew.namespace, terminal).await.map_err(|e| e.to_string())?.object;
    let label = |key: &str| session.metadata.labels.get(key).cloned();
    let (Some(convoy_label), Some(vessel_label)) = (label(CONVOY_LABEL), label(VESSEL_LABEL)) else { return Ok(None) };
    let seat = StallSupervisor { convoy: convoy_label, vessel: vessel_label, role: session.spec.role.clone() };
    let projects = reads.listed::<Project>().listed(&crew.namespace).await.map_err(|e| e.to_string())?;
    let convoys = reads.listed::<Convoy>().listed(&crew.namespace).await.map_err(|e| e.to_string())?;
    let declarations =
        CascadeDeclarations::load(&crate::kind_reads::cascade_catalog(&reads), &crew.namespace).await.map_err(|e| e.to_string())?;
    let receivers =
        MessageReceiverSnapshot::load(&crate::kind_reads::receiver_catalog(&reads), &crew.namespace).await.map_err(|e| e.to_string())?;
    let target = target.and_then(|name| convoys.iter().map(|source| &source.object).find(|convoy| convoy.metadata.name == name));
    let supervises = flotilla_crew::leaf_engine::supervises(&receivers, &declarations, &project, &projects, &convoys, target, &seat)?;
    Ok(supervises.then_some(project))
}
