//! Settling and dropping this home's open messages (#3317), on the evidence
//! the gates read, bounded by what is open rather than by history.
//!
//! [`OpenMessages`] follows every followed home's views from a cursor: a pass
//! reads only the records written since the last one, keeps the set of this
//! home's open messages, and notes the replies and supersessions that name
//! them. It keeps which records each open message waits on and when each is
//! next due, so a sweep reads only the open messages something happened to:
//! one written, answered, taken or superseded, one whose convoy or a record its condition's
//! subject is composed from was written, one whose inbox was bound or unbound, one now due, and
//! one an earlier sweep could not finish.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_address::Address;
use flotilla_engine_store::views::{ViewRead, Views};
use flotilla_resources::{
    convoy::engine::{convoy_records, launch_address, seat_address},
    lifecycle_reads::LifecycleReads,
};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record, RefIn, TextOf},
    reads::carry,
    Identity, Kind, ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionLabel, AgentSessionSpec},
        awaiting_reply::{AwaitingReply, AwaitingReplyLabel, AwaitingReplySpec},
        convoy::{Convoy, ConvoyLabel, ConvoySpec, Seat},
        message::{
            Deliver, DropReason, Expectation, InboxBinding, Message, MessageLabel, MessageRef, MessageSpec, MessageState, Settle,
            Settlement, Supersedes,
        },
        person::Person,
        service::Service,
    },
    Ref, Resource,
};

use super::{
    address_in,
    awaiting::AwaitingReplies,
    crews, moot,
    phase_changes::{Changed, PhaseChanges},
    roles::FleetRoles,
    MessagePrimitives,
};
use flotilla_inbox::{InboxBackend, Observations};

/// How many messages one sweep withdraws because they no longer tell a person anything.
pub const MOOT_PER_SWEEP: usize = 64;

/// Adds the time `expr` took to `slot`.
macro_rules! timed {
    ($slot:expr, $expr:expr) => {{
        let started = std::time::Instant::now();
        let value = $expr;
        $slot += started.elapsed();
        value
    }};
}

/// How long one sweep spent on each kind of read, recorded on its `message_sweep.scan` span:
/// how many messages are open, how many of them it looked at, and what reading those cost.
#[derive(Default)]
struct SweepTimes {
    open: usize,
    looked: usize,
    refresh: std::time::Duration,
    inbox: std::time::Duration,
    receipts: std::time::Duration,
    conditions: std::time::Duration,
    ended_seat: std::time::Duration,
}

impl SweepTimes {
    fn record(&self, span: &tracing::Span) {
        let ms = |duration: std::time::Duration| duration.as_secs_f64() * 1000.0;
        span.record("open", self.open);
        span.record("looked", self.looked);
        span.record("refresh_ms", ms(self.refresh));
        span.record("inbox_ms", ms(self.inbox));
        span.record("receipts_ms", ms(self.receipts));
        span.record("conditions_ms", ms(self.conditions));
        span.record("ended_seat_ms", ms(self.ended_seat));
    }
}

/// The kinds conditions are about besides convoys, by name: their crate is above this one.
const CONDITION_KINDS: [&str; 3] = ["ChangeRequest", "Issue", "Artifact"];

/// Which messages are held under each key.
#[derive(Debug)]
struct Keyed<K> {
    names: BTreeMap<K, BTreeSet<String>>,
    keys: BTreeMap<String, BTreeSet<K>>,
}

impl<K> Default for Keyed<K> {
    fn default() -> Self {
        Self { names: BTreeMap::new(), keys: BTreeMap::new() }
    }
}

impl<K: Ord + Clone> Keyed<K> {
    /// Holds message `name` under `keys` alone.
    fn set(&mut self, name: &str, keys: impl IntoIterator<Item = K>) {
        self.remove(name);
        let keys: BTreeSet<K> = keys.into_iter().collect();
        for key in &keys {
            self.names.entry(key.clone()).or_default().insert(name.to_owned());
        }
        if !keys.is_empty() {
            self.keys.insert(name.to_owned(), keys);
        }
    }

    fn remove(&mut self, name: &str) {
        for key in self.keys.remove(name).into_iter().flatten() {
            if let Some(names) = self.names.get_mut(&key) {
                names.remove(name);
                if names.is_empty() {
                    self.names.remove(&key);
                }
            }
        }
    }

    fn named<Q: Ord + ?Sized>(&self, key: &Q) -> impl Iterator<Item = &String>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.names.get(key).into_iter().flatten()
    }
}

/// This home's open messages, and the replies and successors naming them.
#[derive(Debug, Default)]
pub struct OpenMessages {
    cursors: BTreeMap<String, u64>,
    open: BTreeSet<String>,
    replied: BTreeSet<String>,
    superseded: BTreeMap<String, String>,
    /// Open messages here whose sender withdrew its awaiting record, at whichever home it is
    /// homed: the sender waits no longer, so the message is withdrawn by it.
    withdrawn: BTreeMap<String, Address>,
    /// Consecutive refused sweeps per open message, for a warning when one persists.
    refusals: BTreeMap<String, u32>,
    /// The pending messages here, by inbox: who may have a turn to take.
    pending: Keyed<Address>,
    /// Those at the other homes followed, each named with its home: a crew that moved here takes them.
    pending_elsewhere: Keyed<Address>,
    /// The open messages the next sweep looks at.
    due: BTreeSet<String>,
    /// The open messages time alone makes due, by when.
    timed: Keyed<Timestamp>,
    /// The open messages each convoy's end ends, by the convoy's record name.
    until_ended: Keyed<String>,
    /// The open messages with a condition on each record, by the record's name.
    conditional: Keyed<String>,
    /// The convoy launches whose composed phases changed, once their changes are followed.
    phases: Option<PhaseChanges>,
    /// What each open message to a person says, the latest of each.
    told: moot::Told,
    /// How many of the inboxes' bindings and unbindings were followed.
    rebound: u64,
    /// The fleet roles and the person roles' inboxes the open messages were last looked at under.
    people: Option<(FleetRoles, BTreeSet<Address>)>,
}

