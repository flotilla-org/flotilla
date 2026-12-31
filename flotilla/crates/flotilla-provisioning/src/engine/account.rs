//! The account kinds on the engine, their only path (#3824 layer 1).
//!
//! [`EngineAccounts`] is the [`AccountRecords`] port over the decided store. This home writes its
//! own bindings through the AccountBinding machine and its own provisions through the plain-kind
//! port; every home's are read from the store's views. No old-store record is written or read.
//!
//! A binding is never revived (ADR 0064), so on the engine a requester's bindings are named by
//! their opening (`<requester binding name>.<opened_at micros>`): a rebind closes the open one
//! where it is and opens the next under its own name. Readers find a requester's binding by its
//! requester and requirement, among the names its openings begin with, never by one fixed name.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use flotilla_engine_store::{
    follow::Followed,
    plain::{PendingChange, PlainError, PlainLog},
    unreadable::{kept, Kept, Selected},
    views::{Found, ViewRead},
    StoreLog,
};
use flotilla_engine_store::{
    store::{ChangeId, StoreError, Write},
    stream::Service,
};
use flotilla_resources::account_access::{
    binding_name, requester_parts, AccessName, AccountBindingSpec, AccountChange, AccountProvisionSpec, AccountRecords, BindingRecord,
    BindingState as OldState, CredentialName, Delivered, EpochEntry, GrantName, GrantScope, PendingBinding, ProvisionRecord,
    ProvisionWrite, UsageLimitEntry, ACCOUNT_BINDING_LABEL, ACCOUNT_CREDENTIAL_LABEL,
};
use flotilla_resources::engine_records::{KindRecords, LogPosition, Record, Since, Stamps, Ticks, WriteError as RecordWriteError};
use flotilla_resources::ownership::{OwnerRule, Ownership};
use flotilla_resources::unreadable::UnreadableRecord;
use flotilla_resources::CONVOY_LABEL;
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record as InPlace},
    Address, Identity, Kind, KindCode, NewChange, ReadError as Unread, Records, Ref, State, Text, Timestamp,
};
use flotilla_state_machines::machines::agent_session::{AgentSession, AgentSessionSpec, AgentSessionState};
use flotilla_state_machines::{EdgeEventOf, Home, InputRead, Log, LogError, Machine, Resource, StoredState, Version, WriteError};
use futures::stream::BoxStream;

use super::reads::{joined, StoreReads};
use super::watch::EngineWatch;
use crate::stored::{
    account::{
        AccountBinding, BindingEdge, BindingLabel, BindingRefusal, BindingSpec, BindingState, Close, ObserveEpoch, ObserveLimit,
        ProvisionSpec, Regrant, Revoke,
    },
    process::ProcessRequest,
    terminal_session::TerminalSessionRequest,
};

/// The writer recorded on this home's account writes.
const WRITER: &str = "account-records";

const BINDING: KindCode = <Resource<AccountBinding> as Kind>::CODE;
const PROVISION: KindCode = <ProvisionSpec as Kind>::CODE;
const SESSION: KindCode = <Resource<AgentSession> as Kind>::CODE;

/// The engine's name of a requester's binding opened at `opened_at`.
pub fn engine_binding_name(requester: &str, opened_at: Timestamp) -> String {
    flotilla_resources::account_access::opened_binding_name(requester, opened_at)
}

type Binding = Found<Resource<AccountBinding>>;
type Provision = Found<ProvisionSpec>;

/// The account records of the decided store at one home.
pub struct EngineAccounts {
    service: Arc<Service>,
    home: String,
    log: StoreLog,
    bindings: Home<AccountBinding, StoreLog>,
    /// Held across opening a requester's binding, by its create or a rebind: each reads which
    /// binding of the requirement is open before it writes, and no stored record refuses a second.
    opening: Mutex<()>,
    provisions: PlainLog,
    reads: StoreReads,
    clock: Arc<dyn flotilla_resources::Clock>,
}

fn store_error(error: StoreError) -> String {
    error.to_string()
}

fn in_place_error(error: Unread) -> String {
    error.to_string()
}

/// The current binding of `role` in `convoy` for `access`, at every home: its open one, or else its
/// latest opened. A keyed read, since each opening's name begins with the requester's
/// [`binding_name`]. Refused while what one of them is of, or its state, does not read: it may be the
/// open one.
pub(super) fn current_binding<'h>(
    read: &impl EngineRead,
    homes: impl Iterator<Item = &'h str>,
    (convoy, role): (&str, &str),
    access: &AccessName,
) -> Result<Option<Identity>, Unread> {
    let openings = format!("{}.", binding_name(convoy, role, access));
    let mut current = None;
    for home in homes {
        for binding in read.prefixed_at::<BindingSpec>(&openings, home)? {
            let binding = binding?;
            let theirs = |requester: Address| requester_parts(&requester).is_some_and(|(of, by)| of == convoy && by == role);
            if !requester_of(&binding)?.is_none_or(theirs) || binding.get(BindingSpec::REQUIREMENT)? != *access {
                continue;
            }
            let standing = (binding.get(BindingSpec::STATE)? == BindingLabel::Open, binding.get(BindingSpec::OPENED_AT)?);
            if current.as_ref().is_none_or(|(held, _)| *held <= standing) {
                current = Some((standing, binding.identity()));
            }
        }
    }
    Ok(current.map(|(_, binding)| binding))
}

