//! Delivery on the evidence settlement read.
//!
//! Settlement reads a convoy's checkouts, change requests and crews' inboxes in several reads,
//! after a log position it records ([`SettlementEvidence`]). Delivery ends the convoy, and its
//! teardown follows, so the Deliver edge is written only if none of that evidence was written
//! after the position: [`ConvoyLog`] reads the log since it inside the edge's own transaction,
//! and the edge does not commit if it finds any.

use flotilla_resources::launch_name::LaunchName;
use std::sync::{Arc, Mutex, PoisonError};

use flotilla_engine_store::store::{StoreError, Write};
use flotilla_engine_store::{
    follow::{self, Resumed},
    unreadable::{kept, Kept},
    StoreLog,
};
use flotilla_provisioning::stored::{
    checkout::{CheckoutIntegration, CheckoutKind},
    forge_observation::ChangeRequestRecord,
};
use flotilla_resources::convoy::engine::SettlementEvidence;
use flotilla_schema::{Identity, Kind, KindCode, Timestamp};
use flotilla_state_machines::{
    machines::{convoy::Convoy, lifecycle::Lifecycle, message::Message},
    EdgeEventOf, InputRead, Log, LogError, Resource, StoredState, Version,
};

const CHECKOUT: KindCode = <Resource<Lifecycle<CheckoutKind>> as Kind>::CODE;
const INTEGRATION: KindCode = <CheckoutIntegration as Kind>::CODE;
const CHANGE_REQUEST: KindCode = <ChangeRequestRecord as Kind>::CODE;
const MESSAGE: KindCode = <Resource<Message> as Kind>::CODE;

/// The log a Deliver edge is written through: the store's, with the evidence it rests on checked
/// in the edge's transaction. Each delivery writes through a home of its own over one.
pub struct ConvoyLog {
    log: StoreLog,
    homes: Vec<String>,
    evidence: SettlementEvidence,
    /// Why the edge was not written, once its evidence moved.
    moved: Mutex<Option<String>>,
}

impl ConvoyLog {
    /// Checks `evidence` at each of `homes` in its edge's transaction.
    pub(crate) fn checking(log: StoreLog, homes: Vec<String>, evidence: SettlementEvidence) -> Self {
        Self { log, homes, evidence, moved: Mutex::default() }
    }

    /// Why the checked edge was not written, if its evidence moved.
    pub(crate) fn moved(&self) -> Option<String> {
        self.moved.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

impl Log<Convoy> for ConvoyLog {
    fn get(&self, name: &str) -> Result<Option<Arc<Resource<Convoy>>>, LogError> {
        Log::<Convoy>::get(&self.log, name)
    }

    fn newest_launch(&self, of: &str, before: Option<u64>) -> Result<Option<Arc<Resource<Convoy>>>, LogError> {
        Log::<Convoy>::newest_launch(&self.log, of, before)
    }

    fn resources(&self) -> Result<Vec<Arc<Resource<Convoy>>>, LogError> {
        Log::<Convoy>::resources(&self.log)
    }

    fn create(&self, writer: &str, at: Timestamp, resource: &Resource<Convoy>, reads: &[InputRead]) -> Result<Version, LogError> {
        Log::<Convoy>::create(&self.log, writer, at, resource, reads)
    }

    fn edge(
        &self,
        writer: &str,
        previous: &StoredState<Convoy>,
        next: &Resource<Convoy>,
        event: &EdgeEventOf<Convoy>,
    ) -> Result<Version, LogError> {
        self.edge_with_writes(writer, previous, next, event, &[])
    }

    fn edge_with_writes(
        &self,
        writer: &str,
        previous: &StoredState<Convoy>,
        next: &Resource<Convoy>,
        event: &EdgeEventOf<Convoy>,
        writes: &[<Convoy as flotilla_state_machines::Machine>::Write],
    ) -> Result<Version, LogError> {
        self.log.edge_and(writer, previous, next, event, writes, |write, _| {
            match moved(write, &self.homes, &self.evidence).map_err(LogError::new)? {
                None => Ok(()),
                Some(why) => {
                    *self.moved.lock().unwrap_or_else(PoisonError::into_inner) = Some(why.clone());
                    Err(LogError::new(StoreError::Stream(why)))
                }
            }
        })
    }
}

/// What of `evidence` was written at any of `homes` after the position it was read from, if any
/// was. A home the position does not name, or whose log no longer shows what followed it, cannot
/// tell, and counts as moved.
fn moved(write: &mut Write<'_>, homes: &[String], evidence: &SettlementEvidence) -> Result<Option<String>, StoreError> {
    if let Some(home) = homes.iter().find(|home| !evidence.read_from.contains_key(*home)) {
        return Ok(Some(format!("{home}'s log was not read from")));
    }
    let changed = match follow::since(write, [CHECKOUT, INTEGRATION, CHANGE_REQUEST, MESSAGE], homes, &evidence.read_from)? {
        Resumed::Followed { changed, .. } => changed,
        Resumed::Expired(why) => return Ok(Some(why)),
    };
    for identity in changed {
        if let Some(why) = written(write, &identity, evidence)? {
            return Ok(Some(why));
        }
    }
    Ok(None)
}

/// Why a write of `identity` moves `evidence`, when it does.
fn written(write: &mut Write<'_>, identity: &Identity, evidence: &SettlementEvidence) -> Result<Option<String>, StoreError> {
    let launch_of = LaunchName::launch_of;
    Ok(match identity.kind {
        // Another launch of a held checkout is evidence too: it is held in its launch's place.
        CHECKOUT | INTEGRATION if evidence.checkouts.iter().any(|held| launch_of(held) == launch_of(&identity.name)) => {
            Some(format!("checkout {} at {} was written", identity.name, identity.home))
        }
        CHANGE_REQUEST if evidence.change_requests.contains(&identity.name) => {
            Some(format!("change request {} at {} was written", identity.name, identity.home))
        }
        MESSAGE if !evidence.inboxes.is_empty() => {
            let Some(id) = write.resolve(MESSAGE, &identity.name, &identity.home)? else { return Ok(None) };
            let inbox = match kept::<Resource<Message>>(write, id)? {
                None => return Ok(None),
                Some(Kept::Read(message)) => message.value.spec().inbox.to_string(),
                Some(Kept::Unreadable(held)) => match held.text::<Resource<Message>>("inbox") {
                    Some(inbox) => inbox.to_owned(),
                    None => return Ok(Some(held.error().to_string())),
                },
            };
            evidence.inboxes.contains(&inbox).then(|| format!("a message in {inbox} was written"))
        }
        _ => None,
    })
}
