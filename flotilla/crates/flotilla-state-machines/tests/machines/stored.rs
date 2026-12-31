//! The engine's stored kinds (#3319, #3373, #3392 ruling D5): each machine's `Resource` is its
//! stored kind, declared by its spec, with pinned kind codes; a resource survives the schema codec,
//! and an applied edge gives the stored edge persisting it.

use flotilla_quint_testkit::agent_session::agent_session_request;
use std::collections::BTreeSet;

use flotilla_schema::{
    Address, Cbor, Code, CodeEnum, Decoder, EdgeParts, Encoder, Frozen, Kind, KindCode, KindSpec, Labelled, RowPath, State, StateData,
    Text, Timestamp,
};
use flotilla_state_machines::{
    kinds,
    machines::{
        agent_session::{AgentSession, MemoryAgentSessionWorld},
        awaiting_reply::AwaitingReply,
        convoy::{
            AdmittedPromise, Authority, Convoy, ConvoyEdge, ConvoyEdgeKind, ConvoyRequest, Deliver, Duty, DutyId, DutyScope, Keep,
            MemoryConvoyWorld, Priority, PromiseId, PromiseKinds, PromiseSource, RetireDuty, Seat, SeatName, Submit, Terms, VesselClass,
        },
        lifecycle::{self, LifecycleLabel, LifecycleState, MemoryLifecycleWorld, Observed, Realisation, Realise, Vanish},
        message::{
            Expectation, MemoryMessageWorld, Message, MessageBody, MessageEdgeKind, MessageRef, MessageReference, MessageSpec, Relation,
            RequestBody,
        },
        person::Person,
        promise::Promise,
        vessel::{live_leases, Vessel, VesselSpec},
    },
    placement::{Dimension, Host, Lease, Ledger, LedgerError, Request, VesselId},
    EdgePayload, Home, Label, Machine, Outcome, Ref, Resource, Version,
};

// Kind codes are stored with every identity and change, so the production registry pins them,
// each registered once (#3373 ruling 6).
#[test]
fn kind_codes_are_pinned() {
    let registry = kinds().expect("production kinds register");
    let mut pinned: Vec<_> = registry.iter().map(|set| (set.kind.clone(), set.code)).collect();
    pinned.sort();
    let declared = [
        (Resource::<AgentSession>::KIND, Resource::<AgentSession>::CODE),
        (Resource::<AwaitingReply>::KIND, Resource::<AwaitingReply>::CODE),
        (Resource::<Convoy>::KIND, Resource::<Convoy>::CODE),
        (Resource::<Message>::KIND, Resource::<Message>::CODE),
        (Resource::<Person>::KIND, Resource::<Person>::CODE),
        (Resource::<Promise>::KIND, Resource::<Promise>::CODE),
        (
            Resource::<flotilla_state_machines::machines::service::Service>::KIND,
            Resource::<flotilla_state_machines::machines::service::Service>::CODE,
        ),
        (Resource::<Vessel>::KIND, Resource::<Vessel>::CODE),
    ];
    let expected = [
        ("AgentSession", KindCode::new("as")),
        ("AwaitingReply", KindCode::new("ar")),
        ("Convoy", KindCode::new("cv")),
        ("Message", KindCode::new("ms")),
        ("Person", KindCode::new("pn")),
        ("Promise", KindCode::new("pm")),
        ("Service", KindCode::new("sv")),
        ("Vessel", KindCode::new("ve")),
    ];
    assert_eq!(declared, expected);
    assert_eq!(pinned, expected.map(|(kind, code)| (kind.to_owned(), code)));
}

fn project() -> Address {
    Address::project("p").expect("project")
}

fn promise() -> AdmittedPromise {
    AdmittedPromise {
        label: "template/pr".into(),
        kind: "k".into(),
        target: Address::project("t").expect("target"),
        source: PromiseSource::Template,
        owner: SeatName::new("coder", ""),
    }
}

