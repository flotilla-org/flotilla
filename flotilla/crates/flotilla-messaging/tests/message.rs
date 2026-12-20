use std::collections::BTreeMap;

use chrono::{TimeZone, Utc};
use flotilla_messaging::*;
use flotilla_protocol::NodeId;
use flotilla_resources::{
    Convoy, ConvoySpec, CrewDefaults, FleetDesignation, InputMeta, Message, MessageExpectation, MessagePhase, MessageReference,
    MessageRelation, MessageSpec, MessageStatus, MessageStatusPatch, ObjectMeta, Project, ProjectSpec, ReadResourceList,
    ReadResourceObject, ResolvedMessageReceiver, Resource, ResourceObject, ResourceProvenance, RoleDefinition, RoleSubscription,
    StatusPatch, TerminalSession, TerminalSessionPhase, TerminalSessionStatus, CONVOY_LABEL, ENSURED_FROM_ANNOTATION, ROLE_LABEL,
    VESSEL_LABEL, VESSEL_REF_LABEL,
};
use flotilla_store::{CascadeCatalog, CascadeDeclarations, ViewSnapshot};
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

// A waiting rung keeps its original since timestamp while its reason is
// unchanged. Delivery evidence prevents a later wait or duplicate delivery
// from revoking acceptance or changing the resolved holder.
#[hegel::test]
fn repeated_wait_and_delivery_preserve_evidence(tc: hegel::TestCase) {
    let elapsed = tc.draw(gs::integers::<i64>().min_value(0).max_value(100));
    let mut status = MessageStatus::default();
    let wait = MessageStatusPatch::Wait { phase: MessagePhase::Deliverable, reason: "waiting for turn boundary".into(), at: at(10) };
    wait.apply(&mut status);
    let original = status.clone();
    MessageStatusPatch::Wait { phase: MessagePhase::Deliverable, reason: "waiting for turn boundary".into(), at: at(10 + elapsed) }
        .apply(&mut status);
    assert_eq!(status, original);
    let receiver = ResolvedMessageReceiver::builder()
        .crew_id("crew".into())
        .session("terminal".into())
        .delivered_at(at(110))
        .evidence("acknowledged".into())
        .build();
    let delivery = MessageStatusPatch::Delivered { receiver, at: at(110) };
    delivery.apply(&mut status);
    let delivered = status.clone();
    wait.apply(&mut status);
    delivery.apply(&mut status);
    assert_eq!(status, delivered);
    Message::validate_status_update(Some(&original), &status).expect("valid delivery");
    assert!(Message::validate_status_update(Some(&delivered), &original).is_err());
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
    for invalid in ["", "project//work/coder", "principal:", "project/..", "fleet/op\nerator"] {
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

// Previous-generation admission retries reuse immutable Messages; new guarded
// intents with different firing conditions remain distinct.
#[test]
fn delivery_guard_admission_compatibility() {
    let legacy = spec(None, MessageExpectation::None);
    let mut current = legacy.clone();
    current.delivery_condition = Some("convoy/work .status.phase == Active".parse().unwrap());
    assert!(legacy.same_intent(&current));
    assert!(current.same_intent(&legacy));
    let mut other = current.clone();
    other.delivery_condition = Some("convoy/work .status.phase == Landed".parse().unwrap());
    assert!(!current.same_intent(&other));
}
fn object<R: Resource>(name: &str, labels: &[(&str, &str)], annotations: &[(&str, &str)], spec: R::Spec) -> ResourceObject<R> {
    let pairs = |pairs: &[(&str, &str)]| pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect();
    ResourceObject {
        metadata: ObjectMeta {
            name: name.into(),
            namespace: "flotilla".into(),
            resource_version: "1".into(),
            labels: pairs(labels),
            annotations: pairs(annotations),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: at(0),
            merge: None,
        },
        spec,
        status: None,
    }
}

fn local<R: Resource>(object: ResourceObject<R>) -> ReadResourceObject<R> {
    ReadResourceObject { object, provenance: ResourceProvenance::Local }
}

fn holder_spec(convoy: &str, role: &str) -> flotilla_resources::TerminalSessionSpec {
    use flotilla_resources::{Selector, TerminalBrief, TerminalCrewContext, TerminalSessionSource, TerminalSessionSpec};
    TerminalSessionSpec::builder()
        .env_ref("host-direct".into())
        .role(role.into())
        .cwd("/workspace".into())
        .pool("cleat".into())
        .source(TerminalSessionSource::Agent {
            selector: Selector::for_capability("coding"),
            brief: TerminalBrief {
                path: ".flotilla/briefs/coder.md".into(),
                content: "work".into(),
                artifact_digest: None,
                copies: Vec::new(),
            },
            context: Box::new(TerminalCrewContext {
                namespace: "flotilla".into(),
                convoy: convoy.into(),
                vessel_ref: format!("{convoy}-work"),
            }),
        })
        .build()
}

/// The receiver evidence a batch observes: convoys and the terminal sessions holding their roles.
#[derive(Default)]
struct Holders {
    convoys: Vec<ReadResourceObject<Convoy>>,
    terminals: Vec<ReadResourceObject<TerminalSession>>,
}

impl Holders {
    /// A convoy of `project`, crewed by agents.
    fn convoy(&mut self, name: &str, project: &str) {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
        self.convoys.push(local(object(name, &[], &[], spec)));
    }

    /// Generation `generation` of `project`'s standing `role`, ensured from `ensure`.
    fn standing(&mut self, name: &str, project: &str, role: &str, ensure: &str, generation: u64) {
        let spec = ConvoySpec::builder()
            .workflow_ref("workflow".into())
            .project_ref(project.into())
            .role(role.into())
            .generation(generation)
            .build();
        self.convoys.push(local(object(name, &[], &[(ENSURED_FROM_ANNOTATION, ensure)], spec)));
    }

    /// An agent session holding `role` on `vessel` of `convoy`.
    fn session(&mut self, name: &str, convoy: &str, vessel: &str, role: &str) -> &mut ReadResourceObject<TerminalSession> {
        let labels = [(CONVOY_LABEL, convoy), (VESSEL_LABEL, vessel), (ROLE_LABEL, role)];
        self.terminals.push(local(object(name, &labels, &[], holder_spec(convoy, role))));
        self.terminals.last_mut().expect("just pushed")
    }

    fn snapshot(&self) -> MessageReceiverSnapshot {
        MessageReceiverSnapshot::from_observations(self.convoys.clone(), self.terminals.clone())
    }

    /// The same evidence as a home serves it, with `projects` declared.
    fn view(&self, projects: Vec<ResourceObject<Project>>) -> ViewSnapshot {
        let mut view = ViewSnapshot::new(Some(NodeId::new("home")));
        view.insert("flotilla", ReadResourceList { items: self.convoys.clone() }).expect("convoys");
        view.insert("flotilla", ReadResourceList { items: self.terminals.clone() }).expect("terminals");
        view.insert("flotilla", ReadResourceList { items: projects.into_iter().map(local).collect() }).expect("projects");
        view.insert::<FleetDesignation>("flotilla", ReadResourceList { items: Vec::new() }).expect("designations");
        view.insert::<CrewDefaults>("flotilla", ReadResourceList { items: Vec::new() }).expect("crew defaults");
        view
    }
}

fn receivers(view: &ViewSnapshot) -> ReceiverCatalog {
    ReceiverCatalog { convoys: view.listed(), terminals: view.listed() }
}

fn cascade(view: &ViewSnapshot) -> CascadeCatalog {
    CascadeCatalog { projects: view.listed(), designations: view.keyed(), crew_defaults: view.listed() }
}

fn terminal_phase(session: &mut ReadResourceObject<TerminalSession>, phase: TerminalSessionPhase) {
    session.object.status = Some(TerminalSessionStatus { phase, ..Default::default() });
}

// A role with no holder waits. Resolution reads today's holder, including another home's
// terminals, and project-level addresses follow the newest admitted standing generation rather
// than retaining yesterday's session.
#[tokio::test]
async fn addresses_resolve_current_holders_after_replication() {
    let mut holders = Holders::default();
    let resolve = |holders: &Holders, address: &'static str| {
        let view = holders.view(Vec::new());
        async move { resolve_message_receiver(&receivers(&view).reads(), "flotilla", address).await.expect("resolve") }
    };
    assert!(resolve(&holders, "flotilla/convoy/work/coder").await.is_none());
    holders.standing("convoy", "flotilla", "governor", "governor-holder", 1);
    assert!(resolve(&holders, "flotilla/convoy/work/coder").await.is_none());
    let remote = holders.session("terminal", "convoy", "work", "coder");
    remote.provenance = ResourceProvenance::Replica { origin_root: NodeId::new("remote"), last_synced_at: at(20) };
    let holder = resolve(&holders, "flotilla/convoy/work/coder").await.expect("holder");
    assert_eq!(holder.object.metadata.name, "terminal");
    assert!(matches!(holder.provenance, ResourceProvenance::Replica { origin_root, .. } if origin_root == NodeId::new("remote")));
    // A role with no live standing generation has no holder.
    assert!(resolve(&holders, "flotilla/coder").await.is_none());
    // The role's current generation: its newest live convoy ensured from the role's declaration.
    holders.standing("next-convoy", "flotilla", "coder", "coder-holder", 2);
    holders.session("new-terminal", "next-convoy", "work", "coder");
    assert_eq!(resolve(&holders, "flotilla/coder").await.expect("holder").object.metadata.name, "new-terminal");
}

#[test]
fn four_part_addresses_select_the_role_within_a_shared_vessel() {
    let mut holders = Holders::default();
    holders.convoy("convoy", "flotilla");
    for role in ["coder", "reviewer"] {
        holders.session(role, "convoy", "work", role);
    }
    let snapshot = holders.snapshot();
    for role in ["coder", "reviewer"] {
        assert_eq!(snapshot.resolve(&format!("flotilla/convoy/work/{role}")).unwrap().unwrap().object.metadata.name, role);
    }
    assert!(snapshot.resolve("flotilla/convoy/work/absent").unwrap().is_none());
}

// Principal, system and invalid addresses never resolve an agent terminal, even where one holds
// the convoy's role.
#[test]
fn only_agent_addresses_resolve_a_holder() {
    let mut holders = Holders::default();
    holders.convoy("convoy", "flotilla");
    holders.session("holder", "convoy", "work", "coder");
    let snapshot = holders.snapshot();
    assert_eq!(snapshot.resolve("flotilla/convoy/work/coder").expect("resolve").expect("holder").object.metadata.name, "holder");
    assert!(snapshot.resolve("system:test").expect("system").is_none());
    assert!(snapshot.resolve("principal:test").expect("principal").is_none());
    assert!(snapshot.resolve("invalid").is_err());
}

// A relaunched vessel's earlier session stays listed, ended, beside its successor's (on b0, a
// launch that gave up, which reads Failed): the live one holds the role. With every launch ended,
// the newest launch's session does, so a sender learns why it ended rather than meeting two
// holders.
#[test]
fn an_ended_launchs_session_yields_its_role_to_the_relaunch() {
    let mut holders = Holders::default();
    holders.convoy("convoy", "flotilla");
    for (name, launch, phase) in [("aide-1", 1, TerminalSessionPhase::Failed), ("aide-2", 2, TerminalSessionPhase::Running)] {
        let session = holders.session(name, "convoy", "assist", "aide");
        session.object.metadata.labels.insert(VESSEL_REF_LABEL.into(), format!("convoy-assist#{launch}"));
        terminal_phase(session, phase);
    }
    assert_eq!(holders.snapshot().resolve("flotilla/convoy/assist/aide").unwrap().expect("holder").object.metadata.name, "aide-2");

    terminal_phase(&mut holders.terminals[1], TerminalSessionPhase::Failed);
    assert_eq!(holders.snapshot().resolve("flotilla/convoy/assist/aide").unwrap().expect("holder").object.metadata.name, "aide-2");
}

fn routing_project(name: &str, parent: Option<&str>) -> ResourceObject<Project> {
    let role = RoleDefinition {
        subscriptions: Some(vec![RoleSubscription::builder().topic("supervision".into()).subtree(true).build()]),
        ..Default::default()
    };
    let spec = ProjectSpec::builder()
        .display_name(name.into())
        .maybe_parent(parent.map(str::to_string))
        .role_definitions(BTreeMap::from([("guide".into(), role)]))
        .build();
    object(name, &[], &[], spec)
}

/// `project`'s standing guide, its newest generation and so its current one, held by a session.
fn routing_holder(holders: &mut Holders, project: &str, generation: &str) {
    let name = format!("{project}-{generation}");
    let ensure = format!("{project}-holder");
    let earlier =
        holders.convoys.iter().filter(|convoy| convoy.object.metadata.annotations.get(ENSURED_FROM_ANNOTATION) == Some(&ensure)).count();
    holders.standing(&name, project, "guide", &ensure, earlier as u64 + 1);
    holders.session(&format!("terminal-{name}"), &name, "work", "guide");
}

// Supervision skips unoccupied parent levels, stops at the nearest subscribed holder, and
// excludes the sender. Every local/parent presence pair.
#[tokio::test]
async fn subscription_supervision_follows_live_parent_chain() {
    let projects =
        || vec![routing_project("root", None), routing_project("parent", Some("root")), routing_project("child", Some("parent"))];
    for (local, parent) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut holders = Holders::default();
        routing_holder(&mut holders, "root", "one");
        if parent {
            routing_holder(&mut holders, "parent", "one");
        }
        if local {
            routing_holder(&mut holders, "child", "one");
        }
        let view = holders.view(projects());
        let declarations = CascadeDeclarations::load(&cascade(&view), "flotilla").await.expect("declarations");
        let snapshot = holders.snapshot();
        let path = supervision_path(&declarations, &snapshot, "child", Some("child/task/work/coder")).expect("path");
        let expected = if local {
            "child/guide"
        } else if parent {
            "parent/guide"
        } else {
            "root/guide"
        };
        assert_eq!(path[0].address, expected);
        let path = supervision_path(&declarations, &snapshot, "child", Some("child/child-one/work/guide")).expect("exclude sender");
        assert!(!path.iter().any(|contact| contact.address == "child/guide"));
        let book = crew_address_book(&receivers(&view), &cascade(&view), "flotilla", "child/task/work/coder").await.expect("contacts");
        assert_eq!(book.supervision[0].address, expected);
        routing_holder(&mut holders, "root", "two");
        let view = holders.view(projects());
        let next = crew_address_book(&receivers(&view), &cascade(&view), "flotilla", "child/task/work/coder").await.expect("refreshed");
        assert_eq!(next.supervision.last().expect("root").terminal.as_deref(), Some("terminal-root-two"));
    }
}

