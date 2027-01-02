//! What holds an ended convoy (#3108 retirement): each dependent that names the convoy on its own
//! record holds it until its own writer releases it.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use flotilla_address::record_name;
use flotilla_engine_convoys::{
    convoy_records::EngineConvoyRecords,
    convoys::{Convoys, Retirement},
    holds::holds,
    retire, session_retire,
};
use flotilla_engine_convoys_testkit::EngineConvoysHome;
use flotilla_engine_messages::{
    awaiting::{AwaitingReplies, OpenAwaiting, STALL},
    outside::Conversation,
    sweep::OpenMessages,
    MessagePrimitives,
};
use flotilla_engine_messages_testkit::{designate_fleet, intent, EngineMessagesHome};
use flotilla_engine_store::stream::{Service, Watermark};
use flotilla_engine_store::{
    archive::{ArchiveKinds, Archiver, Prepared},
    views::Views,
    watch::EngineWatch,
    StoreLog,
};
use flotilla_log_testkit::{capture, Logs};
use flotilla_messaging::IntentExpectation;
use flotilla_provisioning::{
    engine::{
        access_deliveries::EngineAccessDeliveries, account::EngineAccounts, observations::EngineObservations, LifecycleHome, Lifecycles,
        Step,
    },
    stored::{
        self,
        checkout::{CheckoutKind, CheckoutRequest, Source},
        process::{ProcessKind, ProcessKindTag, ProcessRequest},
        Holder,
    },
};
use flotilla_provisioning_testkit::{
    checkouts::CheckoutFixture,
    environments::EnvironmentFixture,
    other_home::{replicate_home, replicate_home_tail},
    EngineFixture, EngineReads, OtherHome, TerminalsFixture, VesselsFixture,
};
use flotilla_resources::{
    access_delivery::access_key,
    account_access::{
        binding_name, requester_address, AccessName, AccountBindingSpec, AccountRecords, BindingState as OldBindingState, CredentialName,
        EpochEntry, PendingBinding, Selection,
    },
    address::{stored_change_request_address, subject_for},
    checkout_records::CheckoutHolder,
    convoy::{
        admission::AdmissionDocument,
        engine::{launch_address, seat_address},
    },
    convoy_records::ConvoyRecords,
    convoy_records::{ConvoyEnd, Ending, LaunchHolds},
    engine_records::KindRecords,
    environment_records::LaunchFacts,
    relaunches::left_unseen,
    terminal_session::TerminalBrief,
    vessel_records::{VesselLaunchRequest, VesselStep},
    vessel_resource_name,
    workflow_template::single_agent_workflow_spec,
    AccessDelivery, AccessDeliverySpec, ChangeRequest, ChangeRequestReviewObservation, ChangeRequestSpec, ChangeRequestStatus,
    CheckoutSpec, Clock, EnvironmentSpec, FreshCloneCheckoutSpec, HostDirectEnvironmentSpec, MessageRelation, Observation,
    ObservedChangeRequestState, RepositoryKey, StandingAdmission, SystemClock, WorkflowSnapshot,
};
use flotilla_schema::{read::EngineRead, Address, By, ChangeItem, Frozen, Identity, Kind, NewChange, Records, State, Timestamp};
use flotilla_schema_sqlite_testkit::{engine::resource, on_both_states, states::BothStates};
use flotilla_state_machines::{
    kinds::{stock, Catalog},
    machines::{
        agent_session::{AgentSession, AgentSessionLabel, AgentSessionRequest, EndReason},
        awaiting_reply::{Awaited, AwaitingReplySpec},
        convoy::{
            Abandon, AbandonCause, AdmissionBytes, AdmittedPromise, Authority, Convoy, ConvoyId, ConvoyLabel, ConvoyRequest, ConvoySpec,
            ConvoyState, Deliver, Keep, Link, LinkSource, Priority, Progress, PromiseId, PromiseSource, Reject, Seat, SeatName, Submit,
            VesselClass,
        },
        message::{DropReason, MessageRef, MessageState},
        vessel::{VesselKind, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Home, Ref, Resource, Transport,
};
use flotilla_store_testkit::{fixed_now, VirtualClock};

const HOME: &str = "home-a";
const NAMESPACE: &str = "flotilla";

fn project() -> Address {
    Address::project("fleet").expect("project")
}

fn operator() -> Address {
    project().child(flotilla_address::Kind::Role, "operator").expect("operator")
}

fn document() -> AdmissionDocument {
    let workflow = single_agent_workflow_spec();
    AdmissionDocument {
        workflow_snapshot: WorkflowSnapshot {
            cascade: None,
            exit: workflow.exit,
            turn_delivery: workflow.turn_delivery,
            vessels: workflow.vessels,
            stall_nudges: workflow.stall_nudges,
            supervision: workflow.supervision,
        },
        placement_decision: None,
        placement_policy: None,
        role: "fixer".into(),
        standing: None,
        naming: None,
        dispatching_principal_ref: None,
        continuation: None,
        inputs: BTreeMap::new(),
        repositories: Vec::new(),
        r#ref: None,
        adopted_checkout_refs: BTreeMap::new(),
        subjects: Vec::new(),
        instruction: None,
        workflow_template: None,
        placement_snapshot: None,
        vessel_placements: BTreeMap::new(),
        brief_artifacts: false,
        adopted_checkout: None,
        provenance: BTreeMap::new(),
    }
}

/// The pr promises a convoy is admitted with, by id, beside its decision ledger (id 0).
const PRS: [u32; 4] = [1, 2, 3, 4];

fn request(document: AdmissionDocument) -> ConvoyRequest {
    let promise = |label: String, kind: &str| AdmittedPromise {
        label,
        kind: kind.into(),
        target: project(),
        source: PromiseSource::Template,
        owner: SeatName::new("coder", ""),
    };
    let ledger = (PromiseId(0), promise("template/coder/decision-ledger".into(), "decision-ledger"));
    let prs = PRS.map(|id| (PromiseId(id), promise(format!("pr-{id}"), "pr")));
    ConvoyRequest {
        wanted: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "fix-it".into(),
        workflow_ref: Some("single".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(document.encode().expect("encode"))).expect("freeze")),
        project: project(),
        promises: [ledger].into_iter().chain(prs).collect(),
        duties: Default::default(),
        seats: vec![Seat {
            failed: None,
            retired: false,
            replacements: 0,
            role: "coder".into(),
            seat: Default::default(),
            parent: None,
            supervised_by: operator(),
        }],
        priority: Priority(1),
        kinds: Some(Catalog::resolve(&stock(), &[]).expect("stock").freeze(["decision-ledger", "pr"]).expect("freeze")),
        features: Default::default(),
    }
}

/// The clock the stores under test stamp by: stopped, since nothing here waits on time.
fn clock() -> Arc<VirtualClock> {
    Arc::new(VirtualClock::new(fixed_now()))
}

/// Admits `request` at `convoys`' home: the launch's name.
fn admit(convoys: &Convoys, request: ConvoyRequest, now: Timestamp) -> String {
    let reserved = convoys.reserve(&request.launch_of, now).expect("reserved");
    let rule = flotilla_engine_convoys::admitting::Uniqueness::of(&request);
    convoys.create_reserved(&reserved, request, rule, now).expect("admitted");
    reserved
}

struct Fixture {
    service: Arc<Service>,
    convoys: Arc<Convoys>,
    launch: String,
}

impl Fixture {
    fn new(dir: &tempfile::TempDir) -> Self {
        Self::admitted(dir, document())
    }

    /// A run of standing role `coder`, which adopted it: it keeps the name it was admitted under.
    fn standing(dir: &tempfile::TempDir) -> Self {
        Self::admitted(dir, Self::of_the_role())
    }

    /// The admission of a run of the role.
    fn of_the_role() -> AdmissionDocument {
        let standing = StandingAdmission::builder().project_ref("fleet".into()).role("coder".into()).build();
        AdmissionDocument { standing: Some(standing), ..document() }
    }

    fn admitted(dir: &tempfile::TempDir, document: AdmissionDocument) -> Self {
        let registry = stored::decided_registry().expect("registry");
        let service = Arc::new(Service::open(&dir.path().join("decided.sqlite"), HOME, registry).expect("store"));
        let convoys = Arc::new(Convoys::open(HOME, &service).expect("open"));
        convoys.world(|world| {
            world.projects.put(&Ref::new(project().as_str()), ());
            world.authority.put(&Ref::new("granted"), true);
        });
        let role = document.standing.as_ref().map_or_else(String::new, |standing| standing.role.clone());
        let launch = admit(&convoys, ConvoyRequest { role, ..request(document) }, Timestamp(1_000_000));
        Fixture { service, convoys, launch }
    }

    fn holds(&self) -> BTreeSet<String> {
        self.holds_of(&self.launch)
    }

    fn holds_of(&self, launch: &str) -> BTreeSet<String> {
        let registry = stored::decided_registry().expect("registry");
        let mut states = self.service.with_reader(|store| Ok(BothStates::of(store, &registry))).expect("the store reads");
        let mut answers = Vec::new();
        on_both_states!(&mut states, |_backend, read| {
            let convoy = read.get::<ConvoySpec>(launch, HOME).expect("the convoy reads").expect("launch");
            answers.push(holds(read, &convoy, &BTreeSet::new()).expect("holds"));
        });
        assert_eq!(answers[0], answers[1], "both states answer alike");
        answers.remove(0)
    }

    fn seat(&self) -> Address {
        seat_address(&project(), &self.launch, "coder").expect("seat")
    }

    fn link(&self, number: u64) -> Address {
        let change = stored_change_request_address("github.com", "flotilla-org/flotilla", number, &[]).expect("change request");
        let link = Link { subject: change.clone(), source: LinkSource::Claim, authority: Ref::new("granted") };
        self.convoys.apply("fix-it", link, Timestamp(3_000_000)).expect("linked");
        change
    }

    /// Submits change request `number` to pr promise `id`, as its owner does; returns its address.
    fn submit(&self, id: u32, number: u64) -> Address {
        let change = stored_change_request_address("github.com", "flotilla-org/flotilla", number, &[]).expect("change request");
        let durable = format!("{change}@durable");
        self.convoys.world(|world| world.durable.put(&Ref::new(durable.as_str()), true));
        let submit = Submit {
            promise: PromiseId(id),
            by: SeatName::new("coder", ""),
            address: change.clone(),
            revision: "c1".into(),
            durable: Ref::new(durable),
        };
        self.convoys.apply("fix-it", submit, Timestamp(3_000_000)).expect("submitted");
        change
    }

    /// Records `change` observed in `state`, as its source's observer writes it.
    async fn observe(&self, change: &Address, state: ObservedChangeRequestState) {
        let observations = EngineObservations::open(Arc::clone(&self.service), clock()).expect("observations");
        let subject = subject_for(change).expect("subject");
        let name = record_name(change).expect("record name");
        let spec = ChangeRequestSpec::builder()
            .service(subject.source.service)
            .scope(subject.source.scope)
            .number(subject.id.parse().expect("number"))
            .observing_authority("test".into())
            .build();
        let observed = KindRecords::<ChangeRequest>::apply(&observations, &name, None, &BTreeMap::new(), &BTreeMap::new(), &spec)
            .await
            .expect("observed");
        let status = ChangeRequestStatus {
            failing_checks: Vec::new(),
            title: Default::default(),
            author: Default::default(),
            review_decision: Default::default(),
            review_requested_from_owner: Default::default(),
            state: Observation::known(state, fixed_now()),
            head_sha: Default::default(),
            checks: Default::default(),
            review: ChangeRequestReviewObservation { actionable_at_head: Default::default() },
            mergeable: Default::default(),
        };
        KindRecords::<ChangeRequest>::set_status(&observations, &name, observed.version, &status).await.expect("observed status");
    }

    /// Opens crew member `role`'s binding at `opened_at` as admission does, and ends it when
    /// `closed`; returns its record name.
    async fn binding(&self, accounts: &EngineAccounts, role: &str, opened_at: Timestamp, closed: bool) -> String {
        let mut epochs = Records::new();
        epochs.append(1, EpochEntry { epoch: "1".into(), observed_at: opened_at }).expect("epoch");
        let requirement = AccessName("claude-subscription".into());
        let spec = AccountBindingSpec {
            requester: requester_address(Some("fleet"), &self.launch, role).expect("requester"),
            item: "claude-code".into(),
            requirement: requirement.clone(),
            credential: CredentialName("cred".into()),
            account: None,
            grants: BTreeMap::new(),
            selection: Selection::Pin { pinned_by: "test".into() },
            epochs,
            opened_at,
            state: State::new(OldBindingState::Open, opened_at),
        };
        let name = binding_name(&self.launch, role, &requirement);
        accounts.open(NAMESPACE, vec![PendingBinding { name, spec }]).await.expect("opened");
        let bindings = accounts.convoy_bindings(NAMESPACE, &self.launch, true).await.expect("bindings");
        let opened = bindings.into_iter().find(|binding| binding.spec.opened_at == opened_at).expect("the binding opened");
        if closed {
            let state = OldBindingState::Closed { reason: "rebind".into(), delivered_until: None };
            accounts.end(NAMESPACE, &opened, state, Timestamp(opened_at.0 + 1)).await.expect("closed");
        }
        opened.name
    }
}

// Behaviour: every dependent that names the convoy on its own record holds it while its writer has
// not released it, found through its own index, and each is named; a released one holds nothing.
#[tokio::test(start_paused = true)]
async fn each_unreleased_dependent_holds_the_convoy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    assert_eq!(fixture.holds(), BTreeSet::new(), "a convoy no dependent names is held by nothing");

    // Messages to a seat, admitted as the seat's sender's are: pending holds; one delivered and
    // settled does not.
    // The fleet the messages' delivery reads, declared in a store of its own.
    let definitions = EngineReads::open_in(HOME, NAMESPACE);
    designate_fleet(&definitions, NAMESPACE).await;
    let messages = EngineMessagesHome::over(Arc::clone(&fixture.service), NAMESPACE, &definitions);
    let receiver = format!("fleet/{}/work/coder", fixture.launch);
    assert_eq!(messages.primitives().inbox_for(NAMESPACE, &receiver).await.expect("inbox"), fixture.seat());
    for record in ["m-pending", "m-settled"] {
        let intent = intent("fleet/operator", &receiver, MessageRelation::Supervisor, "hello");
        messages.primitives().admit(record, &intent).await.expect("admitted");
    }
    messages.deliver_turn(&receiver, "m-settled", "session").await;

    // A stall about the seat.
    let awaiting = AwaitingReplies::open(HOME, &fixture.service).expect("awaiting");
    let stall = AwaitingReplySpec {
        message: MessageRef::new(format!("{}/message:m1", operator()), HOME),
        sender: fixture.seat(),
        recipient: operator(),
        subject: Some(fixture.seat()),
        kind: STALL.into(),
        awaited: Awaited::Reply,
        deadline: None,
        report: None,
        stall_reason: None,
        proposed_disposition: None,
    };
    assert!(awaiting.record(stall, Timestamp(2_000_000)).expect("stall recorded"));

    // Its pr promises: a Submitted one holds, as its change request is open; one never submitted,
    // one whose change request closed (back to Pending) and one kept at its merge do not.
    let [submitted, rejected, kept, _] = PRS;
    let open = fixture.submit(submitted, 1);
    fixture.submit(rejected, 2);
    fixture.convoys.apply("fix-it", Reject { promise: PromiseId(rejected) }, Timestamp(3_100_000)).expect("rejected");
    fixture.submit(kept, 3);
    fixture.convoys.apply("fix-it", Keep::Observed { promise: PromiseId(kept), submission: 1 }, Timestamp(3_100_000)).expect("kept");
    // A change request linked with no promise holds nothing, open or with no record.
    let linked = fixture.link(5);
    fixture.observe(&linked, ObservedChangeRequestState::Open).await;
    fixture.link(6);

    // Checkouts it holds: a live one holds, a released one does not.
    let checkouts = LifecycleHome::new(HOME, Home::with_log(HOME, StoreLog::new(fixture.service.store())).expect("home"));
    let held: Arc<dyn Lifecycles<CheckoutKind>> = Arc::new(checkouts);
    let live = held.request("ck-live", fixture.checkout_request("ck-live"), Timestamp(2_000_000)).expect("requested").name().to_owned();
    let released = held.request("ck-done", fixture.checkout_request("ck-done"), Timestamp(2_000_000)).expect("requested").name().to_owned();
    held.step(&released, &Step::Released, Timestamp(2_500_000)).expect("released");

    // A vessel of its work.
    let work = &document().workflow_snapshot.vessels[0].name;
    let vessels: Arc<dyn Lifecycles<VesselKind>> =
        Arc::new(LifecycleHome::new(HOME, Home::with_log(HOME, StoreLog::new(fixture.service.store())).expect("home")));
    let lease = Lease {
        request: Request {
            convoy: ConvoyId::new(&fixture.launch, HOME),
            class: VesselClass::new("standard"),
            shape: BTreeMap::new(),
            priority: Priority(1),
        },
        host: Host::new("host-a"),
    };
    let launch_of = vessel_resource_name(flotilla_resources::convoy::launch_of(&fixture.launch), work);
    let vessel = vessels.request(&launch_of, VesselSpec::of(launch_of.clone(), lease), Timestamp(2_000_000)).expect("vessel");

    // Access delivered to its crew member.
    let delivery = AccessDeliverySpec {
        access: access_key("fleet", &fixture.launch, work, "coder").into(),
        place: "env".into(),
        harness: "claude-code".into(),
        home: "/home/coder".into(),
        needs: BTreeMap::new(),
        retry: None,
    };
    let deliveries = EngineAccessDeliveries::open(Arc::clone(&fixture.service), clock()).expect("deliveries");
    KindRecords::<AccessDelivery>::apply(&deliveries, "access-1", None, &BTreeMap::new(), &BTreeMap::new(), &delivery)
        .await
        .expect("delivered");

    // Account bindings of its crew: open holds, closed does not.
    let accounts = EngineAccounts::open(Arc::clone(&fixture.service), clock()).expect("accounts");
    fixture.binding(&accounts, "coder", Timestamp(2_000_000), true).await;
    let binding = fixture.binding(&accounts, "coder", Timestamp(2_100_000), false).await;

    let expected: BTreeSet<String> = [
        format!("message:{}/message:m-pending", fixture.seat()),
        format!("awaiting-reply:{}", fixture.service.with_store(first_awaiting).expect("stall")),
        format!("change-request:{open}"),
        format!("checkout:{live}"),
        format!("vessel:{}", vessel.name()),
        "access-delivery:access-1".to_owned(),
        format!("account-binding:{binding}"),
    ]
    .into();
    assert_eq!(fixture.holds(), expected);
}

