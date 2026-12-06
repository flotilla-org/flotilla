//! The account kinds on the engine, their only path (#3824 layer 1).
//!
//! [`EngineAccounts`] is the [`AccountRecords`] port over the decided store. This home writes its
//! own bindings through the AccountBinding machine and its own provisions through the plain-kind
//! port; every home's are read from resident maps kept current by following the log, the way
//! the store's replicas receive them. No old-store record is written or read.
//!
//! A binding is never revived (ADR 0064), so on the engine a requester's bindings are named by
//! their opening (`<requester binding name>.<opened_at micros>`): a rebind closes the open one
//! where it is and opens the next under its own name. Readers find a requester's binding by its
//! requester and requirement, never by a fixed name.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_engine_store::{
    follow::{Followed, Follower},
    open_home_with,
    plain::{PendingChange, Plain, PlainError, PlainLog},
    StoreLog,
};
use flotilla_resources::account_access::{
    binding_name, requester_parts, AccessName, AccountBindingSpec, AccountChange, AccountProvisionSpec, AccountRecords, BindingRecord,
    BindingState as OldState, EpochEntry, GrantName, GrantScope, PendingBinding, ProvisionRecord, ProvisionWrite, ACCOUNT_BINDING_LABEL,
    ACCOUNT_CREDENTIAL_LABEL,
};
use flotilla_resources::engine_records::{CommitMark, KindRecords, LogPosition, Record, Since, Ticks, WriteError as RecordWriteError};
use flotilla_resources::ownership::{OwnerRule, Ownership};
use flotilla_resources::CONVOY_LABEL;
use flotilla_schema::{Identity, Kind, KindCode, NewChange, Ref, State, Text, Timestamp};
use flotilla_schema_sqlite::{stream::Service, Read, StoreError, Write};
use flotilla_state_machines::{EdgeEventOf, Home, InputRead, Log, LogError, Machine, Resource, StoredState, Version, WriteError};
use futures::stream::BoxStream;

use chrono::{DateTime, Utc};

use super::reads::created_at;
use super::resume::{followed_since, logged_since};
use super::watch::CommitsSeen;
use super::watch::EngineWatch;
use crate::stored::account::{AccountBinding, BindingEdge, BindingSpec, BindingState, Close, ObserveEpoch, ProvisionSpec, Regrant, Revoke};

/// The writer recorded on this home's account writes.
const WRITER: &str = "account-records";

const BINDING: KindCode = <Resource<AccountBinding> as Kind>::CODE;
const PROVISION: KindCode = <ProvisionSpec as Kind>::CODE;

/// The engine's name of a requester's binding opened at `opened_at`.
pub fn engine_binding_name(requester: &str, opened_at: Timestamp) -> String {
    format!("{requester}.{}", opened_at.micros())
}

/// Every home's bindings and provisions, as this store holds them.
struct Resident {
    follower: Follower,
    bindings: Bindings,
    provisions: Provisions,
    created: Created,
}

/// The account records of the decided store at one home.
///
/// Reads catch the resident maps up with the log first, synchronously on a read connection, on
/// the caller's thread: a short read of the entries since the last pass, as the Convoy and
/// Message paths read the store. The change stream does the same every [`POLL`].
pub struct EngineAccounts {
    service: Arc<Service>,
    home: String,
    bindings: Mutex<Home<AccountBinding, BindingLog>>,
    provisions: PlainLog,
    resident: Mutex<Resident>,
    /// Whether the store has committed since the resident map was last brought up to it.
    commits: CommitsSeen,
    clock: Arc<dyn flotilla_resources::Clock>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store_error(error: StoreError) -> String {
    error.to_string()
}

impl EngineAccounts {
    /// Opens this home's binding writer over `service`, restored from the store, and reads
    /// every home's account records.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = StoreLog::new(service.store());
        let home = log.home().to_owned();
        let bindings = open_home_with(&log, BindingLog { inner: log.clone(), opening: None, opened: None })?;
        let provisions = PlainLog::new(service.store());
        let resident = Resident {
            follower: Follower::new([BINDING, PROVISION]),
            bindings: BTreeMap::new(),
            provisions: BTreeMap::new(),
            created: BTreeMap::new(),
        };
        let accounts = Self {
            commits: CommitsSeen::follow(&service, [BINDING, PROVISION]),
            service,
            home,
            bindings: Mutex::new(bindings),
            provisions,
            resident: Mutex::new(resident),
            clock,
        };
        let homes = accounts.service.homes();
        {
            let mut resident = locked(&accounts.resident);
            accounts
                .service
                .with_store(|store| {
                    let mut read = store.read()?;
                    resident.follower.start(&mut read, &homes)?;
                    for home in &homes {
                        rescan(&mut read, &mut resident, home)?;
                    }
                    Ok(())
                })
                .map_err(store_error)?;
        }
        Ok(accounts)
    }