/// A convoy whose seat `coder` owns promise 0 and a lifetime duty.
fn convoy_request() -> ConvoyRequest {
    ConvoyRequest {
        wanted: None,
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: Some("w".into()),
        admission: Some(Frozen::new(flotilla_state_machines::machines::convoy::AdmissionBytes::new(Vec::new())).expect("freeze")),
        project: project(),
        promises: [(PromiseId(0), promise())].into(),
        duties: [(DutyId(0), Duty { owner: SeatName::new("coder", ""), scope: DutyScope::Lifetime, terms: Terms::default() })].into(),
        seats: vec![Seat {
            failed: None,
            retired: false,
            replacements: 0,
            role: "coder".into(),
            seat: Text::default(),
            parent: None,
            supervised_by: project(),
        }],
        priority: Priority(4),
        kinds: Some(Frozen::new(PromiseKinds::default()).expect("freeze")),
        features: Default::default(),
    }
}

/// The convoy world: the project exists, and `yes` is authorised and durable.
fn convoy_world() -> MemoryConvoyWorld {
    let mut world = MemoryConvoyWorld::default().with_project(&project());
    world.authority.put(&Ref::new("yes"), true);
    world.durable.put(&Ref::new("yes"), true);
    world
}

/// `name`'s resource at `home`, encoded and decoded through the schema codec (the name and
/// version are the store's, given back as a store gives them), and the same resource restored at
/// another home. Its edge events are log entries, not rows (#3392 G8), so the decoded resource has
/// none.
fn round_trip<M>(home: &Home<M>, name: &str) -> Resource<M>
where
    M: Machine,
    M::Spec: KindSpec<State = M::State> + Clone + PartialEq + std::fmt::Debug,
    M::State: StateData + Labelled<Label = Label<M>>,
    EdgePayload<M::Edge>: Cbor + PartialEq,
{
    let resource = Resource::clone(&home.get(name).expect("the log reads").expect("exists"));
    let decoded: Resource<M> = Decoder::decode(Encoder::encode(&resource).expect("encodes")).expect("decodes");
    assert_eq!(decoded.name(), "", "the name is the store's");
    let decoded = decoded.with_identity(name, resource.version().0);
    assert_eq!(decoded, resource);
    let restored = Home::<M>::new("other").expect("valid");
    restored.log().restore(decoded).unwrap_or_else(|_| panic!("an empty home"));
    assert_eq!(restored.get(name).expect("the log reads").as_deref(), Some(&resource), "restore keeps spec and state");
    resource
}

