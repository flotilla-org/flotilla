use std::{collections::BTreeMap, sync::Arc};

use flotilla_provisioning_testkit::{EngineReads, OtherHome, ENGINE_NAMESPACE as NS};
use flotilla_resources::{
    engine_records::KindRecords, FleetDesignation, FleetDesignationSpec, InputMeta, Project, ProjectHierarchy, ProjectSpec, ResourceError,
    FLEET_DESIGNATION_NAME,
};
use flotilla_store::{kind_ports::ApplyMeta, CascadeCatalog};
use hegel::generators as gs;
use serde_json::json;

fn project(parent: Option<&str>) -> ProjectSpec {
    ProjectSpec::builder()
        .display_name("Project".into())
        .default_workflow_ref("work".into())
        .maybe_parent(parent.map(str::to_string))
        .build()
}

fn designation(project: &str) -> FleetDesignationSpec {
    FleetDesignationSpec {
        fleet: None,
        project: project.into(),
        image_cache: None,
        homes: vec!["0".repeat(64)],
        people: Vec::new(),
        ..Default::default()
    }
}

fn sources(engine: &EngineReads) -> CascadeCatalog {
    CascadeCatalog { projects: engine.listed(), designations: engine.keyed(), crew_defaults: engine.listed() }
}

/// The hierarchy as a strict reader loads it: refused while it holds a cycle or a dangling edge.
async fn hierarchy(engine: &EngineReads) -> Result<ProjectHierarchy, ResourceError> {
    sources(engine).hierarchy_for_inspection(NS).await?.validate()
}

async fn declare(engine: &EngineReads, name: &str, spec: ProjectSpec) -> Result<(), ResourceError> {
    engine.keyed::<Project>().apply(NS, ApplyMeta::of(&InputMeta::builder().name(name.into()).build()), spec).await.map(drop)
}

async fn designate(engine: &EngineReads, project: &str) -> Result<(), ResourceError> {
    let meta = InputMeta::builder().name(FLEET_DESIGNATION_NAME.into()).build();
    engine.keyed::<FleetDesignation>().apply(NS, ApplyMeta::of(&meta), designation(project)).await.map(drop)
}

/// Project `name` declared at `home`, as that home's operator would.
async fn declare_at(home: &OtherHome, name: &str, parent: Option<&str>) {
    home.project(name, &BTreeMap::new(), &BTreeMap::new(), &project(parent)).await;
}

// #2718: nearest-first ancestry and sorted descendants agree for every tree,
// including implicit fleet edges, explicit edges and a fleet with no children.
#[hegel::test]
fn generated_parent_chains(tc: hegel::TestCase) {
    // Zero to twelve children, each explicitly parented to an earlier node or
    // implicitly to the fleet: covers empty, branching and maximum-depth trees.
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(12));
    let mut declared = BTreeMap::from([("fleet".to_string(), None)]);
    let mut expected = BTreeMap::<String, Vec<String>>::from([("fleet".to_string(), vec![])]);
    for index in 0..count {
        let parent_index = tc.draw(gs::integers::<usize>().min_value(0).max_value(index));
        let explicit = tc.draw(gs::booleans());
        let parent = if parent_index == index || !explicit { "fleet".to_string() } else { format!("p{parent_index:02}") };
        let name = format!("p{index:02}");
        let mut ancestors = vec![parent.clone()];
        ancestors.extend(expected[&parent].clone());
        expected.insert(name.clone(), ancestors);
        declared.insert(name, explicit.then_some(parent));
    }
    let hierarchy = ProjectHierarchy::new(declared, Some("fleet".into())).expect("valid tree");
    assert_eq!(hierarchy.parent("fleet").expect("root"), None);
    for (name, ancestors) in &expected {
        assert_eq!(&hierarchy.ancestors(name).expect("ancestors"), ancestors);
        let descendants = expected.iter().filter(|(_, chain)| chain.contains(name)).map(|(name, _)| name.clone()).collect::<Vec<_>>();
        assert_eq!(hierarchy.descendants(name).expect("descendants"), descendants);
    }
}