    /// Brings the resident maps up to the store: every entry written since the last refresh.
    fn refresh(&self) -> Result<MutexGuard<'_, Resident>, String> {
        let mut resident = locked(&self.resident);
        if !self.commits.take() {
            return Ok(resident);
        }
        let homes = self.service.homes();
        self.service
            .with_reader(|store| {
                let mut read = store.read()?;
                let followed = resident.follower.pass(&mut read, &homes)?;
                for followed in followed {
                    match followed {
                        Followed::Changed(identity) => reload(&mut read, &mut resident, &identity)?,
                        Followed::Rescan(home) => rescan(&mut read, &mut resident, &home)?,
                    }
                }
                Ok(())
            })
            .map_err(store_error)
            .inspect_err(|_| self.commits.give_back())?;
        Ok(resident)
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// The requester's open binding homed here, if any.
    fn open_binding(&self, requester: &flotilla_schema::Address, access: &AccessName) -> Option<String> {
        open_binding_in(&locked(&self.bindings), requester, access)
    }

    fn create(&self, pending: &PendingBinding) -> Result<(), String> {
        let spec = binding_spec(&pending.spec);
        let name = engine_binding_name(&pending.name, spec.opened_at);
        locked(&self.bindings)
            .create(name.clone(), spec, &(), pending.spec.opened_at)
            .map(drop)
            .map_err(|error| format!("open account binding `{name}`: {error:?}"))
    }

    fn apply(&self, binding: &BindingRecord, edge: impl Into<BindingEdge>, now: Timestamp) -> Result<(), String> {
        if binding.home != self.home {
            return Err(BINDING_OWNERSHIP.refusal(&binding.name, &[&binding.home]));
        }
        let mut home = locked(&self.bindings);
        match home.get(&binding.name) {
            Some(current) if current.version().0.to_string() == binding.version => {}
            Some(_) => return Err(format!("account binding `{}` moved since it was read", binding.name)),
            None => return Err(format!("account binding `{}` is not held here", binding.name)),
        }
        home.apply(&binding.name, edge, &(), now).map(drop).map_err(|error| match error {
            WriteError::Refused(refusal) => format!("account binding `{}` refused: {refusal:?}", binding.name),
            other => format!("account binding `{}`: {other:?}", binding.name),
        })
    }
}

/// The requester's open binding of `access` that `home` holds, if any.
fn open_binding_in(home: &Home<AccountBinding, BindingLog>, requester: &flotilla_schema::Address, access: &AccessName) -> Option<String> {
    home.resources()
        .find(|binding| {
            binding.spec().requester == *requester && binding.spec().requirement == *access && matches!(binding.state(), BindingState::Open)
        })
        .map(|binding| binding.name().to_owned())
}

/// The binding log: the store log's writes, and a rebind's close writing the next binding in its
/// own transaction, so the requester is never left with none open, or with two.
struct BindingLog {
    inner: StoreLog,
    /// The binding the next edge, a rebind's close, opens beside it.
    opening: Option<Resource<AccountBinding>>,
    /// The binding that close opened, as committed.
    opened: Option<Resource<AccountBinding>>,
}

impl Log<AccountBinding> for BindingLog {
    fn create(
        &mut self,
        writer: &str,
        at: Timestamp,
        resource: &Resource<AccountBinding>,
        reads: &[InputRead],
    ) -> Result<Version, LogError> {
        self.inner.create(writer, at, resource, reads)
    }

    fn edge(
        &mut self,
        writer: &str,
        previous: &StoredState<AccountBinding>,
        next: &Resource<AccountBinding>,
        event: &EdgeEventOf<AccountBinding>,
    ) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    fn edge_with_writes(
        &mut self,
        writer: &str,
        previous: &StoredState<AccountBinding>,
        next: &Resource<AccountBinding>,
        event: &EdgeEventOf<AccountBinding>,
        writes: &[<AccountBinding as Machine>::Write],
    ) -> Result<Version, LogError> {
        let Some(opening) = self.opening.take() else { return self.inner.edge_with_writes(writer, previous, next, event, writes) };
        let mut opened = None;
        let version = self.inner.edge_and(writer, previous, next, event, writes, |write, change| {
            // The closed binding is closed by now: any other open one makes two.
            if let Some(other) = open_binding_written(write, &opening)? {
                return Err(LogError::new(format!("account binding `{other}` is open for the requirement too")));
            }
            let stamp = write.insert(opening.name(), &opening, change).map_err(LogError::new)?;
            let stored = write.load::<Resource<AccountBinding>>(stamp.id).map_err(LogError::new)?;
            opened = Some(stored.ok_or_else(|| LogError::new("opened binding not found"))?.value);
            Ok(())
        })?;
        self.opened = opened;
        Ok(version)
    }
}

/// An open binding homed here of `opening`'s requester and requirement, as `write` reads it.
fn open_binding_written(write: &mut Write<'_>, opening: &Resource<AccountBinding>) -> Result<Option<String>, LogError> {
    let spec = opening.spec();
    let home = flotilla_schema_sqlite::LogReads::home(write).to_owned();
    let query = BindingSpec::by_requester(&spec.requester);
    let mut after = None;
    loop {
        let page = write.page(&query, after.as_ref(), 64).map_err(LogError::new)?;
        for id in page.ids {
            let Some(binding) = write.load::<Resource<AccountBinding>>(id).map_err(LogError::new)? else { continue };
            if binding.home == home
                && binding.value.spec().requirement == spec.requirement
                && matches!(binding.value.state(), BindingState::Open)
            {
                return Ok(Some(binding.name));
            }
        }
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(None),
        }
    }
}