// A resource as stored holds its spec, state (with its since) and edge log as they are: it
// survives the schema codec, and a home restoring it holds the same resource.
#[test]
fn resources_survive_the_codec() {
    let messages = Home::<Message>::new("home").expect("valid");
    let request = convoy_request();
    let spec = MessageSpec {
        references: vec![
            MessageReference { address: Address::project("cr").expect("subject"), revision: "abc".into(), subject: true },
            MessageReference { address: Address::project("doc").expect("reference"), revision: "def".into(), subject: false },
        ],
        in_reply_to: Some(MessageRef::new("earlier", "elsewhere")),
        supersedes: Some(MessageRef::new("older", "home")),
        expectation: Expectation::Reply,
        deadline: Some(Timestamp(9)),
        unbound_after: 3,
        delivery_condition: Some("project:still-wanted .phase == Wanted".parse().expect("condition")),
        ..MessageSpec::new(
            Address::project("sender").expect("sender"),
            Address::project("i").expect("inbox"),
            Relation::Supervisor,
            Frozen::new(MessageBody::Request(RequestBody::Convoy(Box::new(request)))).expect("a request body freezes"),
        )
    };
    let world =
        MemoryMessageWorld::default().with_sent(&MessageRef::new("earlier", "elsewhere")).with_sent(&MessageRef::new("older", "home"));
    messages.create("m", spec.clone(), &world, Timestamp(1)).expect("created");
    let message = round_trip(&messages, "m");
    assert_eq!((message.spec(), message.since()), (&spec, Timestamp(1)));

    let sessions = Home::<AgentSession>::new("home").expect("valid");
    sessions.create("s", agent_session_request().into(), &MemoryAgentSessionWorld::default(), Timestamp(2)).expect("created");
    round_trip(&sessions, "s");

    let convoys = Home::<Convoy>::new("home").expect("valid");
    let c = convoys.create("c", convoy_request(), &convoy_world(), Timestamp(2)).expect("created").resource.name().to_owned();
    let submit = Submit {
        promise: PromiseId(0),
        by: SeatName::new("coder", ""),
        address: project(),
        revision: "abc".into(),
        durable: Ref::new("yes"),
    };
    convoys.apply(&c, submit, &convoy_world(), Timestamp(3)).expect("submitted");
    let keep =
        Keep::Verdict { promise: PromiseId(0), by: SeatName::new("operator", ""), authority: Authority::Operator, reason: "r".into() };
    convoys.apply(&c, keep, &convoy_world(), Timestamp(4)).expect("kept");
    let convoy = round_trip(&convoys, &c);
    assert_eq!((convoy.version(), convoy.since()), (Version(3), Timestamp(2)), "a records edge keeps since");
    assert_eq!(convoy.spec().promises.get(flotilla_schema::Position(0)).expect("row").record.submissions.len(), 1);

    // A vessel's convoy is homed elsewhere: its reference keeps the convoy's home (#3392 G3).
    let vessels = Home::<Vessel>::new("capacity-host").expect("valid");
    let vessel = lease_of("c", 4);
    let created = vessels.create("v", VesselSpec::of("c-w", vessel.clone()), &MemoryLifecycleWorld::default(), Timestamp(0));
    let v = created.expect("created").resource.name().to_owned();
    assert_eq!(v, "c-w#1", "a vessel is a numbered launch of its work");
    let attempted = lifecycle::Attempted { outcome: Outcome::Succeeded };
    vessels.apply(&v, attempted, &MemoryLifecycleWorld::default(), Timestamp(5)).expect("attempt while requested");
    let mut world = MemoryLifecycleWorld::default();
    let observed = Ref::<Realisation>::new("probe");
    world.realisations.put(&observed, Observed { identity: "vm-1".into() });
    vessels.apply(&v, Realise { identity: "vm-1".into(), observed }, &world, Timestamp(6)).expect("realised");
    let stored = round_trip(&vessels, &v);
    let spec = stored.spec();
    assert_eq!((spec.lease(), spec.convoy.home.as_str()), (vessel, "admitting-host"));
    assert_eq!(stored.state(), &LifecycleState::Realised { identity: "vm-1".into() });
}

/// A lease of `units` of dimension 0 on host 3, for convoy `convoy` homed on another host.
fn lease_of(convoy: &str, units: u32) -> Lease {
    let convoy = flotilla_schema::Ref::new(convoy, "admitting-host");
    Lease {
        request: Request { convoy, class: VesselClass::new("1"), shape: [(Dimension::new("0"), units)].into(), priority: Priority(2) },
        host: Host::new("3"),
    }
}