// #2718 and ADR 0047: stored Projects written before parent existed retain
// their contents and decode with no declared parent. No corpus is regenerated.
#[test]
fn stored_projects_without_parent_decode() {
    let spec: ProjectSpec = serde_json::from_value(json!({"display_name":"Legacy", "default_workflow_ref":"work", "repositories":[]}))
        .expect("previous generation");
    assert_eq!(spec.parent, None);
    assert_eq!(spec.display_name, "Legacy");
    assert!(serde_json::to_value(spec).expect("encode")["parent"].is_null());
}

// #2718: closing a chain into a cycle is refused at every depth; a missing
// declared parent and an undeclared fleet root are also refused with reasons.
#[hegel::test]
fn generated_invalid_parent_chains(tc: hegel::TestCase) {
    // Includes self-cycles, two-node cycles and long cycles up to twelve nodes.
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));
    let mut declared = BTreeMap::new();
    for index in 0..count {
        declared.insert(format!("p{index}"), Some(format!("p{}", (index + 1) % count)));
    }
    assert!(ProjectHierarchy::new(declared.clone(), None).expect_err("cycle refused").to_string().contains("cycle"));
    declared.insert(format!("p{}", count - 1), Some("missing".into()));
    assert!(ProjectHierarchy::new(declared, None).expect_err("dangling parent refused").to_string().contains("not declared"));
    assert!(ProjectHierarchy::new(BTreeMap::new(), Some("missing".into()))
        .expect_err("fleet must exist")
        .to_string()
        .contains("not declared"));
}

// #2718: applied documents refuse dangling parents and cycles, preserving the previous
// definition; explicit and implicit parents are admitted, and a Project the hierarchy hangs from
// is not deleted.
#[tokio::test(start_paused = true)]
async fn apply_refuses_invalid_hierarchy_with_reasons() {
    let engine = EngineReads::open("home-a");
    let document =
        |kind: &str, name: &str, spec| json!({"apiVersion":"flotilla.work/v1", "kind":kind,"metadata":{"name":name},"spec":spec});
    let submit = |document: serde_json::Value| engine.apply(NS, document);
    declare(&engine, "root", project(None)).await.expect("root");
    submit(document("FleetDesignation", "fleet", json!({"project":"root"}))).await.expect("designation");
    submit(document("Project", "a", json!(project(None)))).await.expect("implicit");
    submit(document("Project", "b", json!(project(Some("a"))))).await.expect("explicit");
    let loaded = hierarchy(&engine).await.expect("hierarchy");
    assert_eq!(loaded.ancestors("b").expect("chain"), ["a", "root"]);
    assert_eq!(loaded.descendants("root").expect("descendants"), ["a", "b"]);
    for (name, parent, reason) in
        [("a", "b", "cycle"), ("a", "a", "cycle"), ("a", "missing", "not declared"), ("root", "a", "cannot have a parent")]
    {
        let error = submit(document("Project", name, json!(project(Some(parent))))).await.expect_err("refused");
        assert!(error.to_string().contains(reason), "{error}");
    }
    let projects = engine.keyed::<Project>();
    assert_eq!(projects.get(NS, "a").await.expect("unchanged").spec.parent, None);
    assert!(submit(document("FleetDesignation", "other", json!({"project":"root"}))).await.is_err());
    assert!(submit(document("FleetDesignation", "fleet", json!({"project":"missing"}))).await.is_err());
    assert!(submit(document("FleetDesignation", "fleet", json!({"project":"b"}))).await.is_err());
    assert!(projects.delete(NS, "root").await.is_err());
    assert!(projects.delete(NS, "a").await.is_err());
    // Clearing an explicit parent restores the implicit fleet edge.
    submit(document("Project", "b", json!(project(None)))).await.expect("clear parent");
    assert_eq!(hierarchy(&engine).await.expect("cleared hierarchy").ancestors("b").expect("chain"), ["root"]);
}