// Behaviour: the environment held for a convoy's vessel is at that vessel's home. Each home numbers
// its own launches, so another home's vessel may have the same name: its environment holds nothing here.
#[tokio::test(start_paused = true)]
async fn an_environment_of_a_namesake_vessel_at_another_home_holds_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let work = &document().workflow_snapshot.vessels[0].name;
    let vessel = VesselsFixture::over_service(&fixture.service).request(&fixture.launch, work, "host-a");
    let spec = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host-a".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    };
    let there = OtherHome::open("home-b");
    EnvironmentFixture::over("home-b", there.service().store()).request("env-there", &spec, Some(&vessel));
    replicate_home_tail(there.service(), "home-b", &fixture.service);
    assert_eq!(fixture.holds(), BTreeSet::from([format!("vessel:{vessel}")]));

    EnvironmentFixture::over(HOME, fixture.service.store()).request("env-here", &spec, Some(&vessel));
    assert_eq!(fixture.holds(), BTreeSet::from([format!("vessel:{vessel}"), "environment:env-here".to_owned()]));
}

// Behaviour: a checkout is at the home of the host its work runs on, which need not be its convoy's,
// so the home that tells two homes' convoys of one name apart is the convoy's, stored on the
// checkout. One an earlier build stored with none may be either's, and holds.
#[tokio::test(start_paused = true)]
async fn a_checkout_held_for_a_namesake_convoy_at_another_home_holds_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let there = OtherHome::open("home-b");
    let at = |home: &str, service: &Arc<Service>, name: &str, convoy_home: Option<&str>| {
        let checkouts = LifecycleHome::new(home, Home::with_log(home, StoreLog::new(service.store())).expect("home"));
        let held: Arc<dyn Lifecycles<CheckoutKind>> = Arc::new(checkouts);
        let request = CheckoutRequest { convoy_home: convoy_home.map(Into::into), ..fixture.checkout_request(name) };
        held.request(name, request, Timestamp(2_000_000)).expect("requested").name().to_owned()
    };
    at(HOME, &fixture.service, "theirs-here", Some("home-b"));
    at("home-b", there.service(), "theirs-there", Some("home-b"));
    let placed = at("home-b", there.service(), "ours-there", Some(HOME));
    let unknown = at("home-b", there.service(), "unknown", None);
    replicate_home_tail(there.service(), "home-b", &fixture.service);
    assert_eq!(fixture.holds(), BTreeSet::from([format!("checkout:{placed}"), format!("checkout:{unknown}")]));
}

