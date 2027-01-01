//! The readers of provisioning's records in place, each run on both states.

use std::collections::{BTreeMap, HashSet};

use flotilla_resources::account_access::{
    binding_name, requester_address, AccessName, CredentialName, ProvisionPlan, Selection, UpdateMode, UsageLimitEntry,
};
use flotilla_resources::attentions::Reclaiming;
use flotilla_schema::{Address, Frozen, Identity, Kind, ReadError, Records, Ref, State, Timestamp};
use flotilla_schema_sqlite::Write;
use flotilla_schema_sqlite_testkit::{later_build::Cell, on_both_states, origin, states::TwoHomes};
use flotilla_state_machines::{
    machines::{
        convoy::{ConvoyId, Priority, VesselClass},
        lifecycle::{Ending, Lifecycle, LifecycleKind, LifecycleLabel, LifecycleState},
        vessel::{VesselKind, VesselSpec},
    },
    placement::{Host, Lease, Request},
    Cause, CauseCategory, Failure, Machine, Resource, Version,
};

use super::{
    account::{bindings_of, current_binding, open_at, provisions_into, provisions_of, reported},
    checkout_actuator::{cloned_already, on_branch},
    clone_actuator::{environment_host, environment_host_name},
    controller::Backing,
    environment_actuator::{latest_label_of, live},
    hosts::{candidate, Candidate},
    image_builds::builder_home,
    provenance::{declaring_roots, reading_generation},
    reads::{backing_of, failures_of, label_of},
    terminal_actuator::brief_artifact,
    vessel::{reclaiming, serving},
};
use crate::stored::{
    account::{AccountBinding, BindingSpec, BindingState, ProvisionSpec},
    artifact::ArtifactRecord,
    checkout::{CheckoutKind, CheckoutRequest, Source},
    decided_registry,
    environment::{EnvironmentKind, EnvironmentRequest, Recipe},
    host::{Condition, Connection, HostObservation, HostRecord, Value},
    image_build::{Architecture, Delivery, ImageBuildDemand, Reservation},
    manifest_root::{ManifestRoot, RootSpec, RootState},
    Holder,
};

const HERE: &str = TwoHomes::HERE;
const THERE: &str = TwoHomes::THERE;