// #2718: the fleet designation and a parent declared only at another home reach this one; a child
// can be declared here under that parent.
#[tokio::test(start_paused = true)]
async fn designation_and_parent_federate() {
    let engine = EngineReads::open("member");
    let fleet_home = engine.other_home("fleet-home");
    declare_at(&fleet_home, "root", None).await;
    fleet_home.definition::<FleetDesignation>(FLEET_DESIGNATION_NAME, &designation("root")).await;
    engine.receive(&fleet_home);
    declare(&engine, "child", project(Some("root"))).await.expect("replica parent");
    let loaded = hierarchy(&engine).await.expect("hierarchy");
    assert_eq!(loaded.fleet(), Some("root"));
    assert_eq!(loaded.ancestors("child").expect("ancestors"), ["root"]);
}

// #2718: racing local reparent operations cannot jointly admit a cycle.
#[tokio::test(start_paused = true)]
async fn concurrent_reparenting_preserves_acyclicity() {
    let engine = EngineReads::open("home-a");
    declare(&engine, "a", project(None)).await.expect("a");
    declare(&engine, "b", project(None)).await.expect("b");
    let (a, b) = tokio::join!(declare(&engine, "a", project(Some("b"))), declare(&engine, "b", project(Some("a"))));
    assert_ne!(a.is_ok(), b.is_ok(), "exactly one reparent must be refused");
    hierarchy(&engine).await.expect("acyclic after race");
}

// #2718: designation admission and parenting the proposed fleet serialize across kinds. Whichever
// wins, the resulting fleet cannot have a parent.
#[tokio::test(start_paused = true)]
async fn designation_and_parent_writes_share_admission() {
    let engine = EngineReads::open("home-a");
    declare(&engine, "a", project(None)).await.expect("a");
    declare(&engine, "b", project(None)).await.expect("b");
    let (parent, designation) = tokio::join!(declare(&engine, "a", project(Some("b"))), designate(&engine, "a"));
    assert_ne!(parent.is_ok(), designation.is_ok(), "one incompatible write must be refused");
    hierarchy(&engine).await.expect("valid hierarchy after race");
}

// Admission is per home: declarations at two homes may form a merged cycle. Strict loads surface
// it, while inspection and unrelated deletion remain usable, and reparenting one member repairs
// it. A child left dangling by its parent's deletion elsewhere can be deleted here.
#[tokio::test(start_paused = true)]
async fn federated_invalid_graph_can_be_inspected_and_repaired() {
    let engine = EngineReads::open("target");
    let source = engine.other_home("source");
    declare_at(&source, "a", None).await;
    engine.receive(&source);
    declare(&engine, "b", project(Some("a"))).await.expect("b under a");
    declare(&engine, "unrelated", project(None)).await.expect("unrelated");
    declare_at(&source, "a", Some("b")).await;
    engine.receive(&source);
    assert!(hierarchy(&engine).await.unwrap_err().to_string().contains("cycle"));
    let inspection = sources(&engine).hierarchy_for_inspection(NS).await.expect("inspection");
    assert_eq!(inspection.parent("a").unwrap(), Some("b"));
    assert_eq!(inspection.descendants("a").unwrap(), ["b"]);
    let projects = engine.keyed::<Project>();
    projects.delete(NS, "unrelated").await.expect("unrelated deletion remains available");
    declare(&engine, "b", project(None)).await.expect("repair cycle");
    assert_eq!(hierarchy(&engine).await.unwrap().ancestors("a").unwrap(), ["b"]);

    declare_at(&source, "a", None).await;
    engine.receive(&source);
    declare(&engine, "b", project(Some("a"))).await.expect("b under a again");
    let source_projects = flotilla_provisioning::engine::projects::EngineProjects::open(
        Arc::clone(source.service()),
        Arc::new(flotilla_store_testkit::PausedClock::start()),
    )
    .expect("projects");
    KindRecords::<Project>::delete(&source_projects, "a").await.expect("delete a at its home");
    engine.receive(&source);
    assert!(hierarchy(&engine).await.unwrap_err().to_string().contains("not declared"));
    projects.delete(NS, "b").await.expect("delete dangling child");
    hierarchy(&engine).await.expect("repaired graph");
}

