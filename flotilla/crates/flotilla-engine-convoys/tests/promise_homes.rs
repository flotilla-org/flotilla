//! A host on this build beside one on a later build, whose promises are records of their own and
//! whose convoys hold none (#5904): this build follows its log, takes a full copy of it, keeps it
//! across a restart and archives such a record. No command of this build writes one, so the later
//! build's writes are made here, through the machine and the store.

use std::{path::Path, sync::Arc};

use flotilla_engine_convoys::convoy_records::EngineConvoyRecords;
use flotilla_engine_messages::awaiting::OpenAwaiting;
use flotilla_engine_store::{
    archive::{ArchiveKinds, Archiver, Prepared, ARCHIVE_AFTER_MICROS},
    registry,
    store::Store,
    stream::{Follower, Frame, Service},
    views::Views,
    StoreLog,
};
use flotilla_resources::{
    convoy::admission::AdmissionDocument, convoy_records::ConvoyRecords, workflow_template::single_agent_workflow_spec, WorkflowSnapshot,
};
use flotilla_schema::{Address, Frozen, Identity, Kind, NewChange, Position, Records, Timestamp};
use flotilla_state_machines::{
    kinds::{stock, Catalog},
    machines::{
        convoy::{
            AdmissionBytes, Convoy, ConvoyId, ConvoyRequest, Duty, DutyId, DutyScope, MemoryConvoyWorld, Priority, Seat, SeatName, Terms,
        },
        promise::{self, Accept, Ask, Decide, Keep, MemoryPromiseWorld, Promise, PromiseEdge, PromiseState, SendBack, Submit, Wanted},
    },
    Home, Resource,
};

/// The host on the later build, and the one on this build.
const LATER: &str = "later";
const HERE: &str = "here";
const CONVOY: &str = "fix-it#1";
const LABEL: &str = "template/pr";

fn service(dir: &Path, home: &str) -> Arc<Service> {
    Arc::new(Service::open(&dir.join(format!("{home}.sqlite")), home, registry().expect("registry")).expect("store"))
}

fn role(name: &str) -> Address {
    format!("project:fleet/role:{name}").parse().expect("role")
}

fn change_request() -> Address {
    "forge:github/repo:o%2Fr/cr:12".parse().expect("change request")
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
        ensure_admission: None,
        naming: None,
        dispatching_principal_ref: None,
        continuation: None,
        inputs: Default::default(),
        repositories: Vec::new(),
        r#ref: None,
        adopted_checkout_refs: Default::default(),
        subjects: Vec::new(),
        instruction: None,
        workflow_template: None,
        placement_snapshot: None,
        vessel_placements: Default::default(),
        brief_artifacts: false,
        adopted_checkout: None,
        provenance: Default::default(),
    }
}

/// A started convoy as the later build stores it: with a crew, and neither promises nor `kinds`.
fn started_convoy() -> Resource<Convoy> {
    let project = Address::project("fleet").expect("project");
    let request = ConvoyRequest {
        wanted: None,
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: "fixer".into(),
        launch_of: "fix-it".into(),
        workflow_ref: Some("single".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(document().encode().expect("encode"))).expect("freeze")),
        project: project.clone(),
        promises: Default::default(),
        duties: [(DutyId(0), Duty { owner: SeatName::new("coder", ""), scope: DutyScope::Lifetime, terms: Terms::default() })].into(),
        seats: vec![Seat {
            failed: None,
            retired: false,
            replacements: 0,
            role: "coder".into(),
            seat: Default::default(),
            parent: None,
            supervised_by: role("operator"),
        }],
        priority: Priority(1),
        kinds: Some(Catalog::resolve(&stock(), &[]).expect("stock").freeze([]).expect("freeze")),
        features: Default::default(),
    };
    let home = Home::<Convoy>::new(LATER).expect("valid declaration");
    let world = MemoryConvoyWorld::default().with_project(&project);
    let convoy = Resource::clone(&home.create(CONVOY, request, &world, Timestamp(1)).expect("admitted").resource);
    let spec = convoy.spec().clone();
    convoy.with_spec(flotilla_state_machines::machines::convoy::ConvoySpec { kinds: None, promises: Records::new(), ..spec })
}

/// The later build's host, with its promises' home and what its tables answer.
struct Later {
    service: Arc<Service>,
    promises: Home<Promise, StoreLog>,
    world: MemoryPromiseWorld,
    name: String,
}

