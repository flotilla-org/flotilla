//! The checkout port (#3108) over a decided store: checkouts are requested through it, stepped as
//! the Checkout controller steps them, and read back through it.

use flotilla_protocol::LifecycleReading;
use flotilla_provisioning::{
    engine::{checkouts::request_of, Gather, ReleaseEvidence, Step},
    stored::checkout::CheckoutRequest,
};
use flotilla_provisioning_testkit::{checkouts::CheckoutFixture, Ending, OtherHome, VesselsFixture};
use flotilla_resources::{
    checkout_records::{launched, CheckoutHolder, CheckoutRecords, Inspection, Landed, Launches},
    vessel_records::{VesselRecords, VesselStep},
    CheckoutSpec, CheckoutWorktreeSpec, ObservedCheckoutSpec, RepositoryKey,
};
use flotilla_schema::{ChangeItem, Identity, Kind, Timestamp};
use flotilla_state_machines::{machines::convoy::Convoy, Resource};

fn repository() -> RepositoryKey {
    RepositoryKey("github.com/owner/repo".into())
}

fn worktree(branch: &str) -> CheckoutSpec {
    CheckoutSpec::Worktree(CheckoutWorktreeSpec {
        repo_ref: repository(),
        env_ref: "host-direct-home".into(),
        r#ref: branch.into(),
        base_ref: Some("main".into()),
        target_path: format!("/work/{branch}"),
        clone_ref: "clone-abc#1".into(),
    })
}

#[tokio::test]
async fn a_request_is_served_by_its_live_launch_and_an_ended_one_starts_the_next() {
    let fixture = CheckoutFixture::default();
    fixture.open_convoy("c1");
    let first = fixture.request("co", &worktree("feature"), Some(&fixture.holder("c1")));
    assert_eq!(launched(&first), "co");
    assert_eq!(fixture.record(&first).reading, LifecycleReading::InProgress);
    assert_eq!(fixture.request("co", &worktree("feature"), Some(&fixture.holder("c1"))), first);
    // One name is one checkout: a live launch requested otherwise is refused.
    assert!(fixture.checkouts.request("co", &worktree("other"), Some(&fixture.holder("c1"))).is_err());
    // A launch's own name is no checkout's.
    assert!(fixture.checkouts.request(&first, &worktree("feature"), None).is_err());

    fixture.finish(&first, Ending::Lost("gone"));
    let second = fixture.request("co", &worktree("feature"), Some(&fixture.holder("c1")));
    assert_eq!(launched(&second), "co");
    assert_ne!(second, first);
    // The checkout's name reads its latest launch; a launch's name reads that launch.
    assert_eq!(fixture.checkouts.get("co", None).expect("read").expect("held").name, second);
    assert!(fixture.record(&first).reading.ended());
}

// Behaviour: a checkout whose release is decided takes no new request: one for it is refused while
// it is releasing, its release held or not, and it is not replaced until it has gone.
#[tokio::test]
async fn a_releasing_checkout_is_taken_by_no_request_until_it_has_gone() {
    let fixture = CheckoutFixture::default();
    fixture.open_convoy("c1");
    let first = fixture.request("co", &worktree("feature"), Some(&fixture.holder("c1")));
    fixture.finish(&first, Ending::Ready("/work/feature"));
    let decided = ReleaseEvidence { holders: Gather { reads: Vec::new(), value: true }, blockers: Gather { reads: Vec::new(), value: 0 } };
    fixture.step(&first, Step::BeginRelease(decided));
    let refused = fixture.checkouts.request("co", &worktree("feature"), Some(&fixture.holder("c1"))).expect_err("releasing");
    assert!(refused.to_string().contains("being released"), "{refused}");

    fixture.step(&first, Step::Released);
    let next = fixture.request("co", &worktree("feature"), Some(&fixture.holder("c1")));
    assert_ne!(next, first, "once gone, a request starts the next launch");
}