// Designation can be changed to another parentless Project or removed. Implicit edges follow the
// new designation, and removal returns to the bootstrap forest.
#[tokio::test(start_paused = true)]
async fn designation_reassignment_and_deletion() {
    let engine = EngineReads::open("home-a");
    for name in ["old", "new", "child"] {
        declare(&engine, name, project(None)).await.unwrap();
    }
    let projects = engine.keyed::<Project>();
    for root in ["old", "new"] {
        designate(&engine, root).await.unwrap();
        assert_eq!(hierarchy(&engine).await.unwrap().ancestors("child").unwrap(), [root]);
        assert!(projects.delete(NS, root).await.is_err());
    }
    engine.keyed::<FleetDesignation>().delete(NS, FLEET_DESIGNATION_NAME).await.unwrap();
    assert!(hierarchy(&engine).await.unwrap().ancestors("child").unwrap().is_empty());
    projects.delete(NS, "new").await.expect("former fleet is deletable");
}

// Declarations elsewhere can leave independent dangling edges. Each valid local reparent is
// admitted without requiring every other broken chain to be fixed first.
#[tokio::test(start_paused = true)]
async fn apply_repairs_independent_invalid_edges_incrementally() {
    let engine = EngineReads::open("home-a");
    let source = engine.other_home("source");
    // Their parents' declarations have not arrived.
    declare_at(&source, "remote-a", Some("parent-a")).await;
    declare_at(&source, "remote-b", Some("parent-b")).await;
    engine.receive(&source);
    declare(&engine, "a", project(Some("remote-a"))).await.expect_err("a chain through a dangling edge is refused");
    declare(&engine, "a", project(None)).await.expect("a");
    declare(&engine, "b", project(None)).await.expect("b");
    let inspection = sources(&engine).hierarchy_for_inspection(NS).await.unwrap();
    assert!(inspection.ancestors("remote-a").is_err() && inspection.ancestors("remote-b").is_err());
    assert!(declare(&engine, "a", project(Some("missing"))).await.is_err(), "new dangling edge is refused");
    declare(&engine, "a", project(Some("b"))).await.expect("a valid reparent while other chains stay broken");
    assert_eq!(sources(&engine).hierarchy_for_inspection(NS).await.unwrap().ancestors("a").unwrap(), ["b"]);
}

// A designation may arrive before its Project during bootstrap. Inspection preserves it and warns,
// naming the namespace and the missing root.
#[tokio::test(start_paused = true)]
async fn inspection_warns_about_undeclared_fleet_project() {
    use std::{io::Write, sync::Mutex};

    use tracing::instrument::WithSubscriber;
    #[derive(Clone)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let engine = EngineReads::open("home-a");
    let source = engine.other_home("source");
    source.definition::<FleetDesignation>(FLEET_DESIGNATION_NAME, &designation("root")).await;
    engine.receive(&source);
    let captured = Capture(Arc::new(Mutex::new(Vec::new())));
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .without_time()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(move || writer.clone())
        .finish();
    let inspection = sources(&engine).hierarchy_for_inspection(NS).with_subscriber(subscriber).await.unwrap();
    assert_eq!(inspection.fleet(), Some("root"));
    let output = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(output.contains("WARN") && output.contains("FleetDesignation references an undeclared Project"), "{output}");
    assert!(output.contains(NS) && output.contains("root"), "{output}");
}
