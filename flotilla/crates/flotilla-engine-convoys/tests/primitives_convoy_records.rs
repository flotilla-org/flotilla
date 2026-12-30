//! The engine's convoys as their readers take them (#3108): each launch, read from the decided
//! store, under its old crews, with its verdicts, links, stalls and end.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use chrono::{TimeZone, Utc};
use flotilla_engine_convoys::{
    convoy_records::EngineConvoyRecords,
    convoys::{declare_carried, Convoys, Retirement},
};
use flotilla_engine_messages::awaiting::{AwaitingReplies, OpenAwaiting, STALL};
use flotilla_engine_store::views::Views;
use flotilla_engine_store::{
    store::{Applied, Stamp},
    stream::{Follower, Received, Service},
};
use flotilla_protocol::{PrincipalRef, Relationship};
use flotilla_resources::{
    address::{stored_change_request_address, subject_for},
    convoy::{admission::AdmissionDocument, engine::seat_address},
    convoy_reads::ConvoyRead,
    convoy_records::{ConvoyEnd, ConvoyRecord, ConvoyRecords, Ending, ListedConvoy, ListedRecord, SeatRecord, SeatStall},
    workflow_template::single_agent_workflow_spec,
    ConvoyPhase, SubjectDiscoverySource, WorkflowSnapshot,
};
use flotilla_schema::{Address, Frozen, Kind, NewChange, Timestamp};
use flotilla_schema_sqlite_testkit::steps::{count_steps, steps_of};
use flotilla_state_machines::{
    kinds::{stock, Catalog},
    machines::{
        awaiting_reply::{Awaited, AwaitingReplySpec, ProposedDisposition, StallReason},
        convoy::{
            Abandon, AbandonCause, AddSeat, AdmissionBytes, AdmittedPromise, Authority, Convoy, ConvoyRequest, FailSeat, Link, LinkSource,
            Priority, PromiseId, PromiseSource, Reassign, Rename, Seat, SeatName, Unlink,
        },
        message::MessageRef,
    },
    Ref, Resource,
};

const HOME: &str = "home-a";

fn service(dir: &tempfile::TempDir) -> Arc<Service> {
    Arc::new(Service::open(&dir.path().join("decided.sqlite"), HOME, flotilla_engine_store::registry().expect("registry")).expect("store"))
}

fn project() -> Address {
    Address::project("fleet").expect("project")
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
        dispatching_principal_ref: Some(PrincipalRef { namespace: "flotilla".into(), name: "robert".into() }),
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

fn request() -> ConvoyRequest {
    let bytes = document().encode().expect("encode");
    ConvoyRequest {
        wanted: None,
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "fix-it".into(),
        workflow_ref: Some("single".into()),
        admission: Some(Frozen::new(AdmissionBytes::new(bytes)).expect("freeze")),
        project: project(),
        promises: [(
            PromiseId(0),
            AdmittedPromise {
                label: "template/coder/decision-ledger".into(),
                kind: "decision-ledger".into(),
                target: project(),
                source: PromiseSource::Template,
                owner: SeatName::new("coder", ""),
            },
        )]
        .into(),
        duties: Default::default(),
        seats: vec![Seat {
            failed: None,
            retired: false,
            replacements: 0,
            role: "coder".into(),
            seat: Default::default(),
            parent: None,
            supervised_by: project().child(flotilla_address::Kind::Role, "operator").expect("operator"),
        }],
        priority: Priority(1),
        kinds: Some(Catalog::resolve(&stock(), &[]).expect("stock").freeze(["decision-ledger"]).expect("freeze")),
        features: Default::default(),
    }
}

/// Once the views hold every write made so far: a read after a write waits for them, as a reader
/// asking for the write's token does.
async fn settled(service: &Service) {
    Views::of(&service.store()).expect("views").caught_up().await;
}

fn time(seconds: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0).single().expect("time")
}

