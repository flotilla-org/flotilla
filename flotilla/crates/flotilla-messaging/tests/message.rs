use chrono::{TimeZone, Utc};
use flotilla_messaging::*;
use flotilla_resources::{
    convoy_records::{ConvoyRecord, ListedConvoy},
    AdmissionDocument, ConvoySpec, InputMeta, Message, MessageExpectation, MessagePhase, MessageReference, MessageRelation, MessageSpec,
    MessageStatus, Resource, WorkflowSnapshot,
};
use hegel::generators as gs;

fn at(seconds: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0).single().expect("timestamp")
}

fn spec(reference: Option<MessageReference>, expectation: MessageExpectation) -> MessageSpec {
    MessageSpec::builder()
        .sender("flotilla/checks".into())
        .receiver("flotilla/convoy/work/coder".into())
        .relation(MessageRelation::System)
        .body("review the settled checks".into())
        .references(reference.clone().into_iter().collect())
        .maybe_subject(reference)
        .expectation(expectation)
        .build()
}

// Status writes require a reason on every waiting rung and a resolved holder
// with evidence on every delivered rung; a subject must be a declared reference.
#[test]
fn malformed_message_states_are_refused() {
    let mut status = MessageStatus::builder().phase(MessagePhase::Accepted).since(at(0)).build();
    assert!(Message::validate_status_update(None, &status).is_err());
    status.phase = MessagePhase::Delivered;
    assert!(Message::validate_status_update(None, &status).is_err());
    let mut malformed = spec(None, MessageExpectation::None);
    malformed.subject =
        Some(MessageReference::ChangeRequest { service: "github".into(), scope: "org/repo".into(), number: 1, revision: "head".into() });
    assert!(Message::validate_spec(&InputMeta::builder().name("invalid".into()).build(), &malformed).is_err());
}

// Convoy-relative roles are qualified at creation, while fully qualified role
// and principal addresses remain strings with no closed set of role names.
#[hegel::test]
fn relative_role_addresses_are_qualified_once(tc: hegel::TestCase) {
    use flotilla_resources::{qualify_message_address, validate_message_address, MessageAddressContext};
    let index = tc.draw(gs::integers::<u32>().min_value(0).max_value(100));
    let role = format!("reviewer-{index}");
    let context = MessageAddressContext { project: "project".into(), convoy: "convoy".into(), vessel: "work".into() };
    let address = qualify_message_address(&role, &context).expect("qualify role");
    assert_eq!(address, format!("project/convoy/work/{role}"));
    assert_eq!(qualify_message_address(&address, &context).expect("qualify again"), address);
    for address in ["project/governor", "fleet/operator", "principal:alice", "flotilla/checks"] {
        assert_eq!(qualify_message_address(address, &context).expect("full address"), address);
    }
    // The canonical spelling of either form is whole already, though a convoy's has three segments.
    for address in ["project:fleet/role:governor", "project:fleet/convoy:first/role:coder"] {
        assert_eq!(qualify_message_address(address, &context).expect("canonical address"), address);
    }
    assert_eq!(qualify_message_address("other/work/coder", &context).expect("another convoy's"), "project/other/work/coder");
    for invalid in ["project:fleet/convoy:first/role:", "", "project//work/coder", "principal:", "project/..", "fleet/op\nerator"] {
        assert!(validate_message_address(invalid).is_err(), "invalid address: {invalid:?}");
    }
}

// A system address is already qualified: sender context leaves it as it is.
#[test]
fn system_addresses_are_distinct() {
    use flotilla_resources::{qualify_message_address, MessageAddressContext};
    let context = MessageAddressContext { project: "flotilla".into(), convoy: "convoy".into(), vessel: "work".into() };
    assert_eq!(qualify_message_address("system:checks", &context).expect("system address"), "system:checks");
}

// Guarded intents are the same only when their firing conditions are: a different
// condition, or none, is a distinct Message.
#[test]
fn delivery_guards_distinguish_intents() {
    let unguarded = spec(None, MessageExpectation::None);
    let mut current = unguarded.clone();
    current.delivery_condition = Some("convoy/work .status.phase == Active".parse().unwrap());
    assert!(current.same_intent(&current.clone()));
    assert!(!unguarded.same_intent(&current));
    assert!(!current.same_intent(&unguarded));
    let mut other = current.clone();
    other.delivery_condition = Some("convoy/work .status.phase == Landed".parse().unwrap());
    assert!(!current.same_intent(&other));
}

