use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, TimeZone, Utc};
use flotilla_schema::By;

use super::{ConvoyEnd, ConvoyNotes, ConvoyRecord, CrewNotes, Ending, SeatRecord, WorkFacts};
use crate::{
    attentions::{reason_of, Attention, Fact, Reclaiming},
    convoy::{
        admission::{AdmissionDocument, EarlierDispatcher},
        promises::{Promise, PromiseKind, PromiseSource, PromiseState, Submission, SubmissionVerdict},
        view::VesselReading,
        ConvoyAttention, ConvoyPhase, CrewWorkPhase, WorkPhase, WorkflowSnapshot,
    },
    convoy_reads::ConvoyRead,
    workflow_template::{CrewSource, CrewSpec, Selector, VesselRequirement},
    VesselPhase,
};

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0).single().expect("time")
}

fn agent(role: &str) -> CrewSpec {
    CrewSpec::builder()
        .role(role.to_owned())
        .source(CrewSource::Agent { selector: Selector::for_capability("code"), prompt: None, brief_template: None })
        .build()
}

/// One work, `work`, crewed by `coder` (eager: the first agent) and `reviewer` (latent).
fn snapshot() -> WorkflowSnapshot {
    WorkflowSnapshot {
        cascade: None,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
        vessels: vec![VesselRequirement::builder().name("work".to_owned()).crew(vec![agent("coder"), agent("reviewer")]).build()],
    }
}

fn promise(role: &str, state: PromiseState) -> Promise {
    Promise {
        id: format!("template/{role}"),
        vessel: "work".into(),
        role: role.into(),
        source: PromiseSource::Template,
        kind: PromiseKind::Pr,
        state,
        retraction_reason: None,
        submissions: Vec::new(),
    }
}

fn record(coder: PromiseState) -> ConvoyRecord {
    ConvoyRecord {
        made_by: By::Nobody,
        title: None,
        name: "fix-it#7".into(),
        home: "home-a".into(),
        version: 12,
        launch_of: "fix-it".into(),
        launch: 7,
        project: "flotilla".into(),
        workflow_ref: Some("single".into()),
        stored_role: None,
        admission: Some(Arc::new(AdmissionDocument {
            workflow_snapshot: snapshot(),
            placement_decision: None,
            placement_policy: None,
            role: "fixer".into(),
            standing: None,
            naming: None,
            dispatching_principal_ref: Some(EarlierDispatcher { namespace: "flotilla".into(), name: "robert".into() }),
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
        })),
        wanted: None,
        failures: 0,
        last_failure_at: None,
        admitted_at: at(100),
        ended: None,
        retired: false,
        seats: BTreeMap::new(),
        promises: BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), vec![promise("coder", coder)])]))]),
        subjects: Vec::new(),
        unlinked: Vec::new(),
        features: Vec::new(),
    }
}

fn ready() -> BTreeMap<String, WorkFacts> {
    BTreeMap::from([(
        "work".into(),
        WorkFacts {
            reading: VesselReading::At(VesselPhase::Ready),
            ready_at: None,
            started_at: Some(at(110)),
            finished_at: None,
            message: None,
        },
    )])
}

/// `record` as its home reads it, its work's vessel ready.
fn read(record: &ConvoyRecord, working: &BTreeSet<(String, String)>, notes: Option<ConvoyNotes>) -> ConvoyRead {
    ConvoyRead::derived(record.clone(), &ready(), working, notes, true)
}

fn seat(work: &str, role: &str) -> (String, String) {
    (work.to_owned(), role.to_owned())
}

// Behaviour: a launch reads its phases from its records and the facts joined to it.
#[test]
fn a_launch_reads_its_phases_from_its_records_and_joins() {
    let record = record(PromiseState::Open);
    let live = BTreeSet::from([seat("work", "coder"), seat("work", "reviewer")]);
    let working = record.working(&live, None);
    assert_eq!(working, BTreeSet::from([seat("work", "coder")]), "only the eager seat works from its launch");

    let status = read(&record, &working, None);
    assert_eq!((status.name(), status.role()), ("fix-it#7", "fixer"));
    assert_eq!(status.phase, ConvoyPhase::Active);
    assert_eq!(status.work["work"].phase, WorkPhase::Running);
    assert_eq!(status.work["work"].started_at, Some(at(110)));
    assert_eq!(status.crew["work"]["coder"].phase, CrewWorkPhase::Working);
    assert_eq!(status.crew["work"]["reviewer"].phase, CrewWorkPhase::Pending);
    assert_eq!(status.finished_at(), None);
}