// Behaviour: a launch reads under its old crews, with its admission, its seat's verdict and stall,
// the subjects linked to it with when and how, and how and when it ended.
#[tokio::test]
async fn a_launch_reads_its_seats_links_stalls_and_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir);
    let convoys = Convoys::open(HOME, &service).expect("open");
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&service), Arc::default(), OpenAwaiting::open(&service).expect("open records"))
        .expect("records");
    convoys.world(|world| world.projects.put(&Ref::new(project().as_str()), ()));
    let reserved = convoys.reserve("fix-it", Timestamp(1_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, request(), flotilla_engine_convoys::admitting::Uniqueness::of(&request()), Timestamp(1_000_000))
        .expect("admitted");
    let launch = convoys.get("fix-it").expect("the log reads").expect("launch").name().to_owned();

    settled(&service).await;
    let record = records.get(&launch, None).expect("read").expect("held");
    assert_eq!((record.launch_of.as_str(), record.project.as_str(), record.workflow_ref.as_deref()), ("fix-it", "fleet", Some("single")));
    assert_eq!(record.admission.as_deref(), Some(&document()));
    assert_eq!(record.admitted_at, time(1));
    assert_eq!(record.ended, None);
    assert_eq!(record.seats["work"]["coder"], SeatRecord::default());
    assert_eq!(record.promises["work"]["coder"].len(), 1);
    assert_eq!(records.newest("fix-it", "fleet", None).expect("newest").map(|newest| newest.name), Some(launch.clone()));

    // A stall about the seat, recorded by its sender.
    let seat = seat_address(&project(), &launch, "coder").expect("seat");
    let awaiting = AwaitingReplies::open(HOME, &service).expect("awaiting");
    let supervisor = project().child(flotilla_address::Kind::Role, "operator").expect("operator");
    let stall = AwaitingReplySpec {
        message: MessageRef::new(format!("{supervisor}/message:m1"), HOME),
        sender: seat.clone(),
        recipient: supervisor,
        subject: Some(seat),
        kind: STALL.into(),
        awaited: Awaited::Reply,
        deadline: None,
        report: Some("rate limit".into()),
        stall_reason: Some(StallReason::Infra),
        proposed_disposition: Some(ProposedDisposition::Resume),
    };
    assert!(awaiting.record(stall, Timestamp(2_000_000)).expect("stall recorded"));

    let change = stored_change_request_address("github.com", "flotilla-org/flotilla", 12, &[]).expect("change request");
    let by = SeatName::new("coder", "");
    convoys.world(|world| world.authority.put(&Ref::new("granted"), true));
    convoys
        .apply(
            "fix-it",
            Link { subject: change.clone(), source: LinkSource::Claim, by: Some(by.clone()), authority: Ref::new("granted") },
            Timestamp(3_000_000),
        )
        .expect("linked");
    // Read between the two links: a reader that has the first link's time still finds the second's.
    settled(&service).await;
    assert_eq!(records.get(&launch, None).expect("read").expect("held").subjects[0].sources[0].at, time(3));
    let second = stored_change_request_address("github.com", "flotilla-org/flotilla", 13, &[]).expect("change request");
    convoys
        .apply(
            "fix-it",
            Link { subject: second, source: LinkSource::Claim, by: Some(by.clone()), authority: Ref::new("granted") },
            Timestamp(3_500_000),
        )
        .expect("linked");
    convoys
        .apply(
            "fix-it",
            FailSeat { seat: by.clone(), reason: "it looped".into(), by: by.clone(), authority: Ref::new("granted") },
            Timestamp(4_000_000),
        )
        .expect("failed");
    convoys
        .apply(
            "fix-it",
            Abandon { by: Some(by), cause: AbandonCause::Failed, reason: "coder failed".into(), authority: Ref::new("granted") },
            Timestamp(5_000_000),
        )
        .expect("abandoned");

    settled(&service).await;
    let record = records.get(&launch, None).expect("read").expect("held");
    assert_eq!(
        record.seats["work"]["coder"],
        SeatRecord {
            failed: Some("it looped".into()),
            // When its FailSeat was written (#4957).
            failed_at: Some(time(4)),
            handed_back: false,
            // The stall's evidence, as its record carries it.
            stalled: Some(SeatStall {
                report: Some("rate limit".into()),
                reason: Some(flotilla_resources::StallReason::Infra),
                proposed_disposition: Some(flotilla_resources::StallProposedDisposition::Resume),
            }),
            kept_at: None,
            parent: None,
            relaunches: 0,
        }
    );
    let at: Vec<i64> = record.subjects.iter().map(|linked| linked.sources[0].at.timestamp_millis()).collect();
    assert_eq!(at, [3_000, 3_500]);
    let linked = &record.subjects[0];
    assert_eq!(linked.subject, subject_for(&change).expect("subject"));
    assert_eq!(linked.relationship, Relationship::Produces);
    assert_eq!((linked.sources[0].source, linked.sources[0].at), (SubjectDiscoverySource::Claim, time(3)));
    assert_eq!(record.ended, Some(Ending::Held(ConvoyEnd::Failed { reason: "coder failed".into() }, time(5))));
    assert_eq!(records.at(HOME).expect("at home").records.len(), 1);
    assert_eq!(records.every().expect("every").records.len(), 1);
}

