//! What a person was told could not be removed, once there is nothing left to remove.
//!
//! A release that succeeds withdraws what it told itself, naming its vessel by that vessel's
//! record. A release can go on failing for longer than ended records are kept, and a record can
//! end while nothing here ran, so the messages still open are also judged by what is left:
//! [`withdraw_ended`] withdraws each that nothing here is still being released for.

use flotilla_resources::{
    access_delivery::convoy_of_access,
    attentions::{Attentions, Reclaiming, Sender, Subject},
    convoy::launch_of,
    AccessDeliverySpec,
};
use flotilla_schema::read::{EngineRead, Record};
use flotilla_state_machines::machines::lifecycle::{LifecycleKind, LifecycleLabel};

use super::{
    launched,
    reads::{ReadError, Reading, StoreReads},
    vessel::reclaiming,
    LiveKind,
};
use crate::stored::{
    checkout::CheckoutKind,
    environment::{EnvironmentKind, EnvironmentRequest},
    process::{ProcessKind, ProcessRequest},
    terminal_session::{TerminalSessionKind, TerminalSessionRequest},
    Holder,
};

/// Withdraws each open message about something `home` has nothing left to release for.
/// Refused while a record that might be what one tells of is unreadable.
pub async fn withdraw_ended(attentions: &dyn Attentions, namespace: &str, reads: &StoreReads, home: &str) -> Result<(), String> {
    // Read before the records: a message told since is not judged by records read before it.
    let open = attentions.open(namespace, Some(Sender::Teardown), None).await?;
    if open.is_empty() {
        return Ok(());
    }
    let left = reads.read(|read| Left::of(read, home)).map_err(|error| error.to_string())?;
    for told in open.iter().filter(|told| left.releases(&told.subject) == Some(false)) {
        attentions.clear(namespace, Sender::Teardown, &told.subject).await?;
    }
    Ok(())
}

/// What is still being released at one home, by what a person is told of it.
struct Left {
    home: String,
    /// The vessels holding it whose records are held here.
    vessels: Vec<Subject>,
    /// The other vessels holding it, each named without its launch number.
    archived_vessels: Vec<String>,
    checkouts: Vec<String>,
    /// The convoys an access delivery is held for: one is removed as its release ends.
    convoys: Vec<String>,
}

impl Left {
    fn of(read: &Reading, home: &str) -> Result<Self, ReadError> {
        let state = read.views().in_place();
        let environments = releasing::<EnvironmentKind, _>(&state, home)?;
        let terminals = releasing::<TerminalSessionKind, _>(&state, home)?;
        let processes = releasing::<ProcessKind, _>(&state, home)?;
        let mut holders = Vec::new();
        for environment in &environments {
            holders.extend(environment.get(EnvironmentRequest::HOLDER)?);
        }
        for terminal in &terminals {
            holders.extend(terminal.get(TerminalSessionRequest::HOLDER)?);
        }
        for process in &processes {
            holders.push(process.get(ProcessRequest::HOLDER)?);
        }
        let (mut vessels, mut archived_vessels) = (Vec::new(), Vec::new());
        for holder in &holders {
            let Some(vessel) = Holder::vessel_in(holder.as_str()) else { continue };
            match reclaiming(read, vessel, home) {
                Some((convoy, Reclaiming::Vessel { vessel })) => vessels.push(Subject::Vessel { convoy, vessel }),
                _ => archived_vessels.push(launched(vessel).to_owned()),
            }
        }
        let checkouts = releasing::<CheckoutKind, _>(&state, home)?.iter().map(|checkout| launched(checkout.name()).to_owned()).collect();
        let mut convoys = Vec::new();
        for delivery in state.every::<AccessDeliverySpec>(home)? {
            convoys.extend(convoy_of_access(delivery?.get(AccessDeliverySpec::ACCESS)?));
        }
        Ok(Self { home: home.to_owned(), vessels, archived_vessels, checkouts, convoys })
    }

    /// Whether something is still being released for `subject`; none when that is not known here.
    fn releases(&self, subject: &Subject) -> Option<bool> {
        match subject {
            Subject::Vessel { convoy, vessel } => {
                // As a vessel's launches are named: by its convoy, without that launch's number.
                let named = format!("{}-{vessel}", launch_of(convoy));
                Some(self.vessels.contains(subject) || self.archived_vessels.contains(&named))
            }
            Subject::Checkout { host, checkout } if *host == self.home => Some(self.checkouts.contains(checkout)),
            Subject::Convoy { convoy } => Some(self.convoys.contains(convoy)),
            _ => None,
        }
    }
}

/// A resource of kind `K`, as `R` holds it.
type Held<'s, K, R> = Record<<K as LifecycleKind>::Request, <R as EngineRead>::Held<'s>>;

/// The resources of kind `K` at `home` being released. Refused while one whose state does not read may
/// be one.
fn releasing<'s, K: LiveKind, R: EngineRead>(read: &'s R, home: &'s str) -> Result<Vec<Held<'s, K, R>>, ReadError> {
    let mut releasing = Vec::new();
    for held in read.every::<K::Request>(home)? {
        let held = held?;
        if held.get(K::STATE)? == LifecycleLabel::Releasing {
            releasing.push(held);
        }
    }
    Ok(releasing)
}