// The host ledger is a view over the live vessels' leases (#3392 ruling D5): a ledger rebuilt from
// stored vessels after a restart holds exactly the live leases, so capacity comes back unchanged,
// and a Gone vessel's lease is not restored.
#[test]
fn the_host_ledger_is_rebuilt_from_live_vessels() {
    let mut before = Ledger::new();
    before.add_host(Host::new("3"), [(Dimension::new("0"), 10)].into()).expect("host");
    let vessels = Home::<Vessel>::new("capacity-host").expect("valid");
    let mut launches = Vec::new();
    for (name, units) in [("a", 4), ("b", 3), ("gone", 2)] {
        let lease = lease_of("c", units);
        before.request(VesselId::new(name), lease.request.clone()).expect("requested");
        let placed = before.place(&VesselId::new(name), Host::new("3")).expect("placed").clone();
        let created = vessels.create(name, VesselSpec::of(name, placed), &MemoryLifecycleWorld::default(), Timestamp(0));
        let launch = created.expect("created").resource.name().to_owned();
        before.rename(&VesselId::new(name), VesselId::new(launch.as_str())).expect("renamed");
        launches.push(launch);
    }
    let gone = launches[2].clone();
    let mut world = MemoryLifecycleWorld::default();
    let (observed, absent) = (Ref::new("probe"), Ref::new("probe"));
    world.realisations.put(&observed, Observed { identity: "vm-1".into() });
    world.absences.put(&absent, true);
    vessels.apply(&gone, Realise { identity: "vm-1".into(), observed }, &world, Timestamp(1)).expect("realised");
    vessels
        .apply(
            &gone,
            Vanish { cause: flotilla_state_machines::machines::lifecycle::VanishCause::lost(), observed: absent },
            &world,
            Timestamp(2),
        )
        .expect("gone");
    before.release(&VesselId::new(gone.as_str())).expect("released when Gone");

    let stored: Vec<Resource<Vessel>> = vessels
        .resources()
        .expect("the log reads")
        .iter()
        .map(|vessel| {
            let decoded: Resource<Vessel> = Decoder::decode(Encoder::encode(vessel.as_ref()).expect("encodes")).expect("decodes");
            decoded.with_identity(vessel.name(), vessel.version().0)
        })
        .collect();
    let mut after = Ledger::new();
    after.add_host(Host::new("3"), [(Dimension::new("0"), 10)].into()).expect("host");
    for (id, lease) in live_leases(&stored) {
        after.restore(id, lease).expect("restored");
    }
    assert_eq!(after.leases().collect::<Vec<_>>(), before.leases().collect::<Vec<_>>());
    assert_eq!(after.available(Host::new("3")), Ok([(Dimension::new("0"), 3)].into()));
    assert_eq!(
        after.restore(VesselId::new(launches[0].as_str()), lease_of("c", 1)),
        Err(LedgerError::DuplicateRequest(VesselId::new(launches[0].as_str())))
    );
    assert_eq!(
        after.restore(VesselId::new("big"), lease_of("c", 4)),
        Err(LedgerError::CapacityUnderflow { host: Host::new("3"), dimension: Dimension::new("0") })
    );
    assert_eq!(after.leases().count(), 2, "a refused restore leaves the ledger as it was");
}

// Attempts and receipts are edges (R4), and every edge is a log entry (#3392 G8): no kind has a
// history table. Each kind declares its machine's edge codes, the only ones its entries may carry.
#[test]
fn the_log_is_the_only_history() {
    let tables = |set: flotilla_schema::TableSet| set.tables.iter().map(|table| table.name.clone()).collect::<Vec<_>>();
    assert_eq!(tables(Resource::<Message>::table_set()), ["message", "message_references"]);
    assert_eq!(tables(Resource::<AgentSession>::table_set()), ["agent_session"]);
    assert_eq!(tables(Resource::<Person>::table_set()), ["person"]);
    assert_eq!(tables(Resource::<Vessel>::table_set()), ["vessel", "vessel_units"]);
    assert_eq!(Resource::<Message>::table_set().edges, <MessageEdgeKind as CodeEnum>::CODES);
    assert_eq!(Resource::<Convoy>::table_set().edges, <ConvoyEdgeKind as CodeEnum>::CODES);
}

fn root_sets(parts: &EdgeParts) -> Vec<&'static str> {
    parts.sets.iter().filter(|set| set.row == RowPath::Root).map(|set| set.field).collect()
}

