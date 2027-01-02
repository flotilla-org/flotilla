//! Convoys read from the engine's launches (#3108, #4412 C): each launch joined on each read with its
//! works' Vessel launches and their sessions, and with its home's notes at that home only. A read by
//! name and a listing of the same records agree, and each change to them names the launch it changes.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

use chrono::{DateTime, TimeZone, Utc};
use flotilla_protocol::LifecycleReading;
use flotilla_resources::{
    convoy_reads::{self, ConvoyRead},
    convoy_records::{
        ConvoyEnd, ConvoyListing, ConvoyMemory, ConvoyNotes, ConvoyRecord, ConvoyRecords, CrewNotes, Ending, UnreadableLaunch,
    },
    crew_changes::{self, CrewChange},
    held_joins::HeldJoins,
    lifecycle_reads::{LifecycleReads, ProvisioningKind, RecordChange},
    terminal_records::{
        TerminalLaunchRequest, TerminalObservations, TerminalProgram, TerminalRecord, TerminalRecords, TerminalRenewal, TerminalStart,
    },
    vessel_records::{VesselLaunchRequest, VesselRecord, VesselRecords, VesselStep},
    workflow_template::{CrewSource, CrewSpec, Selector, VesselRequirement},
    AdmissionDocument, ConvoyAttention, ConvoyPhase, ConvoySpec, CrewWorkPhase, WorkPhase, WorkflowSnapshot,
};
use futures::StreamExt;

pub(crate) const HERE: &str = "home-a";

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(seconds, 0).single().expect("time")
}

fn agent(role: &str) -> CrewSpec {
    CrewSpec::builder()
        .role(role.to_owned())
        .source(CrewSource::Agent { selector: Selector::for_capability("code"), prompt: None, brief_template: None })
        .build()
}

fn launch(name: &str, home: &str) -> ConvoyRecord {
    let snapshot = WorkflowSnapshot {
        cascade: None,
        exit: None,
        turn_delivery: Default::default(),
        stall_nudges: Default::default(),
        supervision: None,
        vessels: vec![VesselRequirement::builder().name("work".to_owned()).crew(vec![agent("coder"), agent("reviewer")]).build()],
    };
    let spec = ConvoySpec::builder().workflow_ref("review".into()).project_ref("flotilla".into()).build();
    let admission = AdmissionDocument::of(name, &spec, snapshot);
    ConvoyRecord::admitting(name, home, spec, admission, at(100)).expect("a launch name")
}

/// `name` held here, abandoned as "stopped", and retired when `retired`.
fn abandoned(name: &str, home: &str, retired: bool) -> ConvoyRecord {
    let mut record = launch(name, home);
    record.ended = Some(Ending::Held(ConvoyEnd::Abandoned { reason: "stopped".into() }, at(200)));
    record.retired = retired;
    record
}

fn session(vessel: &str, role: &str, reading: LifecycleReading) -> TerminalRecord {
    TerminalRecord {
        name: format!("terminal-{vessel}-{role}#1"),
        home: HERE.into(),
        environment: "env".into(),
        environment_home: HERE.into(),
        vessel: Some(vessel.into()),
        role: role.into(),
        pool: "cleat".into(),
        cwd: "/work".into(),
        program: TerminalProgram::Tool { command: "true".into() },
        requested_at: at(110),
        since: at(111),
        reading,
        waiting: None,
        facts: None,
        agent_session: None,
    }
}

/// The launch of `convoy`'s work `work`, held here, in `reading`.
fn vessel(convoy: &str, work: &str, reading: LifecycleReading) -> VesselRecord {
    let launch_of = flotilla_resources::vessel_resource_name(flotilla_resources::convoy::launch_of(convoy), work);
    VesselRecord {
        name: format!("{launch_of}#1"),
        home: HERE.into(),
        convoy: convoy.into(),
        convoy_home: HERE.into(),
        launch_of,
        host: "host-a".into(),
        requested_at: at(110),
        since: at(115),
        reading,
        realisation: None,
        units: Default::default(),
    }
}