// Behaviour: a latent seat works once its home has delivered its task, which only that home
// knows; its home's notes also carry what it observes, such as attention.
#[test]
fn a_latent_seat_works_once_its_task_is_delivered() {
    let record = record(PromiseState::Open);
    let live = BTreeSet::from([seat("work", "coder"), seat("work", "reviewer")]);
    let notes = ConvoyNotes {
        attention: Some(ConvoyAttention { source: "turn".into(), reason: "a turn is queued".into(), raised_at: at(120) }),
        crew: BTreeMap::from([(
            "work".into(),
            BTreeMap::from([("reviewer".into(), CrewNotes { task_assigned: true, ..CrewNotes::default() })]),
        )]),
        ..ConvoyNotes::default()
    };
    let working = record.working(&live, Some(&notes));
    assert_eq!(working, live);
    let status = read(&record, &working, Some(notes));
    assert_eq!(status.crew["work"]["reviewer"].phase, CrewWorkPhase::Working);
    assert!(status.crew["work"]["reviewer"].task_assigned);
    assert_eq!(status.attention().map(|attention| attention.reason.as_str()), Some("a turn is queued"));
}

// Behaviour: a seat's verdict fails its work and the convoy, with the verdict's reason on the
// seat; how a launch ended is read from its end, with the end's reason or disposition.
#[test]
fn a_launch_reads_its_verdicts_and_how_it_ended() {
    let mut failed = record(PromiseState::Open);
    failed.seats = BTreeMap::from([(
        "work".into(),
        BTreeMap::from([("coder".into(), SeatRecord { failed: Some("it looped".into()), ..SeatRecord::default() })]),
    )]);
    let none = BTreeSet::new();
    let status = read(&failed, &none, None);
    assert_eq!(status.crew["work"]["coder"].phase, CrewWorkPhase::Failed);
    assert_eq!(status.crew["work"]["coder"].message.as_deref(), Some("it looped"));
    assert_eq!(status.work["work"].phase, WorkPhase::Failed);
    assert_eq!(status.phase, ConvoyPhase::Failed);
    assert_eq!(status.message().as_deref(), Some("crew coder failed: it looped"), "before its end records why");

    failed.ended = Some(Ending::Held(ConvoyEnd::Failed { reason: "coder failed".into() }, at(200)));
    let status = read(&failed, &none, None);
    assert_eq!(
        (status.phase, status.message().as_deref(), status.finished_at()),
        (ConvoyPhase::Failed, Some("coder failed"), Some(at(200)))
    );

    let mut delivered = record(PromiseState::Kept);
    delivered.ended = Some(Ending::Held(ConvoyEnd::Delivered { disposition: "landed".into() }, at(300)));
    let status = read(&delivered, &none, None);
    assert_eq!((status.phase, status.disposition(), status.finished_at()), (ConvoyPhase::Landed, Some("landed"), Some(at(300))));
    assert_eq!(status.work["work"].phase, WorkPhase::Complete);
    assert_eq!(status.crew["work"]["coder"].phase, CrewWorkPhase::Done);
}

fn submitted(reference: &str, kept_at: Option<DateTime<Utc>>) -> Submission {
    Submission {
        reference: reference.into(),
        metadata: BTreeMap::new(),
        submitted_at: Some(at(140)),
        verdict: kept_at.map(|at| SubmissionVerdict { accepted: true, who: "engine".into(), at, why: "kept".into() }),
    }
}

