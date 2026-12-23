//! Settling and dropping this home's open messages (#3317), on the evidence
//! the gates read, bounded by what is open rather than by history.
//!
//! [`OpenMessages`] follows every followed home's views from a cursor: a pass
//! reads only the records written since the last one, keeps the set of this
//! home's open messages, and notes the replies and supersessions that name
//! them. A sweep then reads only those open messages.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_address::Address;
use flotilla_engine_store::views::Views;
use flotilla_resources::convoy::engine::{convoy_records, launch_address, seat_address};
use flotilla_schema::{reads::carry, Kind, Timestamp};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{AwaitingReply, AwaitingReplyState},
        convoy::{Convoy, ConvoyLabel},
        message::{Deliver, DropReason, Expectation, InboxBinding, Message, MessageState, Receipts, Settle, Settlement, Supersedes},
    },
    Ref, Resource, Source,
};

use super::{awaiting::AwaitingReplies, moot, MessagePrimitives};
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

/// How long one sweep spent on each kind of read, recorded on its `message_sweep.scan` span: the
/// sweep reads every open message each pass, so its cost is what these add up to.
#[derive(Default)]
struct SweepTimes {
    open: usize,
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
        span.record("refresh_ms", ms(self.refresh));
        span.record("inbox_ms", ms(self.inbox));
        span.record("receipts_ms", ms(self.receipts));
        span.record("conditions_ms", ms(self.conditions));
        span.record("ended_seat_ms", ms(self.ended_seat));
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
    /// The pending messages here, each by its inbox: who may have a turn to take.
    pending: BTreeMap<Address, BTreeSet<String>>,
    /// Each pending message's inbox.
    pending_in: BTreeMap<String, Address>,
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

    fn due_at(&mut self, at: Timestamp, now: Timestamp) {
        if at > now {
            self.next_due = Some(self.next_due.map_or(at, |next| next.min(at)));
        }
    }
}

/// What a refresh reads and records to: the store, this home, and the senders' records that a
/// receiver's drop ends. Each is shared, so a refresh runs on a blocking thread.
struct LogSources {
    home: String,
    service: Arc<flotilla_schema_sqlite::stream::Service>,
    awaiting: Arc<AwaitingReplies>,
    world: Arc<super::GateWorld>,
}

impl LogSources {
    fn of(primitives: &MessagePrimitives) -> Self {
        Self {
            home: primitives.home().to_owned(),
            service: Arc::clone(primitives.service()),
            awaiting: Arc::clone(primitives.awaiting()),
            world: Arc::clone(primitives.world()),
        }
    }
}

impl OpenMessages {
    pub fn open(&self) -> impl Iterator<Item = &str> {
        self.open.iter().map(String::as_str)
    }