fn ready_vessel(convoy: &str, work: &str) -> VesselRecord {
    vessel(convoy, work, LifecycleReading::Ready { identity: "env".into() })
}

struct Convoys {
    records: Mutex<Vec<ConvoyRecord>>,
    memory: ConvoyMemory,
    /// Launches held that cannot be read, which a listing leaves out as it does retired ones.
    unreadable: Mutex<Vec<UnreadableLaunch>>,
    told: tokio::sync::broadcast::Sender<RecordChange>,
}

impl Convoys {
    fn new(records: Vec<ConvoyRecord>) -> Self {
        Self {
            records: Mutex::new(records),
            memory: ConvoyMemory::default(),
            unreadable: Mutex::default(),
            told: tokio::sync::broadcast::channel(16).0,
        }
    }

    fn records(&self) -> Vec<ConvoyRecord> {
        self.records.lock().expect("records").clone()
    }

    /// Writes `record` in place of its launch's, tells the followers, as a committed
    /// edge does.
    fn commit(&self, record: ConvoyRecord) {
        let change = RecordChange::Changed { name: record.name.clone(), home: record.home.clone() };
        let mut records = self.records.lock().expect("records");
        records.retain(|held| (&held.name, &held.home) != (&record.name, &record.home));
        records.push(record);
        drop(records);
        let _ = self.told.send(change);
    }
}

impl ConvoyRecords for Convoys {
    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        Vec::new()
    }

    fn home(&self) -> &str {
        HERE
    }

    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let home = home.unwrap_or(HERE);
        Ok(self.records().into_iter().find(|record| record.name == name && record.home == home))
    }
    fn named(&self, name: &str, home: Option<&str>) -> Result<ConvoyListing, String> {
        let records = match home {
            Some(home) => self.get(name, Some(home))?.into_iter().collect(),
            None => {
                let records: Vec<_> = self.records().into_iter().filter(|record| record.name == name).collect();
                records
            }
        };
        let unreadable = self.unreadable.lock().expect("unreadable").clone();
        let unreadable =
            unreadable.into_iter().filter(|launch| launch.name == name && home.is_none_or(|home| launch.home == home)).collect();
        Ok(ConvoyListing { records, unreadable })
    }
    fn newest(&self, of: &str, _project: &str, home: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let home = home.unwrap_or(HERE);
        Ok(self.records().into_iter().filter(|record| record.launch_of == of && record.home == home).max_by_key(|record| record.launch))
    }
    fn holds(&self, _: &str, _: Option<&str>) -> Result<Option<flotilla_resources::convoy_records::LaunchHolds>, String> {
        unreachable!("a reader reads no holds")
    }
    fn over(&self, _: &str) -> Result<Option<(String, flotilla_resources::convoy_records::Over)>, String> {
        unreachable!("these readers read each convoy whole")
    }
    fn holds_vessel(&self, _: &dyn Fn(&str, &str) -> Result<bool, String>) -> Result<bool, String> {
        unreachable!("a convoy's readers ask for no vessel held")
    }
    fn newest_holding(&self, role: &str, project: Option<&str>) -> Result<Option<ConvoyRecord>, String> {
        let held = |record: &ConvoyRecord| {
            record.role() == role && !record.project.is_empty() && project.is_none_or(|project| record.project == project)
        };
        Ok(self.records().into_iter().filter(held).max_by_key(|record| record.admitted_at))
    }
    // A listing leaves retired launches out, as the engine's does.
    fn at(&self, home: &str) -> Result<ConvoyListing, String> {
        let records = self.records().into_iter().filter(|record| record.home == home && !record.retired).collect();
        Ok(ConvoyListing { records, unreadable: Vec::new() })
    }
    fn every(&self) -> Result<ConvoyListing, String> {
        let records: Vec<_> = self.records().into_iter().filter(|record| !record.retired).collect();
        Ok(ConvoyListing { records, unreadable: Vec::new() })
    }
    fn memory(&self) -> &ConvoyMemory {
        &self.memory
    }
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.told.subscribe()
    }
}