/// What one sweep did, by outcome.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SweepReport {
    pub answered: usize,
    pub outcomes: usize,
    pub withdrawn: usize,
    /// Open messages withdrawn by the end of the convoy whose seat they were sent to.
    pub convoy_ended: usize,
    /// Messages to a person that no longer tell them anything: their convoy ended, or a later
    /// one says the same. At most [`MOOT_PER_SWEEP`].
    pub moot: usize,
    pub expired: usize,
    pub undeliverable: usize,
    pub superseded: usize,
    /// Messages whose sender withdrew its awaiting record: a stall that ended, say.
    pub sender_withdrew: usize,
    /// Receipts already committed whose `deliver` had not been recorded.
    pub reconciled: usize,
    /// The earliest time after the sweep's `now` that an open message's
    /// deadline or unbound threshold passes: when a sweep next has work
    /// that no change wakes.
    pub next_due: Option<Timestamp>,
    /// The homes an expiry waits to hear from: a message past its deadline whose consumer's
    /// stream lags it expires once that home is heard from past the deadline.
    pub awaiting_heard: BTreeSet<String>,
}

impl SweepReport {
    /// Whether the sweep settled or dropped anything.
    pub fn acted(&self) -> bool {
        self.answered
            + self.outcomes
            + self.withdrawn
            + self.convoy_ended
            + self.moot
            + self.expired
            + self.undeliverable
            + self.superseded
            + self.sender_withdrew
            + self.reconciled
            > 0
    }
}

/// What a refresh reads and records to: the store, this home, and the senders' records that a
/// receiver's drop ends. Each is shared, so a refresh runs on a blocking thread.
struct LogSources {
    home: String,
    service: Arc<flotilla_engine_store::stream::Service>,
    awaiting: Arc<AwaitingReplies>,
    world: Arc<super::GateWorld>,
    /// None until composition installs them; no condition is read before then either.
    lifecycle: Option<Arc<dyn LifecycleReads>>,
}

impl LogSources {
    fn of(primitives: &MessagePrimitives) -> Self {
        Self {
            home: primitives.home().to_owned(),
            service: Arc::clone(primitives.service()),
            awaiting: Arc::clone(primitives.awaiting()),
            world: Arc::clone(primitives.world()),
            lifecycle: primitives.keyed_reads().lifecycle().ok(),
        }
    }
}

impl OpenMessages {
    pub fn open(&self) -> impl Iterator<Item = &str> {
        self.open.iter().map(String::as_str)
    }

    /// The inboxes with a message pending at any home, as of the last refresh: only a consumer bound
    /// to one of them has anything to take.
    pub fn pending_inboxes(&self) -> impl Iterator<Item = &Address> {
        self.pending.names.keys().chain(self.pending_elsewhere.names.keys())
    }

    /// The inboxes with a message pending here, each with those messages.
    pub fn pending_here(&self) -> impl Iterator<Item = (&Address, &BTreeSet<String>)> {
        self.pending.names.iter()
    }

    /// Reads what the views hold written at every followed home since the last
    /// refresh. A home seen for the first time, or one loaded from a checkpoint
    /// since this cursor, is seeded from its messages as the views hold them
    /// instead, then followed from there.
    pub fn refresh(&mut self, primitives: &MessagePrimitives) -> Result<(), String> {
        self.refresh_from(&LogSources::of(primitives))
    }

    /// [`OpenMessages::refresh`] on a blocking thread: it brings this home's views up to its log
    /// and writes the senders' records, which an async task must not wait on.
    pub async fn refresh_off_thread(&mut self, primitives: &MessagePrimitives) -> Result<(), String> {
        let sources = LogSources::of(primitives);
        let mut taken = std::mem::take(self);
        let (taken, refreshed) = tokio::task::spawn_blocking(carry(move || {
            let refreshed = taken.refresh_from(&sources);
            (taken, refreshed)
        }))
        .await
        .map_err(|error| format!("open-message refresh did not finish: {error}"))?;
        *self = taken;
        refreshed
    }

    /// Whether an open message has a condition on convoy launch `launch`.
    pub fn conditional_on(&self, launch: &str) -> bool {
        self.conditional.names.contains_key(launch)
    }

    /// Makes due the messages with a condition on a launch whose composed phases may have changed.
    fn follow_phases(&mut self, reads: &dyn LifecycleReads) {
        let wants = !self.conditional.names.is_empty();
        let changed = match &mut self.phases {
            Some(phases) => phases.pass(reads, wants).unwrap_or_else(|error| {
                tracing::debug!(%error, "the convoys' changes could not be read; every condition is looked at again");
                Changed::Any
            }),
            None => {
                self.phases = PhaseChanges::open(reads);
                Changed::Any
            }
        };
        match changed {
            Changed::Launches(launches) => {
                self.due.extend(launches.iter().flat_map(|launch| self.conditional.named(launch.as_str())).cloned());
            }
            Changed::Any => self.due.extend(self.conditional.keys.keys().cloned()),
        }
    }

