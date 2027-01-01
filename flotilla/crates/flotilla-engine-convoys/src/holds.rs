//! What holds an ended convoy (#3108 retirement): each hold is a fact on the dependent's own
//! record, written by that record's writer and naming the convoy, found through an index on that
//! reference. Replicas count: the indexes are read at every home this store holds.
//!
//! | Hold | The dependent's reference | Index |
//! |---|---|---|
//! | an unsettled Message to a seat | its inbox, the seat's address | Message `by_inbox`, Pending and Awaiting |
//! | an open AwaitingReply or stall | its subject, the convoy's or a seat's address | AwaitingReply `open_by_subject` |
//! | an open change request it promised | its own pr promise, Submitted until the merge keeps it or the close returns it to Pending | none: the convoy's own record |
//! | a live Checkout it holds | its holder, `convoy:<name>`, and that convoy's home | Checkout `by_holder` |
//! | a live Vessel of its work | its convoy and work | Vessel `by_launch` |
//! | a live Environment held for one of those vessels, at the vessel's home | its holder, `vessel:<name>` | Environment `by_holder` |
//! | an AccessDelivery to its crew, where a vessel of its work runs | its access, a crew member's role address | AccessDelivery `by_access` |
//! | an open AccountBinding of its crew | its requester, a seat's role address | AccountBinding `by_requester` |
//! | the news of its end, not yet sent to the session flotilla did not start that started it (#5459) | the message in that session's inbox | Message `by_inbox` |
//! | its standing role, until a newer run of the role replaces it or its project no longer declares the role | the role, from its admission or, with no crew yet, its record | Convoy `by_launch` and `open_by_role` |
//!
//! A crew's terminal sessions run in its vessel's environment, which is not released while a
//! session lives in it, so they hold the convoy through that environment.
//!
//! A standing role's open run is its current one, so it replaces every ended run; of the ended runs,
//! the one that ended last is kept until another replaces it. Only runs are compared, so a run
//! retires whichever home admitted the one that replaced it. A role its project no longer declares
//! will have no newer run: its open one ends for that cause, which holds nothing, and its ended one
//! is withdrawn by the refresh that finds the role gone ([`super::convoys::Convoys::withdraw`]).
//!
//! A change request linked with no pr promise holds nothing, and the change request's own record
//! is never read: the forge observer collects it once nothing demands it. The holds name each
//! dependent `kind:name`, the first a query finds, so a refusal says what it waits for.
//!
//! A dependent whose fields read here do not read is refused, and so is the convoy's end.

use std::collections::BTreeSet;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::session_inbox::owes_its_end;
use flotilla_engine_store::stream::Service;
use flotilla_provisioning::{
    engine::{checkout_actuator::created_under, reads::StoreReads},
    stored::{
        account::{BindingLabel, BindingSpec},
        checkout::CheckoutRequest,
        environment::EnvironmentRequest,
        Holder,
    },
};
use flotilla_resources::{
    access_delivery::access_key,
    account_access::requester_address,
    convoy::{
        admission::AdmissionDocument,
        engine::{launch_address, seat_address, split_launch, standing_name},
        launch_of,
    },
    promises::PromiseKind,
    AccessDeliverySpec,
};
use flotilla_schema::{
    read::{thaw, EngineRead, HeldRecord, Record, Recorded, RefIn},
    CreatedAt, Identity, IndexQuery, ReadError, Timestamp,
};
use flotilla_state_machines::machines::{
    awaiting_reply::AwaitingReplySpec,
    convoy::{AbandonCause, AdmissionBytes, ConvoyLabel, ConvoySpec, ConvoyState, Progress, Promise, Seat, Submission},
    message::{MessageLabel, MessageSpec},
    vessel::VesselSpec,
};

use crate::reads::in_place;

/// What a standing role's hold on its convoy is named by, with the role.
pub(crate) const STANDING_ROLE: &str = "standing-role:";