#[tokio::test]
async fn a_realised_checkout_reads_back_with_its_facts_through_each_index() {
    let fixture = CheckoutFixture::default();
    fixture.open_convoy("c1");
    let held = fixture.request("co", &worktree("feature"), Some(&fixture.holder("c1")));
    fixture.ready(&held, Some("objects not shared"));
    fixture.open_convoy("c3");
    let standing = fixture.put_ready("standing", &worktree("standing"), Some(&fixture.holder("c3")));

    let record = fixture.record(&held);
    assert!(record.reading.is_ready());
    assert_eq!(record.spec, worktree("feature"));
    assert_eq!(record.holder, Some(fixture.holder("c1")));
    assert_eq!(record.degraded.as_deref(), Some("objects not shared"));
    assert_eq!(record.path(), Some("/work/feature"));
    assert_eq!(record.integration, None);

    let names = |records: Vec<flotilla_resources::checkout_records::CheckoutRecord>| {
        let mut names: Vec<_> = records.into_iter().map(|record| record.name).collect();
        names.sort();
        names
    };
    assert_eq!(names(fixture.checkouts.held(&fixture.holder("c1")).expect("held")), vec![held.clone()]);
    assert_eq!(names(fixture.checkouts.held(&fixture.holder("c3")).expect("held")), vec![standing.clone()]);
    assert_eq!(names(fixture.checkouts.held(&fixture.holder("c2")).expect("held")), Vec::<String>::new());
    assert_eq!(names(fixture.checkouts.of_repository(&repository()).expect("of").found), vec![held.clone(), standing.clone()]);
    assert_eq!(names(fixture.checkouts.in_environment("host-direct-home", None).expect("in").found), vec![held.clone(), standing.clone()]);
    assert_eq!(names(fixture.checkouts.here().expect("here")), vec![held, standing]);
    // Served through the engine's readings.
    assert!(fixture.reads.checkouts().expect("served").get("standing", None).expect("read").is_some());
}

#[tokio::test]
async fn an_adopted_checkout_is_its_hosts_and_reads_back_observed() {
    let fixture = CheckoutFixture::default();
    fixture.open_convoy("c1");
    let spec = CheckoutSpec::Observed(ObservedCheckoutSpec {
        r#ref: "main".into(),
        path: "/src/repo".into(),
        repo_ref: repository(),
        host_ref: "home".into(),
        is_main: true,
    });
    let adopted = fixture.put_ready("adopted", &spec, Some(&fixture.holder("c1")));
    let record = fixture.record(&adopted);
    assert_eq!(record.spec, spec);
    assert_eq!(record.path(), Some("/src/repo"));
    assert_eq!(fixture.checkouts.in_environment("host-direct-home", None).expect("in").found.len(), 1);
}

// Behaviour: a launch read for a view or a join comes without its inspection, which is then not
// read, through every selector; the full record of the same launch reads it.
#[tokio::test]
async fn a_launch_read_without_its_integration_does_not_read_its_inspection() {
    let fixture = CheckoutFixture::default();
    fixture.open_convoy("c1");
    let holder = fixture.holder("c1");
    let held = fixture.put_ready("co", &worktree("feature"), Some(&holder));
    assert!(fixture.checkouts.inspected(&held, Inspection { clean: Some(true), ..Inspection::default() }).expect("written"));
    let inspections = |counts: &flotilla_schema::reads::ReadCounts| counts.get("CheckoutIntegration").map_or(0, |kind| kind.keyed);

    let selectors = [Launches::Named { name: "co", home: None }, Launches::Held(&holder), Launches::Live, Launches::Every];
    for which in selectors {
        let (launches, counts) = flotilla_schema::reads::measure_now(|| fixture.checkouts.launches(which).expect("launches"));
        assert_eq!(launches.into_iter().map(|launch| launch.name).collect::<Vec<_>>(), std::slice::from_ref(&held), "{which:?}");
        assert_eq!(inspections(&counts), 0, "{which:?}: {counts:?}");
    }
    for branch in [None, Some("feature")] {
        let read = || fixture.checkouts.live_of(&repository(), branch).expect("launches");
        let (launches, counts) = flotilla_schema::reads::measure_now(read);
        assert_eq!(launches.found.into_iter().map(|launch| launch.name).collect::<Vec<_>>(), std::slice::from_ref(&held));
        assert_eq!(inspections(&counts), 0, "{counts:?}");
    }
    let (record, counts) = flotilla_schema::reads::measure_now(|| fixture.record(&held));
    assert!(record.integration.is_some());
    assert_eq!(inspections(&counts), 1, "{counts:?}");
}

