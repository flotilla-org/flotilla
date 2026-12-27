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
use flotilla_schema::{Identity, Kind};
use flotilla_state_machines::{
    machines::lifecycle::{Lifecycle, LifecycleKind},
    Resource,
};

use super::{
    launched,
    reads::{ReadError, Reading, StoreReads},
    terminals::holder_vessel,
    vessel::reclaiming,
};
use crate::stored::{
    checkout::CheckoutKind, environment::EnvironmentKind, process::ProcessKind, terminal_session::TerminalSessionKind, Holder,
};

/// Withdraws each open message about something `home` has nothing left to release for, leaving out
/// `gone`, whose release just succeeded and is recorded next. Refused while a record that might be
/// what one tells of is unreadable.
pub async fn withdraw_ended(
    attentions: &dyn Attentions,
    namespace: &str,
    reads: &StoreReads,
    home: &str,
    gone: Option<&Identity>,
) -> Result<(), String> {
    // Read before the records: a message told since is not judged by records read before it.
    let open = attentions.open(namespace, Some(Sender::Teardown), None).await?;
    if open.is_empty() {
        return Ok(());
    }
    let left = reads.read(|read| Left::of(read, home, gone)).map_err(|error| error.to_string())?;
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
    fn of(read: &Reading, home: &str, gone: Option<&Identity>) -> Result<Self, ReadError> {
        let mut holders = releasing::<EnvironmentKind>(read, home, gone, |request| request.holder.clone())?;
        holders.extend(releasing::<TerminalSessionKind>(read, home, gone, |request| request.holder.clone())?);
        holders.extend(releasing::<ProcessKind>(read, home, gone, |request| Some(request.holder.clone()))?);
        let (mut vessels, mut archived_vessels) = (Vec::new(), Vec::new());
        for (_, holder) in &holders {
            let Some(vessel) = holder.as_ref().and_then(holder_vessel) else { continue };
            match reclaiming(read, vessel, home) {
                Some((convoy, Reclaiming::Vessel { vessel })) => vessels.push(Subject::Vessel { convoy, vessel }),
                _ => archived_vessels.push(launched(vessel).to_owned()),
            }
        }
        let checkouts = releasing::<CheckoutKind>(read, home, gone, |_| None)?;
        let checkouts = checkouts.into_iter().map(|(name, _)| launched(&name).to_owned()).collect();
        let deliveries = read.every::<AccessDeliverySpec>(home).whole()?;
        let convoys = deliveries.iter().filter_map(|delivery| convoy_of_access(&delivery.value.access)).collect();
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

/// The resources of kind `K` at `home` being released, but `gone`, each with its holder.
fn releasing<K: LifecycleKind>(
    read: &Reading,
    home: &str,
    gone: Option<&Identity>,
    holder: impl Fn(&K::Request) -> Option<Holder>,
) -> Result<Vec<(String, Option<Holder>)>, ReadError>
where
    Resource<Lifecycle<K>>: Kind + Send + Sync + 'static,
{
    let code = <Resource<Lifecycle<K>> as Kind>::CODE;
    let is_gone = |name: &str| gone.is_some_and(|gone| gone.kind == code && gone.name == name);
    let held = read.every::<Resource<Lifecycle<K>>>(home).whole()?;
    let releasing = held.into_iter().filter(|found| found.value.state().releasing() && !is_gone(&found.name));
    Ok(releasing.map(|found| (found.name.clone(), holder(found.value.spec()))).collect())
}
