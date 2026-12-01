//! Charter notices on the engine (#3108): each applied charter revision notifies a role's holder
//! once, the newest notice superseding the one still open, chosen from the receiver's open
//! messages without converting them.

use std::sync::Arc;

use flotilla_engine_convoys_testkit::{agent, EngineHome};
use flotilla_engine_messages::{EngineCharterNotices, MessagePrimitives};
use flotilla_engine_messages_testkit::{designate_fleet, intent};
use flotilla_messaging::{
    reconcile_charter_notifications_with_receivers, CharterBriefInput, CharterBriefRenderer, CharterNotices, CharterProseRenderer,
    MessageReceiverSnapshot, ReceiverReads,
};
use flotilla_provisioning::engine::manifest_root::EngineManifestRoots;
use flotilla_provisioning_testkit::TerminalsFixture;
use flotilla_resources::{
    definitions::{stamp, DefinitionOrigin},
    manifest_roots::{ManifestRoots, RootDeclaration},
    terminal_records::TerminalLaunchSource,
    ConvoySpec, ConvoyStatus, MessageRelation, Project, ProjectSpec, ReadResourceList, ResolvedCascade, ResourceError, RoleDefinition,
    VesselRequirement, WorkflowSnapshot,
};
use flotilla_state_machines::machines::message::{DropReason, MessageState};
use flotilla_store::{kind_ports::ApplyMeta, load_metrics::measure, CascadeSources};

const NAMESPACE: &str = "flotilla";
/// The manifest root project `root` is declared from.
const ROOT: &str = "manifest-0011223344556677";

/// Project `root` as its manifest declares it at charter `revision`.
fn declared_at(revision: &str) -> ApplyMeta {
    let (labels, annotations) = stamp(&DefinitionOrigin::Manifest {
        root: ROOT.into(),
        source: Some("project-map".into()),
        path: Some("projects/root.yaml".into()),
        revision: revision.into(),
        charter: None,
        materialized_project: None,
    });
    ApplyMeta { name: "root".into(), namespace: None, labels: Some(labels), annotations: Some(annotations) }
}

/// A home whose project `root` declares the `guide` role, held by the running guide of a launch
/// of convoy `root-one` whose frozen cascade is `cascade` and whose brief reads `brief`; with the
/// guide's address.
async fn guided(cascade: Option<ResolvedCascade>, brief: &str) -> (EngineHome, String) {
    let home = EngineHome::open_in("home-a", NAMESPACE);
    designate_fleet(home.reads(), NAMESPACE).await;
    let spec = ProjectSpec::builder()
        .display_name("root".into())
        .role_definitions(std::collections::BTreeMap::from([("guide".into(), RoleDefinition::default())]))
        .build();
    let roots = EngineManifestRoots::open(Arc::clone(home.service()), Arc::new(flotilla_store_testkit::PausedClock::start()))
        .expect("manifest roots");
    let root =
        RootDeclaration { host: "home-a".into(), path: "/manifests".into(), source: "project-map".into(), binding: None, ops: false };
    roots.declare(NAMESPACE, ROOT, root).await.expect("the manifest root");
    home.keyed::<Project>().apply(NAMESPACE, declared_at("declared"), spec).await.expect("project");
    let status = ConvoyStatus {
        workflow_snapshot: Some(WorkflowSnapshot {
            cascade: cascade.map(Box::new),
            vessels: vec![VesselRequirement::builder().name("work".to_owned()).crew(vec![agent("guide")]).build()],
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
        }),
        ..ConvoyStatus::default()
    };
    let launch =
        home.admit("root-one", ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("root".into()).build(), status).await;
    let engine = &home.engine.engine;
    let vessel = engine.vessels.request(&launch, "work", "host");
    let mut request = TerminalsFixture::agent(&vessel, "guide", "env");
    let TerminalLaunchSource::Agent { brief: launched, .. } = &mut request.source else { panic!("an agent session") };
    launched.content = brief.into();
    let session = engine.terminals.request(&request);
    engine.terminals.ready(&session, "guide-session", &Default::default());
    let receiver = flotilla_resources::crew_role_address("root", &launch, "work", "guide");
    (home, receiver)
}

/// Applies charter `revision` to project `root`.
async fn apply_revision(home: &EngineHome, revision: &str) {
    let projects = home.keyed::<Project>();
    let project = projects.get(NAMESPACE, "root").await.expect("project");
    projects.apply(NAMESPACE, declared_at(revision), project.spec).await.expect("revision");
}

/// One notification pass over what `home` holds, rendered by `renderer`.
async fn pass(home: &EngineHome, notices: &EngineCharterNotices, renderer: &dyn CharterBriefRenderer) -> Result<(), ResourceError> {
    let receivers = ReceiverReads { convoys: home.listed(), terminals: home.listed() };
    let receivers = MessageReceiverSnapshot::load(&receivers, NAMESPACE).await.expect("receivers");
    let projects = ReadResourceList { items: home.listed::<Project>().listed(NAMESPACE).await.expect("projects") };
    let sources = CascadeSources { projects: home.listed(), designations: home.keyed(), crew_defaults: home.listed() };
    reconcile_charter_notifications_with_receivers(notices, renderer, &sources, &receivers, &projects).await
}

