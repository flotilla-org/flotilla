//! Which crew session at this home holds which role inboxes, kept as the records role routing
//! reads change (d12, d13).
//!
//! Role routing ([`RoleBindings::route`]) decides a session's holding from its own convoy's
//! records: the convoy, the sessions and vessels of its seats, and a standing role's generations,
//! which are launches of the same convoy. So a change to a convoy or vessel record reroutes only
//! the sessions here of that convoy, a change to a session only the sessions here in its role in
//! that convoy (the only ones competing for what it holds: its seat's other launches and the
//! standing role's other generations), and a pass with nothing changed routes nothing. The
//! engine's changes to the records ([`RoutingChange`]) are read by key and reported
//! ([`RoutingChanges::touched`], through [`touched`]); the view takes them at the next refresh.
//!
//! What every session's holding may turn on reroutes every session: the fleet roles, and a change
//! that names no record (a home's log read afresh). So does a follower opened again, which may
//! have missed changes, and one that stopped: while it stays stopped, each refresh routes every
//! session, as no change can be followed for its kind.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError},
};

use flotilla_resources::{
    convoy_records::ConvoyChange, feeder_records::FeederChange, lifecycle_reads::LifecycleReads, terminal_records::TerminalChange,
    vessel_records::VesselChange, WorkflowSnapshot,
};
use tracing::{info_span, Instrument};

use crate::{
    ports::{RoleBindings, RoleHolder},
    roles::FleetRoles,
};

/// What a change to a record role routing reads touches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Touched {
    /// Nothing routing reads.
    Nothing,
    /// The records of convoy `0`'s launches: its sessions here are routed again.
    Convoy(String),
    /// A record of convoy `convoy`'s launches that routing reads only in part changed, to `facts`,
    /// or is gone (`None`): its sessions here are routed again unless what routing reads of the
    /// record is as the last change reported it.
    Record { convoy: String, record: RecordKey, facts: Option<Box<RoutingFacts>> },
    /// Session `name`, crew of `convoy` in `role` when its vessel names one, held `here` or at
    /// another home. Where its launch was read, `facts` holds the launch's key and what routing
    /// reads of it (`None` once it is gone): the change touches nothing while that is as the last
    /// change reported it.
    Session {
        name: String,
        convoy: Option<String>,
        role: Option<String>,
        here: bool,
        facts: Option<(RecordKey, Option<Box<RoutingFacts>>)>,
    },
    /// What any session's holding may turn on.
    Everything,
}

/// A record routing reads in part: its kind, its name and its home.
pub type RecordKey = (&'static str, String, String);

/// What role routing reads of a record it reads only in part: a change that leaves this as it was
/// changes no holding ([`RoleRouting`](crate::ports::RoleRouting)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingFacts {
    /// A convoy launch's project, the standing role it was ensured for, the seats of its frozen
    /// workflow and whether it ended; not its progress, which every handoff changes.
    Convoy { project: String, standing: Option<(String, String)>, ended: bool, seats: Box<WorkflowSnapshot> },
    /// A vessel launch's work: routing reads which launches a work has, never a launch's state.
    Vessel { convoy: String, convoy_home: String, launch_of: String },
    /// A session launch's vessel and role, whether it runs an agent, the pool session it runs
    /// under and whether it ended.
    Session { vessel: Option<String>, role: String, agent: bool, session_id: Option<String>, ended: bool },
}

/// A change to a record role routing reads, as the engine follows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingChange {
    Terminal(TerminalChange),
    Feeder(FeederChange),
    Convoy(ConvoyChange),
    Vessel(VesselChange),
}