/// Why a convoy's holds were not read.
#[derive(Debug, thiserror::Error)]
pub enum HoldsError {
    #[error(transparent)]
    Read(#[from] ReadError),
    /// A name of its own makes no address, or its admission does not read.
    #[error("convoy {convoy}: {reason}")]
    Convoy { convoy: String, reason: String },
}

/// The checkouts held for another home's convoy of the name `name` that do not store its home, as their
/// creation in the log says (Shim `checkout-unstored-convoy-home`), for [`holds`] to pass over. It reads
/// the log only where a live checkout stores none. Blocking.
pub(crate) fn namesakes(service: &Service, name: &str, home: &str) -> Result<BTreeSet<Identity>, String> {
    let unstored = in_place(service, |read| {
        let mut unstored = Vec::new();
        for checkout in read.walk(CheckoutRequest::by_holder(&Holder::convoy(name)))? {
            let checkout = checkout?;
            if checkout.get(CheckoutRequest::CONVOY_HOME)?.is_none() && checkout.get(CheckoutRequest::STATE)?.live() {
                unstored.push(checkout_identity(checkout.name(), checkout.home()));
            }
        }
        Ok::<_, ReadError>(unstored)
    })?
    .map_err(|error| format!("the checkouts held for {name}: {error}"))?;
    if unstored.is_empty() {
        return Ok(BTreeSet::new());
    }
    let theirs = StoreReads::new(service.store()).read(|read| {
        let mut theirs = BTreeSet::new();
        for checkout in unstored {
            if created_under(read, &checkout.name, &checkout.home)?.is_some_and(|convoy| convoy.record.home != home) {
                theirs.insert(checkout);
            }
        }
        Ok(theirs)
    });
    theirs.map_err(|error| format!("whom the checkouts held for {name} were made for: {error}"))
}

fn checkout_identity(name: &str, home: &str) -> Identity {
    Identity { kind: CheckoutRequest::RECORDED, name: name.to_owned(), home: home.to_owned() }
}

/// What holds `convoy`: empty when nothing does. `namesakes` are checkouts known to be held for another
/// home's convoy of its name though their records do not say so.
pub fn holds(
    read: &impl EngineRead,
    convoy: &Record<ConvoySpec, impl HeldRecord>,
    namesakes: &BTreeSet<Identity>,
) -> Result<BTreeSet<String>, HoldsError> {
    let name = convoy.name();
    let refused = |reason: String| HoldsError::Convoy { convoy: name.to_owned(), reason };
    let project: Address = convoy.get(ConvoySpec::PROJECT)?.as_str().parse().map_err(|error| refused(format!("its project: {error}")))?;
    let project_name = project.get(AddressKind::Project).unwrap_or_default();
    let mut holds = BTreeSet::new();

    // A seat names its work where another work has a seat of its role.
    let mut seats: Vec<(&str, &str)> = Vec::new();
    for seat in convoy.rows(ConvoySpec::SEATS)? {
        seats.push((seat.get(Seat::ROLE)?, seat.get(Seat::SEAT)?));
    }
    let mut roles: Vec<&str> = seats.iter().map(|(role, _)| *role).collect();
    roles.sort_unstable();
    roles.dedup();
    let convoy_address = match split_launch(name) {
        Some(_) => launch_address(&project, name).map_err(refused)?,
        None => project.child(AddressKind::Convoy, name).map_err(|error| refused(error.to_string()))?,
    };

    if owes_its_end(read, convoy)? {
        holds.insert(format!("news:{name}"));
    }
    for role in &roles {
        let seat = seat_address(&project, name, role).map_err(refused)?;
        for label in [MessageLabel::Pending, MessageLabel::Awaiting] {
            first(read, MessageSpec::by_inbox(&seat, &label), &mut holds, "message")?;
        }
        first(read, AwaitingReplySpec::open_by_subject(&seat), &mut holds, "awaiting-reply")?;
    }
    first(read, AwaitingReplySpec::open_by_subject(&convoy_address), &mut holds, "awaiting-reply")?;

    for promise in convoy.rows(ConvoySpec::PROMISES)? {
        if promise.get(Promise::KIND)? != PromiseKind::Pr.as_str() || promise.get(Promise::PROGRESS)? != Progress::Submitted {
            continue;
        }
        holds.insert(match promise.rows(Promise::SUBMISSIONS)?.last() {
            Some(submission) => format!("change-request:{}", submission.get(Submission::ADDRESS)?.as_str()),
            None => format!("promise:{}", promise.get(Promise::LABEL)?),
        });
    }

    let launch_of_convoy = launch_of(name);
    for checkout in read.walk(CheckoutRequest::by_holder(&Holder::convoy(name)))? {
        let checkout = checkout?;
        // Another home's convoy of the same name holds its own. One not known to be its may be this one's.
        let theirs = match checkout.get(CheckoutRequest::CONVOY_HOME)? {
            Some(home) => home != convoy.home(),
            None => !namesakes.is_empty() && namesakes.contains(&checkout_identity(checkout.name(), checkout.home())),
        };
        if !theirs && checkout.get(CheckoutRequest::STATE)?.live() {
            holds.insert(format!("checkout:{}", checkout.name()));
        }
    }
    for vessel in read.walk(VesselSpec::of_convoy(RefIn::new(name, convoy.home())))? {
        let vessel = vessel?;
        if vessel.get(VesselSpec::STATE)?.live() {
            holds.insert(format!("vessel:{}", vessel.name()));
        }
        for environment in read.walk(EnvironmentRequest::by_holder(&Holder::vessel(vessel.name())))? {
            let environment = environment?;
            // A holder names no home: another home's vessel may have the same name.
            if environment.home() == vessel.home() && environment.get(EnvironmentRequest::STATE)?.live() {
                holds.insert(format!("environment:{}", environment.name()));
            }
        }
        // Its crew's accesses, delivered where it runs.
        let launch_of = vessel.get(VesselSpec::LAUNCH_OF)?;
        let Some(work) = launch_of.strip_prefix(launch_of_convoy).and_then(|work| work.strip_prefix('-')) else { continue };
        for (role, _) in seats.iter().filter(|(_, seat)| seat.is_empty() || *seat == work) {
            first(read, AccessDeliverySpec::by_access(access_key(project_name, name, work, role).as_str()), &mut holds, "access-delivery")?;
        }
    }

    // A standing role's convoy is kept until another replaces it, so what it last ran is known, or
    // its project no longer declares the role (#5633).
    if let Some(role) = standing_role(read, convoy)? {
        let withdrawn = || Ok::<_, ReadError>(convoy.datum(ConvoySpec::STATE, ConvoyState::CAUSE)? == Some(AbandonCause::NotDeclared));
        if convoy.get(ConvoySpec::STATE)? == ConvoyLabel::Open || (!withdrawn()? && !replaced(read, convoy, &project, &role)?) {
            holds.insert(format!("{STANDING_ROLE}{role}"));
        }
    }

    // A binding names its requester with or without the project, as its admission had one.
    for role in &roles {
        for project in [Some(project_name), None] {
            let requester = requester_address(project, name, role).map_err(refused)?;
            for binding in read.walk(BindingSpec::by_requester(&requester))? {
                let binding = binding?;
                if binding.get(BindingSpec::STATE)? == BindingLabel::Open {
                    holds.insert(format!("account-binding:{}", binding.name()));
                }
            }
        }
    }
    Ok(holds)
}

/// The standing role `convoy` is a run of, as its admission or, before its crew starts, its record says.
fn standing_role(read: &impl EngineRead, convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<Option<String>, HoldsError> {
    let refused = |reason: String| HoldsError::Convoy { convoy: convoy.name().to_owned(), reason };
    // Every run is stored with its role, but one admitted before roles were stored has none.
    let role = convoy.get(ConvoySpec::ROLE)?;
    if role == Some("") {
        return Ok(None);
    }
    let Some(admission) = convoy.get(ConvoySpec::ADMISSION)? else { return Ok(role.map(str::to_owned)) };
    let stored = read.document(admission)?;
    let stored = stored.ok_or_else(|| refused("its admission document is not held".into()))?;
    if !AdmissionDocument::may_name_standing_role(&stored) {
        return Ok(None);
    }
    let document: AdmissionBytes = thaw(&stored)?;
    AdmissionDocument::standing_role_in(convoy.name(), document.bytes()).map_err(|error| refused(error.to_string()))
}

/// Whether another run of standing role `role` of `project` has replaced ended run `convoy`: one that
/// is open, or one that ended after it: of two homes' runs the one kept is the earlier, and ends the
/// later. The role's runs are the launches of its standing name; one it adopted keeps its own name, and counts while it is open. A launch that does not read is no evidence
/// of a replacement.
fn replaced(
    read: &impl EngineRead,
    convoy: &Record<ConvoySpec, impl HeldRecord>,
    project: &Address,
    role: &str,
) -> Result<bool, HoldsError> {
    let standing = standing_name(project.get(AddressKind::Project).unwrap_or_default(), role)
        .map_err(|error| HoldsError::Convoy { convoy: convoy.name().to_owned(), reason: format!("its standing role: {error}") })?;
    let this = ended(convoy)?;
    for later in read.walk(ConvoySpec::by_launch(project, standing.as_str()))? {
        let later = later?;
        let replaces = || match later.get(ConvoySpec::STATE)? {
            ConvoyLabel::Open => Ok(true),
            ConvoyLabel::Retired => Ok(false),
            ConvoyLabel::Delivered | ConvoyLabel::Abandoned => Ok(ended(&later)? > this),
        };
        if replaces().or_else(passed_over)? {
            return Ok(true);
        }
    }
    // The open run may be adopted. An ad hoc convoy may hold the same role: only a standing one is
    // the role's.
    for open in read.walk(ConvoySpec::open_by_role(project, role))? {
        let open = open?;
        // One whose crew has not started is a standing role's: no other opens without one.
        let started = open.get(ConvoySpec::ADMISSION).map(|admission| admission.is_some());
        if started.is_ok_and(|started| !started || standing_role(read, &open).is_ok_and(|role| role.is_some())) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where ended `convoy` is among the runs of its role. Each home numbers its own launches, so the
/// number only orders launches of one instant.
fn ended<H: HeldRecord>(convoy: &Record<ConvoySpec, H>) -> Result<(Timestamp, Option<CreatedAt>, u64, &str), ReadError> {
    Ok((convoy.since(ConvoySpec::STATE)?, convoy.created()?, convoy.get(ConvoySpec::LAUNCH)?, convoy.home()))
}

/// A record that does not read is evidence of nothing; any other failure is the read's.
fn passed_over(error: ReadError) -> Result<bool, ReadError> {
    match error {
        ReadError::Unreadable { .. } => Ok(false),
        error => Err(error),
    }
}

/// Names the first record `query` finds as `<label>:<name>`.
pub(crate) fn first<K: Recorded>(
    read: &impl EngineRead,
    query: IndexQuery<'_, K>,
    holds: &mut BTreeSet<String>,
    label: &str,
) -> Result<(), ReadError> {
    if let Some(found) = read.walk(query)?.next() {
        holds.insert(format!("{label}:{}", found?.name()));
    }
    Ok(())
}