struct Terminals {
    records: Mutex<Vec<TerminalRecord>>,
    observations: TerminalObservations,
    told: tokio::sync::broadcast::Sender<RecordChange>,
}

impl Terminals {
    fn new(records: Vec<TerminalRecord>) -> Self {
        Self { records: Mutex::new(records), observations: TerminalObservations::default(), told: tokio::sync::broadcast::channel(16).0 }
    }

    fn records(&self) -> Vec<TerminalRecord> {
        self.records.lock().expect("terminals").clone()
    }

    fn commit(&self, record: TerminalRecord) {
        let change = RecordChange::Changed { name: record.name.clone(), home: record.home.clone() };
        let mut records = self.records.lock().expect("terminals");
        records.retain(|held| (&held.name, &held.home) != (&record.name, &record.home));
        records.push(record);
        drop(records);
        let _ = self.told.send(change);
    }
}

impl TerminalRecords for Terminals {
    fn home(&self) -> &str {
        HERE
    }

    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        Vec::new()
    }
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<TerminalRecord>, String> {
        let home = home.unwrap_or(HERE);
        Ok(self.records().into_iter().find(|record| record.name == name && record.home == home))
    }
    fn start(&self, _launch: &str, _home: Option<&str>) -> Result<Option<TerminalStart>, String> {
        Err("not started here".into())
    }
    fn named(&self, name: &str) -> Result<Vec<TerminalRecord>, String> {
        let named = self.records().into_iter().filter(|record| record.name == name || record.session_name() == name);
        let mut newest = BTreeMap::<String, TerminalRecord>::new();
        for record in named {
            if newest.get(&record.home).is_none_or(|held| held.launch_number() < record.launch_number()) {
                newest.insert(record.home.clone(), record);
            }
        }
        Ok(newest.into_values().collect())
    }
    fn at(&self, home: &str) -> Result<Vec<TerminalRecord>, String> {
        Ok(self.records().into_iter().filter(|record| record.home == home).collect())
    }
    fn live(&self) -> Result<Vec<TerminalRecord>, String> {
        Ok(self.records().into_iter().filter(|record| record.home == HERE && !record.reading.ended()).collect())
    }
    fn every(&self) -> Result<Vec<TerminalRecord>, String> {
        Ok(self.records())
    }
    fn of_vessel(&self, vessel: &str) -> Result<Vec<TerminalRecord>, String> {
        Ok(self.records().into_iter().filter(|record| record.vessel.as_deref() == Some(vessel)).collect())
    }
    fn of_environment(&self, _environment: &str, _home: &str) -> Result<Vec<TerminalRecord>, String> {
        Ok(Vec::new())
    }
    fn request(&self, _request: TerminalLaunchRequest) -> Result<String, String> {
        Err("not requested here".into())
    }
    fn renew(&self, _session: &str) -> Result<TerminalRenewal, String> {
        Err("not renewed here".into())
    }
    fn observations(&self) -> &TerminalObservations {
        &self.observations
    }
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.told.subscribe()
    }
}

struct Vessels {
    records: Mutex<Vec<VesselRecord>>,
    told: tokio::sync::broadcast::Sender<RecordChange>,
}

impl Vessels {
    fn records(&self) -> Vec<VesselRecord> {
        self.records.lock().expect("vessels").clone()
    }

    fn commit(&self, record: VesselRecord) {
        let change = RecordChange::Changed { name: record.name.clone(), home: record.home.clone() };
        let mut records = self.records.lock().expect("vessels");
        records.retain(|held| (&held.name, &held.home) != (&record.name, &record.home));
        records.push(record);
        drop(records);
        let _ = self.told.send(change);
    }
}

impl VesselRecords for Vessels {
    fn home(&self) -> &str {
        HERE
    }

