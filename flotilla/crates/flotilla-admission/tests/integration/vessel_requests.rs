use std::{collections::BTreeMap, sync::Arc};

use flotilla_admission::reconcilers::vessel_requests::{
    ConvoyKey, ConvoyStanding, ConvoyWorks, ConvoyWorksRead, LeaseTerms, VesselRequests, WorkNeedingVessel,
};
use flotilla_engine_convoys_testkit::EngineHome;
use flotilla_protocol::{CanonicalHostId, LifecycleReading, PlacementDecision, PlacementTargetHost};
use flotilla_provisioning_testkit::VesselsFixture;
use flotilla_resources::{
    vessel_records::{HostCap, LeaseRealisation, VesselRecords},
    ConvoySpec, WorkflowSnapshot,
};
use flotilla_store::load_metrics::{measure, KindReadCounts};
use std::collections::BTreeSet;

const NAMESPACE: &str = "flotilla";

fn decision(host: &str) -> PlacementDecision {
    PlacementDecision {
        provider_instance: None,
        provider_workspace_root: None,
        provider_storage_host: None,
        provider_capture: None,
        minimal_alternatives: Vec::new(),
        escalation_reason: None,
        kind: format!("host-direct-{host}"),
        target_host: PlacementTargetHost { reference: CanonicalHostId::resolved(host), display_name: host.to_owned() },
        refused_candidates: Vec::new(),
        viable_not_selected: Vec::new(),
        allocation: None,
    }
}

/// Convoy `name` admitted at `home`, its one work ready, placed on `host` when given; returns the
/// launch.
async fn admit(home: &EngineHome, name: &str, host: Option<&str>) -> String {
    let workflow = flotilla_resources::single_agent_workflow_spec();
    let workflow = WorkflowSnapshot {
        cascade: None,
        stall_nudges: Default::default(),
        supervision: None,
        exit: workflow.exit,
        turn_delivery: workflow.turn_delivery,
        vessels: workflow.vessels,
    };
    let spec = ConvoySpec::builder()
        .project_ref(NAMESPACE.into())
        .workflow_ref("workflow".to_owned())
        .placement_policy("host-direct".to_owned())
        .build();
    let mut convoy = flotilla_engine_convoys_testkit::convoy(name, spec, workflow);
    convoy.admission_mut().expect("started").placement_decision = host.map(decision);
    home.launch(convoy).await
}

// A convoy admitted at kiwi and placed on feta's host is launched at feta, as a launch of its work
// in the convoy homed at kiwi; kiwi requests nothing for it.
#[tokio::test(start_paused = true)]
async fn a_placed_work_is_launched_at_the_home_that_serves_its_host() {
    let kiwi = EngineHome::open("kiwi");
    let feta = EngineHome::open("feta");
    let convoy = admit(&kiwi, "remote", Some("feta-host")).await;
    kiwi.replicate_to(&feta);

    let kiwi_vessels = VesselsFixture::at("kiwi");
    let kiwi_requests = VesselRequests::new(
        std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
            Arc::clone(kiwi.convoys.reads()),
            Default::default(),
        )),
        kiwi_vessels.reads.clone(),
        CanonicalHostId::resolved("kiwi-host"),
    );
    assert!(kiwi_requests.sync_once(flotilla_resources::clock::now()).await.expect("kiwi pass").requested.is_empty());

    let feta_vessels = VesselsFixture::at("feta");
    let feta_requests = VesselRequests::new(
        std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
            Arc::clone(feta.convoys.reads()),
            Default::default(),
        )),
        feta_vessels.reads.clone(),
        CanonicalHostId::resolved("feta-host"),
    );
    let pass = feta_requests.sync_once(flotilla_resources::clock::now()).await.expect("feta pass");
    assert_eq!(pass.requested.len(), 1);
    let launch = feta_vessels.vessels.get(&pass.requested[0], None).expect("read").expect("launch");
    assert_eq!((launch.convoy.as_str(), launch.convoy_home.as_str(), launch.launch_of.as_str()), (convoy.as_str(), "kiwi", "remote-work"));
    assert_eq!(launch.host, "feta-host");
    assert_eq!(launch.reading, LifecycleReading::InProgress);

    // A second pass keeps the live launch.
    assert!(feta_requests.sync_once(flotilla_resources::clock::now()).await.expect("again").requested.is_empty());
}

