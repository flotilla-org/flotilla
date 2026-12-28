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
//! | an AccessDelivery to its crew | its access, a crew member's role address | AccessDelivery `by_access` |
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

use std::collections::BTreeSet;

use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_messages::session_inbox::owes_its_end;
use flotilla_engine_store::store::StoreError;
use flotilla_engine_store::views::{Found, ViewRead};
use flotilla_provisioning::stored::{
    account::{AccountBinding, BindingLabel, BindingSpec},
    checkout::{Checkout, CheckoutRequest},
    definition::ConvoyEnsureDefinition,
    environment::{Environment, EnvironmentRequest},
    Holder,
};
use flotilla_resources::{
    access_delivery::access_key,
    account_access::requester_address,
    convoy::{
        admission::AdmissionDocument,
        engine::{launch_address, seat_address, split_launch, standing_name},
    },
    promises::PromiseKind,
    vessel_resource_name, AccessDeliverySpec, ENSURED_FROM_ANNOTATION,
};
use flotilla_schema::{IndexQuery, Kind};
use flotilla_state_machines::{
    machines::{
        awaiting_reply::{AwaitingReply, AwaitingReplySpec},
        convoy::{Convoy, ConvoyId, ConvoyLabel, ConvoySpec, Progress},
        message::{Message, MessageLabel, MessageSpec},
        vessel::{Vessel, VesselSpec},
    },
    Resource,
};

/// What holds `convoy`, homed at `home`: empty when nothing does.
pub fn holds(read: &ViewRead, convoy: &Resource<Convoy>, home: &str) -> Result<BTreeSet<String>, StoreError> {
    let name = convoy.name();
    let spec = convoy.spec();
    let project = &spec.project;
    let project_name = project.get(AddressKind::Project).unwrap_or_default();
    let unaddressable = |error: String| StoreError::Stream(format!("convoy {name}'s holds: {error}"));
    let mut holds = BTreeSet::new();

    let (convoy_address, seats) = addresses(convoy).map_err(unaddressable)?;
    let roles: BTreeSet<&str> = spec.seats.iter().map(|row| row.record.role.as_str()).collect();

    if owes_its_end(read, name, convoy)? {
        holds.insert(format!("news:{name}"));
    }
    for seat in &seats {
        for label in [MessageLabel::Pending, MessageLabel::Awaiting] {
            first::<_, Resource<Message>>(read, &MessageSpec::by_inbox(seat, &label), &mut holds, "message")?;
        }
    }
    for subject in seats.iter().chain([&convoy_address]) {
        first::<_, Resource<AwaitingReply>>(read, &AwaitingReplySpec::open_by_subject(subject), &mut holds, "awaiting-reply")?;
    }

    let pr = PromiseKind::Pr.as_str();
    for row in spec.promises.iter().filter(|row| row.record.kind == pr && row.record.progress.value == Progress::Submitted) {
        let promise = &row.record;
        match promise.submissions.iter().last() {
            Some(submission) => holds.insert(format!("change-request:{}", submission.record.address)),
            None => holds.insert(format!("promise:{}", promise.label)),
        };
    }

    for checkout in read.query::<_, Resource<Checkout>>(&CheckoutRequest::by_holder(&Holder::convoy(name)))? {
        if checkout.value.state().live() {
            holds.insert(format!("checkout:{}", checkout.name));
        }
    }

    let admission = convoy.admission(|bytes| AdmissionDocument::decode(name, bytes)).map_err(|error| unaddressable(error.to_string()))?;
    let id = ConvoyId::new(name, home);
    let mut vessels = Vec::new();
    for work in admission.iter().flat_map(|admission| &admission.workflow_snapshot.vessels) {
        let launch_of = vessel_resource_name(flotilla_resources::convoy::launch_of(name), &work.name);
        for vessel in read.query::<_, Resource<Vessel>>(&VesselSpec::by_launch(&id, &launch_of.into()))? {
            if vessel.value.state().live() {
                holds.insert(format!("vessel:{}", vessel.name));
            }
            vessels.push(vessel.name);
        }
    }
    for vessel in &vessels {
        for environment in read.query::<_, Resource<Environment>>(&EnvironmentRequest::by_holder(&Holder::vessel(vessel)))? {
            if environment.value.state().live() {
                holds.insert(format!("environment:{}", environment.name));
            }
        }
    }
    for access in crew_accesses(convoy)? {
        first::<_, AccessDeliverySpec>(read, &AccessDeliverySpec::by_access(&access.into()), &mut holds, "access-delivery")?;
    }

    let standing = admission
        .as_ref()
        .and_then(|admission| Some((admission.ensure_admission.as_ref()?, admission.provenance.get(ENSURED_FROM_ANNOTATION)?)));
    if let Some((admitted, ensure)) = standing {
        if convoy.label() == ConvoyLabel::Open
            || (declared(read, ensure, &admitted.project_ref, &admitted.role) && !replaced(read, convoy, home, &admitted.role)?)
        {
            holds.insert(format!("standing-role:{ensure}"));
        }
    }

    // A binding names its requester with or without the project, as its admission had one.
    for role in &roles {
        for requester in [requester_address(Some(project_name), name, role), requester_address(None, name, role)] {
            let requester = requester.map_err(unaddressable)?;
            for binding in read.query::<_, Resource<AccountBinding>>(&BindingSpec::by_requester(&requester))? {
                if binding.value.label() == BindingLabel::Open {
                    holds.insert(format!("account-binding:{}", binding.name));
                }
            }
        }
    }
    Ok(holds)
}