impl Later {
    /// It holds a started convoy, and has asked its coder for a reviewed and merged pull request.
    fn new(dir: &Path) -> Self {
        let service = service(dir, LATER);
        service
            .with_store(|store| {
                let mut write = store.write()?;
                write.insert(CONVOY, &started_convoy(), &NewChange::new("later build", Timestamp(1)))?;
                write.commit()
            })
            .expect("a convoy without kinds is stored");
        let promises = Home::<Promise, StoreLog>::with_log(LATER, StoreLog::new(service.store())).expect("promise home");
        let convoy = ConvoyId::new(CONVOY, LATER);
        let mut world = MemoryPromiseWorld::default();
        world.open.put(&promise::open(&convoy), true);
        let wanted = |name: &str, waits_on, table: &str, r#where: &str| Wanted {
            name: name.into(),
            waits_on,
            table: table.into(),
            r#where: r#where.into(),
        };
        let conditions = vec![
            wanted("accepted", Some(role("reviewer")), "promise_tries_answers", "answer == \"Accepted\""),
            wanted("merged", None, "change_request", "state == \"Merged\""),
        ];
        let name = promise::record_name(&convoy, LABEL);
        let ask = Ask { convoy, label: LABEL.into(), owner: role("coder"), asked_by: role("operator"), conditions };
        promises.create(name.as_str(), ask, &world, Timestamp(2)).expect("asked");
        Self { service, promises, world, name }
    }

    fn apply(&self, edge: impl Into<PromiseEdge>, at: i64) {
        self.promises.apply(&self.name, edge, &self.world, Timestamp(at)).expect("applied");
    }

    fn submit(&self, revision: &str, at: i64) {
        self.apply(Submit { address: change_request(), revision: revision.into(), by: role("coder") }, at);
    }

    /// Sent back once with a reason, then accepted and merged: kept at 7.
    fn finish(&mut self) {
        self.submit("aaa1", 3);
        self.apply(SendBack { at: Position(0), by: role("reviewer"), reason: "breaks on 1/0".into() }, 4);
        self.submit("bbb2", 5);
        self.apply(Accept { at: Position(1), by: role("reviewer"), note: None }, 6);
        let held = self.promises.get(&self.name).expect("read").expect("held");
        for condition in &held.spec().conditions {
            self.world.holds.put(&promise::holds(condition, &held.spec().latest().expect("a try").record), true);
        }
        self.world.heads.put(&promise::head(&change_request()), "bbb2".into());
        self.apply(Keep, 7);
    }
}

/// One round of `from`'s stream after `cursor`, applied at `to`: whether it was a full copy, and where the next round starts.
fn follow(from: &Service, to: &Service, cursor: Option<u64>) -> (bool, Option<u64>) {
    let mut frames = Vec::new();
    let next = from
        .serve(cursor, Timestamp(9), |frame| {
            frames.push(frame.to_vec());
            Ok(())
        })
        .expect("serve");
    let copy = frames.iter().any(|frame| matches!(Frame::decode(frame), Ok(Frame::Begin { .. })));
    to.with_store(|store| {
        Follower::new(store).receive(from.home(), |sink| {
            for frame in &frames {
                sink(frame)?;
            }
            Ok(())
        })
    })
    .expect("follow");
    Views::of(&to.store()).and_then(|views| views.bring_up(from.home())).expect("the home's view");
    (copy, Some(next))
}

/// The later home's promise as `at` reads it from its views.
fn held(at: &Service, name: &str) -> Option<Resource<Promise>> {
    let read = Views::of(&at.store()).expect("views").now().get::<Resource<Promise>>(name, LATER).expect("read");
    read.as_deref().cloned()
}

/// How far into the later home's log `at` holds: 0 where it holds nothing of it.
fn position(at: &Service) -> u64 {
    at.with_reader(|store| Ok(store.read()?.watermark(LATER)?.home_seq)).expect("watermark")
}

// Behaviour (#5904 release 1): the later build's promise reads here as it does there, however it
// arrived, entry by entry or in a full copy, with its tries, answers and conditions. Its convoy
// reads, though it has no `kinds`. After a restart this host still holds both, and carries on from
// where it was: it neither drops the home nor needs a full copy again.
#[tokio::test]
async fn a_later_builds_promises_are_followed_copied_and_kept_across_a_restart() {
    let (dir, late) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
    let mut later = Later::new(dir.path());
    let here = service(dir.path(), HERE);
    let (copied, cursor) = follow(&later.service, &here, None);
    assert!(copied, "a first round is a full copy");
    assert_eq!(held(&here, &later.name), held(&later.service, &later.name));

    later.finish();
    let (copied, cursor) = follow(&later.service, &here, cursor);
    assert!(!copied, "the rest arrives entry by entry");
    let promise = held(&here, &later.name).expect("followed");
    assert_eq!(Some(&promise), held(&later.service, &later.name).as_ref());
    assert_eq!((promise.state(), promise.spec().tries.len()), (&PromiseState::Kept, 2));
    assert!(!promise::decided(&promise), "kept by its conditions");

    // A host that joins now takes the same in one copy.
    let joined = service(late.path(), HERE);
    let (copied, joined_cursor) = follow(&later.service, &joined, None);
    assert!(copied);
    assert_eq!(held(&joined, &later.name).as_ref(), Some(&promise));

    for (dir, host, cursor) in [(dir.path(), here, cursor), (late.path(), joined, joined_cursor)] {
        let before = position(&host);
        assert_eq!(cursor, Some(before));
        drop(host);
        let host = service(dir, HERE);
        assert_eq!(position(&host), before, "the home is still held");
        assert_eq!(held(&host, &later.name).as_ref(), Some(&promise));
        let records = EngineConvoyRecords::new(HERE, Arc::clone(&host), Arc::default(), OpenAwaiting::open(&host).expect("open records"))
            .expect("records");
        let convoy = records.get(CONVOY, Some(LATER)).expect("the convoy reads").expect("held");
        assert_eq!((convoy.workflow_ref.as_deref(), convoy.admission.as_deref()), (Some("single"), Some(&document())));
        assert!(!follow(&later.service, &host, Some(before)).0, "it carries on without a full copy");
    }
}