/// What `change` touches, its record read by key from `reads`.
pub fn touched(reads: &dyn LifecycleReads, change: &RoutingChange) -> Result<Touched, String> {
    let here = LifecycleReads::home(reads)?;
    Ok(match change {
        RoutingChange::Terminal(TerminalChange::Changed { name, home }) => {
            let key: RecordKey = ("TerminalSession", name.clone(), home.clone());
            let session = flotilla_resources::terminal_records::launched(name).to_owned();
            let Some(launch) = reads.terminals()?.get(name, Some(home))? else {
                return Ok(Touched::Session { name: session, convoy: None, role: None, here: home == here, facts: Some((key, None)) });
            };
            let holder = match &launch.vessel {
                Some(vessel) => reads.joins()?.read(reads, |joins| joins.holder(vessel, home).map(|holder| holder.convoy.clone()))?,
                // Another home's session held for no vessel seats no role here.
                None if home != here => return Ok(Touched::Nothing),
                None => None,
            };
            let facts = RoutingFacts::Session {
                vessel: launch.vessel.clone(),
                role: launch.role.clone(),
                agent: launch.is_agent(),
                session_id: launch.session_id().map(str::to_owned),
                ended: launch.ended(),
            };
            Touched::Session {
                name: session,
                convoy: holder,
                role: Some(launch.role.clone()),
                here: home == here,
                facts: Some((key, Some(Box::new(facts)))),
            }
        }
        RoutingChange::Feeder(FeederChange::Changed { name, home }) => {
            let key: RecordKey = ("Process", name.clone(), home.clone());
            let session = flotilla_resources::feeder_records::launched(name).to_owned();
            // A feeder's launches are read at this home only.
            if home != here {
                return Ok(Touched::Nothing);
            }
            let Some(launch) = reads.feeders()?.get(name)? else {
                return Ok(Touched::Session { name: session, convoy: None, role: None, here: true, facts: Some((key, None)) });
            };
            let holder = reads.joins()?.read(reads, |joins| joins.holder(&launch.vessel, home).map(|holder| holder.convoy.clone()))?;
            let role = launch.role().map(str::to_owned);
            let facts = RoutingFacts::Session {
                vessel: Some(launch.vessel.clone()),
                role: role.clone().unwrap_or_default(),
                agent: true,
                session_id: launch.feeder_id().map(str::to_owned),
                ended: launch.has_ended(),
            };
            Touched::Session { name: session, convoy: holder, role, here: true, facts: Some((key, Some(Box::new(facts)))) }
        }
        RoutingChange::Convoy(ConvoyChange::Changed { name, home }) => {
            let facts = reads.convoys()?.get(name, Some(home))?.map(|record| {
                Box::new(RoutingFacts::Convoy {
                    project: record.project.clone(),
                    standing: record.admission.ensure_admission.as_ref().map(|ensure| (ensure.project_ref.clone(), ensure.role.clone())),
                    ended: record.ended.is_some(),
                    seats: Box::new(record.admission.workflow_snapshot.clone()),
                })
            });
            Touched::Record { convoy: name.clone(), record: ("Convoy", name.clone(), home.clone()), facts }
        }
        RoutingChange::Vessel(VesselChange::Changed { name, home }) => match reads.vessels()?.get(name, Some(home))? {
            Some(record) => Touched::Record {
                convoy: record.convoy.clone(),
                record: ("Vessel", name.clone(), home.clone()),
                facts: Some(Box::new(RoutingFacts::Vessel {
                    convoy: record.convoy.clone(),
                    convoy_home: record.convoy_home.clone(),
                    launch_of: record.launch_of.clone(),
                })),
            },
            // A launch's name is never used again, so a gone one names no convoy to route.
            None => Touched::Everything,
        },
        RoutingChange::Terminal(TerminalChange::Rescanned)
        | RoutingChange::Feeder(FeederChange::Rescanned)
        | RoutingChange::Convoy(ConvoyChange::Rescanned)
        | RoutingChange::Vessel(VesselChange::Rescanned) => Touched::Everything,
    })
}

/// The convoy a record of convoy `name`'s launches is grouped under: its launches share their
/// sessions' routing, since a standing role's generations are launches of one convoy.
fn group(convoy: &str) -> String {
    flotilla_resources::convoy::launch_of(convoy).to_owned()
}

/// A convoy group and a role in it: the sessions competing for what one of them holds.
type Seat = (String, Option<String>);

/// The changes not yet taken.
#[derive(Debug, Default)]
struct Dirty {
    all: bool,
    /// Convoys whose sessions here are routed again, by their group.
    convoys: BTreeSet<String>,
    /// Sessions here routed again, each with its convoy's group and its role when the change
    /// named a convoy.
    sessions: BTreeMap<String, Option<Seat>>,
    /// Roles in convoys whose sessions here are routed again: another home's session changed.
    seats: BTreeSet<Seat>,
}

impl Dirty {
    fn merge(&mut self, other: Dirty) {
        self.all |= other.all;
        self.convoys.extend(other.convoys);
        self.seats.extend(other.seats);
        for (session, convoy) in other.sessions {
            let held = self.sessions.entry(session).or_default();
            if convoy.is_some() {
                *held = convoy;
            }
        }
    }
}

