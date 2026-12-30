//! AwaitingReply on the engine (#3587 layer 7).
//!
//! [`AwaitingReplies`] is this home's writer of the sender's half of a Reply
//! or Outcome exchange (#3587 awaiting-reply ruling). The record is homed at
//! the sender's home and named by the message it awaits. The Message itself
//! is homed at its receiver (ADR 0055), so a send that crosses homes cannot
//! put both in one transaction: the sender's send is the record's own write,
//! made once the receiver's home has admitted the message (a refused send
//! records nothing). A reply that landed before the record is found through
//! the Message `by_reply` index and answers it as it is written.
//!
//! A record is answered when a reply to its message lands in the sender's own
//! inbox at this home, a local input ([`AwaitingReplies::landed`]), and
//! expired once the deadline passes with no reply present
//! ([`AwaitingReplies::expire_due`]). A stall is an open record of kind
//! [`STALL`] about the stalled seat or convoy; "stalled" is a read of the open
//! records about it ([`OpenAwaiting::stalled`]).
//!
//! Every home's open records are read from the views, through [`OpenAwaiting`]:
//! the kind's open indexes find them at each read, this home's and other homes'
//! applied alike, and this home's writer edges the open records it reads there.

use std::{collections::BTreeMap, sync::Arc};

use crate::address_in;
use flotilla_address::Address;
use flotilla_engine_store::{store::StoreError, stream::Service};
use flotilla_engine_store::{
    views::{Found, ViewRead, Views},
    StoreLog,
};
use flotilla_resources::convoy_records::SeatStall;
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record},
    ReadError, Timestamp,
};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{
            Answer, AwaitingReply, AwaitingReplyLabel, AwaitingReplyRefusal, AwaitingReplySpec, Expire, MemoryAwaitingReplyWorld,
            ProposedDisposition, StallReason as StoredStallReason, Withdraw,
        },
        message::{MessageLabel, MessageRef, MessageSpec},
    },
    Home, LogError, Ref, Resource, WriteError,
};

/// The record kind of a stall: a Reply-expectation message about a seat or convoy.
pub const STALL: &str = flotilla_resources::STALL_KIND;

/// The record kind of a question a crew asks the session that started its convoy (#5459): about
/// the asking seat, beside the seat's stall record.
pub const QUESTION: &str = flotilla_resources::QUESTION_KIND;

/// The record kind of any other message expecting a reply.
pub const REPLY: &str = flotilla_resources::REPLY_KIND;

/// A declared stall's reason as its record stores it.
pub fn stored_reason(reason: flotilla_protocol::StallReason) -> StoredStallReason {
    use flotilla_protocol::StallReason;
    match reason {
        StallReason::Infra => StoredStallReason::Infra,
        StallReason::Scope => StoredStallReason::Scope,
        StallReason::Decision => StoredStallReason::Decision,
        StallReason::Access => StoredStallReason::Access,
        StallReason::Other => StoredStallReason::Other,
    }
}

pub(super) fn read_reason(reason: StoredStallReason) -> flotilla_protocol::StallReason {
    use flotilla_protocol::StallReason;
    match reason {
        StoredStallReason::Infra => StallReason::Infra,
        StoredStallReason::Scope => StallReason::Scope,
        StoredStallReason::Decision => StallReason::Decision,
        StoredStallReason::Access => StallReason::Access,
        StoredStallReason::Other => StallReason::Other,
    }
}

/// A declared stall's proposed disposition as its record stores it.
pub fn stored_disposition(disposition: flotilla_protocol::StallProposedDisposition) -> ProposedDisposition {
    use flotilla_protocol::StallProposedDisposition;
    match disposition {
        StallProposedDisposition::Resume => ProposedDisposition::Resume,
        StallProposedDisposition::ReduceScope => ProposedDisposition::ReduceScope,
        StallProposedDisposition::Fail => ProposedDisposition::Fail,
    }
}

pub(super) fn read_disposition(disposition: ProposedDisposition) -> flotilla_protocol::StallProposedDisposition {
    use flotilla_protocol::StallProposedDisposition;
    match disposition {
        ProposedDisposition::Resume => StallProposedDisposition::Resume,
        ProposedDisposition::ReduceScope => StallProposedDisposition::ReduceScope,
        ProposedDisposition::Fail => StallProposedDisposition::Fail,
    }
}