fn notices(primitives: &Arc<MessagePrimitives>) -> EngineCharterNotices {
    EngineCharterNotices { primitives: Arc::clone(primitives), namespace: NAMESPACE.into() }
}

async fn notify(home: &EngineHome) {
    pass(home, &notices(home.messages.primitives()), &CharterProseRenderer).await.expect("charter pass");
}

/// Applies charter `revision` to project `root` and runs one notification pass on the engine.
async fn apply_and_notify(home: &EngineHome, revision: &str) {
    apply_revision(home, revision).await;
    notify(home).await;
}

/// The Message rows loaded and converted by a charter revision's pass, with `count` other
/// messages open to the role's holder and the previous revision's notice still open.
async fn read_by_a_charter_pass(count: usize) -> (u64, u64) {
    let (home, receiver) = guided(None, "guide").await;
    let primitives = home.messages.primitives();
    apply_and_notify(&home, "first").await;
    for index in 0..count {
        let other = intent("system:turn-rules", &receiver, MessageRelation::System, format!("other {index}"));
        primitives.admit(&format!("other-{index}"), &other).await.expect("another message");
    }
    apply_revision(&home, "second").await;
    let ((), reads) = measure(notify(&home)).await;
    reads.get("Message").map_or((0, 0), |counts| (counts.decoded, counts.converted))
}

// Behaviour: a second revision's notice supersedes the first, and a repeated pass admits nothing.
#[tokio::test(start_paused = true)]
async fn charter_revisions_coalesce_to_the_latest_notice() {
    let (home, receiver) = guided(None, "guide").await;
    let primitives = home.messages.primitives();
    apply_and_notify(&home, "first").await;
    apply_and_notify(&home, "second").await;
    notify(&home).await;
    let inbox = primitives.inbox_for(NAMESPACE, &receiver).await.expect("the guide's inbox");
    let open = primitives.open_in(&inbox).expect("open messages");
    assert_eq!(open.len(), 1, "only the latest notice is open");
    let latest = &open[0].1;
    assert!(flotilla_engine_messages::view::body_text(latest.spec().body.value()).contains("charter@second"));
    let first = latest.spec().supersedes.as_ref().expect("the latest supersedes the first");
    let dropped = primitives.message(&first.name).await.expect("load").expect("the first notice");
    assert!(matches!(dropped.state(), MessageState::Dropped { reason: DropReason::Superseded { .. }, .. }), "{:?}", dropped.state());
}

// Behaviour (ported from messaging's custom_charter_renderer_uses_structured_revision_and_does_not_lock_admission):
// structured revision evidence suppresses the initial revision; prose cannot suppress a changed
// revision. Rendering may admit unrelated input under the admission lock, and repeated passes do
// not call a custom renderer again even if it omits revision text.
#[tokio::test(start_paused = true)]
async fn custom_charter_renderer_uses_structured_revision_and_does_not_lock_admission() {
    struct Renderer {
        primitives: Arc<MessagePrimitives>,
        admission: Arc<tokio::sync::Mutex<()>>,
        calls: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl CharterBriefRenderer for Renderer {
        async fn render(&self, _: CharterBriefInput<'_>) -> Result<String, ResourceError> {
            let witness = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _admission = self.admission.lock().await;
            let independent = intent("system:turn-rules", "flotilla/observer", MessageRelation::System, "independent admission");
            self.primitives.admit(&format!("render-witness-{witness}"), &independent).await?;
            Ok("Custom template without revision marker".into())
        }
    }
    // The holder's brief was rendered from its convoy's frozen cascade, pinned at "initial", and
    // its prose names another revision.
    let initial = ResolvedCascade { charter_commit: Some("initial".into()), ..Default::default() };
    let (home, receiver) = guided(Some(initial), "User prose: Charter revision: `changed`").await;
    let primitives = home.messages.primitives();
    let notices = notices(primitives);
    let renderer = Renderer { primitives: Arc::clone(primitives), admission: notices.admission(), calls: Default::default() };
    for revision in ["initial", "changed", "changed"] {
        apply_revision(&home, revision).await;
        tokio::time::timeout(std::time::Duration::from_secs(2), pass(&home, &notices, &renderer))
            .await
            .expect("render does not hold admission lock")
            .expect("notification");
    }
    assert_eq!(renderer.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    let inbox = primitives.inbox_for(NAMESPACE, &receiver).await.expect("the guide's inbox");
    let notifications = primitives.inbox_messages(&inbox).expect("messages");
    assert_eq!(notifications.len(), 1);
    let spec = notifications[0].1.spec();
    assert!(flotilla_engine_messages::view::body_text(spec.body.value()).contains("Custom template without revision marker"));
    assert!(spec.references.iter().any(|reference| reference.subject && reference.revision == "changed"));
}

// Behaviour: a charter pass picks the notice it supersedes without converting the receiver's
// open messages; the scan loads them through the inbox's index, and nothing converts.
#[tokio::test(start_paused = true)]
async fn a_charter_pass_picks_its_predecessor_without_converting_open_messages() {
    let (five, sixty) = (read_by_a_charter_pass(5).await, read_by_a_charter_pass(60).await);
    assert_eq!(five.1, 0, "five other messages: {five:?}");
    assert_eq!(sixty.1, 0, "sixty other messages: {sixty:?}");
    assert_eq!(sixty.0 - five.0, 55, "the scan loads each open message once: {five:?} {sixty:?}");
}