    fn codes(&self) -> Vec<flotilla_resources::engine_records::KindCode> {
        Vec::new()
    }
    fn get(&self, name: &str, home: Option<&str>) -> Result<Option<VesselRecord>, String> {
        let home = home.unwrap_or(HERE);
        Ok(self.records().into_iter().find(|record| record.name == name && record.home == home))
    }
    fn launches(&self, convoy: &str, convoy_home: &str, launch_of: &str, home: Option<&str>) -> Result<Vec<VesselRecord>, String> {
        let home = home.unwrap_or(HERE);
        Ok(self
            .records()
            .into_iter()
            .filter(|record| {
                record.convoy == convoy && record.convoy_home == convoy_home && record.launch_of == launch_of && record.home == home
            })
            .collect())
    }
    fn at(&self, home: &str) -> Result<Vec<VesselRecord>, String> {
        Ok(self.records().into_iter().filter(|record| record.home == home).collect())
    }
    fn every(&self) -> Result<Vec<VesselRecord>, String> {
        Ok(self.records())
    }
    fn request(&self, _request: &VesselLaunchRequest) -> Result<Option<String>, String> {
        Err("not requested here".into())
    }
    fn step(&self, _name: &str, _step: &VesselStep) -> Result<VesselRecord, String> {
        Err("not stepped here".into())
    }
    fn realise(&self, _name: &str, _realisation: flotilla_resources::vessel_records::LeaseRealisation) -> Result<(), String> {
        Err("not realised here".into())
    }
    fn changes(&self) -> tokio::sync::broadcast::Receiver<RecordChange> {
        self.told.subscribe()
    }
}

pub(crate) struct Reads {
    convoys: Convoys,
    vessels: Vessels,
    terminals: Terminals,
    joins: HeldJoins,
    deliveries: flotilla_resources::launch_observations::DeliveryObservations,
}

impl Reads {
    pub(crate) fn new(convoys: Vec<ConvoyRecord>, vessels: Vec<VesselRecord>, terminals: Vec<TerminalRecord>) -> Arc<Self> {
        Arc::new(Self {
            convoys: Convoys::new(convoys),
            vessels: Vessels { records: Mutex::new(vessels), told: tokio::sync::broadcast::channel(16).0 },
            terminals: Terminals::new(terminals),
            joins: HeldJoins::default(),
            deliveries: Default::default(),
        })
    }
}

impl LifecycleReads for Reads {
    fn home(&self) -> Result<&str, String> {
        Ok(HERE)
    }
    fn try_reading(&self, _kind: ProvisioningKind, _name: &str, _origin: Option<&str>) -> Result<Option<LifecycleReading>, String> {
        Ok(None)
    }
    fn terminals(&self, _why: flotilla_resources::lifecycle_reads::TerminalsOnly) -> Result<&dyn TerminalRecords, String> {
        Ok(&self.terminals)
    }
    fn vessels(&self) -> Result<&dyn VesselRecords, String> {
        Ok(&self.vessels)
    }
    fn convoys(&self) -> Result<&dyn ConvoyRecords, String> {
        Ok(&self.convoys)
    }
    fn joins(&self) -> Result<&HeldJoins, String> {
        Ok(&self.joins)
    }

    fn deliveries(&self) -> Result<&flotilla_resources::launch_observations::DeliveryObservations, String> {
        Ok(&self.deliveries)
    }
}

/// Launch `name` as a read by name gives it.
fn read(reads: &Arc<Reads>, name: &str) -> ConvoyRead {
    convoy_reads::held(reads.as_ref(), name).expect("read by name")
}

/// Every launch a listing gives, by name.
fn listed(reads: &Arc<Reads>) -> BTreeMap<String, ConvoyRead> {
    convoy_reads::listed(reads.as_ref()).expect("list").convoys.into_iter().map(|convoy| (convoy.name().to_owned(), convoy)).collect()
}

fn attention(notes: &mut ConvoyNotes) {
    notes.attention = Some(ConvoyAttention { source: "turn".into(), reason: "queued".into(), raised_at: at(120) });
}