/// Writes one record.
type Insert = Box<dyn Fn(&mut Write<'_>)>;

/// Records, each written at its home in the order given.
#[derive(Default)]
struct Held(Vec<(&'static str, Insert)>);

impl Held {
    fn plain<K: Kind + 'static>(mut self, home: &'static str, name: &str, record: K) -> Self {
        let name = name.to_owned();
        self.0.push((
            home,
            Box::new(move |write| {
                write.insert(&name, &record, &origin()).expect("insert");
            }),
        ));
        self
    }

    fn of<M: Machine>(self, home: &'static str, name: &str, spec: M::Spec, state: M::State) -> Self
    where
        Resource<M>: Kind + 'static,
    {
        self.plain(home, name, Resource::<M>::stored(String::new(), spec, State::new(state, Timestamp(1)), Version(0)))
    }

    fn at<K: LifecycleKind + 'static>(self, home: &'static str, name: &str, request: K::Request, state: LifecycleState) -> Self
    where
        Resource<Lifecycle<K>>: Kind + 'static,
        Lifecycle<K>: Machine<Spec = K::Request, State = LifecycleState>,
    {
        self.of::<Lifecycle<K>>(home, name, request, state)
    }

    fn held(self) -> TwoHomes {
        TwoHomes::of(decided_registry().expect("the kinds"), |home, write| {
            for (_, insert) in self.0.iter().filter(|(at, _)| *at == home) {
                insert(write);
            }
        })
    }
}

fn address(text: &str) -> Address {
    text.parse().expect("an address")
}

fn realised(identity: &str) -> LifecycleState {
    LifecycleState::Realised { identity: identity.into() }
}

fn gone() -> LifecycleState {
    LifecycleState::Gone { ending: Ending::Released }
}

fn failed(failures: u32) -> LifecycleState {
    let cause = Cause::new(CauseCategory::Transient, "no room");
    LifecycleState::Requested { failures, last_failure: Some(Failure { at: Timestamp(2), cause, retryable: true }) }
}

fn environment(provider: &str, vessel: &str) -> EnvironmentRequest {
    EnvironmentRequest {
        provider: address(provider),
        image_build: None,
        recipe: Frozen::new(Recipe::of(&BTreeMap::<String, String>::new()).expect("a recipe")).expect("freeze"),
        holder: Some(Holder::vessel(vessel)),
    }
}

fn checkout(launch: u64, branch: &str, source: Source) -> CheckoutRequest {
    CheckoutRequest {
        launch_of: "k".into(),
        launch,
        repository: "github.com/org/repo".into(),
        environment: Ref::new("env".to_owned(), HERE),
        branch: branch.into(),
        base: None,
        path: "/work".into(),
        source,
        clone: Some(Ref::new("clone".to_owned(), HERE)),
        holder: Some(Holder::convoy("c#1")),
        convoy_home: None,
    }
}

fn vessel(convoy: &str) -> VesselSpec {
    let request =
        Request { convoy: ConvoyId::new(convoy, HERE), class: VesselClass::new("small"), shape: Default::default(), priority: Priority(1) };
    let of = format!("{}-work", convoy.split('#').next().expect("a name"));
    VesselSpec { launch: 1, ..VesselSpec::of(of, Lease { request, host: Host::new("h") }) }
}

fn refused<T: std::fmt::Debug>(read: Result<T, ReadError>, of: &'static str) {
    assert!(matches!(&read, Err(ReadError::Unreadable { field, .. }) if *field == of), "{read:?}");
}

fn named(found: Result<Vec<Identity>, ReadError>) -> Vec<(String, String)> {
    let mut named: Vec<_> = found.expect("they read").into_iter().map(|found| (found.name, found.home)).collect();
    named.sort();
    named
}

fn names(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected.iter().map(|(name, home)| ((*name).to_owned(), (*home).to_owned())).collect()
}

// Behaviour: an environment tells its standing, its backing and its host; a field that does not read
// refuses what asks for it, and nothing else.
#[test]
fn an_environment_is_told_from_its_record() {
    let held = || {
        let host = |display: &str| HostRecord {
            display_name: display.into(),
            connection: Connection::Daemon,
            image_builds: None,
            max_vessels: None,
            single_tenant: false,
            units: BTreeMap::new(),
        };
        Held::default()
            .at::<EnvironmentKind>(HERE, "up", environment("host:box/provider:docker", "c-work#1"), realised("container"))
            .at::<EnvironmentKind>(HERE, "trying", environment("host:bare/provider:docker", "c-work#1"), failed(3))
            .at::<EnvironmentKind>(THERE, "down", environment("host:box/provider:docker", "c-work#1"), gone())
            .plain(HERE, "box", host("The box"))
            .plain(HERE, "bare", host(""))
            .held()
    };
    on_both_states!(&mut held().states(), |backend, read| {
        assert_eq!(label_of::<EnvironmentKind>(read, "up", HERE), Ok(Some(LifecycleLabel::Realised)), "{backend}");
        assert_eq!(label_of::<EnvironmentKind>(read, "down", THERE), Ok(Some(LifecycleLabel::Gone)), "{backend}");
        assert_eq!(label_of::<EnvironmentKind>(read, "none", HERE), Ok(None), "{backend}");
        assert_eq!(failures_of::<EnvironmentKind>(read, "trying", HERE), Ok(3), "{backend}");
        assert_eq!(failures_of::<EnvironmentKind>(read, "up", HERE), Ok(0), "{backend}");
        let backing = |name, home| backing_of::<EnvironmentKind>(read, name, home).expect("it reads");
        assert_eq!(backing("up", HERE), Backing::Present { identity: "container".into() }, "{backend}");
        for (name, home) in [("trying", HERE), ("down", THERE), ("none", HERE)] {
            assert_eq!(backing(name, home), Backing::Absent { reason: None }, "{backend}");
        }
        assert_eq!(environment_host(read, "up", HERE).expect("it reads"), Some("box".to_owned()), "{backend}");
        assert_eq!(environment_host_name(read, "up", HERE).expect("it reads"), Some("The box".into()), "{backend}");
        assert_eq!(environment_host_name(read, "trying", HERE).expect("it reads"), Some("bare".into()), "{backend}");
        assert_eq!(
            environment_host_name(read, "down", THERE).expect("it reads"),
            Some("box".to_owned()),
            "a host not held there: {backend}"
        );
        assert_eq!(environment_host_name(read, "none", HERE).expect("it reads"), None, "{backend}");
    });
    on_both_states!(&mut held().later("environment", "up", "state", Cell::Text("zz")).states(), |backend, read| {
        refused(label_of::<EnvironmentKind>(read, "up", HERE), "state");
        refused(backing_of::<EnvironmentKind>(read, "up", HERE).map(|_| ()), "state");
        assert_eq!(environment_host(read, "up", HERE).expect("it reads"), Some("box".to_owned()), "{backend}");
    });
}

// Behaviour: a branch's checkouts are those of its repository that have not ended, at every home;
// another's branch is no part of the answer, and one whose state does not read refuses it.
#[test]
fn a_branchs_checkouts_are_told_from_their_records() {
    let clone = || Source::FreshClone { url: "u".into() };
    let held = || {
        Held::default()
            .at::<CheckoutKind>(HERE, "k#1", checkout(1, "feature", clone()), gone())
            .at::<CheckoutKind>(HERE, "k#2", checkout(2, "feature", clone()), realised("/work"))
            .at::<CheckoutKind>(THERE, "k#3", checkout(3, "feature", Source::Worktree), LifecycleState::requested())
            .at::<CheckoutKind>(HERE, "k#4", checkout(4, "other", Source::Worktree), realised("/work"))
            .held()
    };
    let holder = Holder::convoy("c#1");
    on_both_states!(&mut held().states(), |backend, read| {
        let on = |branch| named(on_branch(read, "github.com/org/repo", branch));
        assert_eq!(on("feature"), names(&[("k#2", HERE), ("k#3", THERE)]), "{backend}");
        assert_eq!(on("none"), names(&[]), "{backend}");
        let of_holder = named(live::<CheckoutKind>(read, CheckoutRequest::by_holder(&holder)));
        assert_eq!(of_holder, names(&[("k#2", HERE), ("k#3", THERE), ("k#4", HERE)]), "{backend}");
        let newest = |home| latest_label_of::<CheckoutKind>(read, "k", home).map(|newest| newest.map(|(_, label)| label));
        assert_eq!(newest(HERE), Ok(Some(LifecycleLabel::Realised)), "{backend}");
        assert_eq!(newest(THERE), Ok(Some(LifecycleLabel::Requested)), "{backend}");
        assert_eq!(latest_label_of::<CheckoutKind>(read, "none", HERE), Ok(None), "{backend}");
        let cloned = |name: &str, branch: &str| {
            let launches = cloned_already(read, &holder, name, &checkout(9, branch, clone()))?;
            Ok::<_, ReadError>(launches.into_iter().map(|(launch, _)| launch).collect::<Vec<_>>())
        };
        assert_eq!(cloned("k#9", "feature"), Ok(vec!["k#2".to_owned()]), "{backend}");
        assert_eq!(cloned("k#2", "feature"), Ok(vec![]), "itself: {backend}");
        assert_eq!(cloned("k#9", "other"), Ok(vec![]), "a worktree is no clone: {backend}");
    });
    on_both_states!(&mut held().later("checkout", "k#2", "state", Cell::Text("zz")).states(), |backend, read| {
        refused(on_branch(read, "github.com/org/repo", "feature"), "state");
        assert_eq!(named(on_branch(read, "github.com/org/repo", "other")), names(&[("k#4", HERE)]), "{backend}");
        refused(live::<CheckoutKind>(read, CheckoutRequest::by_holder(&holder)), "state");
    });
}

// Behaviour: a vessel tells the convoy and the work it serves, and by its convoy which brief is its.
#[test]
fn a_vessel_is_told_from_its_record() {
    let artifact = |kind: &str, digest: &str, uploaded| ArtifactRecord {
        convoy: "c#1".into(),
        producer: "coder".into(),
        artifact_kind: kind.into(),
        subject: "s".into(),
        summary: BTreeMap::new(),
        digest: digest.into(),
        size: 1,
        media_type: "text/plain".into(),
        recorded_at: None,
        expires_at: Timestamp(9),
        pinned: false,
        uploaded,
    };
    let held = || {
        Held::default()
            .at::<VesselKind>(HERE, "c-work#1", vessel("c#1"), realised("env"))
            .at::<VesselKind>(HERE, "d-work#1", vessel("d#1"), gone())
            .plain(HERE, "a1", artifact("patch", "sha256:b", None))
            .plain(THERE, "a2", artifact("brief", "sha256:b", Some(Timestamp(3))))
            .plain(HERE, "a3", artifact("brief", "sha256:c", None))
            .held()
    };
    let of = HashSet::from(["c#1".to_owned(), "e#1".to_owned()]);
    let work = |convoy: &str| Some((convoy.to_owned(), Reclaiming::Vessel { vessel: "work".into() }));
    on_both_states!(&mut held().states(), |backend, read| {
        assert_eq!(named(serving(read, &of, HERE)), names(&[("c-work#1", HERE)]), "{backend}");
        assert_eq!(named(serving(read, &of, THERE)), names(&[]), "{backend}");
        assert_eq!(reclaiming(read, "d-work#1", HERE), work("d#1"), "{backend}");
        assert_eq!(reclaiming(read, "d-work#1", THERE), None, "{backend}");
        let brief = |digest| {
            brief_artifact(read, "c-work#1", HERE, digest).expect("they read").map(|(fact, uploaded)| (fact.name, fact.home, uploaded))
        };
        assert_eq!(brief("sha256:b"), Some(("a2".into(), THERE.into(), true)), "{backend}");
        assert_eq!(brief("sha256:c"), Some(("a3".into(), HERE.into(), false)), "{backend}");
        assert_eq!(brief("sha256:d"), None, "{backend}");
    });
    on_both_states!(&mut held().later("vessel", "c-work#1", "state", Cell::Text("zz")).states(), |backend, read| {
        assert_eq!(reclaiming(read, "c-work#1", HERE), work("c#1"), "what it serves reads, though its state does not: {backend}");
    });
}

// Behaviour: a root's live generation is the newest bound one, else the newest; one whose state does
// not read answers neither, and refuses the list of the bound.
#[test]
fn a_root_reads_its_newest_bound_generation() {
    let root = |path: &str| RootSpec {
        host: "h".into(),
        path: path.into(),
        source: "s".into(),
        baselines: BTreeMap::new(),
        refusals: BTreeMap::new(),
        suspended: Default::default(),
        resolutions: BTreeMap::new(),
        removals: BTreeMap::new(),
    };
    let bound = || RootState::Bound { binding: None, applied: None, source_error: None, source_failed_at: None };
    let retired = || RootState::Retired { binding: None, applied: None, source_error: None, source_failed_at: None };
    let held = || {
        Held::default()
            .of::<ManifestRoot>(HERE, "r", root("/one"), retired())
            .of::<ManifestRoot>(HERE, "r.1", root("/two"), bound())
            .of::<ManifestRoot>(HERE, "r.2", root("/three"), retired())
            .of::<ManifestRoot>(HERE, "old", root("/four"), retired())
            .held()
    };
    let of = |name: &str, home: &str| Identity { kind: <Resource<ManifestRoot> as Kind>::CODE, name: name.into(), home: home.into() };
    on_both_states!(&mut held().states(), |backend, read| {
        assert_eq!(reading_generation(read, &of("r", HERE)).as_deref(), Some("r.1"), "{backend}");
        assert_eq!(reading_generation(read, &of("old", HERE)).as_deref(), Some("old"), "{backend}");
        assert_eq!(reading_generation(read, &of("r", THERE)), None, "{backend}");
        let roots: Vec<_> = declaring_roots(read, HERE).expect("they read").into_iter().map(|root| root.name).collect();
        assert_eq!(roots, ["r"], "{backend}");
    });
    on_both_states!(&mut held().later("manifest_root", "r.1", "state", Cell::Text("zz")).states(), |backend, read| {
        assert_eq!(reading_generation(read, &of("r", HERE)), None, "{backend}");
        assert!(declaring_roots(read, HERE).is_err(), "{backend}");
    });
}

// Behaviour: an image is built at the home its demand names, found at whichever home demands it.
#[test]
fn a_demand_names_its_builders_home() {
    let demand = ImageBuildDemand {
        composition: "sha256:i".into(),
        architecture: Architecture::Amd64,
        layers: Frozen::new(Vec::new()).expect("freeze"),
        builder: Ref::new("box".to_owned(), "builder"),
        delivery: Delivery::Local,
        reservation: Reservation { cpu: 1, disk_bytes: 1 },
    };
    let homes = [HERE.to_owned(), THERE.to_owned()];
    on_both_states!(&mut Held::default().plain(THERE, "i", demand).held().states(), |backend, read| {
        assert_eq!(builder_home(read, &homes, "i"), Ok(Some("builder".into())), "{backend}");
        assert_eq!(builder_home(read, &homes[..1], "i"), Ok(None), "{backend}");
    });
}

fn access() -> AccessName {
    AccessName("claude-code:account".into())
}

fn binding(convoy: &str, opened: i64, limits: &[(&str, i64)]) -> BindingSpec {
    let mut reported = Records::new();
    for (position, (notice, at)) in limits.iter().enumerate() {
        let limit = UsageLimitEntry { notice: (*notice).into(), resets_at: Timestamp(at + 1), observed_at: Timestamp(*at) };
        reported.append(position as u64, limit).expect("room");
    }
    BindingSpec {
        requester: requester_address(Some("demo"), convoy, "coder").expect("a requester"),
        item: "claude-code".into(),
        requirement: access(),
        credential: CredentialName("cred".into()),
        account: None,
        grants: BTreeMap::new(),
        selection: Selection::Draw { index: 0, chance_ppm: None },
        epochs: Records::new(),
        limits: reported,
        opened_at: Timestamp(opened),
    }
}

fn provision(of: &str, place: &str, home: &str) -> ProvisionSpec {
    ProvisionSpec {
        binding: Ref::new(of, HERE),
        place: place.into(),
        environment_kind: "docker".into(),
        plan: ProvisionPlan {
            implementation: "direct".into(),
            effective_access: "account".into(),
            mechanism: "token".into(),
            update_mode: UpdateMode::Push,
        },
        home: home.into(),
        delivered: None,
    }
}

// Behaviour: a requester's current binding is its open one, else the last opened, at any home; a
// convoy's bindings and a binding's provisions are told by whom they name. One whose state does not
// read may be the open one, and refuses what asks; what it is of still reads.
#[test]
fn an_accounts_records_tell_whose_they_are() {
    let closed = || BindingState::Closed { reason: "done".into(), delivered_until: None };
    let name = |convoy: &str, opening: &str| format!("{}.{opening}", binding_name(convoy, "coder", &access()));
    let (first, second, third) = (name("c", "1"), name("c", "2"), name("d", "1"));
    let held = || {
        Held::default()
            .of::<AccountBinding>(HERE, &first, binding("c", 10, &[("early", 11), ("late", 12)]), BindingState::Open)
            .of::<AccountBinding>(THERE, &second, binding("c", 20, &[]), closed())
            .of::<AccountBinding>(HERE, &third, binding("d", 30, &[]), closed())
            .plain(HERE, "p1", provision(&first, "env", "/homes/coder"))
            .plain(HERE, "p2", provision(&third, "env", "/homes/other"))
            .plain(THERE, "p3", provision(&first, "env", "/homes/coder"))
            .held()
    };
    let requester = |convoy| requester_address(Some("demo"), convoy, "coder").expect("a requester");
    on_both_states!(&mut held().states(), |backend, read| {
        let current = |homes: &[&str], convoy| {
            let current = current_binding(read, homes.iter().copied(), (convoy, "coder"), &access()).expect("they read");
            current.map(|binding| binding.name)
        };
        assert_eq!(current(&[HERE, THERE], "c").as_ref(), Some(&first), "the open one: {backend}");
        assert_eq!(current(&[THERE], "c").as_ref(), Some(&second), "the last opened: {backend}");
        assert_eq!(current(&[HERE, THERE], "e"), None, "{backend}");
        assert_eq!(named(bindings_of(read, "c", HERE)), names(&[(&first, HERE)]), "{backend}");
        assert_eq!(open_at(read, &requester("c"), &access(), HERE).as_ref(), Ok(&Some(first.clone())), "{backend}");
        assert_eq!(open_at(read, &requester("c"), &access(), THERE), Ok(None), "{backend}");
        assert_eq!(open_at(read, &requester("d"), &access(), HERE), Ok(None), "{backend}");
        let (credential, limit) = reported(read, &first, HERE).expect("it reads").expect("a limit");
        assert_eq!((credential, &*limit.notice, limit.observed_at), (CredentialName("cred".into()), "late", Timestamp(12)), "{backend}");
        assert!(reported(read, &third, HERE).expect("it reads").is_none(), "{backend}");
        assert_eq!(named(provisions_of(read, std::slice::from_ref(&first), HERE)), names(&[("p1", HERE)]), "{backend}");
        assert_eq!(named(provisions_into(read, HERE, "env", "/homes/other")), names(&[("p2", HERE)]), "{backend}");
        assert_eq!(named(provisions_into(read, HERE, "elsewhere", "/homes/other")), names(&[]), "{backend}");
    });
    on_both_states!(&mut held().later("account_binding", &first, "state", Cell::Text("zz")).states(), |backend, read| {
        refused(current_binding(read, [HERE].into_iter(), ("c", "coder"), &access()), "state");
        refused(open_at(read, &requester("c"), &access(), HERE), "state");
        assert_eq!(named(bindings_of(read, "c", HERE)), names(&[(&first, HERE)]), "{backend}");
    });
}

// Behaviour: a daemon's Host is an observer's candidate, observed where it has an observation, and
// withdrawn by a false condition that blocks forge observation, whatever it does to admission. An
// SSH host is none.
#[test]
fn an_observers_host_tells_what_withdraws_it() {
    let host = |connection| HostRecord {
        display_name: "h".into(),
        connection,
        image_builds: None,
        max_vessels: None,
        single_tenant: false,
        units: BTreeMap::new(),
    };
    let condition = |value, blocks_readiness, blocks_forge_observation| Condition {
        value,
        reason: "r".into(),
        message: "m".into(),
        blocks_readiness,
        blocks_forge_observation,
    };
    let fine = || condition(Value::True, true, true);
    let all = [Value::True, Value::False, Value::Unknown]
        .into_iter()
        .flat_map(|value| [(value, false, false), (value, false, true), (value, true, false), (value, true, true)]);
    for (value, readiness, forges) in all {
        let conditions = BTreeMap::from([("a".into(), fine()), ("b".into(), condition(value, readiness, forges)), ("c".into(), fine())]);
        let held = Held::default()
            .plain(HERE, "own", host(Connection::Daemon))
            .plain(THERE, "new", host(Connection::Daemon))
            .plain(HERE, "ssh", host(Connection::SshHost { owning_daemon: "own".into() }))
            .plain(HERE, "own", HostObservation { conditions, ..HostObservation::default() })
            .plain(HERE, "ssh", HostObservation::default())
            .held();
        on_both_states!(&mut held.states(), |backend, read| {
            let found = candidate(read, "own", HERE).expect("it reads").expect("a daemon's");
            let withdrawn = value == Value::False && forges;
            assert_eq!(found, Candidate { observed: true, withdrawn }, "{value:?} {backend}");
            let new = candidate(read, "new", THERE).expect("it reads").expect("a daemon's");
            assert_eq!(new, Candidate { observed: false, withdrawn: false }, "{backend}");
            assert_eq!(candidate(read, "ssh", HERE), Ok(None), "{backend}");
        });
    }
}
