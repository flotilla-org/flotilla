use std::borrow::Cow;

use crate::convoy_reads::ConvoyRead;
use crate::{ResourceError, TurnDeliveryOutcome};
pub const ROLE_ADDRESS_ANNOTATION: &str = "flotilla.work/role-address";

/// Creation context for convoy-relative role addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageAddressContext {
    pub project: String,
    pub convoy: String,
    pub vessel: String,
}

/// Validate structure without restricting role names to a closed enumeration.
/// Future topic and multicast syntax can extend this parser without changing
/// the serialized field type.
pub fn validate_message_address(address: &str) -> Result<(), ResourceError> {
    if address.is_empty() || address.chars().any(|character| character.is_whitespace() || character.is_control()) {
        return Err(ResourceError::invalid(format!("invalid message address `{address}`")));
    }
    if address.starts_with("topic:") {
        return if crate::parse_topic_address(address).is_some() { Ok(()) } else { Err(ResourceError::invalid("invalid topic address")) };
    }
    if let Some(name) = person_name(address).or_else(|| address.strip_prefix("system:")) {
        return if !name.is_empty() && !name.contains('/') {
            Ok(())
        } else {
            Err(ResourceError::invalid("invalid person or system address"))
        };
    }
    let parts: Vec<_> = address.split('/').collect();
    if parts.iter().any(|part| part.is_empty() || matches!(*part, "." | "..")) || !matches!(parts.len(), 2 | 4) {
        return Err(ResourceError::invalid(format!(
            "invalid role address `{address}`; expected project/role or project/convoy/vessel/role"
        )));
    }
    Ok(())
}

/// The person role every fleet and project has: whoever holds it, where its charter names no one.
pub const OPERATOR_ROLE: &str = "operator";

/// The name of the person `address`, a `person:<name>`, is of. Shim `charter-person-principal`: a
/// charter, a workflow frozen from one and an earlier build's record may say `principal:<name>`.
pub fn person_name(address: &str) -> Option<&str> {
    address.strip_prefix("person:").or_else(|| address.strip_prefix("principal:"))
}

/// A person as a charter names them, spelled `person:<name>`; any other address as it is.
pub fn charter_person(address: &str) -> Cow<'_, str> {
    match address.strip_prefix("principal:") {
        Some(name) => Cow::Owned(format!("person:{name}")),
        None => Cow::Borrowed(address),
    }
}

/// The role address of `role` in `vessel` of launch `convoy` in `project`: the old 4-part spelling
/// `project/convoy/vessel/role`. A standing launch's name holds its address (`project:P/convoy:R#n`),
/// so the convoy segment escapes `%` and `/`; [`parse_crew_role_address`] reads it back.
/// Old 4-part spelling; goes when crew compares engine addresses (#3108 gate task).
pub fn crew_role_address(project: &str, convoy: &str, vessel: &str, role: &str) -> String {
    format!("{}{vessel}/{role}", crew_convoy_prefix(project, convoy))
}

/// What every [`crew_role_address`] of launch `convoy` in `project` starts with.
pub fn crew_convoy_prefix(project: &str, convoy: &str) -> String {
    format!("{project}/{}/", convoy_segment(convoy))
}

/// The crew members' addresses a convoy's frozen workflow declares: the receivers its crew
/// Messages are sent to.
pub fn convoy_crew_seats(convoy: &ConvoyRead) -> Vec<String> {
    let project = &convoy.launch.project;
    convoy
        .workflow()
        .vessels
        .iter()
        .flat_map(|vessel| vessel.crew.iter().map(|member| crew_role_address(project, convoy.name(), &vessel.name, &member.role)))
        .collect()
}

/// The turns this home's notes on a convoy name by Message, each with the crew member it was sent to: its
/// queued turn deliveries and its crew's resume briefs.
pub fn convoy_seat_turns(convoy: &ConvoyRead) -> Vec<(String, String)> {
    let project = &convoy.launch.project;
    let seat = |vessel: &str, role: &str| crew_role_address(project, convoy.name(), vessel, role);
    let queued =
        convoy.notes.turn_deliveries.values().flat_map(|delivery| &delivery.episodes).filter_map(|episode| match &episode.outcome {
            TurnDeliveryOutcome::Queued { vessel, role, message_id, .. } => Some((seat(vessel, role), message_id.clone())),
            _ => None,
        });
    let briefs = convoy.crew.iter().flat_map(|(vessel, crew)| {
        crew.iter().filter_map(move |(role, work)| work.resume_brief_id.as_ref().map(|brief| (vessel, role, brief.clone())))
    });
    queued.chain(briefs.map(|(vessel, role, brief)| (seat(vessel, role), brief))).collect()
}

/// The project, launch, vessel and role a 4-part role address names, its convoy segment unescaped;
/// `None` for any other address. Old 4-part spelling; goes when crew compares engine addresses (#3108 gate task).
pub fn parse_crew_role_address(address: &str) -> Option<(&str, String, &str, &str)> {
    match address.split('/').collect::<Vec<_>>().as_slice() {
        [project, convoy, vessel, role] => Some((*project, convoy_of_segment(convoy), *vessel, *role)),
        _ => None,
    }
}

/// Launch `convoy` as one address segment: `%` and `/` escaped.
pub fn convoy_segment(convoy: &str) -> String {
    convoy.replace('%', "%25").replace('/', "%2F")
}

/// The launch an address segment written by [`convoy_segment`] names.
pub fn convoy_of_segment(segment: &str) -> String {
    segment.replace("%2F", "/").replace("%25", "%")
}

pub fn qualify_message_address(address: &str, context: &MessageAddressContext) -> Result<String, ResourceError> {
    let parts: Vec<_> = address.split('/').collect();
    let qualified = match parts.as_slice() {
        [role] if person_name(address).is_none() && !address.starts_with("system:") => {
            crew_role_address(&context.project, &context.convoy, &context.vessel, role)
        }
        // Two segments already name a project holder. Convoy-relative targets
        // in another vessel use convoy/vessel/role to avoid this ambiguity.
        [convoy, vessel, role] => format!("{}/{convoy}/{vessel}/{role}", context.project),
        _ => address.to_string(),
    };
    validate_message_address(&qualified)?;
    Ok(qualified)
}

/// Ordinary resource mutations can qualify a relative receiver when the sender
/// already carries its convoy context. A bare sender role is refused: its producer qualifies it.
pub fn parse_topic_address(address: &str) -> Option<(&str, &str)> {
    let (project, topic) = address.strip_prefix("topic:")?.split_once('/')?;
    (!project.is_empty()
        && !topic.is_empty()
        && !topic.contains('/')
        && !topic.contains(':')
        && !project.contains(':')
        && !matches!(project, "." | "..")
        && !matches!(topic, "." | ".."))
    .then_some((project, topic))
}