/// Reads `identity` again into the resident maps: its current rows, or none once deleted.
fn reload(read: &mut Read<'_>, resident: &mut Resident, identity: &Identity) -> Result<(), StoreError> {
    let key = (identity.home.clone(), identity.name.clone());
    let id = read.resolve(identity.kind, &identity.name, &identity.home)?;
    let created_key = (identity.kind, identity.home.clone(), identity.name.clone());
    let mut held = false;
    if identity.kind == BINDING {
        match id.map(|id| read.load::<Resource<AccountBinding>>(id)).transpose()?.flatten() {
            Some(loaded) => {
                resident.bindings.insert(key, loaded.value.with_identity(&loaded.name, loaded.version));
                held = true;
            }
            None => {
                resident.bindings.remove(&key);
            }
        }
    } else if identity.kind == PROVISION {
        match id.map(|id| read.load::<ProvisionSpec>(id)).transpose()?.flatten() {
            Some(loaded) => {
                resident
                    .provisions
                    .insert(key, Plain { name: loaded.name, home: loaded.home, version: loaded.version, spec: loaded.value });
                held = true;
            }
            None => {
                resident.provisions.remove(&key);
            }
        }
    }
    // Only a held record has a creation time: an identity named before its create has none.
    match id.filter(|_| held) {
        Some(id) => resident.created.insert(created_key, created_at(read, id)?),
        None => resident.created.remove(&created_key),
    };
    Ok(())
}

type Bindings = BTreeMap<(String, String), Resource<AccountBinding>>;
type Provisions = BTreeMap<(String, String), Plain<ProvisionSpec>>;
/// When each held record was created, by kind, home and name.
type Created = BTreeMap<(KindCode, String, String), DateTime<Utc>>;

/// Reads every account record homed at `home` into the resident maps, in place of what they held.
fn rescan(read: &mut Read<'_>, resident: &mut Resident, home: &str) -> Result<(), StoreError> {
    let (bindings, provisions, created) = scan_home(read, home)?;
    resident.bindings.retain(|(owner, _), _| owner != home);
    resident.provisions.retain(|(owner, _), _| owner != home);
    resident.created.retain(|(_, owner, _), _| owner != home);
    resident.bindings.extend(bindings);
    resident.provisions.extend(provisions);
    resident.created.extend(created);
    Ok(())
}

/// Every account record homed at `home`, and when each was created.
fn scan_home(read: &mut Read<'_>, home: &str) -> Result<(Bindings, Provisions, Created), StoreError> {
    let mut bindings = Bindings::new();
    let mut created = Created::new();
    let mut after = None;
    loop {
        let page = read.scan::<Resource<AccountBinding>>(home, after, 64)?;
        for id in page.ids {
            if let Some(loaded) = read.load::<Resource<AccountBinding>>(id)? {
                created.insert((BINDING, home.to_owned(), loaded.name.clone()), created_at(read, id)?);
                bindings.insert((home.to_owned(), loaded.name.clone()), loaded.value.with_identity(&loaded.name, loaded.version));
            }
        }
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    let mut provisions = Provisions::new();
    let mut after = None;
    loop {
        let page = read.scan::<ProvisionSpec>(home, after, 64)?;
        for id in page.ids {
            if let Some(loaded) = read.load::<ProvisionSpec>(id)? {
                created.insert((PROVISION, home.to_owned(), loaded.name.clone()), created_at(read, id)?);
                provisions.insert(
                    (home.to_owned(), loaded.name.clone()),
                    Plain { name: loaded.name, home: loaded.home, version: loaded.version, spec: loaded.value },
                );
            }
        }
        after = page.next;
        if after.is_none() {
            return Ok((bindings, provisions, created));
        }
    }
}

/// The engine's binding spec of an old-shape binding.
pub fn binding_spec(old: &AccountBindingSpec) -> BindingSpec {
    BindingSpec {
        requester: old.requester.clone(),
        item: old.item.as_str().into(),
        requirement: old.requirement.clone(),
        credential: old.credential.clone(),
        account: old.account.as_deref().map(Text::from),
        grants: old.grants.clone(),
        candidates: old.candidates.clone(),
        exclusions: old.exclusions.iter().map(|(name, reason)| (name.clone(), reason.into())).collect(),
        selection: old.selection.clone(),
        epochs: old.epochs.clone(),
        opened_at: old.opened_at,
    }
}

/// The engine's state of an old-shape binding state.
pub fn binding_state(old: &OldState) -> BindingState {
    match old {
        OldState::Open => BindingState::Open,
        OldState::Closed { reason, delivered_until } => {
            BindingState::Closed { reason: reason.as_str().into(), delivered_until: *delivered_until }
        }
        OldState::Revoked { reason, delivered_until } => {
            BindingState::Revoked { reason: reason.as_str().into(), delivered_until: *delivered_until }
        }
    }
}

fn record(binding: &Resource<AccountBinding>, home: &str) -> BindingRecord {
    let spec = binding.spec();
    let stored = binding.stored_state();
    let state = match &stored.value {
        BindingState::Open => OldState::Open,
        BindingState::Closed { reason, delivered_until } => {
            OldState::Closed { reason: reason.to_string(), delivered_until: *delivered_until }
        }
        BindingState::Revoked { reason, delivered_until } => {
            OldState::Revoked { reason: reason.to_string(), delivered_until: *delivered_until }
        }
    };
    BindingRecord {
        name: binding.name().to_owned(),
        home: home.to_owned(),
        version: binding.version().0.to_string(),
        spec: AccountBindingSpec {
            requester: spec.requester.clone(),
            item: spec.item.to_string(),
            requirement: spec.requirement.clone(),
            credential: spec.credential.clone(),
            account: spec.account.as_deref().map(String::from),
            grants: spec.grants.clone(),
            candidates: spec.candidates.clone(),
            exclusions: spec.exclusions.iter().map(|(name, reason)| (name.clone(), reason.to_string())).collect(),
            selection: spec.selection.clone(),
            epochs: spec.epochs.clone(),
            opened_at: spec.opened_at,
            state: State::new(state, stored.since),
        },
    }
}

/// The engine's provision spec of an old-shape one.
pub fn provision_spec(old: &AccountProvisionSpec) -> ProvisionSpec {
    ProvisionSpec {
        binding: Ref::new(old.binding.name.clone(), old.binding.home.clone()),
        place: old.place.as_str().into(),
        environment_kind: old.environment_kind.as_str().into(),
        plan: old.plan.clone(),
        home: old.home.as_str().into(),
        delivered: old.delivered.clone(),
    }
}

fn provision_record(provision: &Plain<ProvisionSpec>) -> ProvisionRecord {
    let spec = &provision.spec;
    ProvisionRecord {
        name: provision.name.clone(),
        home: provision.home.clone(),
        version: provision.version.to_string(),
        spec: AccountProvisionSpec {
            binding: Ref::new(spec.binding.name.clone(), spec.binding.home.clone()),
            place: spec.place.to_string(),
            environment_kind: spec.environment_kind.to_string(),
            plan: spec.plan.clone(),
            home: spec.home.to_string(),
            delivered: spec.delivered.clone(),
        },
    }
}

fn convoy_of(binding: &Resource<AccountBinding>) -> Option<String> {
    requester_parts(&binding.spec().requester).map(|(convoy, _)| convoy)
}

/// The requester's current binding among `bindings`: its open one, or else its latest opened.
fn current<'a>(
    bindings: impl Iterator<Item = (&'a String, &'a Resource<AccountBinding>)>,
) -> Option<(&'a String, &'a Resource<AccountBinding>)> {
    bindings.max_by_key(|(_, binding)| (matches!(binding.state(), BindingState::Open), binding.spec().opened_at))
}

