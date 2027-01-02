//! An environment's release decision and the records that depend on it, over a decided store: the
//! decision reads its holder and its blockers for its own step, and its log takes it only while
//! those reads still hold; a record made in it after the decision is refused.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_engine_store::stream::Service;
use flotilla_engine_store::StoreLog;
use flotilla_provisioning::{
    engine::{
        checkouts::EngineCheckouts,
        environment_actuator::{fenced, release_fence},
        environments::request_of,
        launch_log::{LaunchLog, StagedFacts},
        record_read, EngineError, Gather, LifecycleHome, Lifecycles, ReleaseEvidence, Step,
    },
    stored::{
        checkout::{CheckoutKind, CheckoutRequest, Source},
        decided_registry,
        environment::EnvironmentKind,
        launch_facts::{EnvironmentLaunchFacts, LaunchLimits},
        Holder,
    },
};
use flotilla_resources::{
    checkout_records::CheckoutRecords, lifecycle_reads::RequestError, CheckoutSpec, DockerEnvironmentSpec, DockerImagePullPolicy,
    EnvironmentSpec, FreshCloneCheckoutSpec, RepositoryKey,
};
use flotilla_schema::{Identity, Kind, Ref, Timestamp};
use flotilla_state_machines::{
    machines::{
        convoy::{ConvoyId, Priority, VesselClass},
        lifecycle::{Lifecycle, LifecycleRefusal, VanishCause},
        vessel::{VesselKind, VesselSpec},
    },
    placement::Host,
    Resource,
};

const HOME: &str = "alpha";

struct World {
    _directory: tempfile::TempDir,
    service: Arc<Service>,
    staged: StagedFacts,
    environments: Arc<dyn Lifecycles<EnvironmentKind>>,
    checkouts: Arc<dyn Lifecycles<CheckoutKind>>,
    vessels: Arc<dyn Lifecycles<VesselKind>>,
}

fn at(n: i64) -> Timestamp {
    Timestamp(n * 1_000_000)
}

impl World {
    /// Environments whose release decisions are fenced, and checkouts admitted only into an
    /// environment that is not releasing, as the daemon composes them.
    fn open() -> Self {
        let directory = tempfile::tempdir().expect("directory");
        let service =
            Arc::new(Service::open(&directory.path().join("decided.sqlite"), HOME, decided_registry().expect("registry")).expect("store"));
        let log = || StoreLog::new(service.store());
        let staged = StagedFacts::default();
        let environments: Arc<dyn Lifecycles<EnvironmentKind>> = Arc::new(LifecycleHome::new(
            HOME,
            flotilla_state_machines::Home::with_log(HOME, LaunchLog::new(log(), staged.clone()).with_fence(release_fence()))
                .expect("environments"),
        ));
        let store = service.store();
        let checkouts: Arc<dyn Lifecycles<CheckoutKind>> = Arc::new(
            LifecycleHome::new(HOME, flotilla_state_machines::Home::with_log(HOME, log()).expect("checkouts"))
                .depending(Arc::new(move |request: &CheckoutRequest| fenced(&store, &request.environment, HOME))),
        );
        let vessels: Arc<dyn Lifecycles<VesselKind>> =
            Arc::new(LifecycleHome::new(HOME, flotilla_state_machines::Home::with_log(HOME, log()).expect("vessels")));
        Self { _directory: directory, service, staged, environments, checkouts, vessels }
    }

    /// A vessel lease and a realised environment held for it.
    fn environment(&self, name: &str) -> String {
        let lease = VesselSpec {
            launch_of: format!("vessel-{name}").into(),
            launch: 0,
            convoy: ConvoyId::new("convoy", HOME),
            class: VesselClass::new("pinned"),
            units: BTreeMap::new(),
            priority: Priority(0),
            host: Host::new(HOME),
            realisation: None,
            hibernated: false,
        };
        let vessel = self.vessels.request(&format!("vessel-{name}"), lease, at(1)).expect("lease").name().to_owned();
        let spec = EnvironmentSpec {
            provider_address: Some(format!("host:{HOME}/provider:docker").parse().expect("address")),
            docker: Some(DockerEnvironmentSpec {
                host_ref: HOME.into(),
                image: "crew@sha256:pinned".into(),
                image_build_ref: None,
                declared_agent_adapters: Default::default(),
                required_agent_adapters: Default::default(),
                pull_policy: DockerImagePullPolicy::IfNotPresent,
                mounts: vec![],
                env: BTreeMap::new(),
                devices: Vec::new(),
            }),
            ..EnvironmentSpec::default()
        };
        let request = request_of(&spec, Some(&vessel), |_| Ok(HOME.to_owned())).expect("environment request");
        self.environments.request(name, request, at(1)).expect("environment");
        self.staged.stage(
            name,
            EnvironmentLaunchFacts {
                image_ref: None,
                local_image_id: None,
                registry_digest: None,
                configured_limits: LaunchLimits::default(),
                provider_descriptor: None,
            },
        );
        self.environments.step(name, &Step::Realised { identity: format!("ctr-{name}") }, at(2)).expect("realised");
        vessel
    }

    fn checkout(&self, name: &str, environment: &str) -> Result<String, EngineError> {
        let request = CheckoutRequest {
            launch_of: name.into(),
            launch: 0,
            repository: "repo".into(),
            environment: Ref::new(environment, HOME),
            branch: "work".into(),
            base: None,
            path: "/w".into(),
            source: Source::FreshClone { url: "https://example/repo".into() },
            clone: None,
            holder: Some(Holder::convoy("convoy")),
            convoy_home: None,
        };
        self.checkouts.request(name, request, at(3)).map(|launch| launch.name().to_owned())
    }

