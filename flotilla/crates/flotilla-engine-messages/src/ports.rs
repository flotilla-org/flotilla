//! Transition ports (#3317, ruling 5): the reads of the records the engine
//! path's delivery and gates make, so each kind that moves to the engine
//! later swaps one implementation and touches no caller.
//!
//! - [`RoleBindings`]: which live crew session holds which role inboxes, over the engine's
//!   records those sessions name.
//! - [`ConditionReads`]: a condition's current value.
//!
//! Both read through [`KeyedReads`], each record by its key.
//!
//! [`HomeReads`] is not an old-store port: it is the routed point read of an
//! engine record at its home, for a miss in this home's replica.

use std::{collections::BTreeSet, sync::Arc};

use async_trait::async_trait;
use flotilla_address::{Address, Condition, Kind};
use flotilla_protocol::LeafAddress;
use flotilla_resources::{
    convoy_records::ConvoyRecord,
    crew_role_address, evaluate_leaf,
    feeder_records::FeederRecord,
    lifecycle_reads::{record_codes, LifecycleReads, RecordSet},
    terminal_records::TerminalRecord,
    vessel_records::VesselRecord,
    ArtifactLeafSubject, ChangeRequestLeafSubject, Convoy, ConvoyLeafSubject, IssueLeafSubject, LeafSubject, ResourceObject, ThreeValue,
    WorkLeafSubject,
};
use tracing::{info_span, Instrument};

use super::{
    framing::snapshot_work,
    keyed_reads::{seat_launches, KeyedReads},
    roles::FleetRoles,
    view::condition_leaf,
};

/// A live crew session at this home and the role inboxes it holds.
#[derive(Debug, Clone)]
pub struct RoleHolder {
    pub launch: HeldLaunch,
    pub inboxes: BTreeSet<Address>,
}

/// The running launch a crew session holds its role by: the way input reaches it, its channel.
#[derive(Debug, Clone)]
pub enum HeldLaunch {
    /// A terminal, typed into (`keystroke`).
    Terminal {
        /// Its running launch, as the engine holds it.
        launch: Box<TerminalRecord>,
        /// The vessel launch it is held for.
        holder: Box<VesselRecord>,
        session_id: String,
    },
    /// A feeder of its vessel's Fearnought server, given runs (`fearnought`).
    Feeder(Box<FeederRecord>),
}

impl HeldLaunch {
    /// The session's name, which its launches share.
    pub fn session(&self) -> &str {
        match self {
            Self::Terminal { launch, .. } => launch.session_name(),
            Self::Feeder(launch) => flotilla_resources::feeder_records::launched(&launch.name),
        }
    }

    /// The running launch's name.
    pub fn launch(&self) -> &str {
        match self {
            Self::Terminal { launch, .. } => &launch.name,
            Self::Feeder(launch) => &launch.name,
        }
    }

    /// The environment it runs in.
    pub fn environment(&self) -> &str {
        match self {
            Self::Terminal { launch, .. } => &launch.environment,
            Self::Feeder(launch) => &launch.environment,
        }
    }

    /// What a turn in flight to it is keyed by: the pool session a terminal is typed into, or the
    /// feeder's launch.
    pub fn delivery_key(&self) -> &str {
        match self {
            Self::Terminal { session_id, .. } => session_id,
            Self::Feeder(launch) => &launch.name,
        }
    }

    /// The AgentSession it runs, named as its launch.
    pub fn agent_session(&self) -> Option<&str> {
        match self {
            Self::Terminal { launch, .. } => launch.agent_session.as_deref(),
            Self::Feeder(launch) => launch.agent_session.as_deref(),
        }
    }
}

/// Role routing over some of this home's sessions.
#[derive(Debug, Clone, Default)]
pub struct Routed {
    /// The holders among them.
    pub holders: Vec<RoleHolder>,
    /// Every one of them that is a running crew session here, holder or not.
    pub candidates: Vec<RoutedSession>,
}

