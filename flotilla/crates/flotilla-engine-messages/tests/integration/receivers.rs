//! Who receives a message: a role's current holder, among this home's and others' terminal
//! sessions as the engine holds them, and the holders supervision follows.
use std::collections::BTreeMap;

use chrono::DateTime;
use flotilla_messaging::{crew_address_book, resolve_message_receiver, supervision_path, MessageReceiverSnapshot, ReceiverCatalog};
use flotilla_protocol::NodeId;
use flotilla_provisioning_testkit::{EngineFixture, EngineReads, TerminalsFixture};
use flotilla_resources::{
    terminal_reads, vessel_records::VesselStep, Convoy, ConvoySpec, CrewDefaults, FleetDesignation, ObjectMeta, Project, ProjectSpec,
    ReadResourceList, ReadResourceObject, Resource, ResourceObject, ResourceProvenance, RoleDefinition, RoleSubscription,
    ENSURED_FROM_ANNOTATION,
};
use flotilla_store::{CascadeCatalog, CascadeDeclarations, ViewSnapshot};

fn object<R: Resource>(name: &str, annotations: &[(&str, &str)], spec: R::Spec) -> ResourceObject<R> {
    ResourceObject {
        metadata: ObjectMeta {
            name: name.into(),
            namespace: "flotilla".into(),
            resource_version: "1".into(),
            labels: BTreeMap::new(),
            annotations: annotations.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect(),
            owner_references: Vec::new(),
            finalizers: Vec::new(),
            deletion_timestamp: None,
            creation_timestamp: DateTime::UNIX_EPOCH,
            merge: None,
        },
        spec,
        status: None,
    }
}

fn local<R: Resource>(object: ResourceObject<R>) -> ReadResourceObject<R> {
    ReadResourceObject { object, provenance: ResourceProvenance::Local }
}

/// The receiver evidence a batch observes: convoys and the terminal sessions holding their roles.
struct Holders {
    convoys: Vec<ReadResourceObject<Convoy>>,
    engine: EngineReads,
}

impl Default for Holders {
    fn default() -> Self {
        Self { convoys: Vec::new(), engine: EngineReads::open("home") }
    }
}

/// An agent session at `engine`'s home holding `role` on a launch of `vessel` of `convoy`: the
/// session's name and the vessel launch's.
fn agent(engine: &EngineFixture, convoy: &str, vessel: &str, role: &str) -> (String, String) {
    let launch = engine.vessels.request(convoy, vessel, "host");
    let request = TerminalsFixture::agent(&launch, role, "environment");
    engine.terminals.request(&request);
    (request.session, launch)
}

impl Holders {
    /// A convoy of `project`, crewed by agents.
    fn convoy(&mut self, name: &str, project: &str) {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
        self.convoys.push(local(object(name, &[], spec)));
    }

    /// Generation `generation` of `project`'s standing `role`, ensured from `ensure`.
    fn standing(&mut self, name: &str, project: &str, role: &str, ensure: &str, generation: u64) {
        let spec = ConvoySpec::builder()
            .workflow_ref("workflow".into())
            .project_ref(project.into())
            .role(role.into())
            .generation(generation)
            .build();
        self.convoys.push(local(object(name, &[(ENSURED_FROM_ANNOTATION, ensure)], spec)));
    }

    /// An agent session holding `role` on `vessel` of `convoy`, by name.
    fn session(&self, convoy: &str, vessel: &str, role: &str) -> String {
        agent(&self.engine.engine, convoy, vessel, role).0
    }

    fn snapshot(&self) -> MessageReceiverSnapshot {
        let sessions = terminal_reads::listed(self.engine.lifecycle().as_ref()).expect("sessions");
        MessageReceiverSnapshot::from_observations(self.convoys.clone(), sessions)
    }

    fn receivers(&self, view: &ViewSnapshot) -> ReceiverCatalog {
        ReceiverCatalog { convoys: view.listed(), sessions: self.engine.lifecycle() }
    }

    /// Its convoys as a home serves them, with `projects` declared.
    fn view(&self, projects: Vec<ResourceObject<Project>>) -> ViewSnapshot {
        let mut view = ViewSnapshot::new(Some(NodeId::new("home")));
        view.insert("flotilla", ReadResourceList { items: self.convoys.clone() }).expect("convoys");
        view.insert("flotilla", ReadResourceList { items: projects.into_iter().map(local).collect() }).expect("projects");
        view.insert::<FleetDesignation>("flotilla", ReadResourceList { items: Vec::new() }).expect("designations");
        view.insert::<CrewDefaults>("flotilla", ReadResourceList { items: Vec::new() }).expect("crew defaults");
        view
    }
}

fn cascade(view: &ViewSnapshot) -> CascadeCatalog {
    CascadeCatalog { projects: view.listed(), designations: view.keyed(), crew_defaults: view.listed() }
}

