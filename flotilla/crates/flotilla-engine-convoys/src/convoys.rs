//! Convoy on the engine (#3587 layer 6).
//!
//! [`Convoys`] is this home's Convoy writer: one engine [`Home`] over the
//! decided store's log, reading its records from the store's views, and the
//! world snapshot its gates read. The caller records what the gates take as given
//! (a project's existence, an authorisation, a reference's durability) in
//! the world before it applies the edge, the way the Message gates read
//! [`flotilla_engine_messages::GateWorld`].

use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_engine_store::{store::StoreError, stream::Service};
use flotilla_engine_store::{
    unreadable::Selected,
    views::{Found, ViewRead, Views},
    StoreLog,
};
use flotilla_provisioning::engine::account::LaunchBindings;
use flotilla_resources::{
    convoy::engine::{split_launch, Delivery, SettlementEvidence},
    convoy_records::ConvoyMemory,
};
use flotilla_schema::{read::EngineRead, Kind, Timestamp};
use flotilla_state_machines::{
    launch_name,
    machines::convoy::{Convoy, ConvoyEdge, ConvoyLabel, ConvoyRefusal, ConvoyRequest, ConvoySpec, Deliver, MemoryConvoyWorld, Retire},
    Edge as _, Home, Log, Ref, Resource, Version, WriteError,
};

use super::{
    admitting::{Admitting, AdmittingLog, OpeningLog, Rules, Uniqueness},
    delivery::ConvoyLog,
    holds::{holds, namesakes, HoldsError, STANDING_ROLE},
    reads::in_place,
};

/// This home's Convoy records and the world their gates read.
///
/// Its writes run at once: each takes a copy of the world, and writes each edge under the version
/// it read, so the log refuses one whose launch another write moved first. `world` is held only
/// to copy or edit it.
///
/// Poisoning: a panic while `world` is held poisons it. An edit of the world leaves a world
/// either way, so the lock is recovered rather than turning one panic into a fault on every
/// later write.
pub struct Convoys {
    home_name: String,
    service: Arc<Service>,
    home: Home<Convoy, AdmittingLog>,
    /// Each reserved launch's rules, decided in its create.
    rules: Rules,
    world: Mutex<MemoryConvoyWorld>,
    /// What this home observes of its launches, shared with their readers.
    memory: Arc<ConvoyMemory>,
    /// The ended launches here whose standing role is no longer declared, until they retire: no
    /// record says so of one that had ended before ([`Convoys::withdraw`]).
    withdrawn: Mutex<BTreeSet<String>>,
}