/// A running crew session here that routing considered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedSession {
    /// Its session name.
    pub session: String,
    /// The convoy it is crew of: routing it again needs that convoy's records.
    pub convoy: String,
    /// The role it is crew in: only sessions of the same role in the same convoy compete for what
    /// it holds.
    pub role: String,
}

/// The bindings port: who holds each role at this home.
#[async_trait]
pub trait RoleBindings: Send + Sync {
    /// Every holder at this home.
    async fn holders(&self, namespace: &str, roles: &FleetRoles) -> Result<Vec<RoleHolder>, String> {
        Ok(self.route(namespace, roles, None).await?.holders)
    }

    /// Role routing over this home's sessions named `sessions`, or over every running crew
    /// session here when `None`. A session's holding is decided by its own convoy's records, so
    /// routing a convoy's sessions gives what routing every session gives for them
    /// ([`crate::held_roles`]).
    async fn route(&self, namespace: &str, roles: &FleetRoles, sessions: Option<&BTreeSet<String>>) -> Result<Routed, String>;
}

/// The conditions port: a condition's current value.
#[async_trait]
pub trait ConditionReads: Send + Sync {
    async fn value(&self, namespace: &str, condition: &Condition) -> Result<ThreeValue, String>;
}

/// Bindings over the engine's records: a running crew session here holds its convoy seat when it
/// is the seat's one live launch, and its project's role when its convoy is the role's one live
/// standing generation and it is that generation's one live crew session. Each record is read by
/// its key: the session's launch, its vessel, its convoy, the seat's vessel launches and their
/// sessions, and the standing role's newest launch at each home.
pub struct RoleRouting {
    pub keyed: Arc<KeyedReads>,
}

#[async_trait]
impl RoleBindings for RoleRouting {
    async fn route(&self, _namespace: &str, roles: &FleetRoles, sessions: Option<&BTreeSet<String>>) -> Result<Routed, String> {
        let (roles, sessions, homes) = (roles.clone(), sessions.cloned(), self.keyed.homes());
        self.keyed.blocking(move |reads| route_over(reads, &homes, &roles, sessions)).instrument(info_span!("role_routing.route")).await
    }
}

/// Role routing over `reads`, with `homes` the homes this store holds. A session is held to seat no
/// role while a record its routing reads does not read (#5339): its messages wait, and the others
/// are routed.
fn route_over(
    reads: &dyn LifecycleReads,
    homes: &BTreeSet<String>,
    roles: &FleetRoles,
    sessions: Option<BTreeSet<String>>,
) -> Result<Routed, String> {
    let (terminals, feeders) = (reads.terminals()?, reads.feeders().ok());
    let unread = Unread(reads);
    let mut launches = Vec::new();
    match sessions {
        None => {
            launches.extend(terminals.live()?.into_iter().map(|launch| Session::Terminal(Box::new(launch))));
            if let Some(feeders) = feeders {
                launches.extend(feeders.live()?.into_iter().map(|launch| Session::Feeder(Box::new(launch))));
            }
        }
        Some(sessions) => {
            for session in sessions {
                let terminal = terminals.get(&session, None);
                launches.extend(unread.passed(&session, terminal)?.flatten().map(|launch| Session::Terminal(Box::new(launch))));
                if let Some(feeders) = feeders {
                    let feeder = feeders.get(&session);
                    launches.extend(unread.passed(&session, feeder)?.flatten().map(|launch| Session::Feeder(Box::new(launch))));
                }
            }
        }
    }
    let mut routed = Routed::default();
    for launch in launches {
        let Some(running) = launch.running() else { continue };
        let Some(holder) = reads.joins()?.read(reads, |joins| joins.holder(&running.vessel, &running.home).cloned())? else { continue };
        routed.candidates.push(RoutedSession {
            session: running.session.clone(),
            convoy: holder.convoy.clone(),
            role: running.role.clone(),
        });
        let Some(addresses) = unread.passed(&running.session, addresses(reads, homes, &holder, &running))? else { continue };
        let mut inboxes = BTreeSet::new();
        for address in addresses {
            match roles.inbox(&address) {
                Ok(inbox) => drop(inboxes.insert(inbox)),
                Err(error) => tracing::debug!(%address, %error, "role holds no engine inbox"),
            }
        }
        if inboxes.is_empty() {
            continue;
        }
        let launch = match launch {
            Session::Terminal(launch) => {
                let session_id = launch.session_id().unwrap_or_default().to_owned();
                HeldLaunch::Terminal { launch, holder: Box::new(holder), session_id }
            }
            Session::Feeder(launch) => HeldLaunch::Feeder(launch),
        };
        routed.holders.push(RoleHolder { launch, inboxes });
    }
    Ok(routed)
}