// The stored edge for an applied edge writes the state as one unit (#3392 A3): its label, its
// since (the event's time when the label changes, the stored since otherwise) and its column
// data; the event is the entry's header, the home's, and it leaves the stored label.
#[test]
fn a_resources_edge_moves_since_only_with_the_label() {
    let home = Home::<Convoy>::new("home").expect("valid");
    let mut request = convoy_request();
    request.promises.clear();
    let world = convoy_world();
    let c = home.create("c", request, &world, Timestamp(1)).expect("created").resource.name().to_owned();
    let created = home.get(&c).expect("the log reads").expect("exists").stored_state().clone();

    let retire = RetireDuty { duty: DutyId(0), by: SeatName::new("coder", ""), authority: Ref::new("yes") };
    let event = home.apply(&c, retire, &world, Timestamp(5)).expect("retired");
    let resource = home.get(&c).expect("the log reads").expect("exists");
    let edge = resource.stored_edge(&created, &event).expect("edge");
    assert_eq!(resource.since(), Timestamp(1), "a data-only edge keeps since");
    let kept = resource.stored_state().clone();
    let parts = edge.into_parts();
    assert_eq!(
        (root_sets(&parts), parts.rows.len(), parts.from.code),
        (vec!["state", "disposition", "cause", "reason"], 1, Code::new("op")),
        "the whole state, one retired row"
    );
    assert_eq!(parts.sets[0].values[1], flotilla_schema::Value::Int(1), "the stored since");
    assert_eq!(parts.appends.len(), 0, "the event is the entry's header, not a row");
    let open = Code::new("op");
    assert_eq!(
        (parts.event.edge, parts.event.from, parts.event.to, parts.event.at),
        (CodeEnum::code(&event.edge), open, open, Timestamp(5))
    );
    assert_eq!(parts.event.arguments::<ConvoyEdge>().expect("arguments"), event.arguments.edge);

    let event = home.apply(&c, Deliver { disposition: "merged".into(), uncovered: None }, &world, Timestamp(8)).expect("delivered");
    let resource = home.get(&c).expect("the log reads").expect("exists");
    let edge = resource.stored_edge(&kept, &event).expect("edge");
    assert_eq!(resource.stored_state(), &State::new(resource.state().clone(), Timestamp(8)), "a label change moves since");
    let parts = edge.into_parts();
    assert_eq!(
        (root_sets(&parts), parts.rows.len()),
        (vec!["state", "disposition", "cause", "reason"], 0),
        "the whole state, no row changed"
    );
}

// `live_leases` and the `live_by_host_realisation` index agree on which vessels are live:
// `LifecycleState::live` holds for exactly the labels the index's predicate
// names, so the ledger's view and the index read the same vessels.
#[test]
fn live_leases_and_the_live_by_host_realisation_index_agree() {
    let set = Resource::<Vessel>::table_set();
    let index = set.indexes.iter().find(|index| index.name == "live_by_host_realisation").expect("declared");
    let [flotilla_schema::Condition::In { column, codes }] = index.predicate.as_slice() else {
        panic!("live_by_host_realisation is partial on the state: {:?}", index.predicate);
    };
    assert_eq!(column, "state");
    let cause = flotilla_state_machines::Cause::new(flotilla_state_machines::CauseCategory::Transient, "lost");
    let states = [
        LifecycleState::requested(),
        LifecycleState::Realised { identity: "vm".into() },
        LifecycleState::Gone { ending: flotilla_state_machines::machines::lifecycle::Ending::Released },
        LifecycleState::GaveUp { cause },
    ];
    for state in states {
        assert_eq!(state.live(), codes.contains(&<LifecycleLabel as CodeEnum>::code(state.label())), "{state:?}");
    }
}