#[async_trait::async_trait]
impl AccountRecords for EngineAccounts {
    async fn binding(&self, _namespace: &str, name: &str) -> Result<Option<BindingRecord>, String> {
        let resident = self.refresh()?;
        Ok(resident.bindings.iter().find(|((_, held), _)| held == name).map(|((home, _), binding)| record(binding, home)))
    }

    async fn binding_archived(&self, _namespace: &str, binding: &Ref<AccountBindingSpec>) -> Result<bool, String> {
        let identity = Identity { kind: BINDING, name: binding.name.to_string(), home: binding.home.to_string() };
        self.service.with_reader(|store| flotilla_engine_store::archive::archived(&mut store.read()?, &identity)).map_err(store_error)
    }

    async fn requester_binding(
        &self,
        _namespace: &str,
        convoy: &str,
        role: &str,
        access: &AccessName,
    ) -> Result<Option<BindingRecord>, String> {
        let resident = self.refresh()?;
        let bindings = resident.bindings.iter().filter(|(_, binding)| {
            binding.spec().requirement == *access
                && requester_parts(&binding.spec().requester).is_some_and(|(c, r)| c == convoy && r == role)
        });
        Ok(current(bindings.map(|((home, _), binding)| (home, binding))).map(|(home, binding)| record(binding, home)))
    }

    async fn convoy_bindings(&self, _namespace: &str, convoy: &str, local: bool) -> Result<Vec<BindingRecord>, String> {
        let resident = self.refresh()?;
        Ok(resident
            .bindings
            .iter()
            .filter(|((home, _), binding)| (!local || *home == self.home) && convoy_of(binding).as_deref() == Some(convoy))
            .map(|((home, _), binding)| record(binding, home))
            .collect())
    }