/// Every home's open AwaitingReply records as the views hold them (#3108 open-stall set), each
/// read through the kind's open indexes at the time it is asked for.
pub struct OpenAwaiting {
    views: Views,
}

impl OpenAwaiting {
    /// The open records `service`'s views hold. Blocking when it opens the views.
    pub fn open(service: &Arc<Service>) -> Result<Arc<Self>, String> {
        let views = Views::of(&service.store()).map_err(|error| error.to_string())?;
        Ok(Arc::new(Self { views }))
    }

    /// The views as of now, this home's writes in them.
    fn read(&self) -> Result<ViewRead, StoreError> {
        self.views.read()
    }

    /// Open record `name` homed at `home`.
    pub fn get(&self, home: &str, name: &str) -> Result<Option<Resource<AwaitingReply>>, StoreError> {
        let read = self.read()?;
        let label = read.in_place().get::<AwaitingReplySpec>(name, home)?.map(|record| record.get(AwaitingReplySpec::STATE));
        // Most records asked for are not held or have ended, and those are not read whole.
        if !label.is_some_and(|label| label.is_err() || label == Ok(AwaitingReplyLabel::Open)) {
            return Ok(None);
        }
        let record = read.get::<Resource<AwaitingReply>>(name, home)?;
        Ok(record.filter(|record| record.label() == AwaitingReplyLabel::Open).map(Arc::unwrap_or_clone))
    }

    /// The sender of record `name` homed at `home`, open or ended, when it awaits a reply to a
    /// message that is no stall's; none for any other, or one not held.
    pub(crate) fn awaiting_reply(&self, home: &str, name: &str) -> Result<Option<Address>, StoreError> {
        let read = self.read()?;
        let state = read.in_place();
        let Some(record) = state.get::<AwaitingReplySpec>(name, home)? else { return Ok(None) };
        if record.get(AwaitingReplySpec::KIND_)? != REPLY {
            return Ok(None);
        }
        Ok(Some(address_in(record.get(AwaitingReplySpec::SENDER)?.as_str(), &record, "sender")?))
    }

    /// The open records about `subject`, every home's.
    pub fn about(&self, subject: &Address) -> Result<Vec<Resource<AwaitingReply>>, StoreError> {
        Ok(owned(self.read()?.query(&AwaitingReplySpec::open_by_subject(subject))?))
    }

