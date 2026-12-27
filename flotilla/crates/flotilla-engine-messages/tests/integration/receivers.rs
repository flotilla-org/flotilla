//! Who receives a message: a role's current holder, among this home's and others' terminal
//! sessions as the engine holds them, and the holders supervision follows.
use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::DateTime;
use flotilla_engine_convoys_testkit::{convoy, single_agent, EngineHome};
use flotilla_messaging::{crew_address_book, resolve_message_receiver, supervision_path, MessageReceiverSnapshot};
use flotilla_protocol::NodeId;
use flotilla_provisioning_testkit::{EngineFixture, TerminalsFixture};
use flotilla_resources::{
    convoy::engine::standing_name,
    crew_role_address,
    vessel_records::{VesselLaunchRequest, VesselStep},
    ConvoySpec, CrewDefaults, FleetDesignation, ObjectMeta, Project, ProjectSpec, ReadResourceList, ReadResourceObject, Resource,
    ResourceObject, ResourceProvenance, RoleDefinition, RoleSubscription, ENSURED_FROM_ANNOTATION,
};
use flotilla_store::{CascadeCatalog, CascadeDeclarations, ViewSnapshot};

fn object<R: Resource>(name: &str, spec: R::Spec) -> ResourceObject<R> {
    ResourceObject {
        metadata: ObjectMeta {
            name: name.into(),
            namespace: "flotilla".into(),
            resource_version: "1".into(),
            labels: BTreeMap::new(),
            annotations: BTreeMap::new(),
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
struct Holders(EngineHome);

impl Default for Holders {
    fn default() -> Self {
        Self(EngineHome::open_in("home", "flotilla"))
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
    /// Admits a convoy of `project`, crewed by agents; its launch.
    async fn convoy(&self, name: &str, project: &str) -> String {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
        self.0.admit(name, spec, single_agent("coder")).await
    }

    /// Admits the next generation of `project`'s standing `role`, ensured from `ensure`, in place of
    /// the one before it; its launch.
    async fn standing(&self, project: &str, role: &str, ensure: &str) -> String {
        let name = standing_name(project, role).expect("a standing name");
        if let Some(earlier) = self.0.convoys.convoys().get(&name).expect("the log reads") {
            let earlier = self.0.convoy(earlier.name()).launch;
            self.0.convoys.path().abandon(&earlier, "operator", "replaced").await.expect("end the generation before");
        }
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).role(role.into()).build();
        let mut draft = convoy(&name, spec, single_agent(role));
        Arc::make_mut(&mut draft.admission).provenance.insert(ENSURED_FROM_ANNOTATION.into(), ensure.into());
        self.0.launch(draft).await
    }

    /// An agent session holding `role` on `vessel` of `convoy`, by name.
    fn session(&self, convoy: &str, vessel: &str, role: &str) -> String {
        agent(&self.0.engine.engine, convoy, vessel, role).0
    }

    fn snapshot(&self) -> MessageReceiverSnapshot {
        MessageReceiverSnapshot::load(self.0.lifecycle().as_ref()).expect("receivers")
    }

    /// The declarations of a home with `projects` declared.
    fn view(projects: Vec<ResourceObject<Project>>) -> ViewSnapshot {
        let mut view = ViewSnapshot::new(Some(NodeId::new("home")));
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
    let holders = Holders::default();
    let resolve = |address: String| {
        let reads = holders.0.lifecycle();
        async move { resolve_message_receiver(reads.as_ref(), &address).expect("resolve") }
    };
    assert!(resolve("flotilla/convoy#1/work/coder".into()).await.is_none());
    let launch = holders.standing("flotilla", "governor", "governor-holder").await;
    let seat = crew_role_address("flotilla", &launch, "work", "coder");
    assert!(resolve(seat.clone()).await.is_none());
    let remote = holders.0.engine.other_home("remote");
    let there = EngineFixture::over_service(remote.service());
    let vessel = there.vessels.request_for(&VesselLaunchRequest {
        convoy: launch.clone(),
        convoy_home: "home".into(),
        work: "work".into(),
        host: "host".into(),
        realisation: None,
        cap: None,
        units: Default::default(),
    });
    let request = TerminalsFixture::agent(&vessel, "coder", "environment");
    there.terminals.request(&request);
    holders.0.engine.receive(&remote);
    let holder = resolve(seat).await.expect("holder");
    assert_eq!((holder.name(), holder.origin()), (request.session.as_str(), Some("remote")));
    // A role with no live standing generation has no holder.
    assert!(resolve("flotilla/coder".into()).await.is_none());
    // The role's current generation: its newest live convoy ensured from the role's declaration.
    let launch = holders.standing("flotilla", "coder", "coder-holder").await;
    let session = holders.session(&launch, "work", "coder");
    assert_eq!(resolve("flotilla/coder".into()).await.expect("holder").name(), session);
}

#[tokio::test]
async fn four_part_addresses_select_the_role_within_a_shared_vessel() {
    let holders = Holders::default();
    let launch = holders.convoy("convoy", "flotilla").await;
    let sessions = ["coder", "reviewer"].map(|role| (role, holders.session(&launch, "work", role)));
    let snapshot = holders.snapshot();
    for (role, session) in sessions {
        assert_eq!(snapshot.resolve(&crew_role_address("flotilla", &launch, "work", role)).unwrap().unwrap().name(), session);
    }
    assert!(snapshot.resolve(&crew_role_address("flotilla", &launch, "work", "absent")).unwrap().is_none());
}

// Principal, system and invalid addresses never resolve an agent terminal, even where one holds
// the convoy's role.
#[tokio::test]
async fn only_agent_addresses_resolve_a_holder() {
    let holders = Holders::default();
    let launch = holders.convoy("convoy", "flotilla").await;
    let session = holders.session(&launch, "work", "coder");
    let snapshot = holders.snapshot();
    assert_eq!(
        snapshot.resolve(&crew_role_address("flotilla", &launch, "work", "coder")).expect("resolve").expect("holder").name(),
        session
    );
    assert!(snapshot.resolve("system:test").expect("system").is_none());
    assert!(snapshot.resolve("principal:test").expect("principal").is_none());
    assert!(snapshot.resolve("invalid").is_err());
}

// The live launch's session holds a relaunched vessel's role, and keeps it once it has ended, so a
// sender learns why.
#[tokio::test]
async fn an_ended_launchs_session_yields_its_role_to_the_relaunch() {
    let holders = Holders::default();
    let launch = holders.convoy("convoy", "flotilla").await;
    let engine = &holders.0.engine.engine;
    let aide = crew_role_address("flotilla", &launch, "assist", "aide");
    let (first, vessel) = agent(engine, &launch, "assist", "aide");
    engine.terminals.give_up(&engine.terminals.record(&first).name, "refused");
    assert_eq!(holders.snapshot().resolve(&aide).unwrap().expect("holder").name(), first);
    engine.vessels.step(&vessel, VesselStep::Failed { cause: "refused".into(), retryable: false });
    let (second, _) = agent(engine, &launch, "assist", "aide");
    assert_ne!(first, second);
    assert_eq!(holders.snapshot().resolve(&aide).unwrap().expect("holder").name(), second);
    engine.terminals.give_up(&engine.terminals.record(&second).name, "refused");
    assert_eq!(holders.snapshot().resolve(&aide).unwrap().expect("holder").name(), second);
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
    object(name, spec)
}

/// `project`'s standing guide, its newest generation and so its current one, held by a session.
async fn routing_holder(holders: &Holders, project: &str) -> String {
    let launch = holders.standing(project, "guide", &format!("{project}-holder")).await;
    holders.session(&launch, "work", "guide")
}

// Supervision skips unoccupied parent levels, stops at the nearest subscribed holder, and
// excludes the sender. Every local/parent presence pair.
#[tokio::test]
async fn subscription_supervision_follows_live_parent_chain() {
    let projects =
        || vec![routing_project("root", None), routing_project("parent", Some("root")), routing_project("child", Some("parent"))];
    for (local, parent) in [(false, false), (false, true), (true, false), (true, true)] {
        let holders = Holders::default();
        routing_holder(&holders, "root").await;
        if parent {
            routing_holder(&holders, "parent").await;
        }
        let sender = if local { holders.standing("child", "guide", "child-holder").await } else { "task#1".to_owned() };
        let sender = crew_role_address("child", &sender, "work", "guide");
        if local {
            let launch = flotilla_resources::convoy_of_segment(sender.split('/').nth(1).expect("a convoy segment"));
            holders.session(&launch, "work", "guide");
        }
        let view = Holders::view(projects());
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
        let path = supervision_path(&declarations, &snapshot, "child", Some(&sender)).expect("exclude sender");
        assert!(!path.iter().any(|contact| contact.address == "child/guide"));
        let book = crew_address_book(holders.0.lifecycle().as_ref(), &cascade(&view), "flotilla", "child/task/work/coder")
            .await
            .expect("contacts");
        assert_eq!(book.supervision[0].address, expected);
        let newest = routing_holder(&holders, "root").await;
        let view = Holders::view(projects());
        let next = crew_address_book(holders.0.lifecycle().as_ref(), &cascade(&view), "flotilla", "child/task/work/coder")
            .await
            .expect("refreshed");
        assert_eq!(next.supervision.last().expect("root").terminal.as_deref(), Some(newest.as_str()));
    }
}

// An unknown Project is a configuration error, distinct from an empty but valid subscription
// path. It must never be presented as an unoccupied supervisor.
#[tokio::test]
async fn unknown_project_contact_query_reports_configuration_error() {
    let holders = Holders::default();
    let view = Holders::view(Vec::new());
    let book = crew_address_book(holders.0.lifecycle().as_ref(), &cascade(&view), "flotilla", "missing/task/work/coder")
        .await
        .expect("diagnostic projection");
    assert_eq!(book.routing_issue.as_deref(), Some("unknown Project `missing`"));
    assert!(book.supervision.is_empty(), "the routing issue stands in for an unoccupied supervision path");
}