/// Whether a failed read is of what does not read here, which costs one session its routing.
struct Unread<'a>(&'a dyn LifecycleReads);

impl Unread<'_> {
    /// What `read` for `session` found; none, told in the log, where a record it needs does not read.
    fn passed<T>(&self, session: &str, read: Result<T, String>) -> Result<Option<T>, String> {
        let error = match read {
            Ok(found) => return Ok(Some(found)),
            Err(error) => error,
        };
        let sets = [RecordSet::Convoys, RecordSet::Vessels, RecordSet::Terminals, RecordSet::Feeders];
        if self.0.unreadable(&record_codes(self.0, &sets))?.is_empty() {
            return Err(error);
        }
        tracing::debug!(session, %error, "a session seats no role while a record of it does not read");
        Ok(None)
    }
}

/// The roles `running`, a session of `holder`'s crew, holds, by old address.
fn addresses(
    reads: &dyn LifecycleReads,
    homes: &BTreeSet<String>,
    holder: &VesselRecord,
    running: &SeatLaunch,
) -> Result<Vec<String>, String> {
    let Some(convoy) = reads.convoys()?.get(&holder.convoy, Some(&holder.convoy_home))? else { return Ok(Vec::new()) };
    let mut addresses = Vec::new();
    let work = holder.work();
    if convoy.ended.is_none() && sole_live(&seat_launches(reads, homes, &convoy.name, &convoy.home, work, &running.role)?, running) {
        // A standing generation's record name holds `/`; the address escapes it.
        addresses.push(crew_role_address(&convoy.project, &convoy.name, work, &running.role));
    }
    if standing_holder(reads, homes, &convoy, running)? {
        addresses.push(format!("{}/{}", convoy.project, running.role));
    }
    Ok(addresses)
}

/// A crew session's launch at this home, as routing reads it.
enum Session {
    Terminal(Box<TerminalRecord>),
    Feeder(Box<FeederRecord>),
}

impl Session {
    /// What routing reads of a running agent's launch aboard a vessel; none for a tool's, one
    /// that is not running and one held for no vessel.
    fn running(&self) -> Option<SeatLaunch> {
        match self {
            Self::Terminal(launch) if launch.is_agent() && launch.session_id().is_some() => Some(SeatLaunch {
                session: launch.session_name().to_owned(),
                name: launch.name.clone(),
                home: launch.home.clone(),
                vessel: launch.vessel.clone()?,
                role: launch.role.clone(),
                live: true,
            }),
            Self::Feeder(launch) if launch.is_running() => Some(SeatLaunch {
                session: flotilla_resources::feeder_records::launched(&launch.name).to_owned(),
                name: launch.name.clone(),
                home: launch.home.clone(),
                vessel: launch.vessel.clone(),
                role: launch.role()?.to_owned(),
                live: true,
            }),
            _ => None,
        }
    }
}

/// One crew launch of a seat: a terminal's or a feeder's.
#[derive(Debug, Clone)]
pub(crate) struct SeatLaunch {
    pub session: String,
    pub name: String,
    pub home: String,
    pub vessel: String,
    pub role: String,
    /// An agent's launch that has not ended.
    pub live: bool,
}

/// Whether `launch` is the one live launch among `launches`.
fn sole_live(launches: &[SeatLaunch], launch: &SeatLaunch) -> bool {
    let mut live = launches.iter().filter(|other| other.live);
    live.next().is_some_and(|only| only.name == launch.name && only.home == launch.home) && live.next().is_none()
}