/// Whether ConvoyEnsure `ensure` declares standing role `role` of `project` at any home. One that does
/// not read may still declare it.
fn declared(read: &ViewRead, ensure: &str, project: &str, role: &str) -> bool {
    let copies = read.named::<ConvoyEnsureDefinition>(ensure);
    !copies.unreadable.is_empty() || copies.found.iter().any(|copy| &*copy.value.project == project && &*copy.value.role == role)
}

/// Whether another run of standing role `role` has replaced ended run `convoy`, homed at `home`: one
/// that is open, or one admitted after it. The role's runs are the launches of its standing name;
/// one it adopted keeps its own name, and counts while it is open. An unreadable launch is no
/// evidence of a replacement.
fn replaced(read: &ViewRead, convoy: &Resource<Convoy>, home: &str, role: &str) -> Result<bool, StoreError> {
    let Some(this) = read.found::<Resource<Convoy>>(convoy.name(), home)? else { return Ok(false) };
    let project = &convoy.spec().project;
    let standing = standing_name(project.get(AddressKind::Project).unwrap_or_default(), role)
        .map_err(|error| StoreError::Stream(format!("convoy {}'s standing role: {error}", convoy.name())))?;
    // Each home numbers its own launches, so the number only orders launches admitted at one instant.
    let admitted = |run: &Found<Resource<Convoy>>| (run.created_at, run.value.spec().launch, run.home.to_string());
    let launches = read.select::<_, Resource<Convoy>>(&ConvoySpec::by_launch(project, &standing.into()))?;
    if launches.found.iter().any(|run| admitted(run) > admitted(&this)) {
        return Ok(true);
    }
    // The open run may be the earlier, or adopted. An ad hoc convoy may hold the same role: only an
    // ensured one is the standing role's.
    let open = read.select::<_, Resource<Convoy>>(&ConvoySpec::open_by_role(project, &role.into()))?;
    Ok(open.found.iter().any(|run| {
        let admission = run.value.admission(|bytes| AdmissionDocument::decode(&run.name, bytes));
        // One whose crew has not started is a standing role's: no other opens without one.
        admission.is_ok_and(|admission| admission.is_none_or(|admission| admission.provenance.contains_key(ENSURED_FROM_ANNOTATION)))
    }))
}

/// `convoy`'s address, its launch's when it is one, and the addresses of its seats.
pub(crate) fn addresses(convoy: &Resource<Convoy>) -> Result<(Address, Vec<Address>), String> {
    let (name, project) = (convoy.name(), &convoy.spec().project);
    let convoy_address = match split_launch(name) {
        Some(_) => launch_address(project, name)?,
        None => project.child(AddressKind::Convoy, name).map_err(|error| error.to_string())?,
    };
    let roles: BTreeSet<&str> = convoy.spec().seats.iter().map(|row| row.record.role.as_str()).collect();
    let seats = roles.into_iter().map(|role| seat_address(project, name, role)).collect::<Result<_, _>>()?;
    Ok((convoy_address, seats))
}

/// Names the first resource of kind `K` `query` finds as `<label>:<name>`.
pub(crate) fn first<Q, K: Kind + Send + Sync + 'static>(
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

/// The access keys of `convoy`'s crew, one per role of each work in its admission: what an
/// AccessDelivery to its crew is keyed by (`by_access`).
pub fn crew_accesses(convoy: &Resource<Convoy>) -> Result<Vec<String>, StoreError> {
    let name = convoy.name();
    let project = convoy.spec().project.get(AddressKind::Project).unwrap_or_default();
    let admission = convoy
        .admission(|bytes| AdmissionDocument::decode(name, bytes))
        .map_err(|error| StoreError::Stream(format!("convoy {name}'s crew accesses: {error}")))?;
    Ok(admission
        .iter()
        .flat_map(|admission| &admission.workflow_snapshot.vessels)
        .flat_map(|work| work.crew.iter().map(|crew| access_key(project, name, &work.name, &crew.role)))
        .collect())
}