// Behaviour: a launch whose admission document does not decode is listed as unreadable, by name
// and with why, beside the launches that read; asked for by name, it is an error naming it.
#[tokio::test]
async fn an_undecodable_launch_is_listed_as_unreadable_beside_the_others() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir);
    let convoys = Convoys::open(HOME, &service).expect("open");
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&service), Arc::default(), OpenAwaiting::open(&service).expect("open records"))
        .expect("records");
    convoys.world(|world| world.projects.put(&Ref::new(project().as_str()), ()));
    let reserved = convoys.reserve("fix-it", Timestamp(1_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, request(), flotilla_engine_convoys::admitting::Uniqueness::of(&request()), Timestamp(1_000_000))
        .expect("admitted");
    let readable = convoys.get("fix-it").expect("the log reads").expect("launch").name().to_owned();
    let broken = ConvoyRequest {
        branches: Vec::new(),
        role: String::new(),
        launch_of: "broken".into(),
        admission: Some(Frozen::new(AdmissionBytes::new(vec![0xff, 0x00])).expect("freeze")),
        ..request()
    };
    let reserved = convoys.reserve("broken", Timestamp(2_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, broken.clone(), flotilla_engine_convoys::admitting::Uniqueness::of(&broken), Timestamp(2_000_000))
        .expect("admitted");
    let unreadable = convoys.get("broken").expect("the log reads").expect("launch").name().to_owned();

    settled(&service).await;
    for listing in [records.at(HOME).expect("at home"), records.every().expect("every")] {
        assert_eq!(listing.records.iter().map(|record| record.name.clone()).collect::<Vec<_>>(), vec![readable.clone()]);
        let [launch] = listing.unreadable.as_slice() else { panic!("one unreadable launch: {:?}", listing.unreadable) };
        assert_eq!(
            (launch.name.as_str(), launch.home.as_str(), launch.launch_of.as_str(), launch.project.as_str()),
            (unreadable.as_str(), HOME, "broken", "fleet")
        );
        assert!(launch.reason.contains("admission document does not decode"), "{}", launch.reason);
    }
    let error = records.get(&unreadable, None).expect_err("an unreadable launch is no record");
    assert!(error.contains(&unreadable), "{error}");
    assert_eq!(records.get(&readable, None).expect("read").map(|record| record.name), Some(readable.clone()));

    // A read of every copy of a name lists the unreadable one with why, and fails nothing (#3108).
    for home in [None, Some(HOME)] {
        let named = records.named(&unreadable, home).expect("a read by name lists an unreadable launch");
        assert!(named.records.is_empty());
        let [launch] = named.unreadable.as_slice() else { panic!("one unreadable launch: {:?}", named.unreadable) };
        assert!(launch.reason.contains("admission document does not decode"), "{}", launch.reason);
        let named = records.named(&readable, home).expect("read by name");
        assert_eq!((named.records.len(), named.unreadable.len()), (1, 0));
    }
}

/// A decided store at `home` holding every kind a retirement reads for holds, declaring what a
/// Convoy snapshot carries as the daemon's store does when it opens.
fn service_at(dir: &tempfile::TempDir, home: &str) -> Arc<Service> {
    let registry = flotilla_provisioning::stored::decided_registry().expect("registry");
    let service = Arc::new(Service::open(&dir.path().join("decided.sqlite"), home, registry).expect("store"));
    declare_carried(&service);
    service
}

/// One round of `from`'s own stream after `after`, received into `to`.
fn round(from: &Service, after: Option<u64>, to: &Service) -> Received {
    let mut frames = Vec::new();
    from.serve(after, Timestamp(9_000_000), |frame| {
        frames.push(frame.to_vec());
        Ok(())
    })
    .expect("serve");
    to.with_store(|store| Follower::new(store).receive(from.home(), |sink| frames.iter().try_for_each(|frame| sink(frame))))
        .expect("follow")
}

/// A launch of `fix-it` admitted at `convoys`' home.
fn admitted(convoys: &Convoys) -> String {
    convoys.world(|world| world.projects.put(&Ref::new(project().as_str()), ()));
    convoys.world(|world| world.authority.put(&Ref::new("granted"), true));
    let reserved = convoys.reserve("fix-it", Timestamp(1_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, request(), flotilla_engine_convoys::admitting::Uniqueness::of(&request()), Timestamp(1_000_000))
        .expect("admitted");
    convoys.get("fix-it").expect("the log reads").expect("launch").name().to_owned()
}

/// Ends `launch` as failed at two seconds and retires it at three; the version of its end.
fn failed_and_retired(convoys: &Convoys, launch: &str) -> u64 {
    let abandon = Abandon {
        by: Some(SeatName::new("coder", "")),
        cause: AbandonCause::Failed,
        reason: "coder failed".into(),
        authority: Ref::new("granted"),
    };
    let ended = convoys.apply("fix-it", abandon, Timestamp(2_000_000)).expect("abandoned").0;
    assert_eq!(convoys.retire(launch, Timestamp(3_000_000)), Ok(Retirement::Retired));
    ended
}

/// The steps SQLite took to find and read the one launch that failed at a home that has also retired
/// `others`.
async fn steps_to_find_the_failed_beside(others: usize) -> u64 {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service_at(&dir, HOME);
    let convoys = Convoys::open(HOME, &service).expect("open");
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&service), Arc::default(), OpenAwaiting::open(&service).expect("open records"))
        .expect("records");
    let failed = admitted(&convoys);
    failed_and_retired(&convoys, &failed);
    for _ in 0..others {
        let launch = admitted(&convoys);
        let abandon = Abandon {
            by: SeatName::new("coder", ""),
            cause: AbandonCause::Operator,
            reason: "not wanted".into(),
            authority: Ref::new("granted"),
        };
        convoys.apply("fix-it", abandon, Timestamp(2_000_000)).expect("abandoned");
        assert_eq!(convoys.retire(&launch, Timestamp(3_000_000)), Ok(Retirement::Retired));
    }
    settled(&service).await;
    let (found, steps) = steps_of(|| records.failed_since(time(0)));
    let found = found.expect("read").into_iter().map(|record| record.name).collect::<Vec<_>>();
    assert_eq!(found, [failed]);
    steps
}