    fn refresh_from(&mut self, primitives: &LogSources) -> Result<(), String> {
        if let Some(reads) = &primitives.lifecycle {
            self.follow_phases(reads.as_ref());
        }
        let own = primitives.home.clone();
        let views = Views::of(&primitives.service.store()).map_err(|error| error.to_string())?;
        let read = views.read().map_err(|error| error.to_string())?;
        let state = read.in_place();
        let unread = |error: ReadError| error.to_string();
        let mut kinds = vec![
            Resource::<Message>::CODE,
            Resource::<AwaitingReply>::CODE,
            Resource::<Convoy>::CODE,
            Resource::<AgentSession>::CODE,
            Resource::<Person>::CODE,
            Resource::<Service>::CODE,
        ];
        kinds.extend(views.kinds().iter().filter(|set| CONDITION_KINDS.contains(&set.kind.as_str())).map(|set| set.code));
        let through = read.watermarks();
        // A home not followed before is seeded from its messages, and followed from its watermark.
        // A home loaded from a checkpoint since its cursor names no change before it: it is seeded
        // again, idempotently.
        let mut seeded: Vec<&String> = Vec::new();
        let mut changed = Vec::new();
        for home in through.keys() {
            let Some(cursor) = self.cursors.get(home) else {
                seeded.push(home);
                continue;
            };
            match read.changed_at(&kinds, home, *cursor) {
                Ok(since) => changed.extend(since),
                Err(_) => seeded.push(home),
            }
        }
        let reloaded = !seeded.is_empty();
        for home in seeded {
            for message in state.every_at::<MessageSpec>(home).map_err(unread)? {
                let message = message.map_err(unread)?;
                self.observe_read(primitives, &read, &own, &message)?;
            }
        }
        for identity in changed {
            if identity.kind == Resource::<Message>::CODE {
                match state.get::<MessageSpec>(&identity.name, &identity.home).map_err(unread)? {
                    Some(message) => self.observe_read(primitives, &read, &own, &message)?,
                    None => self.observe(&own, &identity.home, identity.name, None),
                }
            } else if identity.kind == Resource::<AwaitingReply>::CODE {
                // One that cannot be read says nothing of its message yet.
                let withdrawn = match withdrawn(&state, &identity, &own) {
                    Ok(withdrawn) => withdrawn,
                    Err(ReadError::Unreadable { .. }) => continue,
                    Err(error) => return Err(error.to_string()),
                };
                if let Some((message, sender)) = withdrawn {
                    self.due.insert(message.clone());
                    self.withdrawn.insert(message, sender);
                }
            } else if [Resource::<AgentSession>::CODE, Resource::<Person>::CODE, Resource::<Service>::CODE].contains(&identity.kind) {
                let since = self.cursors.get(&identity.home).copied().unwrap_or(0);
                self.receipts(&views, &own, &identity, since)?;
                if identity.kind == Resource::<AgentSession>::CODE {
                    self.follow_end(&state, &identity);
                }
            } else if identity.kind == Resource::<Convoy>::CODE {
                // One that cannot be read is not known to have ended.
                let convoy = state.get::<ConvoySpec>(&identity.name, &identity.home).map_err(unread)?;
                if convoy.is_none_or(|convoy| convoy.get(ConvoySpec::STATE).is_ok_and(ended)) {
                    self.due.extend(self.until_ended.named(&identity.name).cloned());
                }
            } else {
                self.due.extend(self.conditional.named(&identity.name).cloned());
            }
        }
        // A home loaded from a checkpoint names no change before it.
        if reloaded {
            self.due.extend(self.open.iter().cloned());
        }
        // A failed observation leaves the cursors before its evidence.
        self.cursors = through;
        // Evidence about a message that is no longer open is spent.
        let open = &self.open;
        self.due.retain(|name| open.contains(name));
        self.replied.retain(|name| open.contains(name));
        self.superseded.retain(|name, _| open.contains(name));
        self.withdrawn.retain(|name, _| open.contains(name));
        self.refusals.retain(|name, _| open.contains(name));
        Ok(())
    }

    /// Makes due the messages consumer `identity` took since position `since`, as its log says.
    fn receipts(&mut self, views: &Views, own: &str, identity: &Identity, since: u64) -> Result<(), String> {
        const PAGE: u32 = 256;
        if self.pending.names.is_empty() {
            return Ok(());
        }
        let taken = views.history(identity, |log| {
            let (mut after, mut taken) = (since, Vec::new());
            loop {
                let entries = log.entries(after, PAGE)?;
                let more = entries.len() == PAGE as usize;
                after = entries.last().map_or(after, |entry| entry.home_seq);
                let about = entries.into_iter().filter_map(|entry| entry.about);
                taken.extend(about.filter(|about| about.kind == Resource::<Message>::CODE && about.home == own).map(|about| about.name));
                if !more {
                    return Ok(taken);
                }
            }
        });
        self.due.extend(taken.map_err(|error| error.to_string())?);
        Ok(())
    }

    /// Makes due what is pending here for the crew of session `identity`, once that has ended:
    /// what it was given is settled by then, and its inbox is bound at its home no longer.
    fn follow_end(&mut self, read: &impl EngineRead, identity: &Identity) {
        // One that cannot be read is not known to have ended.
        let Ok(Some(session)) = read.get::<AgentSessionSpec>(&identity.name, &identity.home) else { return };
        if self.pending.names.is_empty() || !session.get(AgentSessionSpec::STATE).is_ok_and(|state| state != AgentSessionLabel::Live) {
            return;
        }
        match crews::inboxes_of(read, &session) {
            Ok(inboxes) => inboxes.iter().for_each(|inbox| self.due.extend(self.pending.named(inbox).cloned())),
            // Which it held is not known: each is looked at.
            Err(error) => {
                tracing::debug!(session = %identity.name, %error, "the inboxes an ended session held could not be read");
                self.due.extend(self.pending.names.values().flatten().cloned());
            }
        }
    }

    /// What `message` now says. One this build cannot read is still open here if it was, and what it
    /// answers or supersedes, where that reads, is still answered or superseded.
    fn observe_read(
        &mut self,
        primitives: &LogSources,
        views: &ViewRead,
        own: &str,
        message: &Record<MessageSpec, impl HeldRecord>,
    ) -> Result<(), String> {
        let (name, home) = (message.name(), message.home());
        let unread = views.unreadable(Resource::<Message>::CODE, name, home).is_some();
        match Observed::of(message) {
            Ok(observed) if !unread => {
                if let (MessageLabel::Dropped, Ok(sender)) = (observed.label, observed.sender.as_str().parse::<Address>()) {
                    // Store reads finish before this home's sender writes its record.
                    primitives.awaiting.observe_drop(&MessageRef::new(name, home), &sender, primitives.world.now())?;
                }
                self.observe(own, home, name.to_owned(), Some(observed));
            }
            Ok(_) | Err(ReadError::Unreadable { .. }) => {
                let answers = message.get(MessageSpec::IN_REPLY_TO).ok().flatten();
                self.observe_evidence(own, name, answers, message.get(MessageSpec::SUPERSEDES).ok().flatten());
            }
            Err(error) => return Err(error.to_string()),
        }
        Ok(())
    }

    /// Notes that message `name` answers and supersedes those of this home's it names. Reply and
    /// successor evidence is never withdrawn: a message is immutable until expunge, which comes only
    /// after it ends (#3425), so a reply observed once stays a reply, and settling on it is monotone.
    fn observe_evidence(&mut self, own: &str, name: &str, answers: Option<MessageIn<'_>>, supersedes: Option<MessageIn<'_>>) {
        if let Some(original) = answers.filter(|original| original.home == own) {
            self.replied.insert(original.name.to_owned());
            self.due.insert(original.name.to_owned());
        }
        if let Some(older) = supersedes.filter(|older| older.home == own) {
            self.superseded.insert(older.name.to_owned(), name.to_owned());
            self.due.insert(older.name.to_owned());
        }
    }