// An unknown Project is a configuration error, distinct from an empty but valid subscription
// path. It must never be presented as an unoccupied supervisor.
#[tokio::test]
async fn unknown_project_contact_query_reports_configuration_error() {
    let view = Holders::default().view(Vec::new());
    let book =
        crew_address_book(&receivers(&view), &cascade(&view), "flotilla", "missing/task/work/coder").await.expect("diagnostic projection");
    assert_eq!(book.routing_issue.as_deref(), Some("unknown Project `missing`"));
    assert!(book.render().contains("unknown Project `missing`"));
    assert!(!book.render().contains("No current subscriber"));
}

/// A convoy named `name` in `project`, titled `title`, started by the session of `starter`'s
/// convoy and role when it has one.
fn titled(name: &str, project: &str, title: Option<&str>, starter: Option<(&str, &str)>) -> ReadResourceObject<Convoy> {
    use flotilla_address::{Address, Kind};
    let mut spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
    spec.title = title.map(str::to_owned);
    spec.started_by = starter.map(|(convoy, role)| {
        let session = Address::root(Kind::Host, "home")
            .and_then(|host| host.child(Kind::Convoy, convoy))
            .and_then(|convoy| convoy.child(Kind::Role, role))
            .and_then(|role| role.child(Kind::Session, "s1"))
            .expect("a session address");
        flotilla_protocol::StartedBy { harness: "claude".into(), thread: "t1".into(), call: None, session: session.to_string() }
    });
    local(object(name, &[], &[], spec))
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
    let caller = TitleCaller { convoy: "c0", role: "coder", project: "p" };
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let mut convoys = Vec::new();
    let mut expected: Vec<(TitleLevel, String)> = Vec::new();
    for index in 0..count {
        let name = format!("c{index}");
        let project = if index == 0 { "p" } else { tc.draw(gs::sampled_from(vec!["p", "q"])) };
        let title = tc.draw(gs::sampled_from(vec![Some("Fix"), Some(" fix "), Some("Other"), None]));
        // The caller's seat, another role of its convoy, a seat elsewhere, or no one.
        let starter = tc.draw(gs::sampled_from(vec![Some(("c0", "coder")), Some(("c0", "reviewer")), Some(("c9", "coder")), None]));
        let level = if starter == Some(("c0", "coder")) {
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
        let convoy = convoys.iter().find(|convoy| convoy.object.metadata.name == *name).expect("generated");
        flotilla_resources::convoy::engine::convoy_reference_address(name, &convoy.object.spec.project_ref).expect("address").to_string()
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
    assert!(both.render().contains("2 convoys started by you have this title"), "{}", both.render());
}
