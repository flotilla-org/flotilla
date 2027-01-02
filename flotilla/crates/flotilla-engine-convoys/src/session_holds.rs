//! What holds an ended AgentSession (#4604 retirement): each hold is a fact on a dependent's own
//! record, written by that record's writer, found through an index that already names the
//! session's seat or the session itself. Holds name the seat, not the session: a seat's later
//! sessions share them, which can only keep an earlier one longer.
//!
//! | Hold | The dependent's reference | Index |
//! |---|---|---|
//! | an open change request it produced | its convoy's pr promise Submitted, last by its role | none: the convoy's record |
//! | a message delivered to it, unsettled | its inbox, the seat's address, and its receiver | Message `by_inbox`, Awaiting |
//! | a message it received, still pending at the home that stores it | its receipt, about the message | the log's, by session |
//! | a message from it awaiting a reply or outcome | its sender, the seat's address | AwaitingReply `open_by_sender` |
//! | a stall about it | its subject, the seat's address | AwaitingReply `open_by_subject` |
//! | its teardown not done | its agent session | TerminalSession and Process `by_agent_session` |
//!
//! A receipt goes with its session, and a host that has not heard of it types the message again. It
//! holds until the message's home is seen to have acted on it, or is known to have left the fleet: a
//! home that is only down, or whose membership is not known, may still need it.
//!
//! A session an earlier build created with no convoy or role has no seat, so only its teardown
//! is read; the seat's holds are not evaluable for it. One flotilla did not start (#5323) has none
//! either, and no launch: what holds it holds it live, before it ends ([`holds_disconnected`]).

use std::collections::BTreeSet;

use flotilla_address::Address;
use flotilla_engine_messages::session_inbox::owes_its_end;
use flotilla_provisioning::stored::{process::ProcessRequest, terminal_session::TerminalSessionRequest};
use flotilla_resources::{convoy::engine::seat_address, promises::PromiseKind};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record},
    ReadError,
};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        awaiting_reply::AwaitingReplySpec,
        consumer::{ConsumerKind, Receiver},
        convoy::{ConvoyLabel, ConvoySpec, Progress, Promise, SeatName, Submission},
        message::{MessageLabel, MessageRef, MessageSpec, MessageState},
    },
    Resource,
};

use super::holds::{first, HoldsError};

/// What holds `session`, homed at `home`, which has a receipt for each of `received`: empty when
/// nothing does, `None` when its convoy's record is not here, so its seat is unknown: [`holds_apart`]
/// answers for one whose convoy was archived. `fleet` is the
/// homes the fleet lists, where they are known. Refused while a field it asks for does not read: that
/// record may hold it.
pub fn holds(
    read: &impl EngineRead,
    session: &Resource<AgentSession>,
    home: &str,
    received: &[MessageRef],
    fleet: Option<&BTreeSet<String>>,
) -> Result<Option<BTreeSet<String>>, HoldsError> {
    let name = session.name();
    let spec = session.spec();
    let mut holds = BTreeSet::new();

    if let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) {
        let Some(held) = read.get::<ConvoySpec>(&convoy.name, &convoy.home)? else { return Ok(None) };
        let refused = |reason: String| HoldsError::Convoy { convoy: convoy.name.to_string(), reason };
        let project: Address = held.get(ConvoySpec::PROJECT)?.as_str().parse().map_err(|error| refused(format!("its project: {error}")))?;
        let seat = seat_address(&project, &convoy.name, role).map_err(|error| refused(format!("session {name}'s seat: {error}")))?;

        for promise in held.rows(ConvoySpec::PROMISES)? {
            if promise.get(Promise::KIND)? != PromiseKind::Pr.as_str() || promise.get(Promise::PROGRESS)? != Progress::Submitted {
                continue;
            }
            if let Some(submission) = promise.rows(Promise::SUBMISSIONS)?.last() {
                if submission.get(Submission::BY.then(SeatName::ROLE))? == &**role {
                    holds.insert(format!("change-request:{}", submission.get(Submission::ADDRESS)?.as_str()));
                }
            }
        }

        for message in read.walk(MessageSpec::by_inbox(&seat, &MessageLabel::Awaiting))? {
            let message = message?;
            if received_by(&message)? == Some((ConsumerKind::AgentSession, name, home)) {
                holds.insert(format!("message:{}", message.name()));
            }
        }
        first(read, AwaitingReplySpec::open_by_sender(&seat), &mut holds, "awaiting-reply")?;
        first(read, AwaitingReplySpec::open_by_subject(&seat), &mut holds, "awaiting-reply")?;
    }

    holds.extend(holds_apart(read, name, home, received, fleet)?);
    Ok(Some(holds))
}