// Behaviour (#3108 Q5): a seat's claim is derived from its promises. Once all are settled, the
// seat reads finished when the last was kept, with the decision ledger it submitted; while one
// is still unsettled it has no claim.
#[test]
fn a_seat_claims_when_its_last_promise_is_kept() {
    let mut record = record(PromiseState::Kept);
    let promises = record.promises.get_mut("work").and_then(|roles| roles.get_mut("coder")).expect("coder's promises");
    promises[0].submissions = vec![submitted("https://github.com/o/r/pull/1", Some(at(150)))];
    let mut ledger = promise("coder", PromiseState::Submitted);
    ledger.id = "template/decision-ledger".into();
    ledger.kind = PromiseKind::DecisionLedger;
    ledger.submissions = vec![submitted("decision-ledger-fix-it-7", None)];
    promises.push(ledger);
    let kept_at = |at| {
        BTreeMap::from([("work".into(), BTreeMap::from([("coder".into(), SeatRecord { kept_at: Some(at), ..SeatRecord::default() })]))])
    };
    record.seats = kept_at(at(150));
    let none = BTreeSet::new();

    let status = read(&record, &none, None);
    let coder = &status.crew["work"]["coder"];
    assert_ne!(coder.phase, CrewWorkPhase::Done);
    assert_eq!((coder.finished_at, coder.decision_ledger_ref.as_deref()), (None, None), "no claim while the ledger is unsettled");

    let ledger = &mut record.promises.get_mut("work").and_then(|roles| roles.get_mut("coder")).expect("coder's promises")[1];
    ledger.state = PromiseState::Kept;
    ledger.submissions = vec![submitted("decision-ledger-fix-it-7", Some(at(170)))];
    record.seats = kept_at(at(170));
    let status = read(&record, &none, None);
    let coder = &status.crew["work"]["coder"];
    assert_eq!(coder.phase, CrewWorkPhase::Done);
    assert_eq!(coder.finished_at, Some(at(170)), "claimed when the last promise was kept");
    assert_eq!(coder.decision_ledger_ref.as_deref(), Some("decision-ledger-fix-it-7"));
    assert_eq!(status.phase, ConvoyPhase::Landing);
}

// Behaviour (#3108): a seat the launch's end overtook reads the end, with its disposition or
// reason, never Working or Failed; a seat that finished before the end keeps its own reading.
#[test]
fn a_seat_the_end_overtook_reads_the_end() {
    let none = BTreeSet::new();
    // Delivered: the reviewer owed no promise and was never given its task.
    let mut delivered = record(PromiseState::Kept);
    delivered.ended = Some(Ending::Held(ConvoyEnd::Delivered { disposition: "merged".into() }, at(300)));
    let status = read(&delivered, &none, None);
    assert_eq!(status.crew["work"]["coder"].phase, CrewWorkPhase::Done);
    assert_eq!(status.crew["work"]["reviewer"].phase, CrewWorkPhase::Ended);
    assert_eq!(status.crew["work"]["reviewer"].message.as_deref(), Some("merged"));

    // Abandoned while the coder was working: it did not fail.
    let mut abandoned = record(PromiseState::Open);
    abandoned.ended = Some(Ending::Held(ConvoyEnd::Abandoned { reason: "operator stopped it".into() }, at(300)));
    let working = BTreeSet::from([seat("work", "coder")]);
    let status = read(&abandoned, &working, None);
    assert_eq!(status.phase, ConvoyPhase::Abandoned);
    assert_eq!(status.crew["work"]["coder"].phase, CrewWorkPhase::Ended);
    assert_eq!(status.crew["work"]["coder"].message.as_deref(), Some("operator stopped it"));

    // A seat that failed before the end stays Failed, with its own reason.
    let mut failed = record(PromiseState::Open);
    failed.seats = BTreeMap::from([(
        "work".into(),
        BTreeMap::from([("coder".into(), SeatRecord { failed: Some("it looped".into()), ..SeatRecord::default() })]),
    )]);
    failed.ended = Some(Ending::Held(ConvoyEnd::Failed { reason: "coder failed".into() }, at(200)));
    let status = read(&failed, &none, None);
    assert_eq!(status.crew["work"]["coder"].phase, CrewWorkPhase::Failed);
    assert_eq!(status.crew["work"]["coder"].message.as_deref(), Some("it looped"));
    assert_eq!(status.crew["work"]["reviewer"].phase, CrewWorkPhase::Ended);
}