impl Fixture {
    fn checkouts(&self) -> Arc<dyn Lifecycles<CheckoutKind>> {
        Arc::new(LifecycleHome::new(HOME, Home::with_log(HOME, StoreLog::new(self.service.store())).expect("home")))
    }

    fn checkout_request(&self, name: &str) -> CheckoutRequest {
        CheckoutRequest {
            launch_of: name.into(),
            launch: 0,
            repository: "repo".into(),
            environment: flotilla_schema::Ref::new("env".to_owned(), HOME),
            branch: "feature".into(),
            base: None,
            path: "/w".into(),
            source: Source::Worktree,
            clone: Some(flotilla_schema::Ref::new("clone", HOME)),
            holder: Some(Holder::convoy(&self.launch)),
            convoy_home: Some(HOME.into()),
        }
    }

    /// A worktree checkout held by the convoy.
    fn checkout(&self, checkouts: &Arc<dyn Lifecycles<CheckoutKind>>, name: &str) -> String {
        let request = self.checkout_request(name);
        checkouts.request(name, request, Timestamp(2_000_000)).expect("requested").name().to_owned()
    }

    fn abandon(&self) {
        let abandon = Abandon { cause: AbandonCause::Operator, reason: "stopped".into(), authority: Ref::new("granted") };
        self.convoys.apply("fix-it", abandon, Timestamp(4_000_000)).expect("abandoned");
    }

    fn label(&self) -> ConvoyLabel {
        self.convoys.launch(&self.launch).expect("the log reads").expect("launch").label()
    }
}