#[tokio::test]
async fn an_inspection_is_written_only_when_it_changes_and_a_landing_latches() {
    let fixture = CheckoutFixture::default();
    let held = fixture.put_ready("co", &worktree("feature"), None);
    let landed = Inspection {
        head_revision: Some("abc".into()),
        clean: Some(true),
        pushed: Some(true),
        landed: Some(true),
        landed_details: vec!["merged as #7".into()],
        change_request: Some(7),
        landed_evidence: Some(Landed { change_request: 7, merged_at: None, target_ref: Some("main".into()), head_in_merged_head: true }),
        remote_digest: Some("abc".into()),
        ..Inspection::default()
    };
    assert!(fixture.checkouts.inspected(&held, landed.clone()).expect("written"));
    assert!(!fixture.checkouts.inspected(&held, landed.clone()).expect("unchanged"));
    let integration = fixture.record(&held).integration.expect("inspected");
    assert_eq!(integration.inspection, landed);
    assert_eq!(integration.failing_since, None);

    // An inspection that cannot judge the landing keeps the held evidence.
    let unjudged = Inspection { landed: None, landed_details: vec![], landed_evidence: None, change_request: None, ..landed.clone() };
    assert!(!fixture.checkouts.inspected(&held, unjudged).expect("latched"));
    assert_eq!(fixture.record(&held).integration.expect("inspected").inspection, landed);

    // A judged change is written.
    let dirty = Inspection { clean: Some(false), clean_details: vec!["modified: a.rs".into()], ..landed.clone() };
    assert!(fixture.checkouts.inspected(&held, dirty.clone()).expect("written"));
    assert_eq!(fixture.record(&held).integration.expect("inspected").inspection, dirty);
}

// Run 4 R4-3: a checkout's integration reads back with when it was inspected, not when it is read,
// so a checkout nothing has re-inspected ages. An inspection that changes nothing writes nothing,
// yet still counts as an inspection.
#[tokio::test(start_paused = true)]
async fn an_integration_reads_back_with_its_inspections_time_not_the_reads() {
    let fixture = CheckoutFixture::default();
    let held = fixture.put_ready("co", &worktree("feature"), None);
    let clean = Inspection { clean: Some(true), ..Inspection::default() };
    let before = flotilla_resources::clock::now();
    // Stamps are stored to the microsecond, so inspect after the clock has moved on.
    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    assert!(fixture.checkouts.inspected(&held, clean.clone()).expect("written"));
    let first = fixture.record(&held).integration.expect("inspected").inspected_at;
    assert!(first >= before && first <= flotilla_resources::clock::now(), "inspected at {first}");

    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let read_later = fixture.record(&held).integration.expect("inspected");
    assert_eq!(read_later.inspected_at, first, "a later read is no newer inspection");
    assert!(read_later.confirmed_at > first, "this home's values still read as confirmed now");
    assert!(!read_later.inspected_within(flotilla_resources::clock::now(), std::time::Duration::from_millis(10)));

    // The same values inspected again write nothing, but are inspected afresh.
    assert!(!fixture.checkouts.inspected(&held, clean).expect("unchanged"));
    let again = fixture.record(&held).integration.expect("inspected").inspected_at;
    assert!(again > first, "re-inspected at {again}, first at {first}");

    // A failing inspection inspects nothing: the last success stands.
    fixture.checkouts.inspection_failed(&held).expect("failed");
    assert_eq!(fixture.record(&held).integration.expect("inspected").inspected_at, again);
}