/// Whether `launch`, crew of `convoy`, holds its project's role named as its own: `convoy` is a
/// generation of a standing role of that name, the newest live one at any home, alone at its launch,
/// and `launch` is its one live crew session.
fn standing_holder(
    reads: &dyn LifecycleReads,
    homes: &BTreeSet<String>,
    convoy: &ConvoyRecord,
    launch: &SeatLaunch,
) -> Result<bool, String> {
    let declared = convoy.admission.ensure_admission.as_ref();
    if !declared.is_some_and(|ensure| ensure.project_ref == convoy.project && ensure.role == launch.role) {
        return Ok(false);
    }
    let convoys = reads.convoys()?;
    let mut generations = Vec::new();
    for home in homes.iter().chain([&convoy.home]).collect::<BTreeSet<_>>() {
        generations.extend(convoys.newest(&convoy.launch_of, &convoy.project, Some(home))?.filter(|generation| generation.ended.is_none()));
    }
    let Some(newest) = generations.iter().map(|generation| generation.launch).max() else { return Ok(false) };
    let current: Vec<_> = generations.iter().filter(|generation| generation.launch == newest).collect();
    let [current] = current.as_slice() else { return Ok(false) };
    if current.name != convoy.name || current.home != convoy.home {
        return Ok(false);
    }
    let mut crew = Vec::new();
    for vessel in &convoy.admission.workflow_snapshot.vessels {
        for member in &vessel.crew {
            crew.extend(seat_launches(reads, homes, &convoy.name, &convoy.home, &vessel.name, &member.role)?);
        }
    }
    Ok(sole_live(&crew, launch))
}

/// Condition values through the Leaf evaluation the gates make, each subject read through the
/// engine's port for its kind by its key: a convoy and a role in it as the engine composes the
/// convoy's phases, a change request, an issue and an artifact by their record names.
pub struct RecordConditions {
    pub keyed: Arc<KeyedReads>,
    /// The change-request and issue observers' freshness windows, which composition installs.
    pub staleness: Arc<std::sync::OnceLock<(std::time::Duration, std::time::Duration)>>,
    pub clock: Arc<dyn flotilla_resources::Clock>,
}

/// The freshness windows of a path no composition installed them on: the old inbox's default.
pub const UNINSTALLED_STALENESS: std::time::Duration = std::time::Duration::from_secs(300);

impl RecordConditions {
    /// The convoy record and the work holding role `address` in it, from the snapshot of the first
    /// convoy record the address may name.
    async fn work(&self, address: &Address) -> Result<(String, String), String> {
        let convoy = address.get(Kind::Convoy).ok_or_else(|| format!("`{address}` names no convoy"))?;
        let role = address.name();
        for record in flotilla_resources::convoy::engine::convoy_records(address) {
            let held = self.keyed.framed_convoy(&record).await?;
            if let Some(work) = held.and_then(|held| snapshot_work(held.snapshot.as_ref()?, role)) {
                return Ok((record, work));
            }
        }
        Err(format!("no vessel holds `{role}` in convoy `{convoy}`"))
    }

    /// Convoy launch `name`, its phases composed from the engine's records: this home's, else the
    /// first another home holds.
    async fn convoy(&self, namespace: &str, name: &str) -> Result<Option<ResourceObject<Convoy>>, String> {
        let (namespace, name) = (namespace.to_owned(), name.to_owned());
        self.keyed
            .blocking(move |reads| {
                let mut composed = flotilla_resources::convoy_compose::compose_named(reads, &namespace, &name, None)?;
                let here = reads.convoys()?.home().to_owned();
                let held = composed.iter().position(|launch| launch.home == here).or((!composed.is_empty()).then_some(0));
                Ok(held.map(|index| composed.swap_remove(index).view.object))
            })
            .await
    }
}