// Behaviour: a launch no pass has noted reads every record of a kind from its unread note until a
// pass notes what it reads or completes without reading; a noted launch's unread note adds to
// what it reads; an ended launch reads nothing.
#[test]
fn an_unread_note_reads_every_record_until_a_pass_notes_its_own() {
    let memory = super::ConvoyMemory::default();
    let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<BTreeSet<_>>();
    memory.note_evidence_unread("c", "ChangeRequest", names(&["cr-1"]));
    assert_eq!(memory.reading("ChangeRequest", "cr-9"), ["c"]);
    assert!(memory.reading("Artifact", "a-9").is_empty(), "only the kind noted");
    assert_eq!(memory.readers("ChangeRequest"), names(&["c"]));

    memory.note_evidence("c", "ChangeRequest", names(&["cr-2"]));
    assert!(memory.reading("ChangeRequest", "cr-9").is_empty());
    assert_eq!(memory.reading("ChangeRequest", "cr-2"), ["c"]);
    memory.note_evidence_unread("c", "ChangeRequest", names(&["cr-1"]));
    assert!(memory.reading("ChangeRequest", "cr-9").is_empty(), "a noted launch keeps its note");
    assert_eq!(memory.reading("ChangeRequest", "cr-1"), ["c"]);
    assert_eq!(memory.reading("ChangeRequest", "cr-2"), ["c"]);

    memory.note_evidence_unread("d", "ChangeRequest", names(&["cr-4"]));
    memory.settle_evidence("d", "ChangeRequest");
    assert_eq!(memory.reading("ChangeRequest", "cr-9"), Vec::<String>::new(), "a completed pass reads what it noted first");
    assert_eq!(memory.reading("ChangeRequest", "cr-4"), ["d"]);

    memory.note_evidence("e", "ChangeRequest", BTreeSet::new());
    memory.note_evidence_unread("e", "ChangeRequest", BTreeSet::new());
    assert!(!memory.readers("ChangeRequest").contains("e"), "a pass that read none is a note");

    memory.drop_evidence("c");
    memory.drop_evidence("d");
    assert!(memory.readers("ChangeRequest").is_empty());
    memory.note_evidence_unread("c", "ChangeRequest", BTreeSet::new());
    assert_eq!(memory.reading("ChangeRequest", "cr-9"), ["c"], "an ended launch's notes are gone");
}

// Behaviour: what the notes, their changes and the evidence reads say they hold is what dropping
// them frees, after launches were noted, noted again and forgotten.
#[test]
fn the_notes_claim_what_dropping_them_frees() {
    let live = || rigging_alloc::thread().expect("counters").sum().live_bytes();
    let memory = super::ConvoyMemory::default();
    let launch = |n: usize| format!("convoy-{n:032x}#{}", 1000 + n);
    for n in 0..900 {
        memory.update(&launch(n % 300), |notes| {
            let seat = notes.crew.entry("work".into()).or_default().entry(format!("coder-{}", n % 3)).or_default();
            seat.stall_report = Some(format!("report {n} {}", "of what was tried ".repeat(8)));
        });
        let records = (0..n % 6).map(|at| format!("change-request-{:032x}", n + at)).collect();
        memory.note_evidence(&launch(n % 300), "ChangeRequest", records);
    }
    for n in (0..300).step_by(4) {
        memory.forget(&launch(n));
        memory.drop_evidence(&launch(n));
    }
    let (claimed, before) = (memory.held.iter().map(|figure| figure.bytes()).sum::<i64>(), live());
    let changes = memory.changes.clone();
    drop(memory);
    let freed = before - live();
    drop(changes);
    assert!((claimed - freed).abs() * 10 <= freed, "claimed {claimed}, freed {freed}");
}

