//! What holds an ended AgentSession (#4604 retirement): each hold is a fact on a dependent's own
//! record, written by that record's writer, found through an index that already names the
//! session's seat or the session itself. Holds name the seat, not the session: a seat's later
//! sessions share them, which can only keep an earlier one longer.
//!
//! | Hold | The dependent's reference | Index |
//! |---|---|---|
//! | an open change request it produced | its convoy's pr promise Submitted, last by its role | none: the convoy's record |
//! | a message delivered to it, unsettled | its inbox, the seat's address, and its receiver | Message `by_inbox`, Awaiting |
//! | a message from it awaiting a reply or outcome | its sender, the seat's address | AwaitingReply `open_by_sender` |
//! | a stall about it | its subject, the seat's address | AwaitingReply `open_by_subject` |
//! | its teardown not done | its agent session | TerminalSession and Process `by_agent_session` |
//!
//! A session an earlier build created with no convoy or role has no seat, so only its teardown
//! is read; the seat's holds are not evaluable for it.

use std::collections::BTreeSet;

use flotilla_provisioning::stored::{
    process::{Process, ProcessRequest},
    terminal_session::{TerminalSession, TerminalSessionRequest},
};
use flotilla_resources::{convoy::engine::seat_address, promises::PromiseKind};
use flotilla_schema::Kind;
use flotilla_schema_sqlite::{Read, StoreError};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSession,
        awaiting_reply::AwaitingReplySpec,
        consumer::{ConsumerKind, Receiver},
        convoy::{Convoy, Progress},
        message::{Message, MessageLabel, MessageSpec},
    },
    Resource,
};

use super::holds::{each, first};

/// What holds `session`, homed at `home`: empty when nothing does, `None` when its convoy's record
/// is not read here, so its seat is unknown.
pub fn holds(read: &mut Read<'_>, session: &Resource<AgentSession>, home: &str) -> Result<Option<BTreeSet<String>>, StoreError> {
    let name = session.name();
    let spec = session.spec();
    let mut holds = BTreeSet::new();

    if let (Some(convoy), Some(role)) = (&spec.convoy, &spec.role) {
        let Some(id) = read.resolve(<Resource<Convoy> as Kind>::CODE, &convoy.name, &convoy.home)? else { return Ok(None) };
        let Some(loaded) = read.load::<Resource<Convoy>>(id)? else { return Ok(None) };
        let convoy_spec = loaded.value.spec();
        let seat = seat_address(&convoy_spec.project, &convoy.name, role)
            .map_err(|error| StoreError::Stream(format!("session {name}'s seat: {error}")))?;

        let pr = PromiseKind::Pr.as_str();
        for row in convoy_spec.promises.iter().filter(|row| row.record.kind == pr && row.record.progress.value == Progress::Submitted) {
            if let Some(submission) = row.record.submissions.iter().last().filter(|submission| submission.record.by.role == *role) {
                holds.insert(format!("change-request:{}", submission.record.address));
            }
        }

        let receiver = Receiver { kind: ConsumerKind::AgentSession, id: name.to_owned(), host: home.to_owned() };
        each(read, &MessageSpec::by_inbox(&seat, &MessageLabel::Awaiting), |read, id| {
            if let Some(message) = read.load::<Resource<Message>>(id)? {
                if message.value.state().receiver() == Some(&receiver) {
                    holds.insert(format!("message:{}", message.name));
                }
            }
            Ok(())
        })?;
        first(read, &AwaitingReplySpec::open_by_sender(&seat), &mut holds, "awaiting-reply")?;
        first(read, &AwaitingReplySpec::open_by_subject(&seat), &mut holds, "awaiting-reply")?;
    }

    let reference = flotilla_schema::Ref::new(name, home);
    each(read, &TerminalSessionRequest::by_agent_session(&reference), |read, id| {
        if let Some(terminal) = read.load::<Resource<TerminalSession>>(id)? {
            if terminal.value.state().live() {
                holds.insert(format!("terminal-session:{}", terminal.name));
            }
        }
        Ok(())
    })?;
    each(read, &ProcessRequest::by_agent_session(&reference), |read, id| {
        if let Some(process) = read.load::<Resource<Process>>(id)? {
            if process.value.state().live() {
                holds.insert(format!("process:{}", process.name));
            }
        }
        Ok(())
    })?;
    Ok(Some(holds))
}