// Behaviour: a launch's work is Running on its ready Vessel launch, its eager seat working on its
// live session and its latent one once its home delivered its task. Its home's notes show at that
// home; another home's launch reads without them.
#[test]
fn a_launch_reads_with_its_vessels_sessions_and_home_notes() {
    let vessel = ready_vessel("fix-it#1", "work");
    let reads = Reads::new(
        vec![launch("fix-it#1", HERE), launch("other#1", "home-b")],
        vec![vessel.clone()],
        vec![
            session(&vessel.name, "coder", LifecycleReading::Ready { identity: "s1".into() }),
            session(&vessel.name, "reviewer", LifecycleReading::Ready { identity: "s2".into() }),
        ],
    );

    let convoy = read(&reads, "fix-it#1");
    assert_eq!((convoy.phase, convoy.origin()), (ConvoyPhase::Active, None));
    assert_eq!(convoy.work["work"].phase, WorkPhase::Running);
    assert_eq!((convoy.work["work"].started_at, convoy.work["work"].ready_at), (Some(at(110)), Some(at(115))));
    assert_eq!(convoy.crew["work"]["coder"].phase, CrewWorkPhase::Working);
    assert_eq!(convoy.crew["work"]["reviewer"].phase, CrewWorkPhase::Pending, "a latent seat waits for its task");

    reads.convoys.memory.update("fix-it#1", |notes: &mut ConvoyNotes| {
        attention(notes);
        notes.crew.entry("work".into()).or_default().insert("reviewer".into(), CrewNotes { task_assigned: true, ..CrewNotes::default() });
    });
    let convoy = read(&reads, "fix-it#1");
    assert_eq!(convoy.crew["work"]["reviewer"].phase, CrewWorkPhase::Working);
    assert_eq!(convoy.attention().map(|attention| attention.reason.as_str()), Some("queued"));

    reads.convoys.memory.update("other#1", attention);
    let other = read(&reads, "other#1");
    assert_eq!(other.origin(), Some("home-b"));
    assert_eq!(other.attention(), None, "another home's launch reads without this home's notes");
}

// Behaviour (#4412 C): a read by name and a listing of the same records agree, before and after
// each record a launch is joined with changes, and a launch's revision moves only with what it
// shows. Each change names the launch it changes, as a watcher relies on to read it again.
#[tokio::test(start_paused = true)]
async fn a_read_a_listing_and_a_change_agree_on_what_a_launch_shows() {
    let fixed = ready_vessel("fix-it#1", "work");
    let reads = Reads::new(
        vec![launch("fix-it#1", HERE), launch("other#1", HERE), launch("noted#1", HERE), launch("quiet#1", HERE)],
        vec![fixed.clone(), ready_vessel("other#1", "work")],
        vec![session(&fixed.name, "coder", LifecycleReading::Ready { identity: "s1".into() })],
    );
    let mut changes = crew_changes::changes(reads.clone());
    let mut shown = listed(&reads);
    let writes: [(&str, &dyn Fn()); 4] = [
        ("fix-it#1", &|| reads.terminals.commit(session(&fixed.name, "coder", LifecycleReading::Released))),
        ("other#1", &|| reads.vessels.commit(vessel("other#1", "work", LifecycleReading::Released))),
        ("noted#1", &|| {
            reads.convoys.memory.update("noted#1", attention);
        }),
        ("quiet#1", &|| reads.convoys.commit(abandoned("quiet#1", HERE, false))),
    ];
    for (name, write) in writes {
        write();
        assert_eq!(changes.next().await.as_ref().and_then(CrewChange::convoy), Some(name), "the change names its launch");
        let now = listed(&reads);
        let moved: BTreeSet<_> =
            now.values().filter(|convoy| convoy.revision() != shown[convoy.name()].revision()).map(|convoy| convoy.name()).collect();
        assert_eq!(moved, BTreeSet::from([name]), "only the launch written shows another state");
        for (name, convoy) in &now {
            assert_eq!(&read(&reads, name), convoy, "a read by name gives what the listing does");
        }
        shown = now;
    }
}