    async fn bound_convoys(&self, _namespace: &str, credentials: &[String]) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
        let resident = self.refresh()?;
        let local = resident.bindings.iter().filter(|((home, _), _)| *home == self.home).map(|(_, binding)| binding);
        let mut using = BTreeSet::new();
        let mut bound = BTreeSet::new();
        for binding in local {
            let Some(convoy) = convoy_of(binding) else { continue };
            if credentials.iter().any(|credential| *credential == binding.spec().credential.0) {
                using.insert(convoy.clone());
            }
            bound.insert(convoy);
        }
        Ok((using, bound))
    }

    async fn open(&self, _namespace: &str, bindings: Vec<PendingBinding>) -> Result<(), String> {
        for pending in bindings {
            if self.open_binding(&pending.spec.requester, &pending.spec.requirement).is_some() {
                continue;
            }
            self.create(&pending)?;
        }
        Ok(())
    }

    async fn end(&self, _namespace: &str, binding: &BindingRecord, state: OldState, now: Timestamp) -> Result<(), String> {
        match state {
            OldState::Closed { reason, delivered_until } => self.apply(binding, Close { reason, delivered_until }, now),
            OldState::Revoked { reason, delivered_until } => self.apply(binding, Revoke { reason, delivered_until }, now),
            OldState::Open => Err(format!("account binding `{}` cannot be ended as open", binding.name)),
        }
    }

    async fn regrant(&self, _namespace: &str, binding: &BindingRecord, grants: BTreeMap<GrantName, GrantScope>) -> Result<(), String> {
        self.apply(binding, Regrant { grants }, self.now())
    }

    async fn observe_epoch(&self, _namespace: &str, binding: &BindingRecord, epoch: EpochEntry) -> Result<(), String> {
        self.apply(binding, ObserveEpoch { epoch: epoch.epoch.into(), observed_at: epoch.observed_at }, epoch.observed_at)
    }

    /// Closes the requester's open binding and opens the next in one write, which checks that no
    /// other binding of the requirement is open. A requester with none open is bound by the create
    /// alone.
    async fn rebind(
        &self,
        _namespace: &str,
        opened: PendingBinding,
        delivered_until: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<(), String> {
        let spec = binding_spec(&opened.spec);
        let name = engine_binding_name(&opened.name, spec.opened_at);
        let mut home = locked(&self.bindings);
        let Some(current) = open_binding_in(&home, &spec.requester, &spec.requirement) else {
            return home
                .create(name.clone(), spec, &(), opened.spec.opened_at)
                .map(drop)
                .map_err(|error| format!("open account binding `{name}`: {error:?}"));
        };
        let next = Resource::stored(name.clone(), spec, State::new(BindingState::Open, opened.spec.opened_at), Version(0));
        home.log_mut().opening = Some(next);
        let closed = home.apply(&current, Close { reason: "rebind".to_string(), delivered_until }, &(), now);
        home.log_mut().opening = None;
        closed.map_err(|error| format!("rebind account binding `{current}` to `{name}`: {error:?}"))?;
        let opened = home.log_mut().opened.take().ok_or_else(|| format!("account binding `{name}` was not opened by its rebind"))?;
        home.restore(opened).map(drop).map_err(|error| format!("account binding `{name}`: {error:?}"))
    }

    async fn provision(&self, _namespace: &str, name: &str) -> Result<Option<ProvisionRecord>, String> {
        let resident = self.refresh()?;
        Ok(resident.provisions.get(&(self.home.clone(), name.to_owned())).map(provision_record))
    }

    async fn binding_provisions(&self, _namespace: &str, bindings: &[String], local: bool) -> Result<Vec<ProvisionRecord>, String> {
        let resident = self.refresh()?;
        Ok(resident
            .provisions
            .iter()
            .filter(|((home, _), provision)| {
                (!local || *home == self.home) && bindings.iter().any(|binding| *binding == provision.spec.binding.name)
            })
            .map(|(_, provision)| provision_record(provision))
            .collect())
    }

    async fn local_provisions(&self, _namespace: &str) -> Result<Vec<ProvisionRecord>, String> {
        let resident = self.refresh()?;
        Ok(resident
            .provisions
            .iter()
            .filter(|((home, _), _)| *home == self.home)
            .map(|(_, provision)| provision_record(provision))
            .collect())
    }

    async fn record_provision(
        &self,
        _namespace: &str,
        name: &str,
        _convoy: &str,
        spec: &AccountProvisionSpec,
        replace: bool,
    ) -> Result<(), String> {
        let spec = provision_spec(spec);
        let now = self.now();
        let written = match self.provisions.get::<ProvisionSpec>(name, &self.home).map_err(|error| error.to_string())? {
            Some(existing) if !replace || existing.spec == spec => return Ok(()),
            Some(existing) => {
                self.provisions.edit(name, existing.version, &spec, &PendingChange::new(NewChange::new(WRITER, now))).map(drop)
            }
            None => self.provisions.create(name, &spec, &PendingChange::new(NewChange::new(WRITER, now))).map(drop),
        };
        written.map_err(|error| format!("record account provision `{name}`: {error}"))
    }

    async fn update_provision(
        &self,
        _namespace: &str,
        provision: &ProvisionRecord,
        spec: &AccountProvisionSpec,
    ) -> Result<ProvisionWrite, String> {
        let version = provision.version.parse::<u64>().map_err(|error| format!("provision version: {error}"))?;
        match self.provisions.edit(&provision.name, version, &provision_spec(spec), &PendingChange::new(NewChange::new(WRITER, self.now())))
        {
            Ok(_) => Ok(ProvisionWrite::Written),
            Err(PlainError::Conflict { .. } | PlainError::Missing { .. }) => Ok(ProvisionWrite::Superseded),
            Err(error) => Err(format!("write account provision `{}`: {error}", provision.name)),
        }
    }

    async fn delete_provision(&self, _namespace: &str, name: &str) -> Result<(), String> {
        let Some(existing) = self.provisions.get::<ProvisionSpec>(name, &self.home).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        match self.provisions.delete::<ProvisionSpec>(name, existing.version, &PendingChange::new(NewChange::new(WRITER, self.now()))) {
            Ok(()) | Err(PlainError::Missing { .. }) => Ok(()),
            Err(error) => Err(format!("remove account provision `{name}`: {error}")),
        }
    }

    async fn changes(&self, _namespace: &str) -> Result<BoxStream<'static, Result<AccountChange, String>>, String> {
        let watch = EngineWatch::start(Arc::clone(&self.service), [BINDING, PROVISION]).map_err(store_error)?;
        let stream = futures::stream::unfold((watch, std::collections::VecDeque::new()), |(mut watch, mut queue)| async move {
            loop {
                if let Some(change) = queue.pop_front() {
                    return Some((Ok(change), (watch, queue)));
                }
                let found = watch
                    .next(|read, followed| {
                        let mut changes = Vec::new();
                        for followed in followed {
                            match followed {
                                Followed::Changed(identity) => changes.extend(change(read, &identity)?),
                                Followed::Rescan(home) => changes.extend(rescanned(read, &home)?),
                            }
                        }
                        Ok(changes)
                    })
                    .await;
                match found {
                    Ok(changes) => queue.extend(changes),
                    Err(error) => return Some((Err(error.to_string()), (watch, queue))),
                }
            }
        });
        Ok(Box::pin(stream))
    }
}