/// The changes the watches report, shared with them; each wakes the reader.
#[derive(Debug)]
pub struct RoutingChanges {
    dirty: Mutex<Dirty>,
    /// The watches that stopped and were not opened again.
    unwatched: std::sync::atomic::AtomicUsize,
    wake: Arc<tokio::sync::Notify>,
    /// What routing reads of each record it reads in part, as its last change reported it; a
    /// record leaves when it is gone, and all leave when every session is routed again.
    seen: Mutex<BTreeMap<RecordKey, Box<RoutingFacts>>>,
}

impl RoutingChanges {
    /// Changes waking `wake`; every session is routed at the first refresh.
    pub fn new(wake: Arc<tokio::sync::Notify>) -> Arc<Self> {
        Arc::new(Self {
            dirty: Mutex::new(Dirty { all: true, ..Dirty::default() }),
            unwatched: Default::default(),
            wake,
            seen: Mutex::default(),
        })
    }

    fn dirty(&self) -> std::sync::MutexGuard<'_, Dirty> {
        self.dirty.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn seen(&self) -> std::sync::MutexGuard<'_, BTreeMap<RecordKey, Box<RoutingFacts>>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records what a change touched, and wakes the reader when it touched anything.
    pub fn touched(&self, touched: Touched) {
        let touched = match touched {
            Touched::Record { convoy, record, facts } => {
                let mut seen = self.seen();
                match facts {
                    // As routing last read it: the change touches no holding.
                    Some(facts) if seen.get(&record) == Some(&facts) => return,
                    Some(facts) => drop(seen.insert(record, facts)),
                    None => drop(seen.remove(&record)),
                }
                Touched::Convoy(convoy)
            }
            Touched::Session { name, convoy, role, here, facts: Some((record, facts)) } => {
                let mut seen = self.seen();
                match facts {
                    // As routing last read it: the change touches no holding.
                    Some(facts) if seen.get(&record) == Some(&facts) => return,
                    Some(facts) => drop(seen.insert(record, facts)),
                    None => drop(seen.remove(&record)),
                }
                Touched::Session { name, convoy, role, here, facts: None }
            }
            Touched::Everything => {
                // Every session is routed from what is held then: each record's next change is
                // compared with nothing, so none is missed whatever a reopened watch skipped.
                self.seen().clear();
                Touched::Everything
            }
            touched => touched,
        };
        {
            let mut dirty = self.dirty();
            match touched {
                Touched::Nothing => return,
                // A record's change reaches here as its convoy's, once compared above.
                Touched::Convoy(convoy) | Touched::Record { convoy, .. } => {
                    dirty.convoys.insert(group(&convoy));
                }
                Touched::Session { name, convoy, role, here, .. } => {
                    let seat = convoy.map(|convoy| (group(&convoy), role));
                    match (here, seat) {
                        (true, seat) => drop(dirty.sessions.insert(name, seat)),
                        (false, Some(seat)) => drop(dirty.seats.insert(seat)),
                        // Another home's session deleted by name: whichever convoy it seated.
                        (false, None) => dirty.all = true,
                    }
                }
                Touched::Everything => dirty.all = true,
            }
        }
        self.wake.notify_one();
    }

    /// A watch opened, again or for the first time: it may have missed changes.
    pub fn reopened(&self) {
        self.touched(Touched::Everything);
    }

    /// A watch stopped for good: every refresh routes every session from now on.
    pub fn stopped(&self) {
        self.unwatched.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.touched(Touched::Everything);
    }

    fn take(&self) -> Dirty {
        let mut taken = std::mem::take(&mut *self.dirty());
        if self.unwatched.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            taken.all = true;
        }
        taken
    }

    /// Puts back changes a failed refresh took.
    fn restore(&self, taken: Dirty) {
        self.dirty().merge(taken);
    }
}

/// What one refresh did.
#[derive(Debug, Default)]
pub struct Refreshed {
    /// The sessions whose holding changed, by name.
    pub changed: BTreeSet<String>,
    /// Whether it routed any session.
    pub routed: bool,
}

/// This home's role holders, kept from the changes to what routing reads.
pub struct HeldRoles {
    changes: Arc<RoutingChanges>,
    namespace: String,
    roles: Option<FleetRoles>,
    /// The holders, by session name.
    holders: BTreeMap<String, RoleHolder>,
    /// Each convoy group's running crew sessions here, holders or not, by their role.
    members: BTreeMap<String, BTreeMap<Option<String>, BTreeSet<String>>>,
    /// Each such session's convoy group and role.
    member_of: BTreeMap<String, Seat>,
}