/// What holds session `name`, homed at `home`, whatever its seat: a message it received, still pending
/// at its home, and its teardown. Nothing else is asked of a session whose convoy was archived: the
/// convoy retired once its home saw no message, stall or change request open at its seats, and no one is
/// left to take a reply one of them awaits.
pub fn holds_apart(
    read: &impl EngineRead,
    name: &str,
    home: &str,
    received: &[MessageRef],
    fleet: Option<&BTreeSet<String>>,
) -> Result<BTreeSet<String>, HoldsError> {
    let mut holds = BTreeSet::new();
    for message in received {
        if *message.home != *home && fleet.is_some_and(|homes| !homes.contains(&*message.home)) {
            continue;
        }
        if let Some(held) = read.get::<MessageSpec>(&message.name, &message.home)? {
            if held.get(MessageSpec::STATE)? == MessageLabel::Pending {
                holds.insert(format!("message:{}", message.name));
            }
        }
    }

    let reference = flotilla_schema::Ref::new(name, home);
    for terminal in read.walk(TerminalSessionRequest::by_agent_session(&reference))? {
        let terminal = terminal?;
        if terminal.get(TerminalSessionRequest::STATE)?.live() {
            holds.insert(format!("terminal-session:{}", terminal.name()));
        }
    }
    for process in read.walk(ProcessRequest::by_agent_session(&reference))? {
        let process = process?;
        if process.get(ProcessRequest::STATE)?.live() {
            holds.insert(format!("process:{}", process.name()));
        }
    }
    Ok(holds)
}

/// Who received `message`: its kind, id and home; `None` for one received by nobody.
pub fn received_by<H: HeldRecord>(message: &Record<MessageSpec, H>) -> Result<Option<(ConsumerKind, &str, &str)>, ReadError> {
    let state = MessageSpec::STATE;
    let Some(kind) = message.datum(state, MessageState::RECEIVER.then(Receiver::KIND))? else { return Ok(None) };
    let id = message.datum(state, MessageState::RECEIVER.then(Receiver::ID))?;
    let host = message.datum(state, MessageState::RECEIVER.then(Receiver::HOST))?;
    Ok(id.zip(host).map(|(id, host)| (kind, id, host)))
}

/// What keeps `address`, a disconnected session flotilla did not start, live: a convoy it started
/// that is open, at whichever home, or whose end it is still to be told (#5459), a message in its
/// inbox that is not over, and a reply it awaits, which comes to its address. No index
/// names a convoy's starter, so every convoy not yet retired is asked, only while such a session waits.
pub fn holds_disconnected(read: &impl EngineRead, address: &Address) -> Result<BTreeSet<String>, ReadError> {
    let mut holds = BTreeSet::new();
    for convoy in read.walk(ConvoySpec::unretired())? {
        let convoy = convoy?;
        if convoy.made_by()?.text() != Some(address.as_str()) {
            continue;
        }
        if convoy.get(ConvoySpec::STATE)? == ConvoyLabel::Open {
            holds.insert(format!("convoy:{}", convoy.name()));
        } else if owes_its_end(read, &convoy)? {
            holds.insert(format!("news:{}", convoy.name()));
        }
    }
    for label in [MessageLabel::Pending, MessageLabel::Awaiting] {
        first(read, MessageSpec::by_inbox(address, &label), &mut holds, "message")?;
    }
    first(read, AwaitingReplySpec::open_by_sender(address), &mut holds, "awaiting-reply")?;
    Ok(holds)
}