    /// The inboxes with a message pending here, as of the last refresh: only a consumer bound to
    /// one of them has anything to take.
    pub fn pending_inboxes(&self) -> impl Iterator<Item = &Address> {
        self.pending.keys()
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

    fn refresh_from(&mut self, primitives: &LogSources) -> Result<(), String> {
        let own = primitives.home.clone();
        let read = Views::of(&primitives.service.store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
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
            match read.changed_at(&[Resource::<Message>::CODE, Resource::<AwaitingReply>::CODE], home, *cursor) {
                Ok(since) => changed.extend(since),
                Err(_) => seeded.push(home),
            }
        }
        for home in seeded {
            for message in read.every::<Resource<Message>>(home) {
                self.observe_message(primitives, &own, home, Resource::clone(&message.value))?;
            }
        }
        let (records, messages): (Vec<_>, Vec<_>) =
            changed.into_iter().partition(|identity| identity.kind == Resource::<AwaitingReply>::CODE);
        for identity in records {
            let Some(record) = read.get::<Resource<AwaitingReply>>(&identity.name, &identity.home) else { continue };
            if matches!(record.state(), AwaitingReplyState::Withdrawn { .. }) && record.spec().message.home == own {
                self.withdrawn.insert(record.spec().message.name.to_string(), record.spec().sender.clone());
            }
        }
        for identity in messages {
            match read.get::<Resource<Message>>(&identity.name, &identity.home) {
                Some(message) => self.observe_message(primitives, &own, &identity.home, Resource::clone(&message))?,
                None => self.observe(&own, &identity.home, identity.name, None),
            }
        }
        // A failed observation leaves the cursors before its evidence.
        self.cursors = through;
        // Evidence about a message that is no longer open is spent.
        let open = &self.open;
        self.replied.retain(|name| open.contains(name));
        self.superseded.retain(|name, _| open.contains(name));
        self.withdrawn.retain(|name, _| open.contains(name));
        self.refusals.retain(|name, _| open.contains(name));
        Ok(())
    }

    fn observe_message(&mut self, primitives: &LogSources, own: &str, home: &str, message: Resource<Message>) -> Result<(), String> {
        // Store reads finish before this home's sender writes its record.
        primitives.awaiting.observe_drop(home, &message, primitives.world.now())?;
        self.observe(own, home, message.name().to_owned(), Some(message));
        Ok(())
    }

    /// One message at `home` as it now stands; `None` once it is gone.
    fn observe(&mut self, own: &str, home: &str, name: String, message: Option<Resource<Message>>) {
        let Some(message) = message else {
            // The sets are keyed by this home's names: another home's gone
            // message of the same name must not stop sweeping a live one here.
            if home == own {
                self.forget(&name);
            }
            return;
        };
        // Reply and successor evidence is never withdrawn: a message is
        // immutable until expunge, which comes only after it ends (#3425), so a
        // reply observed once stays a reply, and settling on it is monotone.
        let spec = message.spec();
        if let Some(original) = spec.in_reply_to.as_ref().filter(|original| original.home == own) {
            self.replied.insert(original.name.to_string());
        }
        if let Some(older) = spec.supersedes.as_ref().filter(|older| older.home == own) {
            self.superseded.insert(older.name.to_string(), name.clone());
        }
        if home == own {
            if matches!(message.state(), MessageState::Pending | MessageState::Awaiting { .. }) {
                if *message.state() == MessageState::Pending {
                    self.pend(&name, &spec.inbox);
                } else {
                    self.unpend(&name);
                }
                self.open.insert(name);
            } else {
                self.forget(&name);
            }
        }
    }

    /// Counts a refused edge; every tenth refusal in a row is worth a warning.
    fn refused(&mut self, name: &str, edge: &str) {
        let count = self.refusals.entry(name.to_owned()).or_default();
        *count += 1;
        if count.is_multiple_of(10) {
            tracing::warn!(message_name = %name, %edge, refusals = *count, "an open message's edge is refused pass after pass");
        }
    }

    fn pend(&mut self, name: &str, inbox: &Address) {
        if self.pending_in.get(name) == Some(inbox) {
            return;
        }
        self.unpend(name);
        self.pending_in.insert(name.to_owned(), inbox.clone());
        self.pending.entry(inbox.clone()).or_default().insert(name.to_owned());
    }

    fn unpend(&mut self, name: &str) {
        let Some(inbox) = self.pending_in.remove(name) else { return };
        if let Some(names) = self.pending.get_mut(&inbox) {
            names.remove(name);
            if names.is_empty() {
                self.pending.remove(&inbox);
            }
        }
    }

    fn forget(&mut self, name: &str) {
        self.unpend(name);
        self.open.remove(name);
        self.replied.remove(name);
        self.superseded.remove(name);
        self.withdrawn.remove(name);
        self.refusals.remove(name);
    }
}

impl MessagePrimitives {
    /// Settles and drops this home's open messages on observed evidence:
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
    /// - an inbox left unbound past its threshold drops it as undeliverable.
    ///
    /// A refused edge is evidence not yet observed; the next sweep retries.
    pub async fn sweep(&self, namespace: &str, now: Timestamp, index: &mut OpenMessages) -> Result<SweepReport, String> {
        let span = tracing::info_span!(
            "message_sweep.scan",
            open = tracing::field::Empty,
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
        let mut told: BTreeMap<(Address, Address), moot::Said> = BTreeMap::new();
        // A message this pass drops undelivered tells the operator, as these roles name them.
        self.dead_letters.learn(&roles);
        let inbox = self.inbox();
        for name in index.open().map(str::to_owned).collect::<Vec<_>>() {
            let Some((message, binding)) =
                timed!(times.inbox, inbox.get_with_binding_async(&name).await).map_err(|error| error.to_string())?
            else {
                continue;
            };
            let spec = message.spec().clone();
            let state = message.state().clone();
            if let Some(deadline) = spec.deadline {
                report.due_at(deadline.saturating_add(1), now);
            }
            // While its inbox is unbound, since when: a bound inbox's message is never undeliverable,
            // so its drop is not tried, pass after pass (#4869); its unbinding rebinds and sweeps.
            let unbound = match binding {
                Some(InboxBinding::Unbound { since }) if state == MessageState::Pending => Some(since.max(message.since())),
                _ => None,
            };
            if let Some(since) = unbound {
                // Dropped as undeliverable once strictly past the threshold.
                report.due_at(since.saturating_add(spec.unbound_after).saturating_add(1), now);
            }
            if state == MessageState::Pending {
                if let Some((receiver, transport)) = timed!(times.receipts, self.committed_receipt(&name))? {
                    match inbox.deliver(&name, Deliver { receiver, transport }).await {
                        Ok(()) => {
                            report.reconciled += 1;
                            continue;
                        }
                        // #4853 D12: it ended after this pass read it (stage-1 rehearsal 3 saw this for
                        // `role:forge-observer`); nothing is left to write.
                        Err(error) if already_ended(&error) => {
                            tracing::debug!(message_name = %name, "a message with a committed receipt had ended already");
                            index.forget(&name);
                            continue;
                        }
                        Err(error) => tracing::warn!(message_name = %name, %error, "a committed receipt's deliver is refused"),
                    }
                }
            }
            if let Some(newer) = index.superseded.get(&name).cloned() {
                let parsed = newer.parse::<flotilla_address::Address>();
                if let Err(error) = &parsed {
                    tracing::warn!(message_name = %name, %newer, %error, "a successor's name is not a message address");
                }
                if let Ok(by) = parsed {
                    self.world().update(|world| world.supersession.put(&Ref::new(newer.as_str()), Supersedes { older: name.clone() }));
                    match inbox.drop(&name, DropReason::Superseded { by }).await {
                        Ok(()) => {
                            report.superseded += 1;
                            continue;
                        }
                        // #4851: its successor's admission dropped it first; nothing is left to write.
                        Err(error) if already_ended(&error) => {
                            tracing::debug!(message_name = %name, %newer, "a superseded message had ended already");
                            index.forget(&name);
                            continue;
                        }
                        Err(error) => tracing::warn!(message_name = %name, %newer, %error, "a superseded message stays live; retrying"),
                    }
                }
            }
            // Its sender withdrew the record awaiting it, so nothing waits on it: withdrawn by the
            // sender, on its own authority.
            if let Some(sender) = index.withdrawn.get(&name).cloned() {
                self.world().update(|world| world.authority.put(&Ref::new(sender.as_str()), true));
                if drop_message(inbox, &name, DropReason::Withdrawn { by: sender.clone(), authority: sender }).await {
                    report.sender_withdrew += 1;
                    continue;
                }
                index.refused(&name, "drop(its sender withdrew)");
            }
            let applied = match state.receiver() {
                Some(receiver) if receiver.host != self.home() => {
                    self.service().watermark(&receiver.host).map(|mark| mark.applied_through).unwrap_or(Timestamp(0))
                }
                _ => now,
            };
            self.world().update(|world| world.applied_through.put(&Ref::new(spec.inbox.as_str()), applied));
            if index.replied.contains(&name) {
                self.world().update(|world| world.reply.put(&Ref::new(name.as_str()), ()));
                if spec.expectation == Expectation::Reply && matches!(state, MessageState::Awaiting { .. }) {
                    if settle(inbox, &name, Settlement::Answered).await {
                        report.answered += 1;
                        continue;
                    }
                    index.refused(&name, "settle(answered)");
                }
            }
            if let Expectation::Outcome { condition } = &spec.expectation {
                if let Ok(value) = timed!(times.conditions, self.conditions().value(namespace, condition).await) {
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
                        if settle(inbox, &name, Settlement::OutcomeObserved).await {
                            report.outcomes += 1;
                            continue;
                        }
                        index.refused(&name, "settle(outcome)");
                    }
                }
            }
            if let Some(condition) = spec.delivery_condition.as_ref().filter(|_| state == MessageState::Pending) {
                if timed!(times.conditions, self.conditions().value(namespace, condition).await)
                    == Ok(flotilla_resources::ThreeValue::False)
                {
                    self.world().update(|world| world.condition.put(&Ref::new(condition.to_string()), false));
                    if let Some(by) = roles.address("turn-rules") {
                        if drop_message(inbox, &name, DropReason::Withdrawn { by, authority: condition.address.clone() }).await {
                            report.withdrawn += 1;
                            continue;
                        }
                        index.refused(&name, "drop(withdrawn)");
                    }
                }
            }
            // Its seat's convoy ended: the end withdraws what that seat was never handed, and what it
            // was handed and never answered, since an ended seat answers nothing; on the ended
            // launch's authority, at the message's own home (#3108). A reply that did come settled
            // it above.
            if matches!(state, MessageState::Pending | MessageState::Awaiting { .. }) {
                if let Some(convoy) = timed!(times.ended_seat, self.ended_seat(&spec.inbox))? {
                    self.world().update(|world| world.authority.put(&Ref::new(convoy.as_str()), true));
                    if drop_message(inbox, &name, DropReason::Withdrawn { by: convoy.clone(), authority: convoy }).await {
                        report.convoy_ended += 1;
                        continue;
                    }
                    index.refused(&name, "drop(its convoy ended)");
                }
            }
            if state == MessageState::Pending && report.moot < MOOT_PER_SWEEP && people.contains(&spec.inbox) {
                if let Some(tells) = moot::Tells::of(&roles, &name, &spec) {
                    let over = match &tells.while_running {
                        Some(convoy) => timed!(times.ended_seat, self.ended_convoy(convoy))?.then(|| (name.clone(), convoy.clone())),
                        None => None,
                    };
                    if let Some((spent, authority)) = over.or_else(|| tells.spent(&name, spec.admitted_seq, &mut told)) {
                        self.world().update(|world| world.authority.put(&Ref::new(authority.as_str()), true));
                        if drop_message(inbox, &spent, DropReason::Withdrawn { by: spec.sender.clone(), authority }).await {
                            report.moot += 1;
                        } else {
                            index.refused(&spent, "drop(it tells a person nothing now)");
                        }
                        if spent == name {
                            continue;
                        }
                    }
                }
            }
            if spec.deadline.is_some_and(|deadline| now > deadline) {
                if drop_message(inbox, &name, DropReason::Expired).await {
                    report.expired += 1;
                    continue;
                }
                // Refused while the consumer's stream lags the deadline; counted so a lasting refusal shows.
                index.refused(&name, "drop(expired)");
                if let Some(receiver) = state.receiver().filter(|receiver| receiver.host != self.home()) {
                    report.awaiting_heard.insert(receiver.host.to_string());
                }
            }
            if unbound.is_some_and(|since| now.since(since) > spec.unbound_after)
                && drop_message(inbox, &name, DropReason::Undeliverable).await
            {
                report.undeliverable += 1;
            }
        }
        timed!(times.refresh, index.refresh_off_thread(self).await)?;
        if report.moot > 0 {
            let _ = self.attention_changes.send(());
        }
        Ok(report)
    }