#[tokio::test]
async fn a_failing_inspection_keeps_its_values_confirmed_when_it_started_to_fail() {
    let fixture = CheckoutFixture::default();
    let held = fixture.put_ready("co", &worktree("feature"), None);
    let clean = Inspection { clean: Some(true), ..Inspection::default() };
    fixture.checkouts.inspected(&held, clean.clone()).expect("written");

    fixture.checkouts.inspection_failed(&held).expect("failed");
    let failing = fixture.record(&held).integration.expect("inspected");
    let since = failing.failing_since.expect("failing");
    assert_eq!(failing.confirmed_at, since);
    assert_eq!(failing.inspection, clean);
    // A second failure keeps when it started.
    fixture.checkouts.inspection_failed(&held).expect("failed");
    assert_eq!(fixture.record(&held).integration.expect("inspected").failing_since, Some(since));

    // A success clears it: this home's values are confirmed now.
    assert!(fixture.checkouts.inspected(&held, clean).expect("written"));
    let confirmed = fixture.record(&held).integration.expect("inspected");
    assert_eq!(confirmed.failing_since, None);
    assert!(confirmed.confirmed_at >= since);

    // A checkout never inspected that fails records only since when.
    let other = fixture.put_ready("other", &worktree("other"), None);
    fixture.checkouts.inspection_failed(&other).expect("failed");
    let failing = fixture.record(&other).integration.expect("recorded");
    assert_eq!(failing.inspection, Inspection::default());
    assert!(failing.failing_since.is_some());
    // Only this home's held launches are inspected.
    assert!(fixture.checkouts.inspected("absent#1", Inspection::default()).is_err());
}

// Behaviour (flotilla-org/flotilla#5825): a checkout that does not decode, or whose facts do not, is
// named beside the others of its repository and its environment, and a read of one branch passes over
// another branch's without a word of it.
#[tokio::test]
async fn an_unreadable_checkout_is_named_beside_those_that_read() {
    use flotilla_engine_store::stream::Service;
    use flotilla_provisioning::stored::decided_registry;
    use flotilla_schema_sqlite_testkit::later_build::{Cell, LaterBuild};
    let directory = tempfile::tempdir().expect("a directory");
    let file = directory.path().join("engine.sqlite");
    let open = || std::sync::Arc::new(Service::open(&file, "home", decided_registry().expect("kinds")).expect("the store"));
    let [read, unread, factless] = {
        let service = open();
        let fixture = CheckoutFixture::over("home", service.store());
        // One recorded with its whole reference: a branch is found by its name.
        let put = |name: &str, branch: &str| fixture.put_ready(name, &worktree(branch), None);
        [put("read", "refs/heads/feature"), put("unread", "refs/heads/broken"), put("factless", "facts")]
    };
    let mut later = LaterBuild::over(&file, decided_registry().expect("kinds"));
    let record = later.record("checkout", &unread);
    later.write("checkout", &record, &[("state", Cell::Text("zz"))]);
    let record = later.record("checkout_facts", &factless);
    later.write("checkout_facts", &record, &[("degraded", Cell::Int(1))]);
    drop(later);

    let service = open();
    let fixture = CheckoutFixture::over("home", service.store());
    let both = |found: Vec<String>, unreadable: Vec<flotilla_resources::unreadable::UnreadableRecord>| {
        let mut unreadable: Vec<_> = unreadable.into_iter().map(|record| record.name).collect();
        unreadable.sort();
        (found, unreadable)
    };
    let live = |branch| {
        let held = fixture.checkouts.live_of(&repository(), branch).expect("live");
        both(held.found.into_iter().map(|launch| launch.name).collect(), held.unreadable)
    };
    let every = (vec![read.clone()], vec![factless.clone(), unread.clone()]);
    assert_eq!(live(None), every);
    assert_eq!(live(Some("feature")), (vec![read], vec![]));
    assert_eq!(live(Some("broken")), (vec![], vec![unread]));
    assert_eq!(live(Some("facts")), (vec![], vec![factless]));
    assert_eq!(live(Some("none")), (vec![], vec![]));
    for held in [fixture.checkouts.of_repository(&repository()), fixture.checkouts.in_environment("host-direct-home", None)] {
        let held = held.expect("the rest");
        assert_eq!(both(held.found.into_iter().map(|record| record.name).collect(), held.unreadable), every);
    }
}

