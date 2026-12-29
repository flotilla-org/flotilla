//! What holds an ended convoy (#3108 retirement): each hold is a fact on the dependent's own
//! record, written by that record's writer and naming the convoy, found through an index on that
//! reference. Replicas count: the indexes are read at every home this store holds.
//!
//! | Hold | The dependent's reference | Index |
//! |---|---|---|
//! | an unsettled Message to a seat | its inbox, the seat's address | Message `by_inbox`, Pending and Awaiting |
//! | an open AwaitingReply or stall | its subject, the convoy's or a seat's address | AwaitingReply `open_by_subject` |
//! | an open change request it promised | its own pr promise, Submitted until the merge keeps it or the close returns it to Pending | none: the convoy's own record |
//! | a live Checkout it holds | its holder, `convoy:<name>` | Checkout `by_holder` |
//! | a live Vessel of its work | its convoy and work | Vessel `by_launch` |
//! | a live Environment held for one of those vessels | its holder, `vessel:<name>` | Environment `by_holder` |
//! | an AccessDelivery to its crew, where a vessel of its work runs | its access, a crew member's role address | AccessDelivery `by_access` |
//! | an open AccountBinding of its crew | its requester, a seat's role address | AccountBinding `by_requester` |
//! | the news of its end, not yet sent to the session flotilla did not start that started it (#5459) | the message in that session's inbox | Message `by_inbox` |
//! | its standing role, until a newer run of the role replaces it or no home declares the role | the role, from its admission | Convoy `by_launch` and `open_by_role`; the ConvoyEnsure by name |
//!
//! A crew's terminal sessions run in its vessel's environment, which is not released while a
//! session lives in it, so they hold the convoy through that environment.
//!
//! A standing role's open run is its current one, so it replaces every ended run; of the ended runs,
//! the one admitted last is kept until another is admitted. Only runs are compared, so a run
//! retires whichever home admitted the one that replaced it. The role's passes count an end
//! before they admit its replacement. A role no home declares will have no newer run, so it keeps
//! none of its ended ones.
//!
//! A change request linked with no pr promise holds nothing, and the change request's own record
//! is never read: the forge observer collects it once nothing demands it. The holds name each
//! dependent `kind:name`, the first a query finds, so a refusal says what it waits for.
//!
//! A dependent whose fields read here do not read is refused, and so is the convoy's end.

use std::collections::BTreeSet;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::session_inbox::owes_its_end;
use flotilla_provisioning::stored::{
    account::{BindingLabel, BindingSpec},
    checkout::CheckoutRequest,
    definition::ConvoyEnsureDefinition,
    environment::EnvironmentRequest,
    Holder,
};
use flotilla_resources::{
    access_delivery::access_key,
    account_access::requester_address,
    convoy::{
        admission::StandingRun,
        engine::{launch_address, seat_address, split_launch, standing_name},
        launch_of,
    },
    promises::PromiseKind,
    AccessDeliverySpec,
};
use flotilla_schema::{
    read::{thaw, EngineRead, HeldRecord, Record, Recorded, RefIn},
    CreatedAt, IndexQuery, ReadError,
};
use flotilla_state_machines::machines::{
    awaiting_reply::AwaitingReplySpec,
    convoy::{AdmissionBytes, ConvoyLabel, ConvoySpec, Progress, Promise, Seat, Submission},
    lifecycle::LifecycleLabel,
    message::{MessageLabel, MessageSpec},
    vessel::VesselSpec,
};