/// A convoy named `name` in `project`, titled `title`, started by the session of `starter`'s
/// convoy and role when it has one.
fn titled(name: &str, project: &str, title: Option<&str>, starter: Option<(&str, &str)>) -> ListedConvoy {
    use flotilla_address::{Address, Kind};
    let mut spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
    spec.title = title.map(str::to_owned);
    let started_by = starter.map(|(convoy, role)| {
        Address::root(Kind::Host, "home")
            .and_then(|host| host.child(Kind::Convoy, convoy))
            .and_then(|convoy| convoy.child(Kind::Role, role))
            .and_then(|role| role.child(Kind::Session, "s1"))
            .expect("a session address")
    });
    let workflow = WorkflowSnapshot {
        cascade: None,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
        vessels: Vec::new(),
    };
    let admission = AdmissionDocument::of(name, &spec, workflow);
    let mut convoy = ConvoyRecord::admitting(name, "home", spec, admission, at(0)).expect("a launch name");
    convoy.made_by = started_by.map_or_else(flotilla_protocol::By::default, |session| flotilla_protocol::By::known(&session));
    ListedConvoy::from(&convoy)
}

fn resolved_names(contacts: &TitledContacts) -> Vec<&str> {
    contacts.candidates.iter().map(|candidate| candidate.name.as_str()).collect()
}

// Behaviour (#4959): a title resolves at the level nearest the caller that holds a convoy with
// it (ignoring case and surrounding space; an untitled convoy is called by its name): what the
// caller's seat started, its own convoy, its project, then the fleet. Every convoy at that level
// is a candidate, by its address; none at any level is no level and no candidates. Generated
// over convoys at every level, titled, retitled alike, otherwise, or not at all.
#[hegel::test]
fn a_title_resolves_at_the_nearest_level_holding_it(tc: hegel::TestCase) {
    let caller = TitleCaller { convoy: "c0#1", role: "coder", project: "p" };
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let mut convoys = Vec::new();
    let mut expected: Vec<(TitleLevel, String)> = Vec::new();
    for index in 0..count {
        let name = format!("c{index}#1");
        let project = if index == 0 { "p" } else { tc.draw(gs::sampled_from(vec!["p", "q"])) };
        let title = tc.draw(gs::sampled_from(vec![Some("Fix"), Some(" fix "), Some("Other"), None]));
        // The caller's seat, another role of its convoy, a seat elsewhere, or no one.
        let starter = tc.draw(gs::sampled_from(vec![Some(("c0#1", "coder")), Some(("c0#1", "reviewer")), Some(("c9#1", "coder")), None]));
        let level = if starter == Some(("c0#1", "coder")) {
            TitleLevel::StartedByYou
        } else if index == 0 {
            TitleLevel::OwnConvoy
        } else if project == "p" {
            TitleLevel::Project
        } else {
            TitleLevel::Fleet
        };
        if title.unwrap_or(&name).trim().eq_ignore_ascii_case("fix") {
            expected.push((level, name.clone()));
        }
        convoys.push(titled(&name, project, title, starter));
    }
    let resolved = resolve_title(&convoys, &caller, "FIX");
    let nearest = expected.iter().map(|(level, _)| *level).min();
    let mut names: Vec<_> = expected.iter().filter(|(level, _)| Some(*level) == nearest).map(|(_, name)| name.as_str()).collect();
    names.sort_by_key(|name| {
        let convoy = convoys.iter().find(|convoy| convoy.name == *name).expect("generated");
        flotilla_resources::convoy::engine::convoy_reference_address(name, &convoy.read.as_ref().expect("it reads").project)
            .expect("address")
            .to_string()
    });
    assert_eq!((resolved.level, resolved_names(&resolved)), (nearest, names));
    for candidate in &resolved.candidates {
        let address = flotilla_resources::convoy::engine::convoy_reference_address(&candidate.name, &candidate.project).expect("address");
        assert_eq!(candidate.address, address.to_string(), "a candidate is named by its address");
    }
}

// Behaviour (#4959): the caller's own children are preferred over a same-titled convoy elsewhere
// in its project, and two at one level are both returned.
#[test]
fn a_callers_children_come_before_its_project() {
    let caller = TitleCaller { convoy: "lead#1", role: "governor", project: "p" };
    let mine = titled("child#1", "p", Some("Review"), Some(("lead#1", "governor")));
    let elsewhere = titled("other#1", "p", Some("Review"), None);
    assert_eq!(resolved_names(&resolve_title([&mine, &elsewhere], &caller, "review")), ["child#1"]);
    let second = titled("child#2", "p", Some("review"), Some(("lead#1", "governor")));
    let both = resolve_title([&mine, &elsewhere, &second], &caller, "Review");
    assert_eq!((both.level, resolved_names(&both)), (Some(TitleLevel::StartedByYou), vec!["child#1", "child#2"]));
}