// Behaviour: a checkout an earlier build stored at this home says by its creation whose it is, though
// not in its record: an ended convoy waits for its own, and not for another home's namesake's.
#[tokio::test]
async fn an_ended_convoy_waits_for_its_own_checkout_of_an_earlier_build_and_not_a_namesakes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let checkouts = CheckoutFixture::over(HOME, fixture.service.store());
    let earlier = |name: &str, home: &str| {
        let convoy = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: fixture.launch.clone(), home: home.into() };
        checkouts.inputs.stage(name, vec![ChangeItem::new(convoy, Some("1".into()))]);
        let request = CheckoutRequest { convoy_home: None, ..fixture.checkout_request(name) };
        checkouts.lifecycles.request(name, request, Timestamp(2_000_000)).expect("requested").name().to_owned()
    };
    let (ours, _theirs) = (earlier("ours", HOME), earlier("theirs", "home-b"));
    let records =
        EngineConvoyRecords::new(HOME, Arc::clone(&fixture.service), Arc::default(), OpenAwaiting::open(&fixture.service).expect("open"))
            .expect("records");
    fixture.abandon();
    let held = BTreeSet::from([format!("checkout:{ours}")]);
    assert_eq!(records.holds(&fixture.launch, None), Ok(Some(LaunchHolds::Ended(held.clone()))));
    assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(5_000_000)), Ok(Retirement::Held(held)));
    checkouts.lifecycles.step(&ours, &Step::Released, Timestamp(6_000_000)).expect("released");
    assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(7_000_000)), Ok(Retirement::Retired));
}

// Behaviour: what a crew left in a vessel lost here is kept for its own convoy. Where this home holds a
// namesake, neither that one's end nor the namesake's next vessel, which bears the name of this one's
// next, says that the crew is done with it.
#[tokio::test]
async fn a_lost_vessel_is_kept_for_its_own_convoy_and_not_a_namesake() {
    let [ours, there] = [HOME, "home-b"].map(OtherHome::open);
    let [here, theirs] = [&ours, &there].map(|home| EngineFixture::over_service(home.service()));
    let convoy = here.checkouts.open_convoy("fix-it");
    assert_eq!(theirs.checkouts.open_convoy("fix-it"), convoy, "both homes name it alike");
    there.replicate_to(ours.service());

    let surface = EngineReads::open_in("surface", NAMESPACE);
    let home = EngineConvoysHome::over(ours.service(), NAMESPACE, &surface.reads, clock(), here.reads());
    let spec = EnvironmentSpec {
        host_direct: Some(HostDirectEnvironmentSpec { host_ref: "host-a".into(), repo_default_dir: "/work".into() }),
        ..EnvironmentSpec::default()
    };
    // Home-b's convoy, its vessel on a host of this home.
    let asked = VesselLaunchRequest {
        convoy: convoy.clone(),
        convoy_home: "home-b".into(),
        work: "work".into(),
        host: "host-a".into(),
        realisation: None,
        cap: None,
        units: Default::default(),
    };
    let vessel = here.vessels.request_for(&asked);
    here.environments.put_ready("env-lost", &spec, Some(&vessel), "box", LaunchFacts::default());
    here.vessels.ready(&vessel, "env-lost");
    here.terminals.request(&TerminalsFixture::agent(&vessel, "coder", "env-lost"));
    let checkout = CheckoutSpec::FreshClone(FreshCloneCheckoutSpec {
        source_clone_ref: None,
        repo_ref: RepositoryKey("fleet".into()),
        env_ref: "env-lost".into(),
        r#ref: "work".into(),
        base_ref: None,
        target_path: "/work/fleet".into(),
        url: "https://forge.example/fleet.git".into(),
    });
    here.checkouts.put_ready("clone", &checkout, Some(&CheckoutHolder::convoy(convoy, "home-b")));
    here.environments.lose("env-lost", "stopped");
    here.vessels.step(&vessel, VesselStep::Lost { reason: "stopped".into() });
    let unseen = || left_unseen(home.reads().as_ref(), "env-lost").expect("read").expect("left");
    let left = || Some(unseen().checkouts[0].over);
    let abandoned = || unseen().abandoned();
    assert_eq!(left(), Some(false), "its crew may go on yet");

    here.checkouts.abandon_convoy("fix-it", "not needed");
    assert_eq!(left(), Some(false), "the namesake ended, not its own convoy");

    let next = here.vessels.request_for(&asked);
    assert_ne!(next, vessel);
    theirs.environments.put_ready("env-theirs", &spec, Some(&next), "their-box", LaunchFacts::default());
    there.replicate_to(ours.service());
    assert_eq!(left(), Some(false), "the namesake's vessel runs, not its own crew's next");
    assert!(!abandoned(), "nothing starts or stops it yet");

    here.environments.put_ready("env-next", &spec, Some(&next), "next-box", LaunchFacts::default());
    here.vessels.ready(&next, "env-next");
    let went_on = unseen();
    assert_eq!(went_on.went_on.as_ref().map(|vessel| vessel.convoy_home.as_str()), Some("home-b"));
    assert!(went_on.abandoned(), "its own crew went on");
    assert!(went_on.told_in(home.reads().as_ref()).expect("read").is_none(), "its name finds this home's namesake: a person is told");

    theirs.checkouts.abandon_convoy("fix-it", "not needed");
    there.replicate_to(ours.service());
    assert_eq!(left(), Some(true), "its own convoy ended");
}

// Behaviour: an open convoy does not retire; an ended one waits for its holds, then retires, and
// reads as absent to its readers.
#[tokio::test]
async fn an_ended_convoy_retires_once_its_holds_release() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let checkouts = fixture.checkouts();
    let checkout = fixture.checkout(&checkouts, "ck");
    let records =
        EngineConvoyRecords::new(HOME, Arc::clone(&fixture.service), Arc::default(), OpenAwaiting::open(&fixture.service).expect("open"))
            .expect("records");

    assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(3_000_000)), Ok(Retirement::NotEnded));
    fixture.abandon();
    assert_eq!(
        fixture.convoys.retire(&fixture.launch, Timestamp(5_000_000)),
        Ok(Retirement::Held([format!("checkout:{checkout}")].into()))
    );
    assert_eq!(fixture.label(), ConvoyLabel::Abandoned);
    flotilla_engine_store::views::Views::of(&fixture.service.store()).expect("views").caught_up().await;
    assert!(records.get(&fixture.launch, None).expect("read").is_some(), "an ended, held convoy still reads");

    checkouts.step(&checkout, &Step::Released, Timestamp(6_000_000)).expect("released");
    assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(7_000_000)), Ok(Retirement::Retired));
    assert_eq!(fixture.label(), ConvoyLabel::Retired);
    // Read by name, a retired convoy still says how and when it ended, from its end's log entry;
    // a listing leaves it out.
    flotilla_engine_store::views::Views::of(&fixture.service.store()).expect("views").caught_up().await;
    let retired = records.get(&fixture.launch, None).expect("read").expect("a retired convoy reads by name");
    let abandoned_at = Timestamp(4_000_000).to_datetime().expect("a time");
    assert_eq!(retired.ended, Some(Ending::Held(ConvoyEnd::Abandoned { reason: "stopped".into() }, abandoned_at)));
    assert!(retired.retired);
    assert_eq!(records.at(HOME).expect("listing").records.len(), 0);
}