    /// One message at `home` as it now stands; `None` once it is gone.
    fn observe(&mut self, own: &str, home: &str, name: String, message: Option<Observed<'_>>) {
        let Some(message) = message else {
            // The sets are keyed by this home's names: another home's gone
            // message of the same name must not stop sweeping a live one here.
            if home == own {
                self.forget(&name);
            } else {
                self.pending_elsewhere.remove(&at_home(home, &name));
            }
            return;
        };
        self.observe_evidence(own, &name, message.answers, message.supersedes);
        // An address its record holds was one when it was written.
        let inbox = || message.inbox.as_str().parse::<Address>().ok();
        if home == own {
            match message.label {
                MessageLabel::Pending => self.pending.set(&name, inbox()),
                MessageLabel::Awaiting => self.pending.remove(&name),
                MessageLabel::Settled | MessageLabel::Dropped => return self.forget(&name),
            }
            self.due.insert(name.clone());
            self.open.insert(name);
        } else if message.label == MessageLabel::Pending {
            self.pending_elsewhere.set(&at_home(home, &name), inbox());
        } else {
            self.pending_elsewhere.remove(&at_home(home, &name));
        }
    }

    /// Counts a refused edge, which the next sweep tries again; every tenth refusal in a row is
    /// worth a warning.
    fn refused(&mut self, name: &str, edge: &str) {
        self.due.insert(name.to_owned());
        let count = self.refusals.entry(name.to_owned()).or_default();
        *count += 1;
        if count.is_multiple_of(10) {
            tracing::warn!(message_name = %name, %edge, refusals = *count, "an open message's edge is refused pass after pass");
        }
    }

    /// Makes every open message due where the roles or people it is judged by changed.
    fn judged_by(&mut self, roles: &FleetRoles, people: &BTreeSet<Address>) {
        if self.people.as_ref().is_some_and(|(held, inboxes)| held == roles && inboxes == people) {
            return;
        }
        self.people = Some((roles.clone(), people.clone()));
        self.told = moot::Told::default();
        self.due.extend(self.open.iter().cloned());
    }

    /// The messages a sweep at `now` looks at, each still due until it is looked at.
    fn looked_at(&mut self, now: Timestamp) -> Vec<String> {
        while let Some((_, names)) = self.timed.names.first_key_value().filter(|(at, _)| **at <= now) {
            let names = names.clone();
            names.iter().for_each(|name| self.timed.remove(name));
            self.due.extend(names);
        }
        self.due.iter().cloned().collect()
    }

    fn forget(&mut self, name: &str) {
        self.pending.remove(name);
        self.timed.remove(name);
        self.until_ended.remove(name);
        self.conditional.remove(name);
        self.told.forget(name);
        self.due.remove(name);
        self.open.remove(name);
        self.replied.remove(name);
        self.superseded.remove(name);
        self.withdrawn.remove(name);
        self.refusals.remove(name);
    }
}

/// A message named by another's field, read in place.
type MessageIn<'a> = RefIn<'a, Resource<Message>>;

/// What the sweep's index notes of a message.
struct Observed<'a> {
    label: MessageLabel,
    sender: TextOf<'a, Address>,
    inbox: TextOf<'a, Address>,
    answers: Option<MessageIn<'a>>,
    supersedes: Option<MessageIn<'a>>,
}

impl<'a> Observed<'a> {
    fn of(message: &'a Record<MessageSpec, impl HeldRecord>) -> Result<Self, ReadError> {
        Ok(Self {
            label: message.get(MessageSpec::STATE)?,
            sender: message.get(MessageSpec::SENDER)?,
            inbox: message.get(MessageSpec::INBOX)?,
            answers: message.get(MessageSpec::IN_REPLY_TO)?,
            supersedes: message.get(MessageSpec::SUPERSEDES)?,
        })
    }
}

/// The message homed at `own` whose AwaitingReply `record` its sender withdrew, and that sender.
pub fn withdrawn(read: &impl EngineRead, record: &Identity, own: &str) -> Result<Option<(String, Address)>, ReadError> {
    let Some(record) = read.get::<AwaitingReplySpec>(&record.name, &record.home)? else { return Ok(None) };
    let message = record.get(AwaitingReplySpec::MESSAGE)?;
    if record.get(AwaitingReplySpec::STATE)? != AwaitingReplyLabel::Withdrawn || message.home != own {
        return Ok(None);
    }
    let sender = address_in(record.get(AwaitingReplySpec::SENDER)?.as_str(), &record, "sender")?;
    Ok(Some((message.name.to_owned(), sender)))
}

/// Message `name` at `home`, as one name.
fn at_home(home: &str, name: &str) -> String {
    format!("{home} {name}")
}

/// What a sweep judges the messages it looks at by.
struct Judge<'a> {
    namespace: &'a str,
    now: Timestamp,
    roles: &'a FleetRoles,
    people: &'a BTreeSet<Address>,
}

/// The names of the records the conditions of a message of `spec` read.
fn condition_records(spec: &MessageSpec) -> BTreeSet<String> {
    let outcome = match &spec.expectation {
        Expectation::Outcome { condition } => Some(condition),
        _ => None,
    };
    let subjects = [outcome, spec.delivery_condition.as_ref()].into_iter().flatten().map(|condition| &condition.address);
    subjects.flat_map(|subject| convoy_records(subject).into_iter().chain(flotilla_address::record_name(subject))).collect()
}

impl MessagePrimitives {
    /// Settles and drops this home's open messages on observed evidence, looking only at those
    /// something happened to since they were last looked at:
    /// - a committed receipt with no `deliver` yet (a turn confirmed, its
    ///   receipt written, its deliver refused or interrupted) is delivered now;
    /// - a successor that supersedes it drops it as superseded;
    /// - a reply in the replica settles an awaited reply;
    /// - an outcome observed to hold settles it;
    /// - a delivery condition observed not to hold withdraws it as turn-rules;
    /// - a pending one to a seat of a convoy that ended is withdrawn by that convoy's end;
    /// - one whose sender withdrew the record awaiting it, as when the stall it supervised
    ///   ended, is withdrawn by its sender;
    /// - one to a person that only makes sense while its convoy runs is withdrawn by that convoy's
    ///   end, and one a later message says again is withdrawn for it ([`moot::Tells`]), up to
    ///   [`MOOT_PER_SWEEP`] a sweep: each is a write of its own, which wakes the next sweep, so a
    ///   long backlog neither holds up the turns between them nor starts over after a restart;
    /// - a passed deadline expires it, with the bound consumer's host's stream
    ///   watermark as `AppliedThrough` (a consumer homed here is applied through now);
    /// - an inbox left unbound past its threshold drops it as undeliverable; one whose crew runs at
    ///   another home is bound there, and unbound since that crew's last session ended.
    ///
    /// A refused edge is evidence not yet observed; the next sweep retries.
    pub async fn sweep(&self, namespace: &str, now: Timestamp, index: &mut OpenMessages) -> Result<SweepReport, String> {
        let span = tracing::info_span!(
            "message_sweep.scan",
            open = tracing::field::Empty,
            looked = tracing::field::Empty,
            refresh_ms = tracing::field::Empty,
            inbox_ms = tracing::field::Empty,
            receipts_ms = tracing::field::Empty,
            conditions_ms = tracing::field::Empty,
            ended_seat_ms = tracing::field::Empty,
        );
        let mut times = SweepTimes::default();
        let report = tracing::Instrument::instrument(self.sweep_open(namespace, now, index, &mut times), span.clone()).await;
        times.record(&span);
        report
    }