// Behaviour (#3108 retirement): a launch that ends reads with how it ended, in a listing too until
// it retires; then only a read by its name gives it.
#[test]
fn a_retired_launch_reads_by_name_with_its_ending() {
    let reads = Reads::new(vec![launch("fix-it#1", HERE), launch("open#1", HERE)], Vec::new(), Vec::new());
    for retired in [false, true] {
        reads.convoys.commit(abandoned("fix-it#1", HERE, retired));
        assert_eq!(listed(&reads).contains_key("fix-it#1"), !retired, "a listing leaves a retired launch out");
        let convoy = read(&reads, "fix-it#1");
        assert_eq!(
            (convoy.phase, convoy.message().as_deref(), convoy.finished_at()),
            (ConvoyPhase::Abandoned, Some("stopped"), Some(at(200)))
        );
    }
    assert!(listed(&reads).contains_key("open#1"));
}

// Behaviour (#3108): a read of every home's launch of a name gives each, live or retired, and fails
// nothing because one cannot be read: that one is told apart, with why. A read of the one launch a
// name means here gives this home's; where only an unreadable one has the name, it says why.
#[test]
fn every_homes_launch_of_a_name_reads_beside_the_others() {
    let reads = Reads::new(vec![launch("shared#1", HERE), abandoned("shared#1", "home-b", true)], Vec::new(), Vec::new());
    let unreadable = |name: &str| UnreadableLaunch {
        name: name.into(),
        home: "home-c".into(),
        version: 4,
        launch_of: name.trim_end_matches("#1").into(),
        launch: 1,
        project: "flotilla".into(),
        role: None,
        workflow_ref: Some("review".into()),
        created_at: at(100),
        retired: false,
        reason: "its end is not held here".into(),
    };
    reads.convoys.unreadable.lock().expect("unreadable").extend([unreadable("shared#1"), unreadable("lost#1")]);

    let copies = convoy_reads::named(reads.as_ref(), "shared#1", None).expect("no launch fails the read");
    let phases: BTreeMap<_, _> = copies.convoys.iter().map(|copy| (copy.launch.home.as_str(), copy.phase)).collect();
    assert_eq!(phases, BTreeMap::from([(HERE, ConvoyPhase::Active), ("home-b", ConvoyPhase::Abandoned)]));
    let unread: Vec<_> = copies.unreadable.iter().map(|copy| (copy.home.as_str(), copy.reason.as_str())).collect();
    assert_eq!(unread, [("home-c", "its end is not held here")]);

    assert_eq!(read(&reads, "shared#1").origin(), None);
    let error = convoy_reads::get(reads.as_ref(), "lost#1").expect_err("only an unreadable launch has the name");
    assert!(error.contains("home-c") && error.contains("its end is not held here"), "{error}");
    assert_eq!(convoy_reads::get(reads.as_ref(), "none#1"), Ok(None));
}

// Behaviour: the live convoys are those not over: neither a launch that ended nor one whose vessel
// failed it before its end is recorded. Where homes hold launches of one name, one of each is this
// home's, else the first home's.
#[test]
fn live_convoys_are_not_over_and_one_of_each_name_is_this_homes() {
    let failed = vessel("failed#1", "work", LifecycleReading::Failed { reason: "image refused".into() });
    let records = [("failed#1", HERE), ("open#1", HERE), ("open#1", "a-home"), ("away#1", "home-c"), ("away#1", "home-b")];
    let mut launches: Vec<_> = records.map(|(name, home)| launch(name, home)).into();
    launches.push(abandoned("ended#1", HERE, false));
    let reads = Reads::new(launches, vec![failed], Vec::new());

    let live = convoy_reads::live(reads.as_ref()).expect("live").convoys;
    let one = convoy_reads::one_of_each(live);
    let homes: Vec<_> = one.iter().map(|convoy| (convoy.name(), convoy.launch.home.as_str())).collect();
    assert_eq!(homes, [("away#1", "home-b"), ("open#1", HERE)]);
}