/// Declares on `service` what a snapshot of a Convoy carries: a retired launch's end entry, which
/// its record no longer holds. Declared where the store is opened, before it serves any
/// replication, so what a snapshot carries never waits on the convoy path's install.
pub fn declare_carried(service: &Service) {
    service.carry(<Resource<Convoy> as Kind>::CODE, Arc::new(crate::convoy_records::carried_ends));
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Convoys {
    /// Opens the Convoy home at `home` over `service`.
    pub fn open(home: &str, service: &Arc<Service>) -> Result<Self, String> {
        let (log, rules) = AdmittingLog::new(StoreLog::new(service.store()));
        let convoys = Home::with_log(home, log).map_err(|error| format!("Convoy home: {error:?}"))?;
        Ok(Self {
            home_name: home.to_owned(),
            service: Arc::clone(service),
            home: convoys,
            rules,
            world: Mutex::new(MemoryConvoyWorld::default()),
            memory: Arc::default(),
            withdrawn: Mutex::default(),
        })
    }

    /// The home these records are homed at.
    pub fn home(&self) -> &str {
        &self.home_name
    }

    /// The decided store these records are written to.
    pub fn service(&self) -> Arc<Service> {
        Arc::clone(&self.service)
    }

    /// This home's notes on its launches, which their readers and writers share.
    pub fn memory(&self) -> &Arc<ConvoyMemory> {
        &self.memory
    }

    /// Launch `name` of `home`, as this home's views hold it. Absence means no such replica.
    pub fn replica(&self, name: &str, home: &str) -> Result<Option<Resource<Convoy>>, String> {
        Ok(self.views()?.get::<Resource<Convoy>>(name, home).map_err(|error| error.to_string())?.map(|launch| Resource::clone(&launch)))
    }

    /// The store's views as of now, this home's writes in them.
    fn views(&self) -> Result<ViewRead, String> {
        let views = Views::of(&self.service.store()).map_err(|error| error.to_string())?;
        views.read().map_err(|error| error.to_string())
    }

    /// The newest launch of `of` homed here. Absence means none is.
    pub fn get(&self, of: &str) -> Result<Option<Resource<Convoy>>, String> {
        let newest = self.home.newest_launch(of, None).map_err(|error| format!("convoy `{of}`: {error}"))?;
        Ok(newest.map(|launch| Resource::clone(&launch)))
    }

    /// The names of the launches homed here that have not retired, from their declared index: a
    /// controller's start set. An ended launch is among them, as its submitted change requests
    /// still resolve, and nothing else wakes it once a restart has lost what it reads. One that is
    /// unreadable is not: the entry that makes it readable wakes its controllers.
    pub fn unretired_launches(&self) -> Result<Vec<String>, String> {
        let read = self.views()?;
        let unretired = read.names_at(&ConvoySpec::unretired(), &self.home_name).map_err(|error| format!("convoys: {error}"))?;
        let readable = |name: &&str| read.unreadable(<Resource<Convoy> as Kind>::CODE, name, &self.home_name).is_none();
        Ok(unretired.into_iter().filter(readable).map(str::to_owned).collect())
    }

    /// The launch named `name` (`<of>#<n>`) homed here, whether or not it is the newest.
    pub fn launch(&self, name: &str) -> Result<Option<Resource<Convoy>>, String> {
        let held = self.home.get(name).map_err(|error| format!("convoy `{name}`: {error}"))?;
        Ok(held.map(|launch| Resource::clone(&launch)))
    }

    /// The launch `name` names here: itself when it is a launch held here, else the newest launch
    /// of it.
    fn newest(&self, name: &str) -> Result<Option<Arc<Resource<Convoy>>>, WriteError<Convoy>> {
        if let Some(launch) = self.home.get(name).map_err(WriteError::Log)? {
            return Ok(Some(launch));
        }
        self.home.newest_launch(name, None).map_err(WriteError::Log)
    }

    /// The world as it is now, for one write: what the write puts in it is its own.
    fn world_now(&self) -> MemoryConvoyWorld {
        locked(&self.world).clone()
    }

    /// Edit the world the gates read; the next admission or edge reads the
    /// result. Projects stay (one entry per project admission named). The
    /// `durable`, `authority` and `holds` tables are scoped to one edge: put them
    /// here for an [`Convoys::apply`] that follows, or inside an edit's plan. Any
    /// [`Convoys::edit`] clears them when it ends, so an input put here before
    /// an unrelated edit is gone after it.
    pub fn world<T>(&self, edit: impl FnOnce(&mut MemoryConvoyWorld) -> T) -> T {
        edit(&mut locked(&self.world))
    }

    /// Reserves the next launch number of `of` here and returns the launch's name (`<of>#<n>`),
    /// for admission to key what it writes by before the launch exists. One never created is a
    /// gap in the numbers.
    pub fn reserve(&self, of: &str, now: Timestamp) -> Result<String, WriteError<Convoy>> {
        let n = self.home.reserve_launch(of, now)?;
        Ok(launch_name(of, n))
    }

    /// Admits the launch `launch` that [`Convoys::reserve`] reserved for `request.launch_of`.
    /// Refused when `launch` is not such a reservation, the machine refuses the request, or an
    /// open convoy here holds what `rule` names ([`crate::admitting::Held`]).
    pub fn create_reserved(
        &self,
        launch: &str,
        request: ConvoyRequest,
        rule: Uniqueness,
        now: Timestamp,
    ) -> Result<(), WriteError<Convoy>> {
        self.create_reserved_opening(launch, request, rule, LaunchBindings::default(), now)
    }

    /// [`Convoys::create_reserved`], opening `bindings` in the launch's own write (#5052): the
    /// launch and its account bindings commit together or not at all. A requester already holding
    /// an open binding refuses the launch.
    pub fn create_reserved_opening(
        &self,
        launch: &str,
        request: ConvoyRequest,
        rule: Uniqueness,
        bindings: LaunchBindings,
        now: Timestamp,
    ) -> Result<(), WriteError<Convoy>> {
        let n = launch
            .strip_prefix(request.launch_of.as_str())
            .and_then(|rest| rest.strip_prefix('#'))
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| WriteError::Unreserved(request.launch_of.clone(), 0))?;
        let _armed = self.rules.arm(n, Admitting { uniqueness: rule, bindings });
        self.home.create_launch(request, &self.world_now(), now, n)?;
        Ok(())
    }

    /// Applies `edge` to launch `of`, or the newest launch of `of`, through the store's log. A
    /// write refused because what it read moved is applied again to the launch as it is now.
    pub fn apply(&self, of: &str, edge: impl Into<ConvoyEdge>, now: Timestamp) -> Result<Version, WriteError<Convoy>> {
        let edge = edge.into();
        loop {
            let current = self.newest(of)?.ok_or_else(|| WriteError::Unknown(of.to_owned()))?;
            match self.home.apply_to(&current, edge.clone(), &self.world_now(), now) {
                Err(WriteError::Log(error)) if error.moved().is_some() => continue,
                applied => return applied.map(|(written, _)| written.version()),
            }
        }
    }

    /// Works out edges from `name`'s current record and the world, then
    /// applies them in order, each under the version the one before it left,
    /// so the log refuses the rest once another write lands between the read
    /// and the edges. Such a refusal reads the newest launch again and plans
    /// again from it: each one means another write committed. Returns how many
    /// applied, over every plan, and what the last plan returned beside its
    /// edges; the first other refusal stops the rest and says how many applied
    /// before it. The plan records its durability and authority inputs in the
    /// edit's own copy of the world, and any put in the world for the edit are
    /// cleared once it ends, so the world does not grow with the edits.
    ///
    /// `plan` must only read the record and record its gate inputs, so it can be run again.
    pub fn edit<T>(
        &self,
        name: &str,
        now: Timestamp,
        plan: impl FnMut(&Resource<Convoy>, &mut MemoryConvoyWorld) -> Result<(Vec<ConvoyEdge>, T), String>,
    ) -> Result<(usize, T), EditError> {
        self.edit_on(&self.home, name, now, plan)
    }

    /// [`Convoys::edit`], opening `bindings` in the transaction of the first edge it applies
    /// (#5052): a roll's new requesters are bound by the edge that adds them, so no reader sees
    /// them unbound. A requester already holding an open binding keeps it. An edit that applies
    /// no edge opens nothing and is refused, as admission's bindings would be lost.
    pub fn edit_opening<T>(
        &self,
        name: &str,
        now: Timestamp,
        bindings: LaunchBindings,
        plan: impl FnMut(&Resource<Convoy>, &mut MemoryConvoyWorld) -> Result<(Vec<ConvoyEdge>, T), String>,
    ) -> Result<(usize, T), EditError> {
        if bindings.is_empty() {
            return self.edit(name, now, plan);
        }
        let log = OpeningLog::new(StoreLog::new(self.service.store()), bindings);
        let opening = Home::with_log(self.home_name.as_str(), log)
            .map_err(|error| EditError::Write { error: format!("Convoy home: {error:?}"), applied: 0 })?;
        let (applied, output) = self.edit_on(&opening, name, now, plan)?;
        if !opening.log().opened() {
            let error = format!("convoy `{name}`: the edit applied no edge, so its account bindings were not opened");
            return Err(EditError::Write { error, applied });
        }
        Ok((applied, output))
    }

    /// [`Convoys::edit`] through `home`'s log.
    fn edit_on<T, L: Log<Convoy>>(
        &self,
        home: &Home<Convoy, L>,
        name: &str,
        now: Timestamp,
        mut plan: impl FnMut(&Resource<Convoy>, &mut MemoryConvoyWorld) -> Result<(Vec<ConvoyEdge>, T), String>,
    ) -> Result<(usize, T), EditError> {
        let mut applied = 0;
        let result = loop {
            match self.plan_and_apply(home, name, now, &mut plan, &mut applied) {
                Ok(Some(output)) => break Ok((applied, output)),
                Ok(None) => continue,
                Err(error) => break Err(error),
            }
        };
        let mut shared = locked(&self.world);
        shared.durable = Default::default();
        shared.authority = Default::default();
        shared.holds = Default::default();
        result
    }

    /// One round of [`Convoys::edit`]: none when an edge was refused because what it read moved.
    fn plan_and_apply<T, L: Log<Convoy>>(
        &self,
        home: &Home<Convoy, L>,
        name: &str,
        now: Timestamp,
        plan: &mut impl FnMut(&Resource<Convoy>, &mut MemoryConvoyWorld) -> Result<(Vec<ConvoyEdge>, T), String>,
        applied: &mut usize,
    ) -> Result<Option<T>, EditError> {
        let launch = self.newest(name).map_err(|error| EditError::Write { error: format!("{error:?}"), applied: *applied })?;
        let launch = launch.ok_or_else(|| EditError::Unknown(name.to_owned()))?;
        let mut world = self.world_now();
        let (edges, output) = plan(&launch, &mut world).map_err(|reason| EditError::Plan { reason, applied: *applied })?;
        let mut current = Resource::clone(&launch);
        for edge in edges {
            let kind = format!("{:?}", edge.kind());
            current = match home.apply_to(&current, edge, &world, now) {
                Ok((written, _)) => written,
                Err(WriteError::Log(error)) if error.moved().is_some() => return Ok(None),
                Err(WriteError::Refused(refusal)) => return Err(EditError::Refused { edge: kind, refusal, applied: *applied }),
                Err(other) => return Err(EditError::Write { error: format!("{other:?}"), applied: *applied }),
            };
            *applied += 1;
        }
        Ok(Some(output))
    }

    /// Each home's log sequence now.
    pub fn position(&self) -> Result<std::collections::BTreeMap<String, u64>, String> {
        flotilla_engine_store::follow::position_on(&self.service).map_err(|error| error.to_string())
    }

    /// Delivers launch `name`, or the newest launch of `name`, as `disposition`, unless `evidence`
    /// names a message no completion claim covers, unless any of it was written after the position
    /// it was read from: that is checked in the Deliver edge's own transaction, so nothing written
    /// before the edge commits goes unseen, and unless the convoy itself moved since it was read. A
    /// convoy already delivered or retired is left as it is.
    pub fn deliver(&self, name: &str, now: Timestamp, disposition: &str, evidence: SettlementEvidence) -> Result<Delivery, EditError> {
        let homes = self.service.homes();
        let current = self.newest(name).map_err(|error| EditError::Write { error: format!("{error:?}"), applied: 0 })?;
        let current = current.ok_or_else(|| EditError::Unknown(name.to_owned()))?;
        if matches!(current.label(), ConvoyLabel::Delivered | ConvoyLabel::Retired) {
            return Ok(Delivery::Delivered);
        }
        let uncovered = Ref::new(format!("{name}/uncovered"));
        let mut world = self.world_now();
        world.uncovered.put(&uncovered, evidence.uncovered.clone());
        let log = ConvoyLog::checking(StoreLog::new(self.service.store()), homes, evidence);
        let delivering = Home::with_log(self.home_name.as_str(), log)
            .map_err(|error| EditError::Write { error: format!("Convoy home: {error:?}"), applied: 0 })?;
        let deliver = Deliver { disposition: disposition.to_owned(), uncovered: Some(uncovered) };
        let applied = delivering.apply_to(&current, deliver, &world, now);
        let moved = delivering.log().moved();
        match (applied, moved) {
            (Ok(_), _) => Ok(Delivery::Delivered),
            (Err(_), Some(why)) => Ok(Delivery::Moved(why)),
            (Err(WriteError::Log(error)), None) if error.moved().is_some() => Ok(Delivery::Moved(error.to_string())),
            (Err(WriteError::Refused(ConvoyRefusal::WorkUncovered(messages))), None) => Ok(Delivery::Uncovered(messages)),
            (Err(WriteError::Refused(refusal)), None) => Err(EditError::Refused { edge: "Deliver".into(), refusal, applied: 0 }),
            (Err(other), None) => Err(EditError::Write { error: format!("{other:?}"), applied: 0 }),
        }
    }

    /// Takes ended launch `name`'s standing role as no longer declared: the role holds it no more,
    /// whenever its other holds release. Kept in memory: after a restart, the next set of roles this
    /// home is sent says it again.
    pub fn withdraw(&self, name: &str) {
        locked(&self.withdrawn).insert(name.to_owned());
    }

    /// Whether launch `name`'s role was withdrawn after it ended.
    pub fn withdrawn(&self, name: &str) -> bool {
        locked(&self.withdrawn).contains(name)
    }

    /// Retires launch `name` homed here once it has ended and nothing holds it: its holds are
    /// read in place ([`holds`]), then Retire applies with what was read, so the log
    /// records why it retired. A hold that appears after the read finds the
    /// convoy retired, and its dependent takes it as gone. One the archive removes meanwhile is gone.
    /// The standing role of a withdrawn one does not hold it.
    pub fn retire(&self, name: &str, now: Timestamp) -> Result<Retirement, String> {
        // One that will not be tried again needs no withdrawal remembered.
        let done = |retirement| {
            locked(&self.withdrawn).remove(name);
            Ok(retirement)
        };
        let Some(current) = self.launch(name)? else { return done(Retirement::Gone) };
        match current.label() {
            ConvoyLabel::Open => return Ok(Retirement::NotEnded),
            ConvoyLabel::Retired => return done(Retirement::Retired),
            ConvoyLabel::Delivered | ConvoyLabel::Abandoned => {}
        }
        let namesakes = namesakes(&self.service, name, &self.home_name)?;
        let held = in_place(&self.service, |read| match read.get(name, &self.home_name)? {
            Some(convoy) => holds(read, &convoy, &namesakes).map(Some),
            None => Ok::<_, HoldsError>(None),
        })?;
        let Some(mut held) = held.map_err(|error| format!("convoy `{name}`'s holds: {error}"))? else { return done(Retirement::Gone) };
        if self.withdrawn(name) {
            held.retain(|hold| !hold.starts_with(STANDING_ROLE));
        }
        if !held.is_empty() {
            return Ok(Retirement::Held(held));
        }
        let reference = format!("{name}/holds");
        let edited = self.edit(name, now, |current, world| {
            // Its ender and the home's follower may both try it: the second finds it retired.
            if current.label() == ConvoyLabel::Retired {
                return Ok((Vec::new(), ()));
            }
            world.holds.put(&Ref::new(reference.as_str()), held.clone());
            Ok((vec![Retire { holds: Ref::new(reference.as_str()) }.into()], ()))
        });
        let (applied, ()) = match edited {
            Err(EditError::Unknown(_)) => return done(Retirement::Gone),
            edited => edited.map_err(|error| error.to_string())?,
        };
        if applied > 0 {
            tracing::info!(convoy = name, "convoy retired: nothing holds it");
        }
        done(Retirement::Retired)
    }
}