// Behaviour: the convoy's home retires it on its own when its last hold releases, woken by the
// release's write; nothing is called and nothing polls.
#[tokio::test(start_paused = true)]
async fn the_home_retires_a_convoy_when_its_last_hold_releases() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let checkouts = fixture.checkouts();
    let checkout = fixture.checkout(&checkouts, "ck");
    fixture.abandon();
    let mut convoy_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<Convoy> as Kind>::CODE]).expect("watch");
    // It starts by trying the ended convoy, which its checkout holds.
    let follower = retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");
    assert_eq!(fixture.label(), ConvoyLabel::Abandoned);

    checkouts.step(&checkout, &Step::Released, Timestamp(6_000_000)).expect("released");
    let retired = async {
        while fixture.label() != ConvoyLabel::Retired {
            convoy_writes.woken().await;
            convoy_writes.take();
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired once its checkout released");
    follower.abort();
}

// Behaviour: a convoy that ends just before the store is told to rescan its log (another home newly
// held here, as replication's first round with a peer does) still retires at once. The rescan
// restarts the home's follower past the end's entry, so the end is found by the rescan, not by
// the entry.
#[tokio::test(start_paused = true)]
async fn a_convoy_ended_behind_a_rescan_still_retires() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let mut convoy_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<Convoy> as Kind>::CODE]).expect("watch");
    let follower = retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");
    // Both commits land before the follower is first polled, so its next pass is the rescan.
    fixture.abandon();
    fixture
        .service
        .with_store(|store| {
            let mut write = store.write()?;
            write.advance_watermark("home-b", Watermark::ZERO)?;
            write.commit()
        })
        .expect("another home held here");
    let retired = async {
        while fixture.label() != ConvoyLabel::Retired {
            convoy_writes.woken().await;
            convoy_writes.take();
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired though a rescan passed over its end");
    follower.abort();
}

// Behaviour (#3108 d8): a convoy that delivered at its change request's merge retires when its
// checkout releases later, though the observer collected the change request's record in between:
// the pr promise its merge kept holds nothing, and the record is not read.
#[tokio::test(start_paused = true)]
async fn a_convoy_retires_after_its_merge_once_its_change_request_record_is_collected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let checkouts = fixture.checkouts();
    let checkout = fixture.checkout(&checkouts, "ck");
    let change = fixture.submit(PRS[0], 7);
    assert!(fixture.holds().contains(&format!("change-request:{change}")), "an open change request holds it");

    fixture.observe(&change, ObservedChangeRequestState::Merged).await;
    fixture.convoys.apply("fix-it", Keep::Observed { promise: PromiseId(PRS[0]), submission: 1 }, Timestamp(3_100_000)).expect("kept");
    for id in [0, PRS[1], PRS[2], PRS[3]] {
        let verdict = Keep::Verdict {
            promise: PromiseId(id),
            by: SeatName::new("operator", ""),
            authority: Authority::Operator,
            reason: "done".into(),
        };
        fixture.convoys.apply("fix-it", verdict, Timestamp(3_100_000)).expect("kept by verdict");
    }
    fixture.convoys.apply("fix-it", Deliver { disposition: "merged".into(), uncovered: None }, Timestamp(3_200_000)).expect("delivered");
    let observations = EngineObservations::open(Arc::clone(&fixture.service), clock()).expect("observations");
    let name = record_name(&change).expect("record name");
    KindRecords::<ChangeRequest>::delete(&observations, &name).await.expect("collected");
    assert_eq!(fixture.holds(), BTreeSet::from([format!("checkout:{checkout}")]));

    let mut convoy_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<Convoy> as Kind>::CODE]).expect("watch");
    let follower = retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");
    assert_eq!(fixture.label(), ConvoyLabel::Delivered);
    checkouts.step(&checkout, &Step::Released, Timestamp(6_000_000)).expect("released");
    let retired = async {
        while fixture.label() != ConvoyLabel::Retired {
            convoy_writes.woken().await;
            convoy_writes.take();
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired once its checkout released");
    follower.abort();
}

// Behaviour (#3108 ruling 1): an abandoned convoy's Submitted pr promise holds it while its PR is
// open. The world still resolves the promise once the convoy ended, a close rejecting it and a
// merge keeping it with the convoy left Abandoned, and the convoy's home then retires it.
#[tokio::test(start_paused = true)]
async fn an_abandoned_convoys_submitted_pr_holds_it_until_the_pr_closes_or_merges() {
    for (state, resolved) in [(ObservedChangeRequestState::Closed, Progress::Pending), (ObservedChangeRequestState::Merged, Progress::Kept)]
    {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = Fixture::new(&dir);
        let change = fixture.submit(PRS[0], 7);
        fixture.abandon();
        let mut convoy_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<Convoy> as Kind>::CODE]).expect("watch");
        let follower = retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");
        assert_eq!(fixture.holds(), BTreeSet::from([format!("change-request:{change}")]), "{state:?}");
        assert_eq!(fixture.label(), ConvoyLabel::Abandoned);

        fixture.observe(&change, state).await;
        let promise = PromiseId(PRS[0]);
        let applied = match state {
            ObservedChangeRequestState::Closed => fixture.convoys.apply("fix-it", Reject { promise }, Timestamp(5_000_000)),
            _ => fixture.convoys.apply("fix-it", Keep::Observed { promise, submission: 1 }, Timestamp(5_000_000)),
        };
        applied.expect("the world resolves the abandoned convoy's submission");
        let retired = async {
            while fixture.label() != ConvoyLabel::Retired {
                convoy_writes.woken().await;
                convoy_writes.take();
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired once its PR resolved");
        let launch = fixture.convoys.launch(&fixture.launch).expect("the log reads").expect("launch");
        assert_eq!(launch.spec().promise(promise).expect("pr promise").1.progress.value, resolved, "{state:?}");
        follower.abort();
    }
}

// Behaviour (#3108 ruling 2): a convoy's end withdraws every message still open to its own seats,
// pending or handed and awaiting a reply the ended seat cannot give, on its launch's authority, so
// they stop holding it; a message to anyone else stays pending. A message to a seat admitted after
// the end is admitted, and the next sweep withdraws it.
#[tokio::test(start_paused = true)]
async fn a_convoys_end_withdraws_the_messages_pending_to_its_seats() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    // The fleet the messages' delivery reads, declared in a store of its own.
    let definitions = EngineReads::open_in(HOME, NAMESPACE);
    designate_fleet(&definitions, NAMESPACE).await;
    let messages = EngineMessagesHome::over(Arc::clone(&fixture.service), NAMESPACE, &definitions);
    let primitives = messages.primitives();
    let seat = format!("fleet/{}/work/coder", fixture.launch);
    let admit = |record: &'static str, sender: String, receiver: String| async move {
        let intent = intent(&sender, &receiver, MessageRelation::Supervisor, "hello");
        primitives.admit(record, &intent).await.expect("admitted");
    };
    let state = |inbox: Address, record: &'static str| async move {
        let (id, _) = primitives.locate_in(&inbox, record).expect("locate").expect("the message");
        primitives.inbox().get_async(&id).await.expect("read").expect("the message").state().clone()
    };
    let operator_inbox = primitives.inbox_for(NAMESPACE, "fleet/operator").await.expect("inbox");
    admit("m-seat", "fleet/operator".into(), seat.clone()).await;
    admit("m-operator", seat.clone(), "fleet/operator".into()).await;
    let mut asks = intent("fleet/operator", &seat, MessageRelation::Supervisor, "answer me");
    asks.expectation = IntentExpectation::Reply;
    primitives.admit("m-handed", &asks).await.expect("admitted");
    messages.deliver_turn(&seat, "m-handed", "session-coder").await;
    assert!(matches!(state(fixture.seat(), "m-handed").await, MessageState::Awaiting { .. }));
    let mut open = OpenMessages::default();
    assert_eq!(sweep(primitives, &mut open).await, 0, "an open convoy's seat keeps its messages");

    fixture.abandon();
    assert_eq!(sweep(primitives, &mut open).await, 2);
    let ended = launch_address(&project(), &fixture.launch).expect("launch address");
    let withdrawn = DropReason::Withdrawn { by: ended.clone(), authority: ended };
    assert!(matches!(state(fixture.seat(), "m-seat").await, MessageState::Dropped { reason, .. } if reason == withdrawn));
    assert!(matches!(state(fixture.seat(), "m-handed").await, MessageState::Dropped { reason, .. } if reason == withdrawn));
    assert_eq!(state(operator_inbox, "m-operator").await, MessageState::Pending, "a message to a person is left");
    assert!(!fixture.holds().iter().any(|hold| hold.starts_with("message:")), "{:?}", fixture.holds());

    // Admission reads no convoy: a message to the ended seat is admitted, then withdrawn.
    admit("m-late", "fleet/operator".into(), seat.clone()).await;
    assert_eq!(sweep(primitives, &mut open).await, 1);
    assert!(matches!(state(fixture.seat(), "m-late").await, MessageState::Dropped { reason, .. } if reason == withdrawn));
}