    /// [`Self::sweep`], adding the time each kind of read took to `times`.
    async fn sweep_open(
        &self,
        namespace: &str,
        now: Timestamp,
        index: &mut OpenMessages,
        times: &mut SweepTimes,
    ) -> Result<SweepReport, String> {
        timed!(times.refresh, index.refresh_off_thread(self).await)?;
        times.open = index.open().count();
        let mut report = SweepReport::default();
        let roles = self.roles(namespace).await?;
        let people = self.person_inboxes(namespace).await?;
        // A message this pass drops undelivered tells the operator, as these roles name them.
        self.dead_letters.learn(&roles);
        index.judged_by(&roles, &people);
        let (rebound, followed) = self.inbox().rebound_since(index.rebound).await.map_err(|error| error.to_string())?;
        for inbox in rebound {
            index.due.extend(index.pending.named(&inbox).cloned());
        }
        index.rebound = followed;
        let judge = Judge { namespace, now, roles: &roles, people: &people };
        for name in index.looked_at(now) {
            times.looked += 1;
            index.due.remove(&name);
            let looked = self.look(&name, &judge, index, &mut report, times).await;
            // Its reply, if it has one, is found again at the next look.
            self.world().update(|world| world.reply.remove(&Ref::new(name.as_str())));
            if let Err(error) = looked {
                index.due.insert(name);
                return Err(error);
            }
        }
        timed!(times.refresh, index.refresh_off_thread(self).await)?;
        report.next_due = index.timed.names.keys().next().copied();
        if report.moot > 0 {
            let _ = self.attention_changes.send(());
        }
        Ok(report)
    }