// Behaviour (#6020): two homes each hold a convoy of one name, and both have work on this host. Each
// convoy's checkouts are its own, so the vessel of the one that ended is released with the last of
// them, while the other's are still held.
#[tokio::test(start_paused = true)]
async fn a_namesake_convoys_checkouts_are_not_this_ones() {
    let world = TwoHomes::start();
    let (ours, theirs) = (world.request("ours", &world.ours()), world.request("theirs", &world.theirs()));
    let held = |holder: &CheckoutHolder| -> Vec<String> {
        world.here.checkouts.held(holder).expect("held").into_iter().map(|record| record.name).collect()
    };
    assert_eq!((held(&world.ours()), held(&world.theirs())), (vec![ours.clone()], vec![theirs.clone()]));
    let refused = world.here.checkouts.request("ours", &worktree("ours"), Some(&world.theirs())).expect_err("held for the other");
    assert!(refused.to_string().contains("held for another request"), "{refused}");

    assert!(!world.released_vessel(), "its own checkout is still held");
    world.here.finish(&ours, Ending::Released);
    assert!(world.released_vessel(), "{theirs} is another convoy's");
}

// Behaviour (#6020): a checkout an earlier build requested stores no convoy home. This home reads whose
// it is from its creation, so it holds only its own convoy; a request by this build is served by it.
#[tokio::test(start_paused = true)]
async fn a_checkout_stored_without_its_convoys_home_is_still_told_apart_at_its_own() {
    let world = TwoHomes::start();
    let earlier = |name: &str, home: &str| {
        let holder = CheckoutHolder::convoy(world.convoy.as_str(), home);
        let request = CheckoutRequest { convoy_home: None, ..request_of(name, &worktree(name), Some(&holder), "alpha").expect("request") };
        let convoy = Identity { kind: <Resource<Convoy> as Kind>::CODE, name: world.convoy.clone(), home: home.to_owned() };
        world.here.inputs.stage(name, vec![ChangeItem::new(convoy, Some("1".into()))]);
        world.here.lifecycles.request(name, request, Timestamp(1)).expect("requested").name().to_owned()
    };
    let (ours, _theirs) = (earlier("ours", "alpha"), earlier("theirs", "beta"));
    assert_eq!(world.here.record(&ours).holder, Some(CheckoutHolder::named(world.convoy.as_str())));
    assert_eq!(world.request("ours", &world.ours()), ours, "the launch an earlier build requested serves it");
    assert!(world.here.checkouts.request("ours", &worktree("ours"), Some(&world.theirs())).is_err(), "and not its namesake");

    assert!(!world.released_vessel(), "its own checkout is still held");
    world.here.finish(&ours, Ending::Released);
    assert!(world.released_vessel());
}

/// Home `alpha`, where the work of two convoys of one name runs: its own and `beta`'s.
struct TwoHomes {
    here: CheckoutFixture,
    vessels: VesselsFixture,
    /// The name both convoys have.
    convoy: String,
    /// The vessel of `alpha`'s own.
    vessel: String,
    _homes: [OtherHome; 2],
}

impl TwoHomes {
    fn start() -> Self {
        let (alpha, beta) = (OtherHome::open("alpha"), OtherHome::open("beta"));
        let convoy = CheckoutFixture::over("beta", beta.service().store()).open_convoy("c1");
        let here = CheckoutFixture::over("alpha", alpha.service().store());
        assert_eq!(here.open_convoy("c1"), convoy, "each home numbers its own convoys");
        beta.replicate_to(alpha.service());
        let vessels = VesselsFixture::over_service(alpha.service());
        let vessel = vessels.request(&convoy, "work", "alpha");
        Self { here, vessels, convoy, vessel, _homes: [alpha, beta] }
    }

    fn ours(&self) -> CheckoutHolder {
        CheckoutHolder::convoy(self.convoy.as_str(), "alpha")
    }

    fn theirs(&self) -> CheckoutHolder {
        CheckoutHolder::convoy(self.convoy.as_str(), "beta")
    }

    fn request(&self, name: &str, holder: &CheckoutHolder) -> String {
        self.here.request(name, &worktree(name), Some(holder))
    }

    /// Whether the vessel is released, its convoy having ended.
    fn released_vessel(&self) -> bool {
        self.vessels.vessels.step(&self.vessel, &VesselStep::Released).expect("stepped").reading == LifecycleReading::Released
    }
}