// A daemon requests the launches placed on the SSH hosts it actuates for, on those hosts,
// from when it takes each up: one down at the start is taken up later (#5446).
#[tokio::test(start_paused = true)]
async fn a_daemon_launches_the_works_placed_on_its_ssh_hosts() {
    let admitting = EngineHome::open("admitting");
    let owner = EngineHome::open("owner");
    admit(&admitting, "ssh", Some("ssh-host")).await;
    admitting.replicate_to(&owner);

    let vessels = VesselsFixture::at("owner");
    let taken_up = Arc::new(std::sync::Mutex::new(std::collections::BTreeSet::new()));
    let requests = VesselRequests::new(
        std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
            Arc::clone(owner.convoys.reads()),
            Default::default(),
        )),
        vessels.reads.clone(),
        CanonicalHostId::resolved("owner-host"),
    )
    .actuating_for({
        let taken_up = Arc::clone(&taken_up);
        Arc::new(move || taken_up.lock().expect("hosts").clone())
    });
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass");
    assert!(pass.requested.is_empty(), "nothing launches on a host not taken up: {pass:?}");

    taken_up.lock().expect("hosts").insert(CanonicalHostId::resolved("ssh-host"));
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass");
    let launch = vessels.vessels.get(&pass.requested[0], None).expect("read").expect("launch");
    assert_eq!(launch.host, "ssh-host");
}

// A convoy admitted here with no placement runs its work on this home's own host, until the convoy
// has ended.
#[tokio::test(start_paused = true)]
async fn an_unplaced_local_work_runs_here_until_its_convoy_ends() {
    let home = EngineHome::open("home");
    let convoy = admit(&home, "local", None).await;
    let vessels = VesselsFixture::at("home");
    let requests = VesselRequests::new(
        std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
            Arc::clone(home.convoys.reads()),
            Default::default(),
        )),
        Arc::clone(&vessels.reads),
        CanonicalHostId::resolved("home-host"),
    );
    let launch = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass").requested.pop().expect("requested");
    assert_eq!(vessels.vessels.get(&launch, None).expect("read").expect("launch").host, "home-host");

    flotilla_engine_convoys_testkit::land(&home.convoys.path(), &home.convoy(&convoy).launch).await;

    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass");
    assert_eq!(pass.released, vec![launch.clone()]);
    assert_eq!(vessels.vessels.get(&launch, None).expect("read").expect("launch").reading, LifecycleReading::Released);
}

/// Convoys as the port reports them, held in memory: the works needing a vessel, and where each
/// convoy stands (one not standing is not read). Each convoy has the one
/// work `work`; the live ones are those with works and those standing live.
#[derive(Default)]
struct HeldWorks {
    works: std::sync::Mutex<Vec<WorkNeedingVessel>>,
    standing: std::sync::Mutex<BTreeMap<(String, String), ConvoyStanding>>,
    /// The convoy that does not read.
    unreadable: std::sync::Mutex<Option<String>>,
}

#[async_trait::async_trait]
impl ConvoyWorks for HeldWorks {
    fn live(&self) -> Result<Vec<ConvoyKey>, String> {
        let mut live: std::collections::BTreeSet<ConvoyKey> =
            self.works.lock().expect("works").iter().map(|work| (work.convoy.clone(), work.convoy_home.clone())).collect();
        let standing = self.standing.lock().expect("standing");
        live.extend(standing.iter().filter(|(_, standing)| **standing == ConvoyStanding::Live).map(|(key, _)| key.clone()));
        Ok(live.into_iter().collect())
    }

    async fn convoy(&self, convoy: &str, convoy_home: &str) -> Result<Option<ConvoyWorksRead>, String> {
        if self.unreadable.lock().expect("unreadable").as_deref() == Some(convoy) {
            return Err(format!("convoy `{convoy}` does not read"));
        }
        let standing = self.standing(convoy, convoy_home).await?;
        let works = self.works.lock().expect("works");
        let needing = works.iter().filter(|work| work.convoy == convoy && work.convoy_home == convoy_home).cloned().collect();
        Ok((standing != ConvoyStanding::Unread).then(|| ConvoyWorksRead {
            standing,
            works: vec!["work".into()],
            needing,
            relaunches: Default::default(),
            kept: false,
        }))
    }

    async fn standing(&self, convoy: &str, convoy_home: &str) -> Result<ConvoyStanding, String> {
        Ok(self
            .standing
            .lock()
            .expect("standing")
            .get(&(convoy.to_owned(), convoy_home.to_owned()))
            .copied()
            .unwrap_or(ConvoyStanding::Unread))
    }
}