/// The requester `binding` names; `None` where its address does not read, which the read of the whole
/// binding refuses.
fn requester_of(binding: &InPlace<BindingSpec, impl HeldRecord>) -> Result<Option<Address>, Unread> {
    Ok(binding.get(BindingSpec::REQUESTER)?.as_str().parse().ok())
}

/// The convoy binding `name` at `home` is of, as a wake or a listing names it: `None` where the binding
/// is not held or this build cannot read it.
fn bound_convoy(read: &ViewRead, name: &str, home: &str) -> Option<String> {
    if read.unreadable(BINDING, name, home).is_some() {
        return None;
    }
    let state = read.in_place();
    let requester = requester_of(&state.get(name, home).ok()??).ok()??;
    requester_parts(&requester).map(|(convoy, _)| convoy)
}

/// Every home's bindings, by home, then name.
fn bindings_in(read: &ViewRead) -> Result<Selected<Binding>, StoreError> {
    read.homes().map(|home| read.every::<Resource<AccountBinding>>(home)).collect()
}

/// The records `named` names, each read whole. Refused while one of them does not read.
fn whole<K: Kind + Send + Sync + 'static>(read: &ViewRead, named: impl IntoIterator<Item = Identity>) -> Result<Vec<Found<K>>, StoreError> {
    named.into_iter().filter_map(|named| read.found(&named.name, &named.home).transpose()).collect()
}

/// The bindings at `home` of `convoy`, in name order, and those whose requester names it and does not
/// read. Only an address with the convoy's segment in its text is parsed.
pub(super) fn bindings_of(read: &impl EngineRead, convoy: &str, home: &str) -> Result<Vec<Identity>, Unread> {
    let mut bindings = Vec::new();
    // A name no address can hold is no requester's.
    let Ok(segment) = Address::convoy(convoy) else { return Ok(bindings) };
    for binding in read.every_at::<BindingSpec>(home)? {
        let binding = binding?;
        if !binding.get(BindingSpec::REQUESTER)?.as_str().contains(segment.as_str()) {
            continue;
        }
        let theirs = |requester: Address| requester_parts(&requester).is_some_and(|(of, _)| of == convoy);
        if requester_of(&binding)?.is_none_or(theirs) {
            bindings.push(binding.identity());
        }
    }
    Ok(bindings)
}

/// The requester's open binding for `access` at `home`. Refused while what one of its bindings is for,
/// or its state, does not read.
pub(super) fn open_at(read: &impl EngineRead, requester: &Address, access: &AccessName, home: &str) -> Result<Option<String>, Unread> {
    for binding in read.walk(BindingSpec::by_requester(requester))? {
        let binding = binding?;
        if binding.home() == home
            && binding.get(BindingSpec::REQUIREMENT)? == *access
            && binding.get(BindingSpec::STATE)? == BindingLabel::Open
        {
            return Ok(Some(binding.name().to_owned()));
        }
    }
    Ok(None)
}