#[async_trait]
impl ConditionReads for RecordConditions {
    async fn value(&self, namespace: &str, condition: &Condition) -> Result<ThreeValue, String> {
        let address = &condition.address;
        let work = match address.kind() {
            Kind::Role if address.get(Kind::Convoy).is_some() => Some(self.work(address).await),
            _ => None,
        };
        let leaf = condition_leaf(condition, |convoy, role| work.unwrap_or_else(|| Err(format!("`{role}` in `{convoy}` was not read"))))?;
        let evaluate = |subject: Option<&dyn LeafSubject>| evaluate_leaf(&leaf, subject, None).map(|evaluation| evaluation.result);
        let (change_request_stale_after, issue_stale_after) =
            self.staleness.get().copied().unwrap_or((UNINSTALLED_STALENESS, UNINSTALLED_STALENESS));
        let ports = self.keyed.records()?;
        let named = || flotilla_resources::address::record_name(address).ok_or_else(|| format!("`{address}` names no record"));
        match &leaf.address {
            LeafAddress::Convoy { name } => {
                let convoy = self.convoy(namespace, name).await?;
                evaluate(convoy.as_ref().map(ConvoyLeafSubject).as_ref().map(|subject| subject as &dyn LeafSubject))
            }
            LeafAddress::Work { convoy, work } => {
                let convoy = self.convoy(namespace, convoy).await?;
                let subject = convoy.as_ref().and_then(|convoy| convoy.status.as_ref()).and_then(|status| {
                    status.work.get(work).map(|state| WorkLeafSubject { work: state, crew: status.crew_work.get(work) })
                });
                evaluate(subject.as_ref().map(|subject| subject as &dyn LeafSubject))
            }
            LeafAddress::ChangeRequest { .. } => {
                let record = ports.observations.change_request(&named()?).await?.map(|record| record.into_object(namespace));
                let now = self.clock.now();
                let subject = record.as_ref().map(|change_request| ChangeRequestLeafSubject {
                    change_request,
                    now,
                    stale_after: change_request_stale_after,
                });
                evaluate(subject.as_ref().map(|subject| subject as &dyn LeafSubject))
            }
            LeafAddress::Issue { .. } => {
                let record = ports.observations.issue(&named()?).await?.map(|record| record.into_object(namespace));
                let now = self.clock.now();
                let subject = record.as_ref().map(|issue| IssueLeafSubject { issue, now, stale_after: issue_stale_after });
                evaluate(subject.as_ref().map(|subject| subject as &dyn LeafSubject))
            }
            LeafAddress::Artifact { .. } => {
                let record = ports.artifacts.artifact(&named()?).await?.map(|record| record.into_object(namespace));
                evaluate(record.as_ref().map(ArtifactLeafSubject).as_ref().map(|subject| subject as &dyn LeafSubject))
            }
            LeafAddress::Vessel { .. } => Err(format!("`{address}` names no condition subject")),
        }
    }
}

/// The delivery port: admits a Message at its receiver's home, where alone it is written, and
/// says what came of the sending. What the message then comes to reaches the sender by
/// replication.
#[async_trait]
pub trait Delivery: Send + Sync {
    /// Admits the Message `document` at `home`, the home of its inbox: the record admitted, or
    /// the one that suppressed it, and the home holding it.
    async fn admit(&self, home: &str, namespace: &str, document: serde_json::Value) -> Result<flotilla_messaging::Admitted, Undelivered>;
}

/// Why a message was not admitted at its home.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undelivered {
    /// The home could not be reached, for this reason: nothing was admitted.
    Unreachable(String),
    /// The home refused it, for this reason.
    Refused(String),
}

/// A routed point read at another home (#3463): when this home's replica
/// misses a message, the read goes to the home that holds it and comes back
/// marked remote, with its age.
#[async_trait]
pub trait HomeReads: Send + Sync {
    /// `name` of `kind` at the first reachable home other than this one that holds it.
    async fn find(&self, kind: flotilla_schema::KindCode, name: &str)
        -> Result<Option<flotilla_schema_sqlite::stream::ReadResult>, String>;
    /// The homes a read is asked at: those this host follows.
    fn followed(&self) -> std::collections::BTreeSet<String>;
}