/// The change `identity`'s entry makes, as the controllers are woken by it. A provision's convoy
/// is its binding's, while this store holds the binding.
fn change(read: &mut Read<'_>, identity: &Identity) -> Result<Option<AccountChange>, StoreError> {
    let id = read.resolve(identity.kind, &identity.name, &identity.home)?;
    if identity.kind == BINDING {
        let convoy =
            id.map(|id| read.load::<Resource<AccountBinding>>(id)).transpose()?.flatten().and_then(|loaded| convoy_of(&loaded.value));
        return Ok(Some(AccountChange::Binding { name: identity.name.clone(), convoy }));
    }
    match id.map(|id| read.load::<ProvisionSpec>(id)).transpose()?.flatten() {
        Some(loaded) => {
            let convoy = provision_convoy(read, &loaded.value)?;
            Ok(Some(AccountChange::Provision { name: identity.name.clone(), binding: loaded.value.binding.name.into(), convoy }))
        }
        // A removed provision wakes only its place's controller, which finds it gone.
        None => Ok(Some(AccountChange::Provision { name: identity.name.clone(), binding: String::new(), convoy: None })),
    }
}

/// The convoy of a provision's binding, if this store holds the binding.
fn provision_convoy(read: &mut Read<'_>, provision: &ProvisionSpec) -> Result<Option<String>, StoreError> {
    let Some(id) = read.resolve(BINDING, &provision.binding.name, &provision.binding.home)? else { return Ok(None) };
    Ok(read.load::<Resource<AccountBinding>>(id)?.and_then(|loaded| convoy_of(&loaded.value)))
}

/// A change for every account record homed at `home`.
fn rescanned(read: &mut Read<'_>, home: &str) -> Result<Vec<AccountChange>, StoreError> {
    let (bindings, provisions, _) = scan_home(read, home)?;
    let mut changes: Vec<_> =
        bindings.iter().map(|((_, name), binding)| AccountChange::Binding { name: name.clone(), convoy: convoy_of(binding) }).collect();
    for ((_, name), provision) in &provisions {
        let convoy = provision_convoy(read, &provision.spec)?;
        changes.push(AccountChange::Provision { name: name.clone(), binding: provision.spec.binding.name.to_string(), convoy });
    }
    Ok(changes)
}

/// The requester binding name ([`binding_name`]) an engine binding was opened for.
pub fn requester_name(binding: &BindingSpec) -> Option<String> {
    requester_parts(&binding.requester).map(|(convoy, role)| binding_name(&convoy, &role, &binding.requirement))
}

impl std::fmt::Debug for EngineAccounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineAccounts").field("home", &self.home).finish_non_exhaustive()
    }
}

const BINDING_KIND: &str = "AccountBinding";
const PROVISION_KIND: &str = "AccountProvision";

/// The resource kinds the account records are served as.
type BindingResource = flotilla_resources::AccountBinding;
type ProvisionResource = flotilla_resources::AccountProvision;

/// A binding as the resource: labelled by its own name, its credential and its requester's
/// convoy, as its readers find it.
fn binding_object(binding: &Resource<AccountBinding>, home: &str, created: &Created) -> Result<Record<BindingResource>, String> {
    let record = record(binding, home);
    let created_at = created_of(created, BINDING, home, &record.name)?;
    let mut labels = BTreeMap::from([
        (ACCOUNT_BINDING_LABEL.to_owned(), record.name.clone()),
        (ACCOUNT_CREDENTIAL_LABEL.to_owned(), record.spec.credential.0.to_string()),
    ]);
    labels.extend(convoy_of(binding).map(|convoy| (CONVOY_LABEL.to_owned(), convoy)));
    Ok(Record {
        name: record.name,
        home: record.home,
        version: binding.version().0,
        created_at,
        labels,
        annotations: BTreeMap::new(),
        spec: record.spec,
        status: None,
    })
}