// Behaviour (#3587 layers 3 and 4): Convoy and AwaitingReply round-trip through their row codec
// with every table filled (seats, promises with nested submissions, duties with a WhileOpen scope
// and terms, the frozen kinds and retired duties).
#[test]
fn convoy_and_awaiting_reply_round_trip() {
    use flotilla_schema::Records;
    use flotilla_state_machines::machines::{
        awaiting_reply::{Awaited, AwaitingReply, AwaitingReplySpec, AwaitingReplyState, ProposedDisposition, StallReason},
        convoy::{AbandonCause, ConvoySpec, ConvoyState, LinkSource, Progress, Promise, PromiseKind, SubjectLink, Submission},
    };

    let seat = |role: &str, seat: &str| SeatName { role: role.into(), seat: seat.into() };
    let mut submissions = Records::new();
    submissions.append(2, Submission { address: project(), revision: "abc".into(), by: seat("coder", "") }).expect("room");
    let mut promises = Records::new();
    promises
        .append(
            1,
            Promise {
                id: PromiseId(0),
                label: "template/pr".into(),
                kind: "pr".into(),
                target: project(),
                source: PromiseSource::Dispatch,
                owner: seat("coder", ""),
                progress: State::new(Progress::Submitted, Timestamp(2)),
                submissions,
            },
        )
        .expect("room");
    let mut seats = Records::new();
    seats
        .append(
            1,
            Seat {
                failed: None,
                retired: false,
                replacements: 0,
                role: "lead".into(),
                seat: Text::default(),
                parent: None,
                supervised_by: project(),
            },
        )
        .expect("room");
    seats
        .append(
            1,
            Seat {
                failed: Some("crashed".into()),
                retired: false,
                replacements: 0,
                role: "coder".into(),
                seat: "a".into(),
                parent: Some(seat("lead", "")),
                supervised_by: project(),
            },
        )
        .expect("room");
    let duties = [
        (DutyId(0), Duty { owner: seat("lead", ""), scope: DutyScope::Lifetime, terms: Terms { heartbeat: Some(60), ..Terms::default() } }),
        (
            DutyId(1),
            Duty {
                owner: seat("coder", "a"),
                scope: DutyScope::WhileOpen { promises: BTreeSet::from([PromiseId(0)]) },
                terms: Terms { note: Some("answer reviews".into()), ..Terms::default() },
            },
        ),
    ]
    .into();
    let kinds = PromiseKinds { kinds: [("pr".to_owned(), PromiseKind::default())].into() };
    let mut subjects = Records::new();
    subjects.append(1, SubjectLink { subject: project(), source: LinkSource::Claim, unlinked: true }).expect("room");
    subjects.append(2, SubjectLink { subject: project(), source: LinkSource::Relay, unlinked: false }).expect("room");
    let spec = ConvoySpec {
        wanted: None,
        failures: 0,
        last_failure_at: None,
        launch_of: "c".into(),
        launch: 1,
        role: Some("coder".into()),
        workflow_ref: Some("w".into()),
        admission: Some(Frozen::new(flotilla_state_machines::machines::convoy::AdmissionBytes::new(Vec::new())).expect("freeze")),
        project: project(),
        priority: Priority(3),
        kinds: Some(Frozen::new(kinds).expect("frozen")),
        subjects,
        branches: Records::new(),
        duties,
        seats,
        promises,
        features: [
            ("needs-ui".into(), flotilla_state_machines::machines::convoy::FeatureSource::Label),
            ("frontier".into(), flotilla_state_machines::machines::convoy::FeatureSource::Dispatcher),
        ]
        .into(),
        title: Some("CI watcher".into()),
        started_by: Some(flotilla_state_machines::machines::agent_session::StartedBy {
            harness: "claude-code".into(),
            thread: "t1".into(),
            call: Some("toolu_1".into()),
            session: project(),
        }),
    };
    let state = State::new(
        ConvoyState::Abandoned { retired_duties: BTreeSet::from([DutyId(0)]), cause: AbandonCause::Operator, reason: "decision".into() },
        Timestamp(5),
    );
    let convoy = Resource::<Convoy>::stored("", spec, state, Version(0));
    let decoded: Resource<Convoy> = Decoder::decode(Encoder::encode(&convoy).expect("encodes")).expect("decodes");
    assert_eq!(decoded, convoy);

    let spec = AwaitingReplySpec {
        message: MessageRef::new("m1", "receiver-home"),
        sender: project(),
        recipient: project(),
        subject: Some(project()),
        kind: "stall".into(),
        awaited: Awaited::Reply,
        deadline: Some(Timestamp(9)),
        report: Some("the build host is out of disk".into()),
        stall_reason: Some(StallReason::Infra),
        proposed_disposition: Some(ProposedDisposition::ReduceScope),
    };
    let record = Resource::<AwaitingReply>::stored(
        "",
        spec,
        State::new(AwaitingReplyState::Withdrawn { reason: "superseded".into() }, Timestamp(4)),
        Version(0),
    );
    let decoded: Resource<AwaitingReply> = Decoder::decode(Encoder::encode(&record).expect("encodes")).expect("decodes");
    assert_eq!(decoded, record);
}