// Behaviour: an ended session is kept while a message it received looks pending at the home that
// stores it. That home, which has not heard of the receipt, drops the message as superseded, naming no
// receiver: the session retires, woken by that write.
#[tokio::test(start_paused = true)]
async fn a_session_retires_once_another_home_drops_the_message_it_received() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::new(&dir);
    let definitions = EngineReads::open_in("home-b", NAMESPACE);
    designate_fleet(&definitions, NAMESPACE).await;
    let there = EngineMessagesHome::open("home-b", NAMESPACE, &definitions);
    let here = EngineMessagesHome::over(Arc::clone(&fixture.service), NAMESPACE, &definitions);
    let seat = format!("fleet/{}/work/coder", fixture.launch);
    there.primitives().admit("m", &intent("fleet/operator", &seat, MessageRelation::Supervisor, "hello")).await.expect("admitted");
    let (id, _) = there.primitives().locate_in(&fixture.seat(), "m").expect("locate").expect("the message");
    replicate_home(there.service(), "home-b", &fixture.service);

    let convoy = flotilla_schema::Ref::new(fixture.launch.as_str(), HOME);
    let request = AgentSessionRequest { convoy, role: "coder".into(), vessel: None };
    let session = here.primitives().register("coder#1", request, Timestamp(0)).await.expect("session");
    here.primitives().receive(&session, &MessageRef::new(id.as_str(), "home-b"), Transport::Turn).await.expect("received");
    let sessions = here.primitives().sessions();
    sessions.end("coder#1", EndReason::Completed, Timestamp(1)).expect("ended");
    let label = || sessions.get("coder#1").expect("read").expect("the session").label();
    let mut session_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<AgentSession> as Kind>::CODE]).expect("watch");
    let (_fleet, unknown) = tokio::sync::watch::channel(None);
    let follower = session_retire::follow(Arc::clone(sessions), Arc::clone(&fixture.service), clock(), unknown).expect("follow");
    assert_eq!(label(), AgentSessionLabel::Ended, "held by the message");

    there.primitives().admit("newer", &intent("fleet/operator", &seat, MessageRelation::Supervisor, "instead")).await.expect("admitted");
    let (newer, _) = there.primitives().locate_in(&fixture.seat(), "newer").expect("locate").expect("the message");
    there.primitives().supersede(&id, &newer, false).await;
    replicate_home_tail(there.service(), "home-b", &fixture.service);
    let retired = async {
        while label() != AgentSessionLabel::Retired {
            session_writes.woken().await;
            session_writes.take();
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired once the message dropped");
    follower.abort();
}

/// The archive's two writes over `service`: its delete of retired resource `name` of kind `K`, and the
/// expunge that follows it.
struct Archive<'s> {
    service: &'s Service,
    archiver: Archiver,
    identity: Identity,
}

impl<'s> Archive<'s> {
    fn of<K: Kind>(service: &'s Service, name: &str) -> Self {
        let archiver = Archiver::new(HOME, ArchiveKinds::new().with::<Convoy>().with::<AgentSession>());
        Self { service, archiver, identity: Identity { kind: K::CODE, name: name.to_owned(), home: HOME.to_owned() } }
    }

    fn delete(&mut self) {
        let Self { service, archiver, identity } = self;
        let deleted = service.with_store(|store| {
            archiver.refresh(store).expect("refresh");
            let Prepared::Ready { version, .. } = archiver.prepare(store, identity).expect("prepare") else {
                panic!("{identity:?} is not at its end")
            };
            archiver.delete(store, identity, version, Timestamp(8_000_000)).expect("delete");
            Ok(())
        });
        deleted.expect("the store opens");
    }

    fn expunge(&mut self) {
        let Self { service, archiver, identity } = self;
        let expunged = service.with_store(|store| Ok(archiver.expunge(store, identity, Timestamp(9_000_000)).expect("expunge")));
        assert!(expunged.expect("the store opens"));
    }
}

/// Lets a follower take what `service`'s views hold and finish what that wakes. The clock is paused, so
/// the sleep ends only once every task and blocking call is done.
async fn settled(service: &Service) {
    Views::of(&service.store()).expect("views").caught_up().await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
}

/// Each try of `name` that `logs` tells.
fn tries(logs: &Logs, name: &str) -> Vec<String> {
    logs.lines().into_iter().filter(|line| line.contains("trying ended") && line.contains(name)).collect()
}

/// Writes and deletes an access delivery that names no convoy here: a dependent gone without a trace, as
/// a follower sees it, for which it tries every convoy it holds.
async fn delete_a_dependent(service: &Arc<Service>) {
    let deliveries = EngineAccessDeliveries::open(Arc::clone(service), clock()).expect("deliveries");
    let delivery = AccessDeliverySpec {
        access: access_key("fleet", "other#1", "work", "coder").into(),
        place: "env".into(),
        harness: "claude-code".into(),
        home: "/home/coder".into(),
        needs: BTreeMap::new(),
        retry: None,
    };
    let (none, noted) = (BTreeMap::new(), BTreeMap::new());
    KindRecords::<AccessDelivery>::apply(&deliveries, "access-other", None, &none, &noted, &delivery).await.expect("delivered");
    settled(service).await;
    KindRecords::<AccessDelivery>::delete(&deliveries, "access-other").await.expect("deleted");
    settled(service).await;
}

// Behaviour (#4691): a convoy the archive removed is forgotten at its removal, by a follower that held
// it and saw it retire and by one that started between the archive's delete and its expunge. Neither
// write is complained of, and a dependent deleted outright, which tries every held convoy, does not
// try it.
#[tokio::test(start_paused = true)]
async fn a_convoy_the_archive_removed_is_not_tried_again() {
    for starts_after_the_delete in [false, true] {
        let (dispatch, logs) = capture(tracing::Level::DEBUG);
        let _logged = tracing::dispatcher::set_default(&dispatch);
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = Fixture::new(&dir);
        let checkouts = fixture.checkouts();
        let checkout = fixture.checkout(&checkouts, "ck");
        fixture.abandon();
        let follow = || retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");
        let release = || checkouts.step(&checkout, &Step::Released, Timestamp(6_000_000)).expect("released");
        let mut archive = Archive::of::<Resource<Convoy>>(&fixture.service, &fixture.launch);
        let follower = if starts_after_the_delete {
            release();
            assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(7_000_000)), Ok(Retirement::Retired));
            archive.delete();
            settled(&fixture.service).await;
            follow()
        } else {
            let follower = follow();
            delete_a_dependent(&fixture.service).await;
            assert_eq!(tries(&logs, &fixture.launch).len(), 1, "a held convoy is tried as a dependent goes: {}", logs.text());
            release();
            settled(&fixture.service).await;
            assert_eq!(fixture.label(), ConvoyLabel::Retired);
            follower
        };
        if !starts_after_the_delete {
            archive.delete();
            settled(&fixture.service).await;
        }
        archive.expunge();
        settled(&fixture.service).await;
        assert!(!logs.text().contains("could not be retired"), "{}", logs.text());
        let before = tries(&logs, &fixture.launch);
        delete_a_dependent(&fixture.service).await;
        assert_eq!(tries(&logs, &fixture.launch), before, "started after the delete: {starts_after_the_delete}");
        assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(9_500_000)), Ok(Retirement::Gone));
        follower.abort();
    }
}