/// When the held record `name` of `kind` at `home` was created.
fn created_of(created: &Created, kind: KindCode, home: &str, name: &str) -> Result<DateTime<Utc>, String> {
    created.get(&(kind, home.to_owned(), name.to_owned())).copied().ok_or_else(|| format!("{kind} {name} at {home} has no creation time"))
}

/// A provision as the resource: labelled by its binding, and its convoy while this store holds
/// the binding.
fn provision_object(provision: &Plain<ProvisionSpec>, bindings: &Bindings, created: &Created) -> Result<Record<ProvisionResource>, String> {
    let record = provision_record(provision);
    let created_at = created_of(created, PROVISION, &provision.home, &provision.name)?;
    let mut labels = BTreeMap::from([(ACCOUNT_BINDING_LABEL.to_owned(), record.spec.binding.name.to_string())]);
    let binding = bindings.get(&(record.spec.binding.home.to_string(), record.spec.binding.name.to_string()));
    labels.extend(binding.and_then(convoy_of).map(|convoy| (CONVOY_LABEL.to_owned(), convoy)));
    Ok(Record {
        name: record.name,
        home: record.home,
        version: provision.version,
        created_at,
        labels,
        annotations: BTreeMap::new(),
        spec: record.spec,
        status: None,
    })
}

impl EngineAccounts {
    /// Every home's binding (named `name`, when given): only those are converted.
    fn bindings(&self, name: Option<&str>) -> Result<Vec<Record<BindingResource>>, String> {
        let resident = self.refresh()?;
        resident
            .bindings
            .iter()
            .filter(|((_, held), _)| name.is_none_or(|name| held == name))
            .map(|((home, _), binding)| binding_object(binding, home, &resident.created))
            .collect()
    }

    /// Every home's provision (named `name`, when given): only those are converted.
    fn provisions(&self, name: Option<&str>) -> Result<Vec<Record<ProvisionResource>>, String> {
        let resident = self.refresh()?;
        resident
            .provisions
            .iter()
            .filter(|((_, held), _)| name.is_none_or(|name| held == name))
            .map(|(_, provision)| provision_object(provision, &resident.bindings, &resident.created))
            .collect()
    }

    fn records_changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let watch = EngineWatch::start(Arc::clone(&self.service), [BINDING, PROVISION]).map_err(store_error)?;
        let stream = futures::stream::unfold(watch, |mut watch| async move {
            match watch.next(|_, _| Ok(())).await {
                Ok(()) => Some(((), watch)),
                Err(error) => {
                    tracing::warn!(%error, "account records watch ended");
                    None
                }
            }
        });
        Ok(Box::pin(stream))
    }
}

/// Resolves each name to this home's record, else the lexically first home's.
fn resolved<R: flotilla_resources::Resource>(objects: Vec<Record<R>>, home: &str) -> Vec<Record<R>> {
    let mut by_name: BTreeMap<String, Record<R>> = BTreeMap::new();
    for object in objects {
        let keep = by_name.get(&object.name).is_some_and(|held| held.home == home || (object.home != home && held.home < object.home));
        if !keep {
            by_name.insert(object.name.clone(), object);
        }
    }
    by_name.into_values().collect()
}

impl flotilla_store::ServesKinds for EngineAccounts {
    fn kind_ports(self: Arc<Self>) -> Vec<flotilla_resources::engine_records::KindPort> {
        vec![
            flotilla_resources::engine_records::KindPort::of::<BindingResource>(self.clone()),
            flotilla_resources::engine_records::KindPort::of::<ProvisionResource>(self.clone()),
        ]
    }
}

/// The generic resource verbs read bindings; a binding is written only by the account
/// controllers, and changed by `flotilla convoy rebind`.
#[async_trait::async_trait]
impl KindRecords<BindingResource> for EngineAccounts {
    /// A binding's labels name its requester's convoy, which a provision's read joins too.
    fn codes(&self) -> Vec<KindCode> {
        vec![BINDING, PROVISION]
    }

