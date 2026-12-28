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
use flotilla_engine_store::store::StoreError;
use flotilla_engine_store::views::ViewRead;
use flotilla_provisioning::stored::{
    process::{Process, ProcessRequest},
    terminal_session::{TerminalSession, TerminalSessionRequest},
};
use flotilla_resources::{convoy::engine::seat_address, promises::PromiseKind};
use flotilla_schema::{read::EngineRead, IndexQuery, Kind, ReadError};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, StartedBy},
        awaiting_reply::{AwaitingReply, AwaitingReplySpec},
        consumer::{ConsumerKind, Receiver},
        convoy::{Convoy, ConvoyLabel, ConvoySpec, Progress},
        message::{Message, MessageLabel, MessageRef, MessageSpec, MessageState},
    },
    Resource,
};

use super::holds::first;

/// What holds `session`, homed at `home`, which has a receipt for each of `received`: empty when
/// nothing does, `None` when its convoy's record is not here, so its seat is unknown. `fleet` is the
/// homes the fleet lists, where they are known. Refused while a record it reads is unreadable: that
/// one may hold it.
pub fn holds(
    read: &ViewRead,
    session: &Resource<AgentSession>,
    home: &str,
    received: &[MessageRef],
    fleet: Option<&BTreeSet<String>>,
) -> Result<Option<BTreeSet<String>>, StoreError> {
    let name = session.name();
    let spec = session.spec();
    let mut holds = BTreeSet::new();

    if let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) {
        let Some(loaded) = read.get::<Resource<Convoy>>(&convoy.name, &convoy.home)? else { return Ok(None) };
        let convoy_spec = loaded.spec();
        let seat = seat_address(&convoy_spec.project, &convoy.name, role)
            .map_err(|error| StoreError::Stream(format!("session {name}'s seat: {error}")))?;

        let pr = PromiseKind::Pr.as_str();
        for row in convoy_spec.promises.iter().filter(|row| row.record.kind == pr && row.record.progress.value == Progress::Submitted) {
            if let Some(submission) = row.record.submissions.iter().last().filter(|submission| submission.record.by.role == *role) {
                holds.insert(format!("change-request:{}", submission.record.address));
            }
        }

        let receiver = Receiver { kind: ConsumerKind::AgentSession, id: name.into(), host: home.into() };
        for message in read.query::<_, Resource<Message>>(&MessageSpec::by_inbox(&seat, &MessageLabel::Awaiting))? {
            if message.value.state().receiver() == Some(&receiver) {
                holds.insert(format!("message:{}", message.name));
            }
        }
        first_in::<_, Resource<AwaitingReply>>(read, &AwaitingReplySpec::open_by_sender(&seat), &mut holds, "awaiting-reply")?;
        first_in::<_, Resource<AwaitingReply>>(read, &AwaitingReplySpec::open_by_subject(&seat), &mut holds, "awaiting-reply")?;
    }

    for message in received {
        if *message.home != *home && fleet.is_some_and(|homes| !homes.contains(&*message.home)) {
            continue;
        }
        let held = read.get::<Resource<Message>>(&message.name, &message.home)?;
        if held.is_some_and(|held| *held.state() == MessageState::Pending) {
            holds.insert(format!("message:{}", message.name));
        }
    }

    let reference = flotilla_schema::Ref::new(name, home);
    for terminal in read.query::<_, Resource<TerminalSession>>(&TerminalSessionRequest::by_agent_session(&reference))? {
        if terminal.value.state().live() {
            holds.insert(format!("terminal-session:{}", terminal.name));
        }
    }
    for process in read.query::<_, Resource<Process>>(&ProcessRequest::by_agent_session(&reference))? {
        if process.value.state().live() {
            holds.insert(format!("process:{}", process.name));
        }
    }
    Ok(Some(holds))
}

/// What keeps `address`, a disconnected session flotilla did not start, live: a convoy it started
/// that is open, at whichever home, or whose end it is still to be told (#5459), and a message in its
/// inbox that is not over. No index names a convoy's starter, so every convoy not yet retired is
/// asked, only while such a session waits.
pub fn holds_disconnected(read: &impl EngineRead, address: &Address) -> Result<BTreeSet<String>, ReadError> {
    let mut holds = BTreeSet::new();
    for convoy in read.walk(ConvoySpec::unretired())? {
        let convoy = convoy?;
        if convoy.get(ConvoySpec::STARTED_BY.then_some(StartedBy::SESSION))?.is_none_or(|starter| starter != *address) {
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
    Ok(holds)
}

/// Whether the session at `address` started `convoy`.
pub fn started_by(convoy: &Resource<Convoy>, address: &Address) -> bool {
    convoy.spec().started_by.as_ref().is_some_and(|starter| starter.session == *address)
}

/// Names the first resource of kind `K` `query` finds as `<label>:<name>`.
fn first_in<Q, K: Kind + Send + Sync + 'static>(
    read: &ViewRead,
    query: &IndexQuery<Q>,
    holds: &mut BTreeSet<String>,
    label: &str,
) -> Result<(), StoreError> {
    if let Some(found) = read.query::<_, K>(query)?.into_iter().next() {
        holds.insert(format!("{label}:{}", found.name));
    }
    Ok(())
}