/// Convoy `convoy`'s one work, homed at kiwi and placed on this home's host.
fn placed(convoy: &str) -> WorkNeedingVessel {
    WorkNeedingVessel {
        convoy: convoy.into(),
        convoy_home: "kiwi".into(),
        work: "work".into(),
        host: Some(CanonicalHostId::resolved("home-host")),
        kind: None,
        units: Default::default(),
    }
}

// Through the port alone: a work placed here is launched with the convoy's record name, kept while
// its convoy is live or not read here, and an ended or archived convoy's launch is released, never
// failed.
#[tokio::test(start_paused = true)]
async fn the_requester_follows_its_convoys_through_the_port() {
    let held = Arc::new(HeldWorks::default());
    let work = |convoy: &str| WorkNeedingVessel {
        convoy: convoy.into(),
        convoy_home: "kiwi".into(),
        work: "work".into(),
        host: Some(CanonicalHostId::resolved("home-host")),
        kind: None,
        units: Default::default(),
    };
    *held.works.lock().expect("works") = vec![work("c#3"), work("gone#1")];
    held.standing.lock().expect("standing").insert(("c#3".into(), "kiwi".into()), ConvoyStanding::Live);
    held.standing.lock().expect("standing").insert(("gone#1".into(), "kiwi".into()), ConvoyStanding::Live);
    let vessels = VesselsFixture::at("home");
    let requests = VesselRequests::new(held.clone(), Arc::clone(&vessels.reads), CanonicalHostId::resolved("home-host"));
    let mut requested = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass").requested;
    requested.sort();
    assert_eq!(requested.len(), 2);
    let launch = vessels.vessels.get(&requested[0], None).expect("read").expect("launch");
    assert_eq!((launch.convoy.as_str(), launch.launch_of.as_str()), ("c#3", "c-work"), "a work's launches are of the convoy's launch_of");

    // Neither work needs a vessel now: the live convoy's launch is kept, and so is the one whose
    // convoy is not read here, until its tombstone says it is gone.
    held.works.lock().expect("works").clear();
    held.standing.lock().expect("standing").remove(&("gone#1".to_owned(), "kiwi".to_owned()));
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass");
    assert!(pass.released.is_empty(), "{pass:?}");
    held.standing.lock().expect("standing").insert(("gone#1".into(), "kiwi".into()), ConvoyStanding::Ended);
    let gone = BTreeSet::from([("gone#1".to_owned(), "kiwi".to_owned())]);
    let pass = requests.sync_convoys(&gone, flotilla_resources::clock::now()).await;
    assert_eq!(pass.released, vec![requested[1].clone()]);
    assert_eq!(vessels.vessels.get(&requested[0], None).expect("read").expect("launch").reading, LifecycleReading::InProgress);

    held.standing.lock().expect("standing").insert(("c#3".into(), "kiwi".into()), ConvoyStanding::Ended);
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("released");
    assert_eq!(pass.released, vec![requested[0].clone()]);
    assert_eq!(vessels.vessels.get(&requested[0], None).expect("read").expect("launch").reading, LifecycleReading::Released);
}