    /// From a watch that reads the log after each commit.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn commit_mark(&self) -> Option<CommitMark> {
        Some(super::commit_mark(&self.service, KindRecords::<BindingResource>::codes(self)))
    }

    fn ownership(&self) -> Ownership {
        BINDING_OWNERSHIP
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<BindingResource>>, String> {
        Ok(resolved(self.bindings(Some(name))?, &self.home).into_iter().next())
    }

    async fn copies(&self, name: &str) -> Result<Vec<Record<BindingResource>>, String> {
        self.bindings(Some(name))
    }

    async fn positioned(&self) -> Result<(Vec<Record<BindingResource>>, LogPosition), String> {
        let resident = self.refresh()?;
        let bindings = resident
            .bindings
            .iter()
            .map(|((home, _), binding)| binding_object(binding, home, &resident.created))
            .collect::<Result<_, _>>()?;
        Ok((bindings, LogPosition::logged(resident.follower.cursors().clone())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.refresh()?.follower.cursors().clone()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        logged_since(&self.service, [BINDING], position)
    }

    async fn list(&self) -> Result<Vec<Record<BindingResource>>, String> {
        Ok(resolved(self.bindings(None)?, &self.home))
    }

    async fn sources(&self) -> Result<Vec<Record<BindingResource>>, String> {
        self.bindings(None)
    }

    async fn apply(
        &self,
        name: &str,
        _version: Option<u64>,
        _labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        _spec: &AccountBindingSpec,
    ) -> Result<Record<BindingResource>, RecordWriteError> {
        Err(BINDING_OWNERSHIP.refusal(name, &[]).into())
    }

    async fn set_status(&self, name: &str, _version: u64, _status: &()) -> Result<Record<BindingResource>, RecordWriteError> {
        Err(BINDING_OWNERSHIP.refusal(name, &[]).into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        Err(BINDING_OWNERSHIP.refusal(name, &[]))
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.records_changes()
    }
}

/// The generic resource verbs read provisions, and write one at this place.
#[async_trait::async_trait]
impl KindRecords<ProvisionResource> for EngineAccounts {
    /// A provision reads with its binding's convoy.
    fn codes(&self) -> Vec<KindCode> {
        vec![BINDING, PROVISION]
    }

    /// From a watch that reads the log after each commit.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
    }

    fn commit_mark(&self) -> Option<CommitMark> {
        Some(super::commit_mark(&self.service, KindRecords::<ProvisionResource>::codes(self)))
    }

    fn home(&self) -> String {
        self.home.clone()
    }

    async fn get(&self, name: &str) -> Result<Option<Record<ProvisionResource>>, String> {
        Ok(resolved(self.provisions(Some(name))?, &self.home).into_iter().next())
    }

    async fn copies(&self, name: &str) -> Result<Vec<Record<ProvisionResource>>, String> {
        self.provisions(Some(name))
    }

    async fn positioned(&self) -> Result<(Vec<Record<ProvisionResource>>, LogPosition), String> {
        let resident = self.refresh()?;
        let provisions = resident
            .provisions
            .values()
            .map(|provision| provision_object(provision, &resident.bindings, &resident.created))
            .collect::<Result<_, _>>()?;
        Ok((provisions, LogPosition::logged(resident.follower.cursors().clone())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.refresh()?.follower.cursors().clone()))
    }

    /// A binding's change names the provisions it labels with its convoy.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        let (changed, through) = match followed_since(&self.service, [BINDING, PROVISION], position)? {
            Ok(followed) => followed,
            Err(reason) => return Ok(Since::Expired(reason)),
        };
        let resident = self.refresh()?;
        let mut names = BTreeSet::new();
        for identity in changed {
            if identity.kind == BINDING {
                names.extend(
                    resident
                        .provisions
                        .values()
                        .filter(|provision| provision.spec.binding.home == identity.home && provision.spec.binding.name == identity.name)
                        .map(|provision| provision.name.clone()),
                );
            } else {
                names.insert(identity.name);
            }
        }
        Ok(Since::Changed { names, through: LogPosition::logged(through) })
    }

    async fn list(&self) -> Result<Vec<Record<ProvisionResource>>, String> {
        Ok(resolved(self.provisions(None)?, &self.home))
    }

    async fn sources(&self) -> Result<Vec<Record<ProvisionResource>>, String> {
        self.provisions(None)
    }

    async fn apply(
        &self,
        name: &str,
        version: Option<u64>,
        labels: &BTreeMap<String, String>,
        _annotations: &BTreeMap<String, String>,
        spec: &AccountProvisionSpec,
    ) -> Result<Record<ProvisionResource>, RecordWriteError> {
        match version {
            // Made from a version read: the log's edit at it refuses a provision that has moved.
            Some(version) => {
                let held = self.provisions.get::<ProvisionSpec>(name, &self.home).map_err(|error| error.to_string())?;
                RecordWriteError::unless_at(Some(version), held.map(|held| held.version))?;
                match self.provisions.edit(name, version, &provision_spec(spec), &PendingChange::new(NewChange::new(WRITER, self.now()))) {
                    Ok(_) => {}
                    Err(PlainError::Conflict { .. } | PlainError::Missing { .. }) => return Err(RecordWriteError::Stale),
                    Err(error) => return Err(format!("record account provision `{name}`: {error}").into()),
                }
            }
            None => {
                let convoy = labels.get(CONVOY_LABEL).map(String::as_str).unwrap_or_default();
                self.record_provision("", name, convoy, spec, true).await?;
            }
        }
        let written = self.provisions(Some(name))?.into_iter().find(|object| object.home == self.home);
        Ok(written.ok_or_else(|| format!("{PROVISION_KIND} {name} was written but does not read back"))?)
    }

    async fn set_status(&self, name: &str, _version: u64, _status: &()) -> Result<Record<ProvisionResource>, RecordWriteError> {
        Err(format!("{PROVISION_KIND} {name} keeps no status").into())
    }

    async fn delete(&self, name: &str) -> Result<(), String> {
        self.delete_provision("", name).await
    }

    async fn changes(&self) -> Result<BoxStream<'static, ()>, String> {
        self.records_changes()
    }
}

/// A binding is written only by the account controllers at its home.
const BINDING_OWNERSHIP: Ownership = Ownership::written_by(
    BINDING_KIND,
    OwnerRule::Home,
    "the account controllers",
    "change a requester's binding with `flotilla convoy rebind`",
);