// Behaviour: the launches that failed are found without the log of any other that has retired.
#[tokio::test]
async fn the_failed_are_found_without_the_log_of_any_other_retired() {
    count_steps();
    let few = steps_to_find_the_failed_beside(3).await;
    assert!(few > 0, "the failed launch's end is read from the log");
    assert_eq!(steps_to_find_the_failed_beside(60).await, few);
}

// Behaviour: a launch's admission document is read when it is asked for and kept by no one, open or
// retired, by name or through the search for a role's newest launch.
#[tokio::test]
async fn no_read_keeps_a_launchs_admission() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service_at(&dir, HOME);
    let convoys = Convoys::open(HOME, &service).expect("open");
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&service), Arc::default(), OpenAwaiting::open(&service).expect("open records"))
        .expect("records");
    let launch = admitted(&convoys);
    settled(&service).await;
    let read = || records.get(&launch, None).expect("read").expect("held").admission.expect("started");
    let newest = || records.newest_holding("fixer", Some("fleet")).expect("read").expect("held").admission.expect("started");
    let not_kept = || {
        for reader in [&read as &dyn Fn() -> Arc<AdmissionDocument>, &newest] {
            let read = {
                let read = reader();
                assert_eq!(*read, document());
                Arc::downgrade(&read)
            };
            assert!(read.upgrade().is_none());
        }
    };
    not_kept();
    failed_and_retired(&convoys, &launch);
    settled(&service).await;
    not_kept();
}