    /// What the environment's controller reads for its release decision now: its vessel's lease
    /// ended or not, and no blocker.
    fn evidence(&self, vessel: &str, ended: bool) -> ReleaseEvidence {
        let lease = Identity { kind: Resource::<Lifecycle<VesselKind>>::CODE, name: vessel.to_owned(), home: HOME.to_owned() };
        let read = self.service.with_reader(|store| record_read(&mut store.read()?, &lease, HOME)).expect("lease read");
        ReleaseEvidence { holders: Gather { reads: vec![read], value: ended }, blockers: Gather { reads: Vec::new(), value: 0 } }
    }

    fn end(&self, vessel: &str, at_seconds: i64) {
        self.vessels.step(vessel, &Step::Released, at(at_seconds)).expect("vessel ended");
    }

    fn releasing(&self, name: &str) -> bool {
        self.environments.get(name).expect("the engine reads").expect("environment").state().releasing()
    }
}

// Behaviour: a release decision is taken on what its step read, and only while it still holds.
// Its holder read before the holder's end is refused once the end is written, naming the lease
// that moved, and nothing is written; read again, the same decision is taken against the lease as
// it is now.
#[tokio::test]
async fn a_release_decided_on_a_holder_that_moved_is_refused_and_taken_on_the_holder_as_it_is_now() {
    let world = World::open();
    let vessel = world.environment("env");
    let stale = world.evidence(&vessel, true);
    world.end(&vessel, 4);
    let refused = world.environments.step("env", &Step::BeginRelease(stale), at(5)).expect_err("the lease moved");
    assert!(matches!(&refused, EngineError::Moved(moved) if moved.contains(&vessel)), "{refused:?}");
    assert!(!world.releasing("env"), "nothing is written");

    world.environments.step("env", &Step::BeginRelease(world.evidence(&vessel, true)), at(6)).expect("decided on the lease as it is");
    assert!(world.releasing("env"));
}

// Behaviour: once an environment is releasing, a checkout is not made in it: its admission reads the
// environment and is refused. An environment that is not releasing takes one.
#[tokio::test]
async fn a_checkout_is_not_made_in_a_releasing_environment() {
    let world = World::open();
    let vessel = world.environment("env");
    world.end(&vessel, 4);
    world.environments.step("env", &Step::BeginRelease(world.evidence(&vessel, true)), at(5)).expect("decided");
    assert_eq!(world.checkout("late", "env"), Err(EngineError::Refused(LifecycleRefusal::Fenced)));

    world.environment("other");
    world.checkout("taken", "other").expect("a live environment takes a checkout");
}

// Behaviour: a checkout made in an environment after its release decision read no blockers, and
// before the decision is written, blocks it: the decision's log reads the environment's blockers
// again in its own transaction and refuses it, naming the checkout. Once the checkout ends, the
// decision is taken.
#[tokio::test]
async fn a_checkout_made_while_a_release_is_decided_blocks_it_until_the_checkout_ends() {
    let world = World::open();
    let vessel = world.environment("env");
    world.end(&vessel, 4);
    let read_before = world.evidence(&vessel, true);
    let checkout = world.checkout("racing", "env").expect("the environment is not releasing yet");
    let refused = world.environments.step("env", &Step::BeginRelease(read_before), at(5)).expect_err("a blocker appeared");
    assert!(matches!(&refused, EngineError::Moved(moved) if moved.contains(&checkout)), "{refused:?}");
    assert!(!world.releasing("env"), "the environment is not torn down under its checkout");

    world.checkouts.step(&checkout, &Step::Released, at(6)).expect("checkout ended");
    world.environments.step("env", &Step::BeginRelease(world.evidence(&vessel, true)), at(7)).expect("decided once it ended");
    assert!(world.releasing("env"));
}

// Behaviour: a checkout requested in an environment that is lost between its admission's read and its
// write is refused as moved, not as a request that failed, and nothing is made: whoever asked reads the
// environment again.
#[tokio::test]
async fn a_checkout_requested_as_its_environment_is_lost_is_refused_as_moved() {
    let world = World::open();
    world.environment("env");
    let (store, environments) = (world.service.store(), Arc::clone(&world.environments));
    let lifecycles: Arc<dyn Lifecycles<CheckoutKind>> = Arc::new(
        LifecycleHome::new(HOME, flotilla_state_machines::Home::with_log(HOME, StoreLog::new(world.service.store())).expect("checkouts"))
            .depending(Arc::new(move |request: &CheckoutRequest| {
                let read = fenced(&store, &request.environment, HOME);
                environments.step("env", &Step::Vanished { cause: VanishCause::Lost { reason: None } }, at(4)).expect("lost");
                read
            })),
    );
    let checkouts = EngineCheckouts::new(lifecycles, world.service.store(), StagedFacts::default(), || vec![HOME.to_owned()]);
    let spec = CheckoutSpec::FreshClone(FreshCloneCheckoutSpec {
        source_clone_ref: None,
        repo_ref: RepositoryKey("repo".into()),
        env_ref: "env".into(),
        r#ref: "work".into(),
        base_ref: None,
        target_path: "/w".into(),
        url: "https://example/repo".into(),
    });
    let refused = checkouts.request("co", &spec, None).expect_err("the environment moved");
    assert!(matches!(&refused, RequestError::Moved(why) if why.contains("env")), "{refused:?}");
    assert_eq!(checkouts.get("co", None).expect("read"), None);
}