// Behaviour: whatever a person is told, its first line says in words what happened and to whom, by
// the name people call the convoy, never its record's, and the reason reads back without it.
#[test]
fn a_person_is_told_whom_it_happened_to() {
    let mut convoy = record(PromiseState::Open);
    convoy.name = "convoy-c734df0d#217964".into();
    let of = || "convoy-c734df0d#217964".to_owned();
    let vessel = || "work".to_owned();
    let (project, role) = (|| "flotilla".to_owned(), || "coder".to_owned());
    let stalled = |role| Fact::Stalled { convoy: of(), role, person: None };
    let told = |fact, reason: &str, convoy: &ConvoyRecord| {
        let body = Attention::new(fact, reason, at(0)).told(Some(convoy));
        assert_eq!(reason_of(&body), reason);
        assert_eq!(reason_of(reason), reason);
        body.strip_suffix(&format!("\n\n{reason}")).unwrap_or_else(|| panic!("{body}")).to_owned()
    };
    for (fact, reason, line) in [
        (Fact::VesselFailed { convoy: of(), vessel: vessel() }, "no such image", "fixer failed"),
        (stalled(Some(role())), "Which file?\n\nSupervise it.", "fixer stopped and needs you"),
        (stalled(Some(role())), "Waiting at a prompt: Bash: ls", "fixer needs your input"),
        (stalled(None), "full", "fixer stopped and needs you"),
        (Fact::Hold { convoy: of() }, "why", "fixer couldn't be started again"),
        (Fact::Refused { project: project(), role: role(), convoy: of() }, "why", "fixer couldn't start"),
        (Fact::ReclaimRefused { convoy: of(), what: Reclaiming::Convoy }, "why", "fixer ended, but not all it used could be removed"),
        (
            Fact::CredentialRefresh { convoy: of(), vessel: vessel(), failures: BTreeMap::new() },
            "github: why",
            "fixer has credentials that can't be refreshed",
        ),
        (Fact::DeliveryHeld { session: "s".into(), convoy: of(), role: role() }, "why", "fixer isn't taking its messages"),
        (Fact::AccountLimit { convoy: of(), role: role() }, "why", "fixer stopped at its account's usage limit"),
        (Fact::AgentUnreachable { convoy: of(), vessel: vessel() }, "why", "fixer can't be reached in its vessel"),
        (Fact::ConversationEndLost { convoy: of(), role: role() }, "why", "fixer lost the end of its conversation"),
        (Fact::ConversationStartedAnew { convoy: of(), role: role() }, "why", "fixer started a new conversation"),
        (
            Fact::CheckoutLost { convoy: of(), host: "kiwi".into(), checkout: "demo-work".into() },
            "why",
            "fixer ended, and lost a checkout with its vessel",
        ),
        (
            Fact::CheckoutKept { convoy: of(), host: "kiwi".into(), checkout: "demo-work".into() },
            "why",
            "fixer ended, but not all it used could be removed",
        ),
    ] {
        assert_eq!(told(fact, reason, &convoy), line);
    }

    convoy.title = Some("Fix the parser".into());
    convoy.seats = BTreeMap::from([(
        "work".to_owned(),
        BTreeMap::from([("coder".to_owned(), SeatRecord::default()), ("reviewer".to_owned(), SeatRecord::default())]),
    )]);
    assert_eq!(told(stalled(Some(role())), "idle", &convoy), "coder in Fix the parser stopped and needs you");
    let failed = |convoy: &ConvoyRecord| told(Fact::VesselFailed { convoy: of(), vessel: vessel() }, "why", convoy);
    assert_eq!(failed(&convoy), "Fix the parser failed");
    convoy.title = Some("Fix the parser ".repeat(20));
    let long = failed(&convoy);
    assert!(long.starts_with("Fix the parser Fix") && long.ends_with("… failed") && long.chars().count() < 70, "{long}");
    // A standing role's convoy that has not started: each project may have a governor.
    (convoy.title, convoy.admission, convoy.stored_role) = (None, None, Some("governor".into()));
    assert_eq!(failed(&convoy), "The flotilla governor failed");
    convoy.stored_role = None;
    assert_eq!(failed(&convoy), "A convoy of flotilla failed");
}