/// The credential of binding `name` at `home` and its latest reported usage limit, once it has one.
pub(super) fn reported(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<(CredentialName, UsageLimitEntry)>, Unread> {
    let Some(binding) = read.get::<BindingSpec>(name, home)? else { return Ok(None) };
    let Some(limit) = binding.rows(BindingSpec::LIMITS)?.last() else { return Ok(None) };
    let limit = UsageLimitEntry {
        notice: limit.get(UsageLimitEntry::NOTICE)?.into(),
        resets_at: limit.get(UsageLimitEntry::RESETS_AT)?,
        observed_at: limit.get(UsageLimitEntry::OBSERVED_AT)?,
    };
    Ok(Some((CredentialName(binding.get(BindingSpec::CREDENTIAL)?.as_str().into()), limit)))
}

/// The provisions at `home` of the bindings named `bindings`, in name order.
pub(super) fn provisions_of(read: &impl EngineRead, bindings: &[String], home: &str) -> Result<Vec<Identity>, Unread> {
    let mut provisions = Vec::new();
    for provision in read.every_at::<ProvisionSpec>(home)? {
        let provision = provision?;
        let binding = provision.get(ProvisionSpec::BINDING)?;
        if bindings.iter().any(|named| named == binding.name) {
            provisions.push(provision.identity());
        }
    }
    Ok(provisions)
}

/// The provisions homed at `here` that deliver into `home` at `place`, in name order.
pub(super) fn provisions_into(read: &impl EngineRead, here: &str, place: &str, home: &str) -> Result<Vec<Identity>, Unread> {
    let mut provisions = Vec::new();
    for provision in read.walk(ProvisionSpec::by_place(place))? {
        let provision = provision?;
        if provision.home() == here && provision.get(ProvisionSpec::HOME)? == home {
            provisions.push(provision.identity());
        }
    }
    provisions.sort_by(|one, other| one.name.cmp(&other.name));
    Ok(provisions)
}

/// Every home's provisions, by home, then name.
fn provisions_in(read: &ViewRead) -> Result<Selected<Provision>, StoreError> {
    read.homes().map(|home| read.every::<ProvisionSpec>(home)).collect()
}

impl EngineAccounts {
    /// Opens this home's binding writer over `service`.
    pub fn open(service: Arc<Service>, clock: Arc<dyn flotilla_resources::Clock>) -> Result<Self, String> {
        let log = StoreLog::new(service.store());
        let home = log.home().to_owned();
        let bindings = Home::with_log(home.clone(), log.clone()).map_err(|errors| format!("AccountBinding home: {errors:?}"))?;
        let provisions = PlainLog::new(service.store());
        Ok(Self { reads: StoreReads::new(service.store()), service, home, log, bindings, opening: Mutex::new(()), provisions, clock })
    }

    fn now(&self) -> Timestamp {
        Timestamp::from_datetime(&self.clock.now())
    }

    /// The requester's open binding of `access` homed here, if any: one read of the requester's
    /// bindings.
    fn open_binding(&self, requester: &flotilla_schema::Address, access: &AccessName) -> Result<Option<String>, String> {
        open_at(&self.reads.viewed()?.in_place(), requester, access, &self.home).map_err(in_place_error)
    }

    fn opening(&self) -> MutexGuard<'_, ()> {
        self.opening.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn create(&self, pending: &PendingBinding) -> Result<(), String> {
        let spec = binding_spec(&pending.spec);
        let name = engine_binding_name(&pending.name, spec.opened_at);
        self.bindings
            .create(name.clone(), spec, &(), pending.spec.opened_at)
            .map(drop)
            .map_err(|error| format!("open account binding `{name}`: {error:?}"))
    }

    fn apply(&self, binding: &BindingRecord, edge: impl Into<BindingEdge>, now: Timestamp) -> Result<(), String> {
        self.try_apply(binding, edge, now)?.map_err(|refusal| format!("account binding `{}` refused: {refusal:?}", binding.name))
    }

    /// [`Self::apply`], answering the binding machine's refusal apart from every other failure.
    fn try_apply(
        &self,
        binding: &BindingRecord,
        edge: impl Into<BindingEdge>,
        now: Timestamp,
    ) -> Result<Result<(), BindingRefusal>, String> {
        if binding.home != self.home {
            return Err(BINDING_OWNERSHIP.refusal(&binding.name, &[&binding.home]));
        }
        let held = self.bindings.get(&binding.name).map_err(|error| format!("account binding `{}`: {error}", binding.name))?;
        let current = match held {
            Some(current) if current.version().0.to_string() == binding.version => current,
            Some(_) => return Err(format!("account binding `{}` moved since it was read", binding.name)),
            None => return Err(format!("account binding `{}` is not held here", binding.name)),
        };
        match self.bindings.apply_to(&current, edge, &(), now) {
            Ok(_) => Ok(Ok(())),
            Err(WriteError::Refused(refusal)) => Ok(Err(refusal)),
            Err(other) => Err(format!("account binding `{}`: {other:?}", binding.name)),
        }
    }
}

/// A rebind's log: the store log's writes, its edge, the open binding's close, writing the next
/// binding in its own transaction, so the requester is never left with none open, or with two.
/// Each rebind writes through a home of its own over one.
struct BindingLog {
    inner: StoreLog,
    /// The binding the close opens beside it.
    opening: Resource<AccountBinding>,
    /// The binding that close opened, as committed.
    opened: Mutex<Option<Resource<AccountBinding>>>,
}

impl Log<AccountBinding> for BindingLog {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<AccountBinding>>>, LogError> {
        Log::<AccountBinding>::get(&self.inner, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<AccountBinding>>>, LogError> {
        Log::<AccountBinding>::newest_launch(&self.inner, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<AccountBinding>>>, LogError> {
        Log::<AccountBinding>::resources(&self.inner)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<AccountBinding>, reads: &[InputRead]) -> Result<Version, LogError> {
        self.inner.create(writer, at, resource, reads)
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<AccountBinding>,
        next: &Resource<AccountBinding>,
        event: &EdgeEventOf<AccountBinding>,
    ) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<AccountBinding>,
        next: &Resource<AccountBinding>,
        event: &EdgeEventOf<AccountBinding>,
        writes: &[<AccountBinding as Machine>::Write],
    ) -> Result<Version, LogError> {
        let opening = &self.opening;
        let mut opened = None;
        let version = self.inner.edge_and(writer, previous, next, event, writes, |write, change| {
            // The closed binding is closed by now: any other open one makes two.
            if let Some(other) = open_binding_written(write, opening)? {
                return Err(LogError::new(format!("account binding `{other}` is open for the requirement too")));
            }
            let stamp = write.insert(opening.name(), opening, change).map_err(LogError::new)?;
            let stored = write.load::<Resource<AccountBinding>>(stamp.id).map_err(LogError::new)?;
            opened = Some(stored.ok_or_else(|| LogError::new("opened binding not found"))?.value);
            Ok(())
        })?;
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = opened;
        Ok(version)
    }
}

/// The account bindings a convoy's launch opens in the launch's own write (#5052): admission
/// chooses them, and they commit with the launch or not at all, so the home's binding pass,
/// woken by the launch, never finds its requesters unbound and draws over admission's choice.
#[derive(Clone, Debug, Default)]
pub struct LaunchBindings(Vec<Resource<AccountBinding>>);

/// What a launch's write does with a requester that already holds an open binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeldBinding {
    /// It keeps it, as a relaunch's continuing seats do (#3882).
    Kept,
    /// The write is refused, naming it: a new launch's requesters hold none, so admission's
    /// choice would not be the one bound.
    Refused,
}

impl LaunchBindings {
    /// The bindings admission chose, each named by its opening.
    pub fn of(pending: &[PendingBinding]) -> Self {
        Self(pending.iter().map(opening_of).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Opens each binding in `write`'s transaction, as part of `change`.
    pub fn open_in(&self, write: &mut Write<'_>, change: ChangeId, held: HeldBinding) -> Result<(), LogError> {
        for opening in &self.0 {
            if let Some(other) = open_binding_written(write, opening)? {
                match held {
                    HeldBinding::Kept => continue,
                    HeldBinding::Refused => {
                        return Err(LogError::new(format!(
                            "requester `{}` already holds open account binding `{other}`, so `{}` would not be bound",
                            opening.spec().requester,
                            opening.name()
                        )));
                    }
                }
            }
            write.insert(opening.name(), opening, change).map_err(LogError::new)?;
        }
        Ok(())
    }
}

/// The open binding `pending` creates, named by its opening.
fn opening_of(pending: &PendingBinding) -> Resource<AccountBinding> {
    let spec = binding_spec(&pending.spec);
    let name = engine_binding_name(&pending.name, spec.opened_at);
    Resource::stored(name, spec, State::new(BindingState::Open, pending.spec.opened_at), Version(0))
}

/// An open binding homed here of `opening`'s requester and requirement, as `write` reads it.
fn open_binding_written(write: &mut Write<'_>, opening: &Resource<AccountBinding>) -> Result<Option<String>, LogError> {
    let spec = opening.spec();
    let home = flotilla_engine_store::store::LogReads::home(write).to_owned();
    let query = BindingSpec::by_requester(&spec.requester);
    let mut after = None;
    loop {
        let page = write.page(&query, after.as_ref(), 64).map_err(LogError::new)?;
        for id in page.ids {
            let binding = match kept::<Resource<AccountBinding>>(write, id).map_err(LogError::new)? {
                None => continue,
                Some(Kept::Read(binding)) => binding,
                // It may be the open one: no second is opened beside it.
                Some(Kept::Unreadable(held)) if held.identity.home == home => return Err(LogError::new(held.error())),
                Some(Kept::Unreadable(_)) => continue,
            };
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

/// The engine's binding spec of an old-shape binding.
pub fn binding_spec(old: &AccountBindingSpec) -> BindingSpec {
    BindingSpec {
        requester: old.requester.clone(),
        item: old.item.as_str().into(),
        requirement: old.requirement.clone(),
        credential: old.credential.clone(),
        account: old.account.as_deref().map(Text::from),
        grants: old.grants.clone(),
        selection: old.selection.clone(),
        epochs: old.epochs.clone(),
        // The old shape records no limits.
        limits: Records::new(),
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
        environment_kind: "".into(),
        plan: old.plan.clone(),
        home: old.home.as_str().into(),
        delivered: old.delivered.clone(),
    }
}

fn provision_record(provision: &Provision) -> ProvisionRecord {
    let spec = &provision.value;
    ProvisionRecord {
        name: provision.name.clone(),
        home: provision.home.to_string(),
        version: provision.version.to_string(),
        spec: AccountProvisionSpec {
            binding: Ref::new(spec.binding.name.clone(), spec.binding.home.clone()),
            place: spec.place.to_string(),
            plan: spec.plan.clone(),
            home: spec.home.to_string(),
            delivered: spec.delivered.clone(),
        },
    }
}

/// Whether AgentSession `session`'s launch ran on `binding`'s credential (#5139): the credential was
/// delivered to the place it was launched in, and it is still running, or was requested once the
/// binding was open. A place is given a binding's credential only as the requester's next launch
/// starts, which its last must have ended for; so while a launch of an earlier binding still runs,
/// this one's credential is not delivered there, and once it is, that launch has ended.
pub(super) fn ran_on(read: &impl EngineRead, session: &Found<Resource<AgentSession>>, binding: &BindingRecord) -> Result<bool, Unread> {
    let of = Ref::new(session.name.clone(), session.home.to_string());
    let (terminals, processes): (Vec<_>, Vec<_>) = (
        read.walk(TerminalSessionRequest::by_agent_session(&of))?.collect::<Result<_, _>>()?,
        read.walk(ProcessRequest::by_agent_session(&of))?.collect::<Result<_, _>>()?,
    );
    let mut launches = Vec::with_capacity(terminals.len() + processes.len());
    for launch in &terminals {
        launches.push((
            launch.get(TerminalSessionRequest::ENVIRONMENT)?,
            launch.get(TerminalSessionRequest::STATE)?.live(),
            launch.created()?,
        ));
    }
    for launch in &processes {
        launches.push((launch.get(ProcessRequest::ENVIRONMENT)?, launch.get(ProcessRequest::STATE)?.live(), launch.created()?));
    }
    let bound = Ref::new(binding.name.clone(), binding.home.clone());
    let opened_at = binding.spec.opened_at.to_datetime();
    for provision in read.walk(ProvisionSpec::by_binding(&bound))? {
        let provision = provision?;
        if provision.get(ProvisionSpec::DELIVERED.then_some(Delivered::EPOCH))?.is_none() {
            continue;
        }
        let place = provision.get(ProvisionSpec::PLACE)?;
        let ran = launches.iter().any(|(environment, live, requested_at)| {
            let since_opened = || opened_at.zip(*requested_at).is_some_and(|(opened_at, at)| at.to_datetime() >= opened_at);
            place == environment.name && provision.home() == environment.home && (*live || since_opened())
        });
        if ran {
            return Ok(true);
        }
    }
    Ok(false)
}

fn convoy_of(binding: &Resource<AccountBinding>) -> Option<String> {
    requester_parts(&binding.spec().requester).map(|(convoy, _)| convoy)
}

#[async_trait::async_trait]
impl AccountRecords for EngineAccounts {
    async fn binding(&self, _namespace: &str, name: &str) -> Result<Option<BindingRecord>, String> {
        let held = self.reads.viewed()?.named::<Resource<AccountBinding>>(name).map_err(store_error)?;
        let held = held.whole().map_err(store_error)?.into_iter().next();
        Ok(held.map(|binding| record(&binding.value, &binding.home)))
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
        let read = self.reads.viewed()?;
        let current = current_binding(&read.in_place(), read.homes(), (convoy, role), access).map_err(in_place_error)?;
        let current: Vec<Binding> = whole(&read, current).map_err(store_error)?;
        Ok(current.first().map(|binding| record(&binding.value, &binding.home)))
    }

    async fn convoy_bindings(&self, _namespace: &str, convoy: &str, local: bool) -> Result<Vec<BindingRecord>, String> {
        let read = self.reads.viewed()?;
        let mut bindings = Vec::new();
        for home in read.homes().filter(|home| !local || *home == self.home) {
            bindings.extend(bindings_of(&read.in_place(), convoy, home).map_err(in_place_error)?);
        }
        let bindings: Vec<Binding> = whole(&read, bindings).map_err(store_error)?;
        Ok(bindings.into_iter().map(|binding| record(&binding.value, &binding.home)).collect())
    }

    async fn bound_convoys(&self, _namespace: &str, credentials: &[String]) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
        // One unreadable is of no convoy here: its convoy is looked at, and refused by name there.
        let read = self.reads.viewed()?;
        let mut using = BTreeSet::new();
        let mut bound = BTreeSet::new();
        for binding in read.in_place().every_at::<BindingSpec>(&self.home).map_err(in_place_error)? {
            let binding = binding.map_err(in_place_error)?;
            if read.unreadable(BINDING, binding.name(), &self.home).is_some() {
                continue;
            }
            let requester = requester_of(&binding).map_err(in_place_error)?;
            let Some((convoy, _)) = requester.as_ref().and_then(requester_parts) else { continue };
            let held = binding.get(BindingSpec::CREDENTIAL).map_err(in_place_error)?;
            if credentials.iter().any(|credential| credential == held.as_str()) {
                using.insert(convoy.clone());
            }
            bound.insert(convoy);
        }
        Ok((using, bound))
    }

    async fn open(&self, _namespace: &str, bindings: Vec<PendingBinding>) -> Result<(), String> {
        let _opening = self.opening();
        for pending in bindings {
            if self.open_binding(&pending.spec.requester, &pending.spec.requirement)?.is_some() {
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

    /// The latest stop notice that states a reset, among the requester's AgentSessions at every
    /// home that ran on `binding`: the session its harness runs in reports it, wherever it is homed.
    async fn reported_limit(&self, _namespace: &str, binding: &BindingRecord) -> Result<Option<UsageLimitEntry>, String> {
        let Some((convoy, role)) = requester_parts(&binding.spec.requester) else { return Ok(None) };
        let read = self.reads.viewed()?;
        let convoy = Ref::new(convoy, self.home.clone());
        // Only a session of that role with a notice that states a reset is read whole.
        let mut sessions = Vec::new();
        for session in read.in_place().walk(AgentSessionSpec::by_convoy(&convoy)).map_err(in_place_error)? {
            let session = session.map_err(in_place_error)?;
            let of_role = session.get(AgentSessionSpec::ROLE).map_err(in_place_error)? == Some(role.as_str());
            if of_role && session.datum(AgentSessionSpec::STATE, AgentSessionState::STOP_RESETS_AT).map_err(in_place_error)?.is_some() {
                let found = read.found::<Resource<AgentSession>>(session.name(), session.home()).map_err(store_error)?;
                sessions.extend(found);
            }
        }
        let mut latest: Option<UsageLimitEntry> = None;
        for session in sessions {
            let Some(observation) = session.value.state().observation() else { continue };
            let Some(stop) = observation.stop else { continue };
            let Some(resets_at) = stop.resets_at else { continue };
            if latest.as_ref().is_some_and(|held| held.observed_at >= observation.activity_since)
                || !ran_on(&read.in_place(), &session, binding).map_err(in_place_error)?
            {
                continue;
            }
            latest = Some(UsageLimitEntry { notice: stop.text, resets_at, observed_at: observation.activity_since });
        }
        Ok(latest)
    }

    async fn observe_limit(&self, _namespace: &str, binding: &BindingRecord, limit: UsageLimitEntry) -> Result<bool, String> {
        // The gate judges what records nothing: the latest limit again, as the reconciler passes
        // while the notice stands, and one reported before the binding opened, as after a rebind
        // the session still holds the closed binding's notice until its next turn.
        let edge = ObserveLimit { notice: limit.notice.to_string(), resets_at: limit.resets_at, observed_at: limit.observed_at };
        match self.try_apply(binding, edge, self.now())? {
            Ok(()) => Ok(true),
            Err(BindingRefusal::Unchanged | BindingRefusal::BeforeOpening) => Ok(false),
            Err(refusal) => Err(format!("account binding `{}` refused: {refusal:?}", binding.name)),
        }
    }

    async fn credential_limits(&self, _namespace: &str) -> Result<BTreeMap<CredentialName, UsageLimitEntry>, String> {
        let read = self.reads.viewed()?;
        let mut limits = BTreeMap::<CredentialName, UsageLimitEntry>::new();
        for home in read.homes() {
            for name in read.names(BINDING, "", home).filter(|name| read.unreadable(BINDING, name, home).is_none()) {
                let Some((credential, latest)) = reported(&read.in_place(), name, home).map_err(in_place_error)? else { continue };
                if limits.get(&credential).is_none_or(|held| held.observed_at < latest.observed_at) {
                    limits.insert(credential, latest);
                }
            }
        }
        Ok(limits)
    }

    async fn newest_open(
        &self,
        _namespace: &str,
        credentials: &BTreeSet<CredentialName>,
    ) -> Result<BTreeMap<CredentialName, Timestamp>, String> {
        let read = self.reads.viewed()?;
        let mut newest = BTreeMap::new();
        for credential in credentials {
            for binding in read.in_place().walk(BindingSpec::open_by_credential(credential)).map_err(in_place_error)? {
                let binding = binding.map_err(in_place_error)?;
                if read.unreadable(BINDING, binding.name(), binding.home()).is_some() {
                    continue;
                }
                let opened = binding.get(BindingSpec::OPENED_AT).map_err(in_place_error)?;
                let held = newest.entry(credential.clone()).or_insert(opened);
                *held = opened.max(*held);
            }
        }
        Ok(newest)
    }

    /// Closes the requester's open binding and opens the next in one write, which checks that no
    /// other binding of the requirement is open. A requester with none open is bound by the create
    /// alone.
    async fn rebind_because(
        &self,
        _namespace: &str,
        opened: PendingBinding,
        delivered_until: Option<Timestamp>,
        now: Timestamp,
        reason: &str,
    ) -> Result<(), String> {
        let next = opening_of(&opened);
        let name = next.name().to_owned();
        let _opening = self.opening();
        let Some(current) = self.open_binding(&next.spec().requester, &next.spec().requirement)? else {
            return self
                .bindings
                .create(name.clone(), next.spec().clone(), &(), opened.spec.opened_at)
                .map(drop)
                .map_err(|error| format!("open account binding `{name}`: {error:?}"));
        };
        let log = BindingLog { inner: self.log.clone(), opening: next, opened: Mutex::default() };
        let rebind = Home::with_log(self.home.clone(), log).map_err(|errors| format!("AccountBinding home: {errors:?}"))?;
        rebind
            .apply(&current, Close { reason: reason.to_owned(), delivered_until }, &(), now)
            .map_err(|error| format!("rebind account binding `{current}` to `{name}`: {error:?}"))?;
        let opened = rebind.log().opened.lock().unwrap_or_else(PoisonError::into_inner).take();
        opened.map(drop).ok_or_else(|| format!("account binding `{name}` was not opened by its rebind"))
    }

    async fn provision(&self, _namespace: &str, name: &str) -> Result<Option<ProvisionRecord>, String> {
        Ok(self.reads.viewed()?.found::<ProvisionSpec>(name, &self.home).map_err(store_error)?.as_ref().map(provision_record))
    }

    async fn binding_provisions(&self, _namespace: &str, bindings: &[String], local: bool) -> Result<Vec<ProvisionRecord>, String> {
        let read = self.reads.viewed()?;
        let mut provisions = Vec::new();
        for home in read.homes().filter(|home| !local || *home == self.home) {
            provisions.extend(provisions_of(&read.in_place(), bindings, home).map_err(in_place_error)?);
        }
        let provisions: Vec<Provision> = whole(&read, provisions).map_err(store_error)?;
        Ok(provisions.iter().map(provision_record).collect())
    }

    async fn local_provisions(&self, _namespace: &str) -> Result<Vec<ProvisionRecord>, String> {
        Ok(self.reads.viewed()?.every::<ProvisionSpec>(&self.home).map_err(store_error)?.found.iter().map(provision_record).collect())
    }

    async fn provisions_at(&self, _namespace: &str, place: &str, home: &str) -> Result<Vec<ProvisionRecord>, String> {
        let read = self.reads.viewed()?;
        let provisions = provisions_into(&read.in_place(), &self.home, place, home).map_err(in_place_error)?;
        let provisions: Vec<Provision> = whole(&read, provisions).map_err(store_error)?;
        Ok(provisions.iter().map(provision_record).collect())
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
        let watch = EngineWatch::start(Arc::clone(&self.service), [BINDING, PROVISION, SESSION]).map_err(store_error)?;
        let reads = self.reads.clone();
        let stream =
            futures::stream::unfold((watch, reads, std::collections::VecDeque::new()), |(mut watch, reads, mut queue)| async move {
                loop {
                    if let Some(change) = queue.pop_front() {
                        return Some((Ok(change), (watch, reads, queue)));
                    }
                    watch.woken().await;
                    let followed = watch.take();
                    let read = match reads.viewed() {
                        Ok(read) => read,
                        Err(error) => return Some((Err(error), (watch, reads, queue))),
                    };
                    for followed in followed {
                        match followed {
                            Followed::Changed(identity) => queue.extend(change(&read, &identity)),
                            Followed::Rescan(home) => queue.extend(rescanned(&read, &home)),
                        }
                    }
                }
            });
        Ok(Box::pin(stream))
    }
}

/// The change `identity`'s entry makes, as the controllers are woken by it. A provision's convoy
/// is its binding's, while the views hold the binding. An AgentSession's change wakes its convoy's
/// bindings only while it holds a stop notice that states a reset (#4906).
fn change(read: &ViewRead, identity: &Identity) -> Option<AccountChange> {
    if identity.kind == BINDING {
        let convoy = bound_convoy(read, &identity.name, &identity.home);
        return Some(AccountChange::Binding { name: identity.name.clone(), convoy });
    }
    if identity.kind == SESSION {
        return limited(&read.in_place(), &identity.name, &identity.home).ok().flatten().map(|convoy| AccountChange::Limit { convoy });
    }
    // A removed provision wakes only its place's controller, which finds it gone; an unreadable one
    // wakes it the same, and is refused by name there.
    let removed = || AccountChange::Provision { name: identity.name.clone(), binding: String::new(), convoy: None };
    Some(provisioned(read, &identity.name, &identity.home).unwrap_or_else(removed))
}

/// The change of provision `name` at `home`, by the binding it is of; `None` where it is not held or
/// this build cannot read it.
fn provisioned(read: &ViewRead, name: &str, home: &str) -> Option<AccountChange> {
    if read.unreadable(PROVISION, name, home).is_some() {
        return None;
    }
    let state = read.in_place();
    let provision = state.get::<ProvisionSpec>(name, home).ok()??;
    let binding = provision.get(ProvisionSpec::BINDING).ok()?;
    let convoy = bound_convoy(read, binding.name, binding.home);
    Some(AccountChange::Provision { name: name.to_owned(), binding: binding.name.to_owned(), convoy })
}

/// The convoy of AgentSession `name` at `home`, where it holds a stop notice that states a reset.
pub fn limited(read: &impl EngineRead, name: &str, home: &str) -> Result<Option<String>, Unread> {
    let Some(session) = read.get::<AgentSessionSpec>(name, home)? else { return Ok(None) };
    let noticed = session.datum(AgentSessionSpec::STATE, AgentSessionState::STOP_NOTICE)?.is_some();
    if !noticed || session.datum(AgentSessionSpec::STATE, AgentSessionState::STOP_RESETS_AT)?.is_none() {
        return Ok(None);
    }
    Ok(session.get(AgentSessionSpec::CONVOY)?.map(|convoy| convoy.name.to_owned()))
}

/// A change for every account record homed at `home` that reads.
fn rescanned(read: &ViewRead, home: &str) -> Vec<AccountChange> {
    let bindings = read.names(BINDING, "", home).filter(|name| read.unreadable(BINDING, name, home).is_none());
    let bindings = bindings.map(|name| AccountChange::Binding { convoy: bound_convoy(read, name, home), name: name.to_owned() });
    bindings.chain(read.names(PROVISION, "", home).filter_map(|name| provisioned(read, name, home))).collect()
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
fn binding_object(binding: &Binding) -> Record<BindingResource> {
    let record = record(&binding.value, &binding.home);
    let mut labels = BTreeMap::from([
        (ACCOUNT_BINDING_LABEL.to_owned(), record.name.clone()),
        (ACCOUNT_CREDENTIAL_LABEL.to_owned(), record.spec.credential.0.to_string()),
    ]);
    labels.extend(convoy_of(&binding.value).map(|convoy| (CONVOY_LABEL.to_owned(), convoy)));
    Record {
        name: record.name,
        home: record.home,
        version: binding.version,
        created_at: binding.created_at.to_datetime(),
        labels,
        annotations: BTreeMap::new(),
        spec: record.spec,
        status: None,
    }
}

/// A provision as the resource: labelled by its binding, and its convoy while the views hold the
/// binding.
fn provision_object(read: &ViewRead, provision: &Provision) -> Record<ProvisionResource> {
    let record = provision_record(provision);
    let mut labels = BTreeMap::from([(ACCOUNT_BINDING_LABEL.to_owned(), record.spec.binding.name.to_string())]);
    labels.extend(bound_convoy(read, &record.spec.binding.name, &record.spec.binding.home).map(|convoy| (CONVOY_LABEL.to_owned(), convoy)));
    Record {
        name: record.name,
        home: record.home,
        version: provision.version,
        created_at: provision.created_at.to_datetime(),
        labels,
        annotations: BTreeMap::new(),
        spec: record.spec,
        status: None,
    }
}

impl EngineAccounts {
    /// Every home's bindingimpl EngineAccounts {
    /// Every home's binding (named `name`, when given): only those are converted.
    fn bindings(&self, name: Option<&str>) -> Result<Vec<Record<BindingResource>>, String> {
        let read = self.reads.viewed()?;
        let held = match name {
            Some(name) => read.named::<Resource<AccountBinding>>(name).and_then(|held| held.resolving(&self.home)).map_err(store_error)?,
            None => bindings_in(&read).map_err(store_error)?.found,
        };
        Ok(held.iter().map(binding_object).collect())
    }

    /// Every home's provision (named `name`, when given): only those are converted.
    fn provisions(&self, name: Option<&str>) -> Result<Vec<Record<ProvisionResource>>, String> {
        let read = self.reads.viewed()?;
        let held = match name {
            Some(name) => read.named::<ProvisionSpec>(name).and_then(|held| held.resolving(&self.home)).map_err(store_error)?,
            None => provisions_in(&read).map_err(store_error)?.found,
        };
        Ok(held.iter().map(|provision| provision_object(&read, provision)).collect())
    }

    fn records_changes(&self) -> Result<BoxStream<'static, ()>, String> {
        let watch = EngineWatch::start(Arc::clone(&self.service), [BINDING, PROVISION]).map_err(store_error)?;
        let stream = futures::stream::unfold(watch, |mut watch| async move {
            watch.woken().await;
            watch.take();
            Some(((), watch))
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

    fn stamps(&self) -> Stamps {
        Stamps::Dropped
    }

    /// From a watch that reads the log after each commit.
    fn ticks(&self) -> Ticks {
        Ticks::Followed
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
        let read = self.reads.viewed()?;
        let bindings = bindings_in(&read).map_err(store_error)?.found.iter().map(binding_object).collect();
        Ok((bindings, LogPosition::logged(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.reads.logged_since(BINDING, position).await
    }

    async fn list(&self) -> Result<Vec<Record<BindingResource>>, String> {
        Ok(resolved(self.bindings(None)?, &self.home))
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[BINDING])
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
        let read = self.reads.viewed()?;
        let provisions =
            provisions_in(&read).map_err(store_error)?.found.iter().map(|provision| provision_object(&read, provision)).collect();
        Ok((provisions, LogPosition::logged(read.watermarks())))
    }

    async fn position(&self) -> Result<LogPosition, String> {
        Ok(LogPosition::logged(self.reads.viewed()?.watermarks()))
    }

    /// A binding's change names the provisions it labels with its convoy.
    async fn changed_since(&self, position: &LogPosition) -> Result<Since, String> {
        self.reads
            .joined_since(&[PROVISION, BINDING], position, |read, home, entry| {
                let binding = Ref::new(entry.name.clone(), home);
                let of_binding = read.select::<_, ProvisionSpec>(&ProvisionSpec::by_binding(&binding)).map(|selected| selected.found);
                of_binding.unwrap_or_default().into_iter().flat_map(|found| joined(&found.home, [found.name])).collect()
            })
            .await
    }

    async fn list(&self) -> Result<Vec<Record<ProvisionResource>>, String> {
        Ok(resolved(self.provisions(None)?, &self.home))
    }

    async fn unreadable(&self) -> Result<Vec<UnreadableRecord>, String> {
        self.reads.unreadable(&[PROVISION])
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