// Behaviour (#3108): a replica given a retired launch by a snapshot reads how it ended, and when,
// as its home does, from the end entry the snapshot carries; the home's end event, sent to the
// replica afterwards, is a duplicate there and changes nothing.
#[tokio::test]
async fn a_replica_snapshotted_a_retired_launch_reads_its_end() {
    let (dir_b, dir_a) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
    let home_b = service_at(&dir_b, "home-b");
    let convoys = Convoys::open("home-b", &home_b).expect("open");
    let launch = admitted(&convoys);
    let ended = failed_and_retired(&convoys, &launch);

    let home_a = service_at(&dir_a, HOME);
    assert!(round(&home_b, None, &home_a).snapshot);
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&home_a), Arc::default(), OpenAwaiting::open(&home_a).expect("open records"))
        .expect("records");
    settled(&home_a).await;
    let record = records.get(&launch, Some("home-b")).expect("read").expect("the replica");
    assert!(record.retired);
    assert_eq!(record.ended, Some(Ending::Held(ConvoyEnd::Failed { reason: "coder failed".into() }, time(2))));

    let end = home_b
        .with_store(|store| store.read()?.changes_since("home-b", ended - 1, 1))
        .expect("the home's log")
        .pop()
        .filter(|event| event.home_seq == ended)
        .expect("the end event");
    let applied = home_a
        .with_store(|store| {
            let mut write = store.write()?;
            let applied = write.apply(&end)?;
            write.commit()?;
            Ok(applied)
        })
        .expect("apply");
    assert!(matches!(applied, Applied::Duplicate(_)), "{applied:?}");
    settled(&home_a).await;
    let record = records.get(&launch, Some("home-b")).expect("read").expect("the replica");
    assert_eq!(record.ended, Some(Ending::Held(ConvoyEnd::Failed { reason: "coder failed".into() }, time(2))));
}