    /// Whether `subject` is stalled: an open stall record, of any home, is about it.
    pub fn stalled(&self, subject: &Address) -> Result<bool, StoreError> {
        let read = self.read()?;
        let state = read.in_place();
        for record in state.walk(AwaitingReplySpec::open_by_subject(subject))? {
            // One whose kind this build cannot read may be a stall's.
            match record?.get(AwaitingReplySpec::KIND_) {
                Ok(kind) if kind != STALL => {}
                Ok(_) | Err(ReadError::Unreadable { .. }) => return Ok(true),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(false)
    }

    /// The stall about `subject` with the evidence its record carries: the newest open stall
    /// record about it, of any home. None while `subject` is not stalled. A stall record this
    /// build cannot decode stalls its subject, which its rows name; its report says it was not read.
    pub fn stall(&self, subject: &Address) -> Result<Option<SeatStall>, StoreError> {
        let about = self.read()?.select::<_, Resource<AwaitingReply>>(&AwaitingReplySpec::open_by_subject(subject))?;
        let unread = about.unreadable.iter().find(|held| held.text::<Resource<AwaitingReply>>("kind").is_none_or(|kind| kind == STALL));
        let read = about.found.iter().map(|record| &record.value).filter(|record| record.spec().kind == STALL);
        let Some(newest) = read.max_by_key(|record| record.since()) else {
            return Ok(unread.map(|held| SeatStall { report: Some(held.error().to_string()), reason: None, proposed_disposition: None }));
        };
        let spec = newest.spec();
        Ok(Some(SeatStall {
            report: spec.report.as_deref().map(String::from),
            reason: spec.stall_reason.map(read_reason),
            proposed_disposition: spec.proposed_disposition.map(read_disposition),
        }))
    }

    /// The open records `sender` holds, every home's.
    pub fn from(&self, sender: &Address) -> Result<Vec<Resource<AwaitingReply>>, StoreError> {
        Ok(owned(self.read()?.query(&AwaitingReplySpec::open_by_sender(sender))?))
    }
}

/// The open records homed at `home` with a deadline, in deadline order, while `wanted` takes it: each
/// its name and its deadline.
pub fn deadlines(read: &impl EngineRead, home: &str, wanted: impl Fn(Timestamp) -> bool) -> Result<Vec<(String, Timestamp)>, ReadError> {
    let mut due = Vec::new();
    for record in read.walk(AwaitingReplySpec::deadline())? {
        let record = record?;
        let Some(deadline) = record.get(AwaitingReplySpec::DEADLINE)?.filter(|_| record.home() == home) else { continue };
        if !wanted(deadline) {
            break;
        }
        due.push((record.name().to_owned(), deadline));
    }
    Ok(due)
}

/// The earliest deadline after `now` of an open record homed at `home`.
pub fn deadline_after(read: &impl EngineRead, home: &str, now: Timestamp) -> Result<Option<Timestamp>, ReadError> {
    for record in read.walk(AwaitingReplySpec::deadline())? {
        let record = record?;
        if let Some(deadline) = record.get(AwaitingReplySpec::DEADLINE)?.filter(|deadline| record.home() == home && *deadline > now) {
            return Ok(Some(deadline));
        }
    }
    Ok(None)
}

/// Whether any record of `kind` homed at `home` is open, or cannot be read and may be.
pub fn any_open(read: &impl EngineRead, home: &str, kind: &str) -> Result<bool, ReadError> {
    for record in read.every_at::<AwaitingReplySpec>(home)? {
        match is_open(&record?, kind) {
            Ok(false) => {}
            Ok(true) | Err(ReadError::Unreadable { .. }) => return Ok(true),
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// The names of the open records of `kind` homed at `home`, of those that read.
pub fn open_names(read: &impl EngineRead, home: &str, kind: &str) -> Result<Vec<String>, ReadError> {
    let mut open = Vec::new();
    for record in read.every_at::<AwaitingReplySpec>(home)? {
        let record = record?;
        match is_open(&record, kind) {
            Ok(true) => open.push(record.name().to_owned()),
            Ok(false) | Err(ReadError::Unreadable { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(open)
}

fn is_open(record: &Record<AwaitingReplySpec, impl HeldRecord>, kind: &str) -> Result<bool, ReadError> {
    Ok(record.get(AwaitingReplySpec::STATE)? == AwaitingReplyLabel::Open && record.get(AwaitingReplySpec::KIND_)? == kind)
}

/// The sender of `message`, where it is held and was dropped.
pub fn dropped_from(read: &impl EngineRead, message: &MessageRef) -> Result<Option<Address>, ReadError> {
    let Some(held) = read.get::<MessageSpec>(&message.name, &message.home)? else { return Ok(None) };
    if held.get(MessageSpec::STATE)? != MessageLabel::Dropped {
        return Ok(None);
    }
    address_in(held.get(MessageSpec::SENDER)?.as_str(), &held, "sender").map(Some)
}

/// The open records of `kind` homed at `home` about `subject`: each its name and its sender.
pub fn open_about(read: &impl EngineRead, home: &str, subject: &Address, kind: &str) -> Result<Vec<(String, Address)>, ReadError> {
    let mut about = Vec::new();
    for record in read.walk(AwaitingReplySpec::open_by_subject(subject))? {
        let record = record?;
        if record.home() != home || record.get(AwaitingReplySpec::KIND_)? != kind {
            continue;
        }
        let sender = address_in(record.get(AwaitingReplySpec::SENDER)?.as_str(), &record, "sender")?;
        about.push((record.name().to_owned(), sender));
    }
    Ok(about)
}

fn owned(found: Vec<Found<Resource<AwaitingReply>>>) -> Vec<Resource<AwaitingReply>> {
    found.into_iter().map(|found| Resource::clone(&found.value)).collect()
}

/// This home's AwaitingReply writer. The records it edges are this home's open ones as
/// [`OpenAwaiting`] reads them, each edge written under the version read; an ended record is read
/// on demand from the views. Each gate's world is built for its one edge from what the caller
/// observed (the reply that landed, the sender's authority) and dropped after it, so nothing
/// accumulates with traffic.
pub struct AwaitingReplies {
    home_name: String,
    home: Home<AwaitingReply, StoreLog>,
    open: Arc<OpenAwaiting>,
}

/// A record's name: the message it awaits, which names it at this home.
pub fn record_name(message: &MessageRef) -> String {
    format!("{}@{}", message.name, message.home)
}

impl AwaitingReplies {
    /// Opens the records homed at `home` over `service`, with every home's open records read
    /// through an [`OpenAwaiting`] of its own.
    pub fn open(home: &str, service: &Arc<Service>) -> Result<Self, String> {
        Self::over(home, service, OpenAwaiting::open(service)?)
    }

    /// The records homed at `home` over `service`, reading `open`: the store's open records,
    /// opened over the same `service`.
    pub fn over(home: &str, service: &Arc<Service>, open: Arc<OpenAwaiting>) -> Result<Self, String> {
        let records = Home::with_log(home, StoreLog::new(service.store())).map_err(|error| format!("AwaitingReply home: {error:?}"))?;
        Ok(Self { home_name: home.to_owned(), home: records, open })
    }

    /// Every home's open records: what stall readers read.
    pub fn open_records(&self) -> &Arc<OpenAwaiting> {
        &self.open
    }

    /// Writes the sender's record for a send expecting a reply or an outcome;
    /// `Ok(false)` when the record exists already (a repeated send). A
    /// record's spec never changes, so a repeat that would record something
    /// else (another kind or subject) is an error naming both.
    pub fn record(&self, spec: AwaitingReplySpec, now: Timestamp) -> Result<bool, String> {
        let name = record_name(&spec.message);
        let existing = self.stored(&name)?;
        let created = if let Some(existing) = existing {
            if *existing.spec() != spec {
                return Err(format!("AwaitingReply `{name}` is recorded as {:?}, not {spec:?}", existing.spec()));
            }
            false
        } else {
            self.home
                .create(&name, spec, &MemoryAwaitingReplyWorld::default(), now)
                .map_err(|error| format!("AwaitingReply `{name}`: {error:?}"))?;
            true
        };
        // Replication may have delivered the drop before the send's record was
        // written. Repeats retry this read and withdrawal after a store failure.
        if let Some(record) = self.open_record(&name)? {
            let awaited = record.spec().message.clone();
            let read = self.open.read().map_err(|error| error.to_string())?;
            if let Some(sender) = dropped_from(&read.in_place(), &awaited).map_err(|error| error.to_string())? {
                self.observe_drop(&awaited, &sender, now)?;
            }
        }
        Ok(created)
    }

    /// A receiver's drop is replicated evidence; only this home's sender ends
    /// the matching record. Other homes and already-ended records are untouched.
    pub(super) fn observe_drop(&self, dropped: &MessageRef, sender: &Address, now: Timestamp) -> Result<(), String> {
        let name = record_name(dropped);
        let Some(record) = self.open_record(&name)? else { return Ok(()) };
        if record.spec().sender != *sender {
            return Ok(());
        }
        self.withdraw_open(&name, sender, "awaited message dropped", now)
    }

    /// Whether the sender still awaits this message.
    pub(super) fn has_open_record(&self, message: &MessageRef) -> Result<bool, String> {
        Ok(self.open_record(&record_name(message))?.is_some())
    }

    /// The record awaiting `message`, if it is homed here, open or ended.
    pub fn get(&self, message: &MessageRef) -> Option<Resource<AwaitingReply>> {
        self.stored(&record_name(message)).ok().flatten()
    }

    /// Open record `name` homed here.
    fn open_record(&self, name: &str) -> Result<Option<Resource<AwaitingReply>>, String> {
        self.open.get(&self.home_name, name).map_err(|error| error.to_string())
    }

    /// A record homed here as the views hold it: one keyed read.
    fn stored(&self, name: &str) -> Result<Option<Resource<AwaitingReply>>, String> {
        let read = self.open.read().map_err(|error| error.to_string())?;
        let record = read.get::<Resource<AwaitingReply>>(name, &self.home_name).map_err(|error| error.to_string())?;
        Ok(record.map(|record| Resource::clone(&record)))
    }

    /// Applies `edge` to the open record `name`, under the version read.
    fn end(
        &self,
        name: &str,
        edge: impl Into<flotilla_state_machines::machines::awaiting_reply::AwaitingReplyEdge>,
        world: &MemoryAwaitingReplyWorld,
        now: Timestamp,
    ) -> Result<(), WriteError<AwaitingReply>> {
        let record = self
            .open_record(name)
            .map_err(|error| WriteError::Log(LogError::new(error)))?
            .ok_or_else(|| WriteError::Unknown(name.to_owned()))?;
        self.home.apply_to(&record, edge, world, now).map(drop)
    }

    /// A message landed in `inbox` at this home. When it replies to a message
    /// awaited here by `inbox`'s owner, it answers that record; returns the
    /// record answered. A reply in another inbox is no evidence, and a record
    /// that has ended stays as it is.
    pub fn landed(
        &self,
        reply: &MessageRef,
        inbox: &Address,
        in_reply_to: Option<&MessageRef>,
        now: Timestamp,
    ) -> Result<Option<String>, String> {
        let Some(awaited) = in_reply_to else { return Ok(None) };
        let name = record_name(awaited);
        let Some(record) = self.open_record(&name)? else { return Ok(None) };
        if record.spec().sender != *inbox {
            return Ok(None);
        }
        // The gate's evidence: this reply, landed in this inbox, answering this message.
        let mut world = MemoryAwaitingReplyWorld::default();
        world.land(reply, inbox, Some(awaited));
        match self.end(&name, Answer { reply: reply.clone() }, &world, now) {
            Ok(()) => Ok(Some(name)),
            Err(WriteError::Refused(AwaitingReplyRefusal::NotOpen)) => Ok(None),
            Err(error) => Err(format!("AwaitingReply `{name}`: {error:?}")),
        }
    }

    /// The sender withdraws its record, with a reason: its message was
    /// withdrawn or superseded at this home (`MessagePrimitives::withdraw`
    /// and `supersede`). An ended record is left as it is.
    pub fn withdraw(&self, message: &MessageRef, by: &Address, reason: &str, now: Timestamp) -> Result<bool, String> {
        let name = record_name(message);
        if self.open_record(&name)?.is_none() {
            return Ok(false);
        }
        self.withdraw_open(&name, by, reason, now).map(|_| true)
    }

    fn withdraw_open(&self, name: &str, by: &Address, reason: &str, now: Timestamp) -> Result<(), String> {
        // Only this home's sender calls this, about its own send: a sender may
        // always withdraw what it awaits, so its authority is recorded as given.
        // A decision about someone else's record would read a real grant.
        let authority = format!("{name}/withdraw");
        let mut world = MemoryAwaitingReplyWorld::default();
        world.authority.put(&Ref::new(authority.as_str()), true);
        let withdraw = Withdraw { by: by.clone(), reason: reason.to_owned(), authority: Ref::new(authority) };
        self.end(name, withdraw, &world, now).map_err(|error| format!("AwaitingReply `{name}`: {error:?}"))
    }

    /// Whether any stall record homed here is open, or cannot be read and may be: what lets a
    /// caller skip [`Self::end_stalls`].
    pub fn any_open_stall(&self) -> Result<bool, String> {
        self.any_open(STALL)
    }

    /// Whether any record of `kind` homed here is open, or cannot be read and may be.
    pub fn any_open(&self, kind: &str) -> Result<bool, String> {
        let read = self.open.read().map_err(|error| error.to_string())?;
        any_open(&read.in_place(), &self.home_name, kind).map_err(|error| error.to_string())
    }

    /// The open records of `kind` homed here.
    pub fn open_of_kind(&self, kind: &str) -> Result<Vec<Resource<AwaitingReply>>, String> {
        let read = self.open.read().map_err(|error| error.to_string())?;
        let names = open_names(&read.in_place(), &self.home_name, kind).map_err(|error| error.to_string())?;
        let mut open = Vec::with_capacity(names.len());
        for name in names {
            match read.get::<Resource<AwaitingReply>>(&name, &self.home_name) {
                Ok(record) => open.extend(record.map(Arc::unwrap_or_clone)),
                Err(StoreError::Unreadable { .. }) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(open)
    }

    /// Withdraws the open stall records homed here about any of `subjects`,
    /// but `keep` (#3730 review): a stall that has ended in the old stall
    /// status, or one that a newer stall about the same subject replaced, waits
    /// no longer. Each sender withdraws its own record. Returns the records
    /// withdrawn; one that fails does not stop the others.
    pub fn end_stalls(&self, subjects: &[Address], keep: Option<&str>, reason: &str, now: Timestamp) -> Result<Vec<String>, String> {
        self.end_about(STALL, subjects, keep, reason, now)
    }

    /// Withdraws the open records of `kind` homed here about any of `subjects`, but `keep`, as
    /// [`Self::end_stalls`] does the stalls'.
    pub fn end_about(
        &self,
        kind: &str,
        subjects: &[Address],
        keep: Option<&str>,
        reason: &str,
        now: Timestamp,
    ) -> Result<Vec<String>, String> {
        let read = self.open.read().map_err(|error| error.to_string())?;
        let mut ended: BTreeMap<String, Address> = BTreeMap::new();
        for subject in subjects {
            let about = open_about(&read.in_place(), &self.home_name, subject, kind).map_err(|error| error.to_string())?;
            ended.extend(about.into_iter().filter(|(name, _)| Some(name.as_str()) != keep));
        }
        let mut withdrawn = Vec::new();
        let mut failures = Vec::new();
        for (name, sender) in ended {
            match self.withdraw_open(&name, &sender, reason, now) {
                Ok(()) => withdrawn.push(name),
                Err(error) => failures.push(error),
            }
        }
        match failures.is_empty() {
            true => Ok(withdrawn),
            // Bounded: the first failure names the cause, the count the extent.
            false => Err(format!("{} of the stall records were not withdrawn; the first: {}", failures.len(), failures[0])),
        }
    }

    /// Expires every open record homed here whose deadline has passed with no
    /// reply present, in deadline order. A reply that landed before the sweep
    /// has answered its record, so it is no longer open; a reply landing after
    /// expiry finds the record Expired and answers nothing.
    pub fn expire_due(&self, now: Timestamp) -> Result<Vec<String>, String> {
        let read = self.open.read().map_err(|error| error.to_string())?;
        let due = deadlines(&read.in_place(), &self.home_name, |deadline| deadline < now).map_err(|error| error.to_string())?;
        let mut expired = Vec::new();
        let world = MemoryAwaitingReplyWorld::default();
        for (name, _) in due {
            match self.end(&name, Expire, &world, now) {
                Ok(()) => expired.push(name),
                // An ended record stays as it is.
                Err(WriteError::Refused(_) | WriteError::Unknown(_)) => {}
                Err(error) => return Err(format!("AwaitingReply `{name}`: {error:?}")),
            }
        }
        Ok(expired)
    }

    /// The earliest deadline after `now` of an open record homed here: when
    /// [`AwaitingReplies::expire_due`] next has work.
    pub fn next_deadline_after(&self, now: Timestamp) -> Result<Option<Timestamp>, String> {
        let read = self.open.read().map_err(|error| error.to_string())?;
        deadline_after(&read.in_place(), &self.home_name, now).map_err(|error| error.to_string())
    }

    /// The open records about `subject` in this home's replica, every home's.
    pub fn open_about(&self, subject: &Address) -> Result<Vec<Resource<AwaitingReply>>, String> {
        self.open.about(subject).map_err(|error| error.to_string())
    }

    /// Whether `seat` is stalled: it has an open stall record (#3574 ruling 2).
    pub fn stalled(&self, seat: &Address) -> Result<bool, String> {
        self.open.stalled(seat).map_err(|error| error.to_string())
    }

    /// The open records `sender` holds, in this home's replica.
    pub fn open_from(&self, sender: &Address) -> Result<Vec<Resource<AwaitingReply>>, String> {
        self.open.from(sender).map_err(|error| error.to_string())
    }
}