impl HeldRoles {
    pub fn new(namespace: &str, changes: Arc<RoutingChanges>) -> Self {
        Self {
            changes,
            namespace: namespace.to_owned(),
            roles: None,
            holders: BTreeMap::new(),
            members: BTreeMap::new(),
            member_of: BTreeMap::new(),
        }
    }

    pub fn changes(&self) -> &Arc<RoutingChanges> {
        &self.changes
    }

    /// The holders, by session name.
    pub fn holders(&self) -> &BTreeMap<String, RoleHolder> {
        &self.holders
    }

    /// Routes again the sessions the changes since the last refresh touched, under `roles`.
    /// Changes a failed refresh took are kept for the next.
    pub async fn refresh(&mut self, bindings: &dyn RoleBindings, roles: &FleetRoles) -> Result<Refreshed, String> {
        let mut taken = self.changes.take();
        if self.roles.as_ref() != Some(roles) {
            taken.all = true;
        }
        if taken.all {
            return match bindings.route(&self.namespace, roles, None).instrument(info_span!("held_roles.route_all")).await {
                Ok(routed) => {
                    self.roles = Some(roles.clone());
                    let before = std::mem::take(&mut self.holders);
                    self.members.clear();
                    self.member_of.clear();
                    Ok(self.apply(before, routed))
                }
                Err(error) => {
                    self.changes.restore(taken);
                    Err(error)
                }
            };
        }
        let mut sessions = BTreeSet::new();
        for (session, seat) in &taken.sessions {
            sessions.insert(session.clone());
            // Its former seat, whose other sessions may hold what it held.
            if let Some(former) = self.member_of.get(session) {
                sessions.extend(self.seated(former));
            }
            if let Some(seat) = seat {
                sessions.extend(self.seated(seat));
            }
        }
        for seat in &taken.seats {
            sessions.extend(self.seated(seat));
        }
        for convoy in &taken.convoys {
            sessions.extend(self.members.get(convoy).into_iter().flat_map(BTreeMap::values).flatten().cloned());
        }
        if sessions.is_empty() {
            return Ok(Refreshed::default());
        }
        let routed = match bindings
            .route(&self.namespace, roles, Some(&sessions))
            .instrument(info_span!("held_roles.route", sessions = sessions.len()))
            .await
        {
            Ok(routed) => routed,
            Err(error) => {
                self.changes.restore(taken);
                return Err(error);
            }
        };
        let mut before = BTreeMap::new();
        for session in &sessions {
            if let Some(holder) = self.holders.remove(session) {
                before.insert(session.clone(), holder);
            }
            if let Some((convoy, role)) = self.member_of.remove(session) {
                if let Some(roles) = self.members.get_mut(&convoy) {
                    if let Some(members) = roles.get_mut(&role) {
                        members.remove(session);
                        if members.is_empty() {
                            roles.remove(&role);
                        }
                    }
                    if roles.is_empty() {
                        self.members.remove(&convoy);
                    }
                }
            }
        }
        Ok(self.apply(before, routed))
    }

    /// Takes `routed` in for the sessions it routed, whose holders were `before`: the names whose
    /// holding changed.
    fn apply(&mut self, mut before: BTreeMap<String, RoleHolder>, routed: crate::ports::Routed) -> Refreshed {
        for candidate in routed.candidates {
            let convoy = group(&candidate.convoy);
            let role = Some(candidate.role);
            self.members.entry(convoy.clone()).or_default().entry(role.clone()).or_default().insert(candidate.session.clone());
            self.member_of.insert(candidate.session, (convoy, role));
        }
        let mut changed = BTreeSet::new();
        for holder in routed.holders {
            let name = holder.launch.session().to_owned();
            let same = before.remove(&name).is_some_and(|held| {
                held.launch.delivery_key() == holder.launch.delivery_key()
                    && held.inboxes == holder.inboxes
                    && held.launch.launch() == holder.launch.launch()
            });
            if !same {
                changed.insert(name.clone());
            }
            self.holders.insert(name, holder);
        }
        changed.extend(before.into_keys());
        Refreshed { changed, routed: true }
    }