    /// Settles or drops open message `name` where the evidence says so, and notes in `index` what
    /// it waits on otherwise.
    async fn look(
        &self,
        name: &str,
        judge: &Judge<'_>,
        index: &mut OpenMessages,
        report: &mut SweepReport,
        times: &mut SweepTimes,
    ) -> Result<(), String> {
        let Judge { namespace, now, roles, people } = *judge;
        let inbox = self.inbox();
        let Some((message, binding)) = timed!(times.inbox, inbox.get_with_binding_async(name).await).map_err(|error| error.to_string())?
        else {
            return Ok(());
        };
        let spec = message.spec().clone();
        let state = message.state().clone();
        // While its inbox is unbound, since when: a bound inbox's message is never undeliverable,
        // so its drop is not tried, pass after pass (#4869); its unbinding rebinds and sweeps.
        let mut unbound = match binding {
            Some(InboxBinding::Unbound { since }) if state == MessageState::Pending => Some(since.max(message.since())),
            _ => None,
        };
        let mut bound_at = BTreeSet::new();
        if let Some(since) = &mut unbound {
            match self.sessions_holding(&spec.inbox) {
                Ok(sessions) => {
                    for session in sessions {
                        match session.ended {
                            Some(ended) => *since = (*since).max(ended),
                            None if session.home != self.home() => _ = bound_at.insert(session.home),
                            None => {}
                        }
                    }
                }
                // Whether a crew holds its inbox is not known: it is not undeliverable.
                Err(error) => {
                    tracing::debug!(message_name = %name, %error, "the crew a message waits for could not be read");
                    unbound = None;
                    index.due.insert(name.to_owned());
                }
            }
        }
        let unbound = unbound.filter(|_| bound_at.is_empty());
        // Dropped as undeliverable once strictly past the threshold, and expired past the deadline.
        let undeliverable = unbound.map(|since| since.saturating_add(spec.unbound_after).saturating_add(1));
        let expires = spec.deadline.map(|deadline| deadline.saturating_add(1));
        index.timed.set(name, [undeliverable, expires].into_iter().flatten().filter(|at| *at > now).min());
        let tells = people.contains(&spec.inbox).then(|| moot::Tells::of(roles, name, &spec)).flatten();
        let convoys = [Some(&spec.inbox), tells.as_ref().and_then(|tells| tells.while_running.as_ref())];
        index.until_ended.set(name, convoys.into_iter().flatten().flat_map(convoy_records));
        index.conditional.set(name, condition_records(&spec));
        if state == MessageState::Pending {
            if let Some((receiver, transport)) = timed!(times.receipts, self.committed_receipt(name))? {
                match inbox.deliver(name, Deliver { receiver, transport }).await {
                    Ok(()) => {
                        report.reconciled += 1;
                        return Ok(());
                    }
                    // #4853 D12: it ended after this pass read it (stage-1 rehearsal 3 saw this for
                    // `role:forge-observer`); nothing is left to write.
                    Err(error) if already_ended(&error) => {
                        tracing::debug!(message_name = %name, "a message with a committed receipt had ended already");
                        index.forget(name);
                        return Ok(());
                    }
                    Err(error) => {
                        tracing::warn!(message_name = %name, %error, "a committed receipt's deliver is refused");
                        index.due.insert(name.to_owned());
                    }
                }
            }
        }
        if let Some(newer) = index.superseded.get(name).cloned() {
            let parsed = newer.parse::<flotilla_address::Address>();
            if let Err(error) = &parsed {
                tracing::warn!(message_name = %name, %newer, %error, "a successor's name is not a message address");
            }
            if let Ok(by) = parsed {
                let successor = Ref::new(newer.as_str());
                self.world().update(|world| world.supersession.put(&successor, Supersedes { older: name.to_owned() }));
                let dropped = inbox.drop(name, DropReason::Superseded { by }).await;
                self.world().update(|world| world.supersession.remove(&successor));
                match dropped {
                    Ok(()) => {
                        report.superseded += 1;
                        return Ok(());
                    }
                    // #4851: its successor's admission dropped it first; nothing is left to write.
                    Err(error) if already_ended(&error) => {
                        tracing::debug!(message_name = %name, %newer, "a superseded message had ended already");
                        index.forget(name);
                        return Ok(());
                    }
                    Err(error) => {
                        tracing::warn!(message_name = %name, %newer, %error, "a superseded message stays live; retrying");
                        index.due.insert(name.to_owned());
                    }
                }
            }
        }
        // Its sender withdrew the record awaiting it, so nothing waits on it: withdrawn by the
        // sender, on its own authority.
        if let Some(sender) = index.withdrawn.get(name).cloned() {
            self.world().update(|world| world.authority.put(&Ref::new(sender.as_str()), true));
            if drop_message(inbox, name, DropReason::Withdrawn { by: sender.clone(), authority: sender }).await {
                report.sender_withdrew += 1;
                return Ok(());
            }
            index.refused(name, "drop(its sender withdrew)");
        }
        let applied = match state.receiver() {
            Some(receiver) if receiver.host != self.home() => {
                self.service().watermark(&receiver.host).map(|mark| mark.applied_through).unwrap_or(Timestamp(0))
            }
            _ => now,
        };
        if index.replied.contains(name) {
            self.world().update(|world| world.reply.put(&Ref::new(name), ()));
            if spec.expectation == Expectation::Reply && matches!(state, MessageState::Awaiting { .. }) {
                if settle(inbox, name, Settlement::Answered).await {
                    report.answered += 1;
                    return Ok(());
                }
                index.refused(name, "settle(answered)");
            }
        }
        if let Expectation::Outcome { condition } = &spec.expectation {
            let value = timed!(times.conditions, self.conditions().value(namespace, condition).await);
            if value.is_err() {
                index.due.insert(name.to_owned());
            }
            if let Ok(value) = value {
                let holds = value == flotilla_resources::ThreeValue::True;
                // Unknown is not false: the gate has no entry for an unobserved condition, so a
                // reader sharing this text does not see it as failed.
                self.world().update(|world| {
                    let gate = Ref::new(condition.to_string());
                    match value {
                        flotilla_resources::ThreeValue::Unknown => {
                            world.condition.remove(&gate);
                        }
                        _ => {
                            world.condition.put(&gate, holds);
                        }
                    }
                });
                if holds {
                    if settle(inbox, name, Settlement::OutcomeObserved).await {
                        report.outcomes += 1;
                        return Ok(());
                    }
                    index.refused(name, "settle(outcome)");
                }
            }
        }
        if let Some(condition) = spec.delivery_condition.as_ref().filter(|_| state == MessageState::Pending) {
            let value = timed!(times.conditions, self.conditions().value(namespace, condition).await);
            if value.is_err() {
                index.due.insert(name.to_owned());
            }
            if value == Ok(flotilla_resources::ThreeValue::False) {
                self.world().update(|world| world.condition.put(&Ref::new(condition.to_string()), false));
                if let Some(by) = roles.address("turn-rules") {
                    if drop_message(inbox, name, DropReason::Withdrawn { by, authority: condition.address.clone() }).await {
                        report.withdrawn += 1;
                        return Ok(());
                    }
                    index.refused(name, "drop(withdrawn)");
                }
            }
        }
        // Its seat's convoy ended: the end withdraws what that seat was never handed, and what it
        // was handed and never answered, since an ended seat answers nothing; on the ended
        // launch's authority, at the message's own home (#3108). A reply that did come settled
        // it above.
        if matches!(state, MessageState::Pending | MessageState::Awaiting { .. }) {
            let ended = timed!(times.ended_seat, self.ended_seat(&spec.inbox))?;
            // A session still ending may yet be found to have taken it up: its end makes this due.
            let undecided = ended.is_some() && state == MessageState::Pending;
            let undecided = undecided
                && self.may_be_taken(roles, &message).unwrap_or_else(|error| {
                    tracing::debug!(message_name = %name, %error, "the crew a message was sent to could not be read");
                    index.due.insert(name.to_owned());
                    true
                });
            if let Some(convoy) = ended.filter(|_| !undecided) {
                if state == MessageState::Pending {
                    if let Err(error) = self.tell_untaken(roles, &message).await {
                        tracing::warn!(message_name = %name, %error, "who sent a message its convoy ended without taking up was not told; that is tried again");
                        index.due.insert(name.to_owned());
                        return Ok(());
                    }
                }
                self.world().update(|world| world.authority.put(&Ref::new(convoy.as_str()), true));
                if drop_message(inbox, name, DropReason::Withdrawn { by: convoy.clone(), authority: convoy }).await {
                    report.convoy_ended += 1;
                    return Ok(());
                }
                index.refused(name, "drop(its convoy ended)");
            }
        }
        if state != MessageState::Pending {
            index.told.forget(name);
        } else if let Some(tells) = tells {
            if report.moot >= MOOT_PER_SWEEP {
                index.due.insert(name.to_owned());
            } else {
                let over = match &tells.while_running {
                    Some(convoy) => timed!(times.ended_seat, self.ended_convoy(convoy))?.then(|| (name.to_owned(), convoy.clone())),
                    None => None,
                };
                if let Some((spent, authority)) = over.or_else(|| index.told.note(&tells, name, spec.admitted_seq)) {
                    self.world().update(|world| world.authority.put(&Ref::new(authority.as_str()), true));
                    if drop_message(inbox, &spent, DropReason::Withdrawn { by: spec.sender.clone(), authority }).await {
                        report.moot += 1;
                    } else {
                        index.refused(&spent, "drop(it tells a person nothing now)");
                    }
                    if spent == name {
                        return Ok(());
                    }
                }
            }
        }
        if let Some(deadline) = spec.deadline.filter(|deadline| now > *deadline) {
            // It may have been received at the crew's home before the deadline.
            let heard = |home: &String| self.service().watermark(home).is_ok_and(|mark| mark.applied_through > deadline);
            let unheard: Vec<_> = bound_at.iter().filter(|home| !heard(home)).cloned().collect();
            if !unheard.is_empty() {
                index.due.insert(name.to_owned());
                report.awaiting_heard.extend(unheard);
                return Ok(());
            }
            let consumers = Ref::new(spec.inbox.as_str());
            self.world().update(|world| world.applied_through.put(&consumers, applied));
            let expired = drop_message(inbox, name, DropReason::Expired).await;
            self.world().update(|world| world.applied_through.remove(&consumers));
            if expired {
                report.expired += 1;
                return Ok(());
            }
            // Refused while the consumer's stream lags the deadline; counted so a lasting refusal shows.
            index.refused(name, "drop(expired)");
            if let Some(receiver) = state.receiver().filter(|receiver| receiver.host != self.home()) {
                report.awaiting_heard.insert(receiver.host.to_string());
            }
        }
        if unbound.is_some_and(|since| now.since(since) > spec.unbound_after) {
            if drop_message(inbox, name, DropReason::Undeliverable).await {
                report.undeliverable += 1;
            } else {
                index.due.insert(name.to_owned());
            }
        }
        Ok(())
    }