// A pass over the convoys a change names does what a pass over every convoy does for them: it
// launches a work placed here, keeps a live convoy's launch and one whose convoy is not read here,
// keeps an ended convoy's while a checkout held for it is live (naming it waiting), and releases it
// once that checkout is gone.
#[tokio::test(start_paused = true)]
async fn a_pass_over_named_convoys_follows_them_as_a_full_pass_does() {
    let vessels = VesselsFixture::at("home");
    let convoy = vessels.checkouts.open_convoy("c");
    let held = Arc::new(HeldWorks::default());
    *held.works.lock().expect("works") = vec![WorkNeedingVessel { convoy_home: "home".into(), ..placed(&convoy) }, placed("gone#1")];
    for (name, home) in [(convoy.as_str(), "home"), ("gone#1", "kiwi")] {
        held.standing.lock().expect("standing").insert((name.into(), home.into()), ConvoyStanding::Live);
    }
    let requests = VesselRequests::new(held.clone(), Arc::clone(&vessels.reads), CanonicalHostId::resolved("home-host"));
    let both = BTreeSet::from([(convoy.clone(), "home".to_owned()), ("gone#1".to_owned(), "kiwi".to_owned())]);
    let requested = requests.sync_convoys(&both, flotilla_resources::clock::now()).await.requested;
    assert_eq!(requested.len(), 2);
    let launch_of = |convoy: &str| {
        requested
            .iter()
            .find(|launch| vessels.vessels.get(launch, None).expect("read").expect("launch").convoy == convoy)
            .expect("its launch")
    };
    let (own, gone) = (launch_of(&convoy).clone(), launch_of("gone#1").clone());
    assert!(requests.sync_convoys(&both, flotilla_resources::clock::now()).await.requested.is_empty());
    let checkout = vessels.checkouts.put_ready(
        "checkout",
        &flotilla_resources::CheckoutSpec::Worktree(flotilla_resources::CheckoutWorktreeSpec {
            repo_ref: flotilla_protocol::RepositoryKey("repo".into()),
            env_ref: "env".into(),
            r#ref: "branch".into(),
            base_ref: None,
            target_path: "/work".into(),
            clone_ref: "clone".into(),
        }),
        Some(&vessels.checkouts.holder("c")),
    );

    held.works.lock().expect("works").clear();
    held.standing.lock().expect("standing").remove(&("gone#1".to_owned(), "kiwi".to_owned()));
    let pass = requests.sync_convoys(&both, flotilla_resources::clock::now()).await;
    assert!(pass.released.is_empty(), "{pass:?}");
    assert_eq!(vessels.vessels.get(&gone, None).expect("read").expect("launch").reading, LifecycleReading::InProgress);

    held.standing.lock().expect("standing").insert((convoy.clone(), "home".into()), ConvoyStanding::Ended);
    let waiting = requests.sync_convoys(&both, flotilla_resources::clock::now()).await;
    assert!(waiting.released.is_empty());
    assert_eq!(waiting.waiting, BTreeSet::from([(convoy.clone(), "home".to_owned())]));
    vessels.checkouts.finish(&checkout, flotilla_provisioning_testkit::Ending::Released);
    let pass = requests.sync_convoys(&both, flotilla_resources::clock::now()).await;
    assert_eq!(pass.released, vec![own]);
}

// Behaviour (#5339): a convoy that does not read costs a pass over several that convoy alone: the
// others' launches are requested, and it is named as refused.
#[tokio::test(start_paused = true)]
async fn a_convoy_that_does_not_read_costs_the_others_of_its_pass_nothing() {
    let vessels = VesselsFixture::at("home");
    let held = Arc::new(HeldWorks::default());
    *held.works.lock().expect("works") = vec![placed("a#1"), placed("broken#1"), placed("c#1")];
    *held.unreadable.lock().expect("unreadable") = Some("broken#1".into());
    let key = |convoy: &str| (convoy.to_owned(), "kiwi".to_owned());
    let every = BTreeSet::from(["a#1", "broken#1", "c#1"].map(key));
    for convoy in &every {
        held.standing.lock().expect("standing").insert(convoy.clone(), ConvoyStanding::Live);
    }
    let requests = VesselRequests::new(held.clone(), Arc::clone(&vessels.reads), CanonicalHostId::resolved("home-host"));
    let pass = requests.sync_convoys(&every, flotilla_resources::clock::now()).await;
    let convoys = pass.requested.iter().map(|launch| vessels.vessels.get(launch, None).expect("read").expect("launch").convoy);
    assert_eq!(convoys.collect::<BTreeSet<_>>(), BTreeSet::from(["a#1".to_owned(), "c#1".to_owned()]));
    assert_eq!(pass.refused.into_keys().collect::<Vec<_>>(), [key("broken#1")]);
}

// Behaviour (#3108 load run d3): the pass a convoy's change runs reads that convoy's launches by
// their index, never every launch here, so it reads as much with 20 convoys here as with 2.
#[tokio::test(start_paused = true)]
async fn a_convoy_pass_reads_as_much_with_twenty_convoys_as_with_two() {
    async fn cost(convoys: usize) -> KindReadCounts {
        let held = Arc::new(HeldWorks::default());
        let names: Vec<String> = (0..convoys).map(|n| format!("c{n}#1")).collect();
        *held.works.lock().expect("works") = names.iter().map(|name| placed(name)).collect();
        for name in &names {
            held.standing.lock().expect("standing").insert((name.clone(), "kiwi".into()), ConvoyStanding::Live);
        }
        let vessels = VesselsFixture::at("home");
        let requests = VesselRequests::new(held, Arc::clone(&vessels.reads), CanonicalHostId::resolved("home-host"));
        assert_eq!(requests.sync_once(flotilla_resources::clock::now()).await.expect("first pass").requested.len(), convoys);
        let one = BTreeSet::from([("c0#1".to_owned(), "kiwi".to_owned())]);
        let (pass, reads) = measure(requests.sync_convoys(&one, flotilla_resources::clock::now())).await;
        assert!(pass.requested.is_empty(), "c0's launch is live");
        reads.get("Vessel").copied().unwrap_or_default()
    }
    let (two, twenty) = (cost(2).await, cost(20).await);
    assert_eq!(twenty.whole_kind, 0, "{twenty:?}");
    assert_eq!(two, twenty);
}