// Behaviour (#3108): a replica holding a retired launch by snapshot resumes from its own
// watermark with the home's tail, as any replica does, and the launch's expunge there takes the
// end entry its snapshot carried with the rest of it.
#[tokio::test]
async fn a_replica_resumes_past_a_carried_end_and_an_expunge_takes_it() {
    let (dir_b, dir_a) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
    let home_b = service_at(&dir_b, "home-b");
    let convoys = Convoys::open("home-b", &home_b).expect("open");
    let launch = admitted(&convoys);
    let ended = failed_and_retired(&convoys, &launch);
    let home_a = service_at(&dir_a, HOME);
    assert!(round(&home_b, None, &home_a).snapshot);

    // At its home, the retired launch is deleted; the replica resumes with the delete.
    let id = home_b
        .with_store(|store| {
            let mut write = store.write()?;
            let id = write.resolve(<Resource<Convoy> as Kind>::CODE, &launch, "home-b")?.expect("held");
            let version = write.load_snapshot(id)?.expect("its rows").version;
            let change = write.open_change(&NewChange::new("test", Timestamp(4_000_000)))?;
            write.delete::<Resource<Convoy>>(Stamp { id, version }, change)?;
            write.commit()?;
            Ok(id)
        })
        .expect("deleted at its home");
    let resume = |label: &str| {
        let cursor = home_a.watermark("home-b").expect("cursor").home_seq;
        let resumed = round(&home_b, Some(cursor), &home_a);
        assert!(!resumed.snapshot, "a resume from the replica's watermark is a tail: {label}");
        assert_eq!(resumed.applied, 1, "{label}");
    };
    resume("the delete");

    // Then expunged, which the replica applies in turn.
    home_b
        .with_store(|store| {
            let mut write = store.write()?;
            let change = write.open_change(&NewChange::new("test", Timestamp(5_000_000)))?;
            write.expunge::<Resource<Convoy>>(id, change)?;
            write.commit()
        })
        .expect("expunged at its home");
    resume("the expunge");
    // They go once every snapshot kept is past the expunge; the second is a later one.
    home_a.with_store(|store| store.snapshot_now()).expect("a snapshot");
    home_b
        .with_store(|store| {
            let mut write = store.write()?;
            write.open_change(&NewChange::new("test", Timestamp(6_000_000)))?;
            write.commit()
        })
        .expect("a later write");
    let cursor = home_a.watermark("home-b").expect("cursor").home_seq;
    round(&home_b, Some(cursor), &home_a);
    home_a.with_store(|store| store.snapshot_now()).expect("a snapshot");
    let held = home_a.with_store(|store| store.read()?.changes_since("home-b", 0, 1_000)).expect("the replica's log");
    assert!(held.iter().all(|event| event.home_seq != ended), "the carried end goes with the launch: {held:?}");
}

// Behaviour (#3108): a replica restored from a snapshot that carries no end entry (one an earlier
// generation served) holds a retired launch without the entry saying how it ended. Retired is
// ended: the launch reads as ended, how not held here, in a read by name and
// joined for its readers, whose phase is terminal, so nothing counts it as live.
#[tokio::test]
async fn a_retired_launch_whose_end_is_not_held_reads_as_ended() {
    let (dir_b, dir_a) = (tempfile::tempdir().expect("tempdir"), tempfile::tempdir().expect("tempdir"));
    let registry = flotilla_provisioning::stored::decided_registry().expect("registry");
    // A home whose store declares nothing a Convoy snapshot carries.
    let home_b = Arc::new(Service::open(&dir_b.path().join("decided.sqlite"), "home-b", registry).expect("store"));
    let convoys = Convoys::open("home-b", &home_b).expect("open");
    let launch = admitted(&convoys);
    failed_and_retired(&convoys, &launch);

    let home_a = service_at(&dir_a, HOME);
    assert!(round(&home_b, None, &home_a).snapshot);
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&home_a), Arc::default(), OpenAwaiting::open(&home_a).expect("open records"))
        .expect("records");
    settled(&home_a).await;
    let record = records.get(&launch, Some("home-b")).expect("a retired launch reads").expect("the replica");
    assert!(record.retired);
    assert_eq!(record.ended, Some(Ending::NotHeld));
    let named = records.named(&launch, Some("home-b")).expect("read by name");
    assert_eq!((named.records.len(), named.unreadable.len()), (1, 0), "{named:?}");

    assert!(record.is_terminal(&[]), "a retired launch is not live");
    let read = ConvoyRead::derived(record, &BTreeMap::new(), &BTreeSet::new(), None, false);
    assert_eq!(read.phase, ConvoyPhase::Ended);
    assert!(read.is_over());
    assert_eq!((read.disposition(), read.finished_at()), (None, None), "how and when it ended are not held here");
    assert_eq!(read.message(), Some(ConvoyRecord::END_NOT_HELD));
}