// Behaviour (#5904): a promise somebody kept by a decision reads as that on another host, however it
// arrived, and when rebuilt from its archived entries, which hold who decided and why.
#[tokio::test]
async fn a_later_builds_decision_is_told_apart_wherever_it_is_read() {
    let (dir, late) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
    let later = Later::new(dir.path());
    let here = service(dir.path(), HERE);
    let (_, cursor) = follow(&later.service, &here, None);
    later.submit("aaa1", 3);
    let decision = Decide { by: role("operator"), reason: "good enough".into() };
    later.apply(decision.clone(), 4);
    assert!(!follow(&later.service, &here, cursor).0, "it arrives entry by entry");
    let joined = service(late.path(), HERE);
    assert!(follow(&later.service, &joined, None).0, "it arrives in a full copy");
    let at_home = held(&later.service, &later.name).expect("held");
    for host in [&here, &joined] {
        let promise = held(host, &later.name).expect("followed");
        assert_eq!((&promise, promise.state(), promise::decided(&promise)), (&at_home, &PromiseState::Kept, true));
    }

    let identity = Identity { kind: Resource::<Promise>::CODE, name: later.name.clone(), home: LATER.to_owned() };
    let mut archiver = Archiver::new(LATER, ArchiveKinds::new().with::<Promise>());
    let store = later.service.store();
    let mut store = store.lock().expect("store");
    archiver.refresh(&mut store).expect("refresh");
    let Prepared::Ready { bundle, .. } = archiver.prepare(&mut store, &identity).expect("prepare") else {
        panic!("a kept promise is ready")
    };
    let last = bundle.entries.last().expect("entries").arguments::<PromiseEdge>().expect("an edge").expect("decodes");
    assert_eq!(last, PromiseEdge::Decide(decision));
    let mut elsewhere = Store::in_memory(HERE, registry().expect("registry")).expect("store");
    bundle.replay(&mut elsewhere).expect("replay");
    let mut read = elsewhere.read().expect("read");
    let id = read.resolve(identity.kind, &identity.name, LATER).expect("resolve").expect("rebuilt");
    assert!(promise::decided(&read.load::<Resource<Promise>>(id).expect("load").expect("rebuilt").value));
}

// Behaviour (#5904 release 1): a kept promise is bundled a week after it was kept, its entries
// rebuild it on this build, and its home removes it. An owed one stays.
#[tokio::test]
async fn a_later_builds_kept_promise_is_archived_and_read_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut later = Later::new(dir.path());
    let identity = Identity { kind: Resource::<Promise>::CODE, name: later.name.clone(), home: LATER.to_owned() };
    let mut archiver = Archiver::new(LATER, ArchiveKinds::new().with::<Promise>());
    let store = later.service.store();
    archiver.refresh(&mut store.lock().expect("store")).expect("refresh");
    assert_eq!(archiver.candidates().count(), 0, "still owed");

    later.finish();
    let mut store = store.lock().expect("store");
    archiver.refresh(&mut store).expect("refresh");
    assert_eq!(archiver.candidates().map(|due| (&due.identity, due.ended_at)).collect::<Vec<_>>(), [(&identity, Timestamp(7))]);
    let Prepared::Ready { bundle, version, .. } = archiver.prepare(&mut store, &identity).expect("prepare") else {
        panic!("a kept promise is ready")
    };
    let mut elsewhere = Store::in_memory(HERE, registry().expect("registry")).expect("store");
    assert_eq!(bundle.replay(&mut elsewhere).expect("replay").as_ref(), Some(&bundle.snapshot));
    archiver.delete(&mut store, &identity, version, Timestamp(7 + ARCHIVE_AFTER_MICROS)).expect("delete");
    let mut read = store.read().expect("read");
    let id = read.resolve(identity.kind, &identity.name, LATER).expect("resolve").expect("its tombstone");
    assert!(read.load::<Resource<Promise>>(id).expect("load").is_none());
}