// A convoy homed at kiwi and placed on feta's host is launched at feta. A feta whose replica of
// the convoy is missing (its store restored, or read before replication caught up) keeps the live
// launch: a convoy it cannot read has not ended. Once the convoy's end replicates there, the launch
// is released.
#[tokio::test(start_paused = true)]
async fn a_convoy_not_read_here_keeps_its_launches_until_its_end_is() {
    let kiwi = EngineHome::open("kiwi");
    let launched = EngineHome::open("feta");
    let convoy = admit(&kiwi, "remote", Some("feta-host")).await;
    kiwi.replicate_to(&launched);
    let vessels = VesselsFixture::at("feta");
    let requests = |home: &EngineHome| {
        VesselRequests::new(
            std::sync::Arc::new(flotilla_admission::reconcilers::vessel_requests::EngineConvoyWorks::new(
                Arc::clone(home.convoys.reads()),
                Default::default(),
            )),
            Arc::clone(&vessels.reads),
            CanonicalHostId::resolved("feta-host"),
        )
    };
    let launch = requests(&launched).sync_once(flotilla_resources::clock::now()).await.expect("pass").requested.pop().expect("requested");

    let missing = EngineHome::open("feta");
    let key = BTreeSet::from([(convoy.clone(), "kiwi".to_owned())]);
    let pass = requests(&missing).sync_convoys(&key, flotilla_resources::clock::now()).await;
    assert!(pass.released.is_empty(), "{pass:?}");
    assert_eq!(vessels.vessels.get(&launch, None).expect("read").expect("launch").reading, LifecycleReading::InProgress);

    flotilla_engine_convoys_testkit::land(&kiwi.convoys.path(), &kiwi.convoy(&convoy).launch).await;
    kiwi.replicate_to(&missing);
    let pass = requests(&missing).sync_convoys(&key, flotilla_resources::clock::now()).await;
    assert_eq!(pass.released, vec![launch.clone()]);
    assert_eq!(vessels.vessels.get(&launch, None).expect("read").expect("launch").reading, LifecycleReading::Released);
}

/// Terms giving every lease realisation `realisation` and no cap.
struct Realised(LeaseRealisation);

#[async_trait::async_trait]
impl LeaseTerms for Realised {
    async fn terms(&self, _: Option<&str>, _: &str) -> Result<(Option<LeaseRealisation>, Option<HostCap>), String> {
        Ok((Some(self.0), None))
    }
}

// A live lease the previous generation placed, storing no realisation, takes its work's at the next
// pass, so its host's cap counts it; it is kept, not launched again.
#[tokio::test(start_paused = true)]
async fn a_lease_placed_before_its_realisation_was_stored_takes_its_works() {
    let held = Arc::new(HeldWorks::default());
    *held.works.lock().expect("works") = vec![placed("c#3")];
    held.standing.lock().expect("standing").insert(("c#3".into(), "kiwi".into()), ConvoyStanding::Live);
    let vessels = VesselsFixture::at("home");
    let previous = VesselRequests::new(held.clone(), Arc::clone(&vessels.reads), CanonicalHostId::resolved("home-host"));
    let [launch] = previous.sync_once(flotilla_resources::clock::now()).await.expect("pass").requested.try_into().expect("one launch");
    assert_eq!(vessels.vessels.get(&launch, None).expect("read").expect("launch").realisation, None);

    let requests = VesselRequests::new(held, Arc::clone(&vessels.reads), CanonicalHostId::resolved("home-host"))
        .with_terms(Arc::new(Realised(LeaseRealisation::DockerPerVessel)));
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("pass");
    assert!(pass.requested.is_empty(), "the lease is kept: {pass:?}");
    let realised = vessels.vessels.get(&launch, None).expect("read").expect("launch");
    assert_eq!(realised.realisation, Some(LeaseRealisation::DockerPerVessel));
}