    /// The sessions here in `seat`.
    fn seated(&self, (convoy, role): &Seat) -> impl Iterator<Item = String> + '_ {
        self.members.get(convoy).and_then(|roles| roles.get(role)).into_iter().flatten().cloned()
    }

    /// Forgets session `name`'s holding and routes it again at the next refresh: its reader could
    /// not take the holding up.
    pub fn retry(&mut self, name: &str) {
        self.holders.remove(name);
        let convoy = self.member_of.get(name).cloned();
        self.changes.dirty().sessions.insert(name.to_owned(), convoy);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::ports::{Routed, RoutedSession};

    /// Routing over fixed running sessions, by name (`<convoy>-<role>`), with their convoys. It
    /// records which sessions each route asked for (`None` for every one).
    #[derive(Default)]
    struct Sessions {
        running: Mutex<BTreeMap<String, String>>,
        routes: Mutex<Vec<Option<BTreeSet<String>>>>,
    }

    impl Sessions {
        fn run(&self, session: &str, convoy: &str) {
            self.running.lock().expect("running").insert(session.to_owned(), convoy.to_owned());
        }

        fn routes(&self) -> Vec<Option<BTreeSet<String>>> {
            std::mem::take(&mut *self.routes.lock().expect("routes"))
        }
    }

    #[async_trait]
    impl RoleBindings for Sessions {
        async fn route(&self, _: &str, _: &FleetRoles, sessions: Option<&BTreeSet<String>>) -> Result<Routed, String> {
            self.routes.lock().expect("routes").push(sessions.cloned());
            let running = self.running.lock().expect("running");
            let candidates = running
                .iter()
                .filter(|(name, _)| sessions.is_none_or(|sessions| sessions.contains(*name)))
                .map(|(name, convoy)| RoutedSession {
                    session: name.clone(),
                    convoy: convoy.clone(),
                    role: name.split_once('-').map(|(_, role)| role.to_owned()).unwrap_or_default(),
                })
                .collect();
            Ok(Routed { holders: Vec::new(), candidates })
        }
    }

    fn names(names: &[&str]) -> Option<BTreeSet<String>> {
        Some(names.iter().map(|name| (*name).to_owned()).collect())
    }

    fn session(name: &str, convoy: &str) -> Touched {
        let role = name.split_once('-').map(|(_, role)| role.to_owned());
        Touched::Session { name: name.into(), convoy: Some(convoy.into()), role, here: true, facts: None }
    }

    // A refresh routes only the sessions of the convoys a change to a convoy touched, a standing
    // role's generations together; for a change to a session, only the sessions of its role in
    // its convoy; and nothing when nothing changed. What any holding may turn on routes every
    // session.
    #[tokio::test]
    async fn a_refresh_routes_only_what_changes_touched() {
        let bindings = Sessions::default();
        bindings.run("a-coder", "alpha#1");
        bindings.run("a-reviewer", "alpha#1");
        bindings.run("b-coder", "beta#1");
        let roles = FleetRoles::declared("lab").expect("roles");
        let changes = RoutingChanges::new(Arc::new(tokio::sync::Notify::new()));
        let mut held = HeldRoles::new("flotilla", Arc::clone(&changes));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![None], "the first refresh routes every session");
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), Vec::<Option<BTreeSet<String>>>::new(), "nothing changed, nothing routed");

        // A standing role's next generation is a launch of the same convoy.
        changes.touched(Touched::Convoy("alpha#2".into()));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder", "a-reviewer"])]);

        // Another home's session of a role in a convoy reroutes that role's sessions here.
        changes.touched(Touched::Session {
            name: "b-elsewhere".into(),
            convoy: Some("beta#1".into()),
            role: Some("coder".into()),
            here: false,
            facts: None,
        });
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["b-coder"])]);

        // A session starting here routes its role's sessions in its convoy, not the convoy's other
        // roles; then a change to the convoy routes it with them.
        bindings.run("b-reviewer", "beta#1");
        changes.touched(session("b-reviewer", "beta#1"));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["b-reviewer"])]);
        changes.touched(Touched::Convoy("beta#1".into()));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["b-coder", "b-reviewer"])]);

        // Other fleet roles reroute every session.
        let other = FleetRoles::declared("other").expect("roles");
        held.refresh(&bindings, &other).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![None]);
    }

    /// Convoy launch `name`'s change, held here, with what routing reads of it.
    fn convoy_change(name: &str, ended: bool, seats: usize) -> Touched {
        let seats = WorkflowSnapshot {
            cascade: None,
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
            vessels: (0..seats)
                .map(|n| flotilla_resources::VesselRequirement::builder().name(format!("work-{n}")).crew(Vec::new()).build())
                .collect(),
        };
        let facts = RoutingFacts::Convoy { project: "lab".into(), standing: None, ended, seats: Box::new(seats) };
        Touched::Record { convoy: name.into(), record: ("Convoy", name.into(), "home".into()), facts: Some(Box::new(facts)) }
    }

    // A convoy change that leaves what routing reads as it was (its progress, which each handoff
    // moves) routes nothing; one to what it reads (its seats, its ending) and its leaving route its
    // sessions. After every session is routed again, the next change of any record routes its
    // convoy.
    #[tokio::test]
    async fn a_convoy_change_routes_only_when_routing_reads_it() {
        let bindings = Sessions::default();
        bindings.run("a-coder", "alpha#1");
        let roles = FleetRoles::declared("lab").expect("roles");
        let changes = RoutingChanges::new(Arc::new(tokio::sync::Notify::new()));
        let mut held = HeldRoles::new("flotilla", Arc::clone(&changes));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![None]);

        changes.touched(convoy_change("alpha#1", false, 0));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "the first change seen of a record routes");

        changes.touched(convoy_change("alpha#1", false, 0));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), Vec::<Option<BTreeSet<String>>>::new(), "progress alone routes nothing");

        changes.touched(convoy_change("alpha#1", false, 1));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "its seats are read");

        changes.touched(convoy_change("alpha#1", true, 1));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "its ending is read");

        changes.touched(Touched::Record { convoy: "alpha#1".into(), record: ("Convoy", "alpha#1".into(), "home".into()), facts: None });
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "its leaving routes");

        changes.touched(convoy_change("alpha#1", true, 1));
        changes.reopened();
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![None]);
        changes.touched(convoy_change("alpha#1", true, 1));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "a reopened follower forgets what it saw");
    }

    /// Session `a-coder`'s launch's change, crew of `alpha#1`, held here, with what routing reads.
    fn session_change(session_id: Option<&str>, ended: bool) -> Option<Box<RoutingFacts>> {
        Some(Box::new(RoutingFacts::Session {
            vessel: Some("alpha-work#1".into()),
            role: "coder".into(),
            agent: true,
            session_id: session_id.map(str::to_owned),
            ended,
        }))
    }

    // A session change that leaves what routing reads as it was routes nothing; one to what it
    // reads (its pool session, its ending) and its leaving route the sessions of its role in its
    // convoy, not the convoy's other roles (d15: a session's every change routed its whole convoy;
    // c6: so did every routed one).
    #[tokio::test]
    async fn a_session_change_routes_only_when_routing_reads_it() {
        let bindings = Sessions::default();
        bindings.run("a-coder", "alpha#1");
        bindings.run("a-reviewer", "alpha#1");
        let roles = FleetRoles::declared("lab").expect("roles");
        let changes = RoutingChanges::new(Arc::new(tokio::sync::Notify::new()));
        let mut held = HeldRoles::new("flotilla", Arc::clone(&changes));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![None]);

        let touched = |facts| Touched::Session {
            name: "a-coder".into(),
            convoy: Some("alpha#1".into()),
            role: Some("coder".into()),
            here: true,
            facts: Some((("TerminalSession", "a-coder#1".into(), "home".into()), facts)),
        };
        changes.touched(touched(session_change(Some("sid"), false)));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "the first change seen of a session routes");

        changes.touched(touched(session_change(Some("sid"), false)));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), Vec::<Option<BTreeSet<String>>>::new(), "a change routing does not read routes nothing");

        changes.touched(touched(session_change(None, true)));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "its ending is read");

        changes.touched(touched(None));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "its leaving routes");

        changes.touched(touched(session_change(None, true)));
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![names(&["a-coder"])], "a session seen again after it left routes");
    }

    // A follower that stopped leaves no change to follow for its kind: every refresh routes every
    // session.
    #[tokio::test]
    async fn a_stopped_follower_routes_every_session_each_refresh() {
        let bindings = Sessions::default();
        bindings.run("a-coder", "alpha#1");
        let roles = FleetRoles::declared("lab").expect("roles");
        let changes = RoutingChanges::new(Arc::new(tokio::sync::Notify::new()));
        let mut held = HeldRoles::new("flotilla", Arc::clone(&changes));
        held.refresh(&bindings, &roles).await.expect("refresh");
        changes.stopped();
        held.refresh(&bindings, &roles).await.expect("refresh");
        held.refresh(&bindings, &roles).await.expect("refresh");
        assert_eq!(bindings.routes(), vec![None, None, None]);
    }
}