    /// A receipt committed on a consumer's record about `message`, if any.
    fn committed_receipt(
        &self,
        message: &str,
    ) -> Result<Option<(flotilla_state_machines::machines::consumer::Receiver, flotilla_state_machines::Transport)>, String> {
        self.service()
            .with_reader(|store| {
                let mut read = store.read()?;
                let log = self
                    .receipts
                    .receipt_log(&mut read, [message])
                    .map_err(|error| flotilla_schema_sqlite::StoreError::Stream(error.to_string()))?;
                Ok(log
                    .lookup(&Ref::<Receipts>::new(message))
                    .and_then(|(_, rows)| rows.iter().next().map(|(receiver, transport)| (receiver.clone(), *transport))))
            })
            .map_err(|error| error.to_string())
    }

    /// Whether the convoy at `convoy` ended, read from the replica: one no longer held here ended
    /// and was archived.
    fn ended_convoy(&self, convoy: &Address) -> Result<bool, String> {
        let read = Views::of(&self.service().store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        Ok(convoy_records(convoy).iter().flat_map(|name| read.named::<Resource<Convoy>>(name)).all(|launch| ended(launch.value.label())))
    }

    /// The launch address of the ended convoy whose seat `inbox` is, read from the replica; `None`
    /// when it names no seat, or a convoy holding the seat under that name is still open.
    fn ended_seat(&self, inbox: &Address) -> Result<Option<Address>, String> {
        let names = convoy_records(inbox);
        if names.is_empty() {
            return Ok(None);
        }
        let read = Views::of(&self.service().store()).and_then(|views| views.read()).map_err(|error| error.to_string())?;
        let mut by = None;
        for name in &names {
            for launch in read.named::<Resource<Convoy>>(name) {
                let spec = launch.value.spec();
                let seat = |role: &str| seat_address(&spec.project, &launch.name, role).is_ok_and(|seat| &seat == inbox);
                if !spec.seats.iter().any(|row| seat(&row.record.role)) {
                    continue;
                }
                if !ended(launch.value.label()) {
                    return Ok(None);
                }
                by = launch_address(&spec.project, &launch.name).ok();
            }
        }
        Ok(by)
    }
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

    pub fn is_held(&self, message: &str) -> bool {
        self.until.contains_key(message)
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