/// What [`Convoys::retire`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Retirement {
    /// The convoy is open.
    NotEnded,
    /// It ended, and these dependents still hold it.
    Held(BTreeSet<String>),
    /// It is retired.
    Retired,
    /// It is not at this home: the archive removed it, or it was never here. Nothing retires it later.
    Gone,
}

/// Why [`Convoys::edit`] wrote nothing more.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    /// No Convoy of that name is homed here.
    Unknown(String),
    /// The caller's plan found nothing to do with the record as it is, after `applied` edges an
    /// earlier plan of the edit applied.
    Plan { reason: String, applied: usize },
    /// The machine refused an edge, after `applied` earlier ones.
    Refused { edge: String, refusal: ConvoyRefusal, applied: usize },
    /// The log or a declaration fault, after `applied` earlier edges.
    Write { error: String, applied: usize },
}

impl std::fmt::Display for EditError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EditError::Unknown(name) => write!(f, "convoy `{name}` is not on the engine at this home"),
            EditError::Plan { reason, .. } => f.write_str(reason),
            EditError::Refused { edge, refusal, .. } => write!(f, "the engine refused {edge}: {refusal:?}"),
            EditError::Write { error, .. } => write!(f, "the engine did not write: {error}"),
        }
    }
}

/// The newest of one name's launches at one home, as `by_launch` orders them: refused while one
/// that is unreadable is, or may be, newer.
pub(crate) fn newest_launch(mut launches: Selected<Found<Resource<Convoy>>>) -> Result<Option<Found<Resource<Convoy>>>, StoreError> {
    let newest = launches.found.pop();
    let number = newest.as_ref().map(|launch| launch.value.spec().launch);
    launches.unless(|held| {
        let held = split_launch(&held.identity.name).map(|(_, number)| number);
        held.is_none_or(|held| number.is_none_or(|number| held > number))
    })?;
    Ok(newest)
}