    /// A receipt committed on a consumer's record about `message`, if any.
    fn committed_receipt(
        &self,
        message: &str,
    ) -> Result<Option<(flotilla_state_machines::machines::consumer::Receiver, flotilla_state_machines::Transport)>, String> {
        Ok(self.receivers(&MessageRef::new(message, self.home()))?.into_iter().next())
    }

    /// [`ended_convoy`], read from the replica.
    fn ended_convoy(&self, convoy: &Address) -> Result<bool, String> {
        let read = Views::of(&self.service().store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        ended_convoy(&read.in_place(), convoy).map_err(|error| error.to_string())
    }

    /// The launch address of the ended convoy whose seat `inbox` is, read from the replica; `None`
    /// when it names no seat, or a convoy holding the seat under that name is still open.
    pub(crate) fn ended_seat(&self, inbox: &Address) -> Result<Option<Address>, String> {
        // Most inboxes are no seat's.
        if convoy_records(inbox).is_empty() {
            return Ok(None);
        }
        let read = Views::of(&self.service().store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        ended_seat(&read.in_place(), inbox).map_err(|error| error.to_string())
    }
}

/// The launch address of the ended convoy whose seat `inbox` is; `None` when it names no seat, or a
/// convoy holding the seat under that name is still open or, not being read, may be.
pub fn ended_seat(read: &impl EngineRead, inbox: &Address) -> Result<Option<Address>, ReadError> {
    let mut by = None;
    for name in convoy_records(inbox) {
        for launch in read.named::<ConvoySpec>(&name)? {
            let launch = launch?;
            match unless_unread(ended_holding(&launch, inbox))? {
                Some(Seated::Elsewhere) => {}
                Some(Seated::Ended(at)) => by = at,
                Some(Seated::Open) | None => return Ok(None),
            }
        }
    }
    Ok(by)
}

/// Whether a launch has a seat, and whether it ended.
enum Seated {
    Elsewhere,
    Open,
    /// With its address, where it makes one.
    Ended(Option<Address>),
}

fn ended_holding(launch: &Record<ConvoySpec, impl HeldRecord>, inbox: &Address) -> Result<Seated, ReadError> {
    let Ok(project) = launch.get(ConvoySpec::PROJECT)?.as_str().parse::<Address>() else { return Ok(Seated::Elsewhere) };
    let mut holds = false;
    for seat in launch.rows(ConvoySpec::SEATS)? {
        holds |= seat_address(&project, launch.name(), seat.get(Seat::ROLE)?).is_ok_and(|seat| &seat == inbox);
    }
    let ended = ended(launch.get(ConvoySpec::STATE)?);
    Ok(match holds {
        false => Seated::Elsewhere,
        true if ended => Seated::Ended(launch_address(&project, launch.name()).ok()),
        true => Seated::Open,
    })
}

/// `read`, or none where the record does not read.
fn unless_unread<T>(read: Result<T, ReadError>) -> Result<Option<T>, ReadError> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(ReadError::Unreadable { .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The message that message `name` homed at `home` replies to, where that reads.
pub fn replies_to(read: &impl EngineRead, name: &str, home: &str) -> Option<Identity> {
    let reply = read.get::<MessageSpec>(name, home).ok().flatten()?;
    let original = reply.get(MessageSpec::IN_REPLY_TO).ok().flatten()?;
    Some(Identity { kind: Resource::<Message>::CODE, name: original.name.to_owned(), home: original.home.to_owned() })
}

/// Whether the convoy at `convoy` ended: one no longer held here ended and was archived, and one
/// that cannot be read is not known to have ended.
pub fn ended_convoy(read: &impl EngineRead, convoy: &Address) -> Result<bool, ReadError> {
    for name in convoy_records(convoy) {
        for launch in read.named::<ConvoySpec>(&name)? {
            if !unless_unread(launch?.get(ConvoySpec::STATE))?.is_some_and(ended) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn ended(convoy: ConvoyLabel) -> bool {
    matches!(convoy, ConvoyLabel::Delivered | ConvoyLabel::Abandoned | ConvoyLabel::Retired)
}

/// Whether a write was refused because its Message had already ended: an end another writer
/// reached first, which leaves nothing to write and nothing to warn of (#4851).
pub(crate) fn already_ended(error: &flotilla_inbox::Error) -> bool {
    matches!(
        error,
        flotilla_inbox::Error::Message(flotilla_state_machines::WriteError::Refused(
            flotilla_state_machines::machines::message::MessageRefusal::Ended
        ))
    )
}

async fn settle(inbox: &flotilla_inbox::sqlite::SqliteInbox, message: &str, by: Settlement) -> bool {
    match inbox.settle(message, Settle { by }).await {
        Ok(()) => true,
        Err(error) => {
            tracing::debug!(message_name = %message, %error, "message did not settle");
            false
        }
    }
}

async fn drop_message(inbox: &flotilla_inbox::sqlite::SqliteInbox, message: &str, reason: DropReason) -> bool {
    match inbox.drop(message, reason).await {
        Ok(()) => true,
        Err(error) => {
            tracing::debug!(message_name = %message, %error, "message did not drop");
            false
        }
    }
}

/// Turns typed without confirmation (#3317). A transport error or a missing
/// busy signal after typing does not prove the agent never saw the turn, so
/// its messages are held, never retyped, until the hold runs out; then they
/// may be typed again. A turn that was never typed (the terminal not ready)
/// is not held. Delivery is at least once: a crash between typing and the
/// receipt can also repeat a turn, which adapters ignore by message id.
#[derive(Debug, Default)]
pub struct TurnHolds {
    /// None holds a message until it is released.
    until: BTreeMap<String, Option<tokio::time::Instant>>,
}

impl TurnHolds {
    pub fn hold(&mut self, messages: impl IntoIterator<Item = String>, until: tokio::time::Instant) {
        for message in messages {
            self.until.insert(message, Some(until));
        }
    }

    /// Holds `messages` until each is released, however long that is.
    pub fn hold_open(&mut self, messages: impl IntoIterator<Item = String>) {
        self.until.extend(messages.into_iter().map(|message| (message, None)));
    }

    pub fn release(&mut self, message: &str) {
        self.until.remove(message);
    }

    pub fn names(&self) -> BTreeSet<String> {
        self.until.keys().cloned().collect()
    }

    pub fn is_held(&self, message: &str) -> bool {
        self.until.contains_key(message)
    }

    /// Whether `message` is held with no end.
    pub fn is_open(&self, message: &str) -> bool {
        self.until.get(message).is_some_and(Option::is_none)
    }

    /// Releases every hold that has run out by `now`, and names their messages.
    pub fn expire(&mut self, now: tokio::time::Instant) -> Vec<String> {
        let mut expired = Vec::new();
        self.until.retain(|message, until| {
            let held = until.is_none_or(|until| until > now);
            if !held {
                expired.push(message.clone());
            }
            held
        });
        expired
    }

    /// When the next hold runs out.
    pub fn next_expiry(&self) -> Option<tokio::time::Instant> {
        self.until.values().copied().flatten().min()
    }
}

/// The held turns a due operator or supervisor turn supersedes (#3455), and
/// that successor. The engine path never makes a later turn wait behind a
/// held one, but a held system turn would be typed again once its hold runs
/// out, after a person has already spoken. Superseding drops it instead, with
/// the successor recorded as `Dropped(Superseded { by })`. A held turn from
/// anyone other than flotilla stays held: only an operator closes it.
///
/// Holds here are per message, unlike the live store's per-batch hold: a
/// typed turn that mixed system and other messages holds each member, and an
/// engine hold ends by retyping, not by an operator closing it. Dropping the
/// system members leaves the others to be retyped exactly as before.
pub fn held_turns_superseded<'a>(
    due: &'a [(String, flotilla_messaging::TurnHeader)],
    held: &'a [(String, flotilla_messaging::TurnHeader)],
) -> Option<(&'a str, Vec<&'a str>)> {
    let (successor, _) = due.iter().find(|(_, spec)| spec.is_operator_or_supervisor())?;
    let older: Vec<_> = held.iter().filter(|(_, spec)| spec.is_system_turn()).map(|(name, _)| name.as_str()).collect();
    (!older.is_empty()).then_some((successor.as_str(), older))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour (#4853 D12): a sweep event keeps its text. The Message's name is a field of its
    // own; set as `message`, it would stand in for the text, and the log would show only a name.
    #[test]
    fn a_persistently_refused_edge_warns_in_words_naming_its_message() {
        let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::WARN);
        let _logs = tracing::dispatcher::set_default(&dispatch);
        let name = "project:p/convoy:c/role:r/message:m";
        let mut open = OpenMessages::default();
        for _ in 0..10 {
            open.refused(name, "settle(answered)");
        }
        let lines = logs.lines();
        assert_eq!(lines.len(), 1, "{}", logs.text());
        assert!(lines[0].contains(": an open message's edge is refused pass after pass"), "{}", lines[0]);
        assert!(lines[0].contains(&format!("message_name={name}")), "{}", lines[0]);
    }

    // Behaviour (#3455): only a due operator or supervisor turn supersedes,
    // and only the held turns flotilla itself sent. Generates empty through
    // mixed due and held sets over every relation and sender kind.
    #[hegel::test]
    fn operator_turns_supersede_only_held_system_turns(tc: hegel::TestCase) {
        use flotilla_resources::{MessageRelation, MessageSpec};
        use hegel::generators as gs;
        let senders = ["system:turn-rules", "system:stall-judge", "principal:operator", "flotilla/convoy/work/bosun"];
        let relations = [MessageRelation::System, MessageRelation::Supervisor, MessageRelation::Peer];
        let draw = |prefix: &str| {
            let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(3));
            (0..count)
                .map(|index| {
                    let sender = senders[tc.draw(gs::integers::<usize>().min_value(0).max_value(senders.len() - 1))];
                    let relation = relations[tc.draw(gs::integers::<usize>().min_value(0).max_value(relations.len() - 1))];
                    let spec = MessageSpec::builder()
                        .sender(sender.into())
                        .receiver("flotilla/convoy/work/coder".into())
                        .relation(relation)
                        .body("turn".into())
                        .build();
                    (format!("{prefix}-{index}"), flotilla_messaging::TurnHeader::of(&spec))
                })
                .collect::<Vec<_>>()
        };
        let due = draw("due");
        let held = draw("held");
        let successor = due.iter().find(|(_, spec)| {
            !spec.sender.starts_with("system:") && (spec.relation == MessageRelation::Supervisor || spec.sender.starts_with("principal:"))
        });
        let system: Vec<_> = held.iter().filter(|(_, spec)| spec.sender.starts_with("system:")).map(|(name, _)| name.as_str()).collect();
        match held_turns_superseded(&due, &held) {
            Some((by, older)) => {
                assert_eq!(Some(by), successor.map(|(name, _)| name.as_str()));
                assert_eq!(older, system);
            }
            None => assert!(successor.is_none() || system.is_empty()),
        }
    }

    // Behaviour: a held message is not retyped until its hold runs out; a
    // confirmed turn releases it at once.
    #[test]
    fn unconfirmed_turns_are_held_until_the_hold_runs_out() {
        let start = tokio::time::Instant::now();
        let mut holds = TurnHolds::default();
        holds.hold(["a".to_owned(), "b".to_owned()], start + std::time::Duration::from_secs(300));
        holds.expire(start + std::time::Duration::from_secs(299));
        assert!(holds.is_held("a") && holds.is_held("b"));
        holds.release("b");
        assert!(!holds.is_held("b"));
        holds.expire(start + std::time::Duration::from_secs(300));
        assert!(!holds.is_held("a"), "a run-out hold may be typed again");
    }
}