// A role with no holder waits. Resolution reads today's holder, including another home's
// terminals, and project-level addresses follow the newest admitted standing generation rather
// than retaining yesterday's session.
#[tokio::test]
async fn addresses_resolve_current_holders_after_replication() {
    let mut holders = Holders::default();
    let resolve = |holders: &Holders, address: &'static str| {
        let reads = holders.receivers(&holders.view(Vec::new())).reads();
        async move { resolve_message_receiver(&reads, "flotilla", address).await.expect("resolve") }
    };
    assert!(resolve(&holders, "flotilla/convoy/work/coder").await.is_none());
    holders.standing("convoy", "flotilla", "governor", "governor-holder", 1);
    assert!(resolve(&holders, "flotilla/convoy/work/coder").await.is_none());
    let remote = holders.engine.other_home("remote");
    let (session, _) = agent(&EngineFixture::over_service(remote.service()), "convoy", "work", "coder");
    holders.engine.receive(&remote);
    let holder = resolve(&holders, "flotilla/convoy/work/coder").await.expect("holder");
    assert_eq!((holder.name(), holder.origin()), (session.as_str(), Some("remote")));
    // A role with no live standing generation has no holder.
    assert!(resolve(&holders, "flotilla/coder").await.is_none());
    // The role's current generation: its newest live convoy ensured from the role's declaration.
    holders.standing("next-convoy", "flotilla", "coder", "coder-holder", 2);
    let session = holders.session("next-convoy", "work", "coder");
    assert_eq!(resolve(&holders, "flotilla/coder").await.expect("holder").name(), session);
}

#[tokio::test]
async fn four_part_addresses_select_the_role_within_a_shared_vessel() {
    let mut holders = Holders::default();
    holders.convoy("convoy", "flotilla");
    let sessions = ["coder", "reviewer"].map(|role| (role, holders.session("convoy", "work", role)));
    let snapshot = holders.snapshot();
    for (role, session) in sessions {
        assert_eq!(snapshot.resolve(&format!("flotilla/convoy/work/{role}")).unwrap().unwrap().name(), session);
    }
    assert!(snapshot.resolve("flotilla/convoy/work/absent").unwrap().is_none());
}

// Principal, system and invalid addresses never resolve an agent terminal, even where one holds
// the convoy's role.
#[tokio::test]
async fn only_agent_addresses_resolve_a_holder() {
    let mut holders = Holders::default();
    holders.convoy("convoy", "flotilla");
    let session = holders.session("convoy", "work", "coder");
    let snapshot = holders.snapshot();
    assert_eq!(snapshot.resolve("flotilla/convoy/work/coder").expect("resolve").expect("holder").name(), session);
    assert!(snapshot.resolve("system:test").expect("system").is_none());
    assert!(snapshot.resolve("principal:test").expect("principal").is_none());
    assert!(snapshot.resolve("invalid").is_err());
}

// The live launch's session holds a relaunched vessel's role, and keeps it once it has ended, so a
// sender learns why.
#[tokio::test]
async fn an_ended_launchs_session_yields_its_role_to_the_relaunch() {
    let mut holders = Holders::default();
    holders.convoy("convoy", "flotilla");
    let engine = &holders.engine.engine;
    let (first, vessel) = agent(engine, "convoy", "assist", "aide");
    engine.terminals.give_up(&engine.terminals.record(&first).name, "refused");
    assert_eq!(holders.snapshot().resolve("flotilla/convoy/assist/aide").unwrap().expect("holder").name(), first);
    engine.vessels.step(&vessel, VesselStep::Failed { cause: "refused".into(), retryable: false });
    let (second, _) = agent(engine, "convoy", "assist", "aide");
    assert_ne!(first, second);
    assert_eq!(holders.snapshot().resolve("flotilla/convoy/assist/aide").unwrap().expect("holder").name(), second);
    engine.terminals.give_up(&engine.terminals.record(&second).name, "refused");
    assert_eq!(holders.snapshot().resolve("flotilla/convoy/assist/aide").unwrap().expect("holder").name(), second);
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
    object(name, &[], spec)
}

/// `project`'s standing guide, its newest generation and so its current one, held by a session.
fn routing_holder(holders: &mut Holders, project: &str, generation: &str) -> String {
    let name = format!("{project}-{generation}");
    let ensure = format!("{project}-holder");
    let earlier =
        holders.convoys.iter().filter(|convoy| convoy.object.metadata.annotations.get(ENSURED_FROM_ANNOTATION) == Some(&ensure)).count();
    holders.standing(&name, project, "guide", &ensure, earlier as u64 + 1);
    holders.session(&name, "work", "guide")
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
        let book =
            crew_address_book(&holders.receivers(&view), &cascade(&view), "flotilla", "child/task/work/coder").await.expect("contacts");
        assert_eq!(book.supervision[0].address, expected);
        let newest = routing_holder(&mut holders, "root", "two");
        let view = holders.view(projects());
        let next =
            crew_address_book(&holders.receivers(&view), &cascade(&view), "flotilla", "child/task/work/coder").await.expect("refreshed");
        assert_eq!(next.supervision.last().expect("root").terminal.as_deref(), Some(newest.as_str()));
    }
}

// An unknown Project is a configuration error, distinct from an empty but valid subscription
// path. It must never be presented as an unoccupied supervisor.
#[tokio::test]
async fn unknown_project_contact_query_reports_configuration_error() {
    let holders = Holders::default();
    let view = holders.view(Vec::new());
    let book = crew_address_book(&holders.receivers(&view), &cascade(&view), "flotilla", "missing/task/work/coder")
        .await
        .expect("diagnostic projection");
    assert_eq!(book.routing_issue.as_deref(), Some("unknown Project `missing`"));
    assert!(book.supervision.is_empty(), "the routing issue stands in for an unoccupied supervision path");
}