// Behaviour (#4691): once the archive removed its convoy, an ended session's seat holds it no longer and
// its teardown still does: it retires when its process is released, whether the follower saw the convoy
// go or started after.
#[tokio::test(start_paused = true)]
async fn a_session_whose_convoy_the_archive_removed_retires() {
    for starts_after_the_delete in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = Fixture::new(&dir);
        let definitions = EngineReads::open_in(HOME, NAMESPACE);
        designate_fleet(&definitions, NAMESPACE).await;
        let messages = EngineMessagesHome::over(Arc::clone(&fixture.service), NAMESPACE, &definitions);
        let convoy = flotilla_schema::Ref::new(fixture.launch.as_str(), HOME);
        let request = AgentSessionRequest { convoy, role: "coder".into(), vessel: None };
        let processes: Arc<dyn Lifecycles<ProcessKind>> =
            Arc::new(LifecycleHome::new(HOME, Home::with_log(HOME, StoreLog::new(fixture.service.store())).expect("home")));
        let session = processes.request("feeder", feeder(), Timestamp(0)).expect("requested").name().to_owned();
        messages.primitives().register(&session, request, Timestamp(0)).await.expect("session");
        let sessions = messages.primitives().sessions();
        sessions.end(&session, EndReason::Completed, Timestamp(1)).expect("ended");
        // It awaits a reply no one will give its seat any more, which held it past its convoy's end.
        let awaited = AwaitingReplySpec {
            message: MessageRef::new(format!("{}/message:m1", operator()), HOME),
            sender: fixture.seat(),
            recipient: operator(),
            subject: None,
            kind: "reply".into(),
            awaited: Awaited::Reply,
            deadline: None,
            report: None,
            stall_reason: None,
            proposed_disposition: None,
        };
        assert!(AwaitingReplies::open(HOME, &fixture.service).expect("awaiting").record(awaited, Timestamp(2_000_000)).expect("recorded"));
        fixture.abandon();
        assert_eq!(fixture.convoys.retire(&fixture.launch, Timestamp(5_000_000)), Ok(Retirement::Retired));
        let label = || sessions.get(&session).expect("read").expect("the session").label();
        let (_fleet, unknown) = tokio::sync::watch::channel(None);
        let follow = || {
            let (sessions, service) = (Arc::clone(sessions), Arc::clone(&fixture.service));
            session_retire::follow(sessions, service, clock(), unknown.clone()).expect("follow")
        };
        let mut archive = Archive::of::<Resource<Convoy>>(&fixture.service, &fixture.launch);
        let follower = if starts_after_the_delete {
            archive.delete();
            follow()
        } else {
            let follower = follow();
            settled(&fixture.service).await;
            archive.delete();
            follower
        };
        settled(&fixture.service).await;
        assert_eq!(label(), AgentSessionLabel::Ended, "held by its process");
        processes.step(&session, &Step::Released, Timestamp(8_500_000)).expect("released");
        settled(&fixture.service).await;
        assert_eq!(label(), AgentSessionLabel::Retired, "started after the delete: {starts_after_the_delete}");
        follower.abort();
    }
}

// Behaviour (#6205): a disconnected session flotilla did not start is held while it awaits a reply, and
// ends once the message it awaits an answer to is withdrawn, or the wait expires.
#[tokio::test(start_paused = true)]
async fn a_session_that_awaits_a_reply_is_held_until_the_wait_is_over() {
    for expires in [false, true] {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = Fixture::new(&dir);
        let definitions = EngineReads::open_in(HOME, NAMESPACE);
        designate_fleet(&definitions, NAMESPACE).await;
        let messages = EngineMessagesHome::over(Arc::clone(&fixture.service), NAMESPACE, &definitions);
        let conversation = Conversation { harness: "claude".into(), id: "thread".into() };
        let connection = messages.primitives().connect_outside(conversation, None).await.expect("connected");
        let sender = connection.address.clone();
        let now = || Timestamp::from_datetime(&SystemClock.now());
        let deadline = now().saturating_add(3_600_000_000);
        let message = MessageRef::new(format!("{}/message:m1", operator()), HOME);
        let awaited = AwaitingReplySpec {
            message: message.clone(),
            sender: sender.clone(),
            recipient: operator(),
            subject: None,
            kind: "reply".into(),
            awaited: Awaited::Reply,
            deadline: expires.then_some(deadline),
            report: None,
            stall_reason: None,
            proposed_disposition: None,
        };
        let awaiting = AwaitingReplies::open(HOME, &fixture.service).expect("awaiting");
        assert!(awaiting.record(awaited, now()).expect("recorded"));
        drop(connection);
        let sessions = messages.primitives().sessions();
        let label = || sessions.get(sender.name()).expect("read").expect("the session").label();
        let (_fleet, unknown) = tokio::sync::watch::channel(None);
        let follower =
            session_retire::follow(Arc::clone(sessions), Arc::clone(&fixture.service), Arc::new(SystemClock), unknown).expect("follow");
        tokio::time::sleep(std::time::Duration::from_secs(2 * 60 * 60)).await;
        assert_eq!(label(), AgentSessionLabel::Live, "held by the reply it awaits");
        if expires {
            assert_eq!(awaiting.expire_due(now()).expect("expired").len(), 1);
        } else {
            assert!(awaiting.withdraw(&message, &sender, "asked elsewhere", now()).expect("withdrawn"));
        }
        settled(&fixture.service).await;
        assert_eq!(label(), AgentSessionLabel::Retired, "expires: {expires}");
        follower.abort();
    }
}

/// A feeder's launch, whose AgentSession is named as it is.
fn feeder() -> ProcessRequest {
    ProcessRequest {
        launch_of: "feeder".into(),
        launch: 0,
        kind: ProcessKindTag::Feeder,
        environment: flotilla_schema::Ref::new("env", HOME),
        holder: Holder::vessel("vessel"),
        cwd: "/workspace".into(),
        agent_session: None,
        harness: "claude-code".into(),
        model: None,
        shape: "sdk".into(),
        effort: None,
        brief: Frozen::new(TerminalBrief {
            path: "CLAUDE.md".into(),
            content: "the brief".into(),
            artifact_digest: None,
            copies: Vec::new(),
        })
        .expect("freeze"),
    }
}

/// Sweeps the home's open messages now; how many an ended convoy withdrew.
async fn sweep(primitives: &MessagePrimitives, open: &mut OpenMessages) -> usize {
    let now = Timestamp::from_datetime(&fixed_now());
    primitives.sweep(NAMESPACE, now, open).await.expect("sweep").convoy_ended
}