// Behaviour: a crew that hands its work to a crew it fans out reads as handed back, under its old
// crew; the new crew reads under its vessel and owns the work.
#[tokio::test]
async fn a_handoff_reads_as_handed_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir);
    let convoys = Convoys::open(HOME, &service).expect("open");
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&service), Arc::default(), OpenAwaiting::open(&service).expect("open records"))
        .expect("records");
    convoys.world(|world| world.projects.put(&Ref::new(project().as_str()), ()));
    let reserved = convoys.reserve("fix-it", Timestamp(1_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, request(), flotilla_engine_convoys::admitting::Uniqueness::of(&request()), Timestamp(1_000_000))
        .expect("admitted");
    let (coder, reviewer) = (SeatName::new("coder", ""), SeatName::new("reviewer", "work"));
    convoys.world(|world| world.authority.put(&Ref::new("handoff"), true));
    let add = AddSeat {
        seat: reviewer.clone(),
        parent: coder.clone(),
        supervised_by: project().child(flotilla_address::Kind::Role, "operator").expect("operator"),
        by: coder.clone(),
        authority: Ref::new("handoff"),
    };
    convoys.apply("fix-it", add, Timestamp(2_000_000)).expect("seated");
    let reassign = Reassign { promise: PromiseId(0), to: reviewer, by: coder, authority: Authority::Owner };
    convoys.apply("fix-it", reassign, Timestamp(3_000_000)).expect("reassigned");

    let launch = convoys.get("fix-it").expect("the log reads").expect("launch").name().to_owned();
    settled(&service).await;
    let record = records.get(&launch, None).expect("read").expect("held");
    assert!(record.seats["work"]["coder"].handed_back);
    assert!(!record.seats["work"]["reviewer"].handed_back);
    // The added seat names the seat it was added under, which asked for it (#4959).
    assert_eq!(record.seats["work"]["reviewer"].parent.as_ref().map(|(_, role)| role.as_str()), Some("coder"));
    assert_eq!(record.seats["work"]["coder"].parent, None);
    assert_eq!(record.promises["work"].keys().collect::<Vec<_>>(), ["reviewer"]);
}

// Behaviour: what a convoy's record alone says is read without the admission document it names: with
// every document gone from the store, only the read of the whole record fails.
#[tokio::test]
async fn a_convoy_read_by_name_for_its_own_fields_fetches_no_document() {
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir);
    let convoys = Convoys::open(HOME, &service).expect("open");
    let records = EngineConvoyRecords::new(HOME, Arc::clone(&service), Arc::default(), OpenAwaiting::open(&service).expect("open records"))
        .expect("records");
    convoys.world(|world| world.projects.put(&Ref::new(project().as_str()), ()));
    let reserved = convoys.reserve("fix-it", Timestamp(1_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, request(), flotilla_engine_convoys::admitting::Uniqueness::of(&request()), Timestamp(1_000_000))
        .expect("admitted");
    let launch = convoys.get("fix-it").expect("the log reads").expect("launch").name().to_owned();
    settled(&service).await;
    assert_eq!(records.get(&launch, None).expect("reads").expect("held").admission.as_deref(), Some(&document()));

    let documents = rusqlite::Connection::open(dir.path().join("decided.sqlite")).expect("the store's file");
    documents.execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM document;").expect("the documents go");

    let listed = ListedConvoy {
        name: launch.clone(),
        home: HOME.into(),
        read: Some(ListedRecord { open: true, project: "fleet".into(), title: None, started_by: None }),
    };
    assert_eq!(records.copies(&launch), Ok(vec![listed.clone()]));
    assert_eq!(records.unretired(), Ok(vec![listed]));
    assert_eq!(records.copies("no-such-launch#1"), Ok(Vec::new()));
    let whole = records.get(&launch, None);
    assert!(whole.is_err(), "a read of the whole record needs its admission: {whole:?}");
}