/// Why a convoy's holds were not read.
#[derive(Debug, thiserror::Error)]
pub enum HoldsError {
    #[error(transparent)]
    Read(#[from] ReadError),
    /// A name of its own makes no address, or its admission does not read.
    #[error("convoy {convoy}: {reason}")]
    Convoy { convoy: String, reason: String },
}

/// What holds `convoy`: empty when nothing does.
pub fn holds(read: &impl EngineRead, convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<BTreeSet<String>, HoldsError> {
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
        if live(checkout.get(CheckoutRequest::STATE)?) {
            holds.insert(format!("checkout:{}", checkout.name()));
        }
    }
    for vessel in read.walk(VesselSpec::of_convoy(RefIn::new(name, convoy.home())))? {
        let vessel = vessel?;
        if live(vessel.get(VesselSpec::STATE)?) {
            holds.insert(format!("vessel:{}", vessel.name()));
        }
        for environment in read.walk(EnvironmentRequest::by_holder(&Holder::vessel(vessel.name())))? {
            let environment = environment?;
            if live(environment.get(EnvironmentRequest::STATE)?) {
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

    if let Some(StandingRun { ensure, role: Some((project_ref, role)) }) = &standing_run(read, convoy)? {
        if convoy.get(ConvoySpec::STATE)? == ConvoyLabel::Open
            || (declared(read, ensure, project_ref, role)? && !replaced(read, convoy, &project, role)?)
        {
            holds.insert(format!("standing-role:{ensure}"));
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

/// Whether what `label` is of has not ended: Releasing, it is still there.
pub(crate) fn live(label: LifecycleLabel) -> bool {
    matches!(label, LifecycleLabel::Requested | LifecycleLabel::Realised | LifecycleLabel::Releasing)
}

/// The standing role `convoy` is a run of, which no field of its record says: its admission does, once
/// its crew has started.
fn standing_run(read: &impl EngineRead, convoy: &Record<ConvoySpec, impl HeldRecord>) -> Result<Option<StandingRun>, HoldsError> {
    let refused = |reason: String| HoldsError::Convoy { convoy: convoy.name().to_owned(), reason };
    // Every run is stored with its role, but one admitted before roles were stored has none.
    if convoy.get(ConvoySpec::ROLE)? == Some("") {
        return Ok(None);
    }
    let Some(admission) = convoy.get(ConvoySpec::ADMISSION)? else { return Ok(None) };
    let stored = read.document(admission)?;
    let stored = stored.ok_or_else(|| refused("its admission document is not held".into()))?;
    if !StandingRun::may_be_in(&stored) {
        return Ok(None);
    }
    let document: AdmissionBytes = thaw(&stored)?;
    StandingRun::of(convoy.name(), document.bytes()).map_err(|error| refused(error.to_string()))
}

/// Whether ConvoyEnsure `ensure` declares standing role `role` of `project` at any home. One that does
/// not read may still declare it.
fn declared(read: &impl EngineRead, ensure: &str, project: &str, role: &str) -> Result<bool, ReadError> {
    for copy in read.named::<ConvoyEnsureDefinition>(ensure)? {
        let copy = copy?;
        let declares = |copy: &Record<ConvoyEnsureDefinition, _>| {
            Ok(copy.get(ConvoyEnsureDefinition::PROJECT)? == project && copy.get(ConvoyEnsureDefinition::ROLE)? == role)
        };
        match declares(&copy) {
            Ok(false) => {}
            Ok(true) | Err(ReadError::Unreadable { .. }) => return Ok(true),
            Err(error) => return Err(error),
        }
    }
    Ok(false)
}

/// Whether another run of standing role `role` of `project` has replaced ended run `convoy`: one that
/// is open, or one admitted after it. The role's runs are the launches of its standing name; one it
/// adopted keeps its own name, and counts while it is open. A launch that does not read is no evidence
/// of a replacement.
fn replaced(
    read: &impl EngineRead,
    convoy: &Record<ConvoySpec, impl HeldRecord>,
    project: &Address,
    role: &str,
) -> Result<bool, HoldsError> {
    let standing = standing_name(project.get(AddressKind::Project).unwrap_or_default(), role)
        .map_err(|error| HoldsError::Convoy { convoy: convoy.name().to_owned(), reason: format!("its standing role: {error}") })?;
    let this = run(convoy)?;
    for later in read.walk(ConvoySpec::by_launch(project, standing.as_str()))? {
        let later = later?;
        if run(&later).map_or_else(passed_over, |later| Ok(later > this))? {
            return Ok(true);
        }
    }
    // The open run may be the earlier, or adopted. An ad hoc convoy may hold the same role: only an
    // ensured one is the standing role's.
    for open in read.walk(ConvoySpec::open_by_role(project, role))? {
        let open = open?;
        // One whose crew has not started is a standing role's: no other opens without one.
        let started = open.get(ConvoySpec::ADMISSION).map(|admission| admission.is_some());
        if started.is_ok_and(|started| !started || standing_run(read, &open).is_ok_and(|run| run.is_some())) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Where `convoy` is among the runs of its role. Each home numbers its own launches, so the number
/// only orders launches admitted at one instant.
fn run<H: HeldRecord>(convoy: &Record<ConvoySpec, H>) -> Result<(Option<CreatedAt>, u64, &str), ReadError> {
    Ok((convoy.created()?, convoy.get(ConvoySpec::LAUNCH)?, convoy.home()))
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