// Behaviour: a standing role holds its ended run until it has a newer one; the home retires the old
// run when the new one is admitted. An ad hoc convoy of the role replaces nothing.
#[tokio::test(start_paused = true)]
async fn the_home_retires_a_standing_run_once_a_newer_one_replaces_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::standing(&dir);
    fixture.abandon();
    let held = BTreeSet::from(["standing-role:coder".to_owned()]);
    assert_eq!(fixture.holds(), held);
    let mut convoy_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<Convoy> as Kind>::CODE]).expect("watch");
    let follower = retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");

    let of_role = |launch_of: &str, document| ConvoyRequest { launch_of: launch_of.into(), role: "coder".into(), ..request(document) };
    admit(&fixture.convoys, of_role("ad-hoc", document()), Timestamp(5_000_000));
    assert_eq!(fixture.holds(), held);

    let standing = flotilla_resources::convoy::engine::standing_name("fleet", "coder").expect("a role's name");
    let ad_hoc = Abandon { cause: AbandonCause::Operator, reason: "stopped".into(), authority: Ref::new("granted") };
    fixture.convoys.apply("ad-hoc", ad_hoc, Timestamp(6_000_000)).expect("abandoned");
    let newer = admit(&fixture.convoys, of_role(&standing, Fixture::of_the_role()), Timestamp(7_000_000));
    let retired = async {
        while fixture.label() != ConvoyLabel::Retired {
            convoy_writes.woken().await;
            convoy_writes.take();
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired once replaced");
    assert_eq!(fixture.convoys.launch(&newer).expect("the log reads").expect("launch").label(), ConvoyLabel::Open);
    follower.abort();
}

// Behaviour: of a role's ended runs with none open, only the one admitted last is held.
#[tokio::test(start_paused = true)]
async fn a_role_with_no_open_run_holds_only_its_newest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::standing(&dir);
    fixture.abandon();
    let standing = flotilla_resources::convoy::engine::standing_name("fleet", "coder").expect("a role's name");
    let mut runs = vec![fixture.launch.clone()];
    for at in [6_000_000, 8_000_000] {
        let run = ConvoyRequest { launch_of: standing.clone(), role: "coder".into(), ..request(Fixture::of_the_role()) };
        runs.push(admit(&fixture.convoys, run, Timestamp(at)));
        let stopped = Abandon { cause: AbandonCause::Failed, reason: "failed".into(), authority: Ref::new("granted") };
        fixture.convoys.apply(&standing, stopped, Timestamp(at + 1_000_000)).expect("ended");
    }
    let held: Vec<bool> = runs.iter().map(|run| fixture.holds_of(run).contains("standing-role:coder")).collect();
    assert_eq!(held, [false, false, true]);
}

// Behaviour: a standing role's open run replaces its ended one before its crew has started; until
// then only its role holds it, which its own record names.
#[tokio::test]
async fn an_open_run_whose_crew_has_not_started_replaces_the_ended_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fixture = Fixture::standing(&dir);
    fixture.abandon();
    assert_eq!(fixture.holds(), BTreeSet::from(["standing-role:coder".to_owned()]));

    let ended = fixture.convoys.launch(&fixture.launch).expect("the log reads").expect("launch");
    let spec = ConvoySpec {
        launch_of: "convoy-waiting".into(),
        role: Some("coder".into()),
        workflow_ref: None,
        kinds: None,
        wanted: ended.spec().admission.clone(),
        admission: None,
        seats: Records::new(),
        promises: Records::new(),
        ..ended.spec().clone()
    };
    let waiting: Resource<Convoy> =
        resource(spec, State::new(ConvoyState::Open { retired_duties: Default::default() }, Timestamp(5_000_000)));
    let written = fixture.service.with_store(|store| {
        let mut write = store.write()?;
        write.insert("convoy-waiting#9", &waiting, &NewChange::new("test", Timestamp(5_000_000)))?;
        write.commit()
    });
    written.expect("written");
    assert_eq!(fixture.holds(), BTreeSet::new());
    assert_eq!(fixture.holds_of("convoy-waiting#9"), BTreeSet::from(["standing-role:coder".to_owned()]));
}

// Behaviour (#5459, #5361): an ended standing run that owes its starter's session the news of its end
// has two holds. Each goes by itself, in either order, and the run retires when the second is gone.
#[tokio::test(start_paused = true)]
async fn a_standing_run_is_held_until_it_is_replaced_and_its_news_is_sent() {
    for replaced_first in [true, false] {
        let dir = tempfile::tempdir().expect("tempdir");
        let fixture = Fixture::standing(&dir);
        fixture.abandon();
        let definitions = EngineReads::open_in(HOME, NAMESPACE);
        designate_fleet(&definitions, NAMESPACE).await;
        let messages = EngineMessagesHome::over(Arc::clone(&fixture.service), NAMESPACE, &definitions);
        let conversation = Conversation { harness: "claude".into(), id: "thread".into() };
        let connection = messages.primitives().connect_outside(conversation, None).await.expect("connected");
        let session = connection.address.clone();

        let standing = flotilla_resources::convoy::engine::standing_name("fleet", "coder").expect("a role's name");
        let run = || ConvoyRequest { launch_of: standing.clone(), role: "coder".into(), ..request(Fixture::of_the_role()) };
        let ended = flotilla_schema::by::asked(By::known(&session), || admit(&fixture.convoys, run(), Timestamp(5_000_000)));
        let stop = Abandon { cause: AbandonCause::Operator, reason: "stopped".into(), authority: Ref::new("granted") };
        fixture.convoys.apply(&standing, stop, Timestamp(6_000_000)).expect("abandoned");
        let (role, news) = ("standing-role:coder".to_owned(), format!("news:{ended}"));
        assert_eq!(fixture.holds_of(&ended), BTreeSet::from([role.clone(), news.clone()]));

        let mut convoy_writes = EngineWatch::start(Arc::clone(&fixture.service), [<Resource<Convoy> as Kind>::CODE]).expect("watch");
        let follower = retire::follow(Arc::clone(&fixture.convoys), clock()).expect("follow");
        for (step, replace) in [replaced_first, !replaced_first].into_iter().enumerate() {
            if replace {
                admit(&fixture.convoys, run(), Timestamp(7_000_000));
            } else {
                let convoy = fixture.convoys.launch(&ended).expect("the log reads").expect("launch");
                let key = flotilla_resources::child_ended_key(&ended, convoy.since().to_datetime().expect("a time"));
                let about = flotilla_messaging::IntentReference::new(
                    launch_address(&project(), &ended).expect("the run's address"),
                    flotilla_address::Revision::new("1").expect("revision"),
                );
                let mut told = intent("system:started-convoys", "fleet/operator", MessageRelation::System, "ended");
                (told.inbox, told.references) = (session.clone(), vec![about]);
                let sender = told.sender.clone();
                let name = flotilla_address::message_record_name(session.as_str(), sender.as_str(), &key);
                messages.primitives().admit(&name, &told).await.expect("told");
            }
            if step == 0 {
                let left = if replaced_first { &news } else { &role };
                assert_eq!(fixture.holds_of(&ended), BTreeSet::from([left.clone()]), "replaced first: {replaced_first}");
            }
        }
        let retired = async {
            while fixture.convoys.launch(&ended).expect("the log reads").expect("launch").label() != ConvoyLabel::Retired {
                convoy_writes.woken().await;
                convoy_writes.take();
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), retired).await.expect("retired once neither holds it");
        follower.abort();
    }
}

/// The one stall record's name.
fn first_awaiting(store: &mut flotilla_engine_store::store::Store) -> Result<String, flotilla_engine_store::store::StoreError> {
    let mut read = store.read()?;
    let page = read.scan::<Resource<flotilla_state_machines::machines::awaiting_reply::AwaitingReply>>(HOME, None, 1)?;
    let id = page.ids[0];
    Ok(read.identity(id)?.expect("identity").0.name)
}