// Behaviour (#5696): a later home's launch says nowhere in its own fields who asked for it: not in
// its admission document, nor in the edges that link, unlink, rename and abandon it. A follower
// reads it and lists it, open and retired, from the home's entries and from a full copy, and names
// no one in their place.
#[tokio::test]
async fn a_followed_launch_naming_no_one_reads_open_and_retired() {
    let dirs = [(); 3].map(|()| tempfile::tempdir().expect("tempdir"));
    let home_b = service_at(&dirs[0], "home-b");
    let convoys = Convoys::open("home-b", &home_b).expect("open");
    convoys.world(|world| world.projects.put(&Ref::new(project().as_str()), ()));
    convoys.world(|world| world.authority.put(&Ref::new("granted"), true));
    let named_none = AdmissionDocument { dispatching_principal_ref: None, ..document() };
    let request = ConvoyRequest {
        admission: Some(Frozen::new(AdmissionBytes::new(named_none.encode().expect("encode"))).expect("freeze")),
        ..request()
    };
    let reserved = convoys.reserve("fix-it", Timestamp(1_000_000)).expect("reserved");
    convoys
        .create_reserved(&reserved, request.clone(), flotilla_engine_convoys::admitting::Uniqueness::of(&request), Timestamp(1_000_000))
        .expect("admitted");
    let launch = convoys.get("fix-it").expect("the log reads").expect("launch").name().to_owned();

    let follower = service_at(&dirs[1], HOME);
    assert!(round(&home_b, None, &follower).snapshot);
    let follow = |follower: &Service| {
        let held = follower.with_store(|store| Ok(store.applied_watermark("home-b").home_seq)).expect("watermark");
        assert!(!round(&home_b, Some(held), follower).snapshot, "the home's own entries");
    };
    let authority = || Ref::new("granted");
    let subject = |number| stored_change_request_address("github.com", "o/r", number, &[]).expect("change request");
    let link = |number| Link { subject: subject(number), source: LinkSource::Operator, by: None, authority: authority() };
    convoys.apply("fix-it", link(1), Timestamp(1_500_000)).expect("linked");
    convoys.apply("fix-it", link(2), Timestamp(1_500_000)).expect("linked");
    convoys.apply("fix-it", Unlink { subject: subject(2), by: None, authority: authority() }, Timestamp(1_500_000)).expect("unlinked");
    convoys.apply("fix-it", Rename { title: "renamed".into(), by: None, authority: authority() }, Timestamp(1_500_000)).expect("renamed");
    follow(&follower);

    let copied = service_at(&dirs[2], "home-c");
    let check = async |service: &Arc<Service>, ended: Option<Ending>| {
        settled(service).await;
        let open = OpenAwaiting::open(service).expect("open records");
        let records = EngineConvoyRecords::new(service.home(), Arc::clone(service), Arc::default(), open).expect("records");
        let record = records.get(&launch, Some("home-b")).expect("reads").expect("held");
        // A listing holds the launches not retired.
        let open = usize::from(ended.is_none());
        assert_eq!(record.ended, ended);
        assert_eq!(record.dispatching_principal(), None);
        let listed = records.every().expect("every");
        assert_eq!((listed.records.len(), listed.unreadable.len()), (open, 0));
    };
    check(&follower, None).await;

    let abandon = Abandon { by: None, cause: AbandonCause::Failed, reason: "coder failed".into(), authority: authority() };
    convoys.apply("fix-it", abandon, Timestamp(2_000_000)).expect("abandoned");
    assert_eq!(convoys.retire(&launch, Timestamp(3_000_000)), Ok(Retirement::Retired));
    follow(&follower);
    assert!(round(&home_b, None, &copied).snapshot);
    for service in [&follower, &copied] {
        check(service, Some(Ending::Held(ConvoyEnd::Failed { reason: "coder failed".into() }, time(2)))).await;
    }
}
