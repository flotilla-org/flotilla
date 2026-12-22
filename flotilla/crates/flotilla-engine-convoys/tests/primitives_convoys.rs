//! Convoy on the engine (#3587 layer 6):
//! this home's Convoy writer over the decided store.

use std::sync::Arc;

use flotilla_engine_convoys::convoys::Convoys;
use flotilla_protocol::{PrincipalRef, RepositoryKey};
use flotilla_resources::convoy::{admission::AdmissionDocument, ConvoyRepositorySpec, WorkflowSnapshot};
use flotilla_schema::{Address, Timestamp};
use flotilla_schema_sqlite::stream::Service;
use flotilla_state_machines::{
    kinds::{stock, Catalog},
    machines::convoy::{
        AdmissionBytes, AdmittedPromise, Convoy, ConvoyRefusal, ConvoyRequest, Declare, HeldBranch, Priority, Progress, PromiseId,
        PromiseSource, Seat, SeatName, Submit,
    },
    Ref, Version, WriteError,
};

fn address(text: &str) -> Address {
    Address::project(text).expect("address")
}

fn request() -> ConvoyRequest {
    ConvoyRequest {
        started_by: None,
        title: None,
        branches: Vec::new(),
        role: String::new(),
        launch_of: "c".into(),
        workflow_ref: "w".into(),
        admission: flotilla_schema::Frozen::new(flotilla_state_machines::machines::convoy::AdmissionBytes::new(Vec::new()))
            .expect("freeze"),
        project: address("fleet"),
        promises: [(
            PromiseId(0),
            AdmittedPromise {
                label: "template/pr".into(),
                kind: "pr".into(),
                target: address("target"),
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
            supervised_by: address("supervisor"),
        }],
        priority: Priority(1),
        kinds: Catalog::resolve(&stock(), &[]).expect("stock").freeze(["pr"]).expect("freeze"),
        features: Default::default(),
    }
}

fn service(dir: &tempfile::TempDir) -> Arc<Service> {
    Arc::new(
        Service::open(&dir.path().join("decided.sqlite"), "home-a", flotilla_engine_store::registry().expect("registry")).expect("store"),
    )
}

/// Admits `request` as admission does: reserves its launch, then creates it.
fn admit(convoys: &Convoys, request: ConvoyRequest, at: Timestamp) -> Result<String, WriteError<Convoy>> {
    let launch = convoys.reserve(&request.launch_of, at)?;
    convoys.create_reserved(&launch, request.clone(), flotilla_engine_convoys::admitting::Uniqueness::of(&request), at)?;
    Ok(launch)
}

// Behaviour: a Convoy admitted and edged at this home is in the decided store, and a reopened
// home restores it at the version its log gave, so the next edge continues from there.
#[tokio::test]
async fn a_convoy_survives_a_restart() {
    let dir = tempfile::tempdir().expect("tempdir");
    {
        let convoys = Convoys::open("home-a", &service(&dir)).expect("open");
        let refused = admit(&convoys, request(), Timestamp(1)).expect_err("the project must exist");
        assert_eq!(refused.refusal(), Some(&ConvoyRefusal::UnknownProject));
        convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
        admit(&convoys, request(), Timestamp(1)).expect("admitted");
        convoys.world(|world| world.durable.put(&Ref::new(address("change").as_str()), true));
        let submit = Submit {
            promise: PromiseId(0),
            by: SeatName::new("coder", ""),
            address: address("change"),
            revision: "abc".into(),
            durable: Ref::new(address("change").as_str()),
        };
        // The refused admission's reservation took 1, a gap; the admission's reservation 2, its
        // change and entry 3 and 4; the submission's change and entry take 5 and 6 (#4024).
        assert_eq!(convoys.apply("c", submit, Timestamp(2)).expect("submitted"), Version(6));
    }
    let convoys = Convoys::open("home-a", &service(&dir)).expect("reopen");
    let convoy = convoys.get("c").expect("the log reads").expect("restored");
    assert_eq!(convoy.version(), Version(6));
    let (_, promise) = convoy.spec().promise(PromiseId(0)).expect("promise");
    assert_eq!(promise.progress.value, Progress::Submitted);
}

// Behaviour (#3587 layer 6 labels ruling): a promise's label is unique within its convoy. The
// store refuses a second promise of one convoy under a taken label, and two convoys may each
// have a promise of the same label.
#[tokio::test]
async fn a_label_is_unique_within_its_convoy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let convoys = Convoys::open("home-a", &service(&dir)).expect("open");
    convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
    let mut twice = request();
    let mut second = twice.promises[&PromiseId(0)].clone();
    second.kind = "decision-ledger".into();
    twice.promises.insert(PromiseId(1), second);
    let error = admit(&convoys, twice, Timestamp(1)).expect_err("a taken label");
    assert_eq!(error.refusal(), None, "the store refuses it, not the machine: {error:?}");
    assert!(convoys.get("c").expect("the log reads").is_none(), "nothing was admitted");
    admit(&convoys, request(), Timestamp(1)).expect("admitted");
    admit(&convoys, ConvoyRequest { launch_of: "d".into(), ..request() }, Timestamp(1)).expect("the same label in another convoy");
}

// Behaviour (#3721 review): a restored home still holds labels unique, and a store refusal of an
// edge (a `Declare` under a taken label) leaves the record as it was, in memory and on reopen.
#[tokio::test]
async fn a_taken_label_is_refused_after_a_restart_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    {
        let convoys = Convoys::open("home-a", &service(&dir)).expect("open");
        convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
        admit(&convoys, request(), Timestamp(1)).expect("admitted");
    }
    let convoys = Convoys::open("home-a", &service(&dir)).expect("reopen");
    let declare = Declare {
        promise: PromiseId(1),
        label: "template/pr".into(),
        kind: "pr".into(),
        target: address("target"),
        owner: SeatName::new("coder", ""),
    };
    let error = convoys.apply("c", declare.clone(), Timestamp(2)).expect_err("a taken label");
    assert_eq!(error.refusal(), None, "the store refuses it: {error:?}");
    let convoy = convoys.get("c").expect("the log reads").expect("still there");
    // The reservation took 1; the admission's change and entry 2 and 3.
    assert_eq!((convoy.version(), convoy.spec().promises.len()), (Version(3), 1), "nothing changed in memory");
    drop(convoys);
    let convoys = Convoys::open("home-a", &service(&dir)).expect("reopen again");
    assert_eq!(convoys.get("c").expect("the log reads").expect("restored").spec().promises.len(), 1, "nothing was stored");
    let free = Declare { label: "l2-quint".into(), ..declare };
    assert_eq!(convoys.apply("c", free, Timestamp(3)).expect("a free label"), Version(5), "the refusal took no sequence");
}

// Behaviour (owner's ruling, #3108): each standing generation is its own convoy, the next launch
// of the role's name. The ended one stays as it ended, under its own name; a refused admission
// takes no launch; and a reopened home reads the newest launch as the role's convoy. (That only one
// generation is live is admission's check, under its lock.)
#[hegel::test]
fn each_standing_generation_is_its_own_launch(tc: hegel::TestCase) {
    use flotilla_state_machines::machines::convoy::{Abandon, AbandonCause, Authority, ConvoyLabel, Deliver, Keep};
    let standing = |request: ConvoyRequest| ConvoyRequest { launch_of: "standing".into(), ..request };
    // Sequences cover both terminal labels, duplicate admission and optional
    // restart before the next generation, across one to three generations.
    let steps = tc.draw(hegel::generators::integers::<usize>().min_value(1).max_value(3));
    // The home reads the store's views, which follow it on a runtime.
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    let _entered = runtime.enter();
    let dir = tempfile::tempdir().expect("tempdir");
    let service = service(&dir);
    let mut convoys = Convoys::open("home-a", &service).expect("open");
    convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
    admit(&convoys, standing(request()), Timestamp(1)).expect("initial generation");
    for _ in 0..steps {
        if tc.draw(hegel::generators::booleans()) {
            convoys
                .apply(
                    "standing",
                    Keep::Verdict {
                        promise: PromiseId(0),
                        by: SeatName::new("operator", ""),
                        authority: Authority::Operator,
                        reason: "accepted".into(),
                    },
                    Timestamp(3),
                )
                .expect("keep");
            convoys.apply("standing", Deliver { disposition: "merged".into() }, Timestamp(4)).expect("deliver");
        } else {
            convoys.world(|world| world.authority.put(&Ref::new("operator"), true));
            convoys
                .apply(
                    "standing",
                    Abandon {
                        by: SeatName::new("operator", ""),
                        cause: AbandonCause::Operator,
                        reason: "next generation".into(),
                        authority: Ref::new("operator"),
                    },
                    Timestamp(4),
                )
                .expect("abandon");
        }
        if tc.draw(hegel::generators::booleans()) {
            convoys = Convoys::open("home-a", &service).expect("reopen ended generation");
            convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
        }
        let ended = convoys.get("standing").expect("the log reads").expect("ended generation");
        let mut invalid = standing(request());
        invalid.project = address("missing");
        assert!(admit(&convoys, invalid, Timestamp(5)).is_err(), "gate refusal");
        let mut conflicting = standing(request());
        conflicting.promises.insert(PromiseId(1), conflicting.promises[&PromiseId(0)].clone());
        assert!(admit(&convoys, conflicting, Timestamp(5)).is_err(), "store refusal");
        assert_eq!(convoys.get("standing").expect("the log reads").as_ref(), Some(&ended), "a refused admission takes no launch");
        admit(&convoys, standing(request()), Timestamp(6)).expect("new generation");
        let next = convoys.get("standing").expect("the log reads").expect("fresh generation");
        assert_eq!(next.label(), ConvoyLabel::Open);
        assert!(next.spec().launch > ended.spec().launch);
        assert_eq!(next.name(), format!("standing#{}", next.spec().launch));
        assert_eq!(next.spec().promise(PromiseId(0)).expect("fresh promise").1.progress.value, Progress::Pending);
        convoys = Convoys::open("home-a", &service).expect("restart fresh generation");
        assert_eq!(convoys.get("standing").expect("the log reads").as_ref(), Some(&next), "the newest launch is the role's convoy");
        let retained = convoys.launch(ended.name()).expect("the log reads").expect("the ended generation is kept");
        assert_eq!((retained.version(), retained.state()), (ended.version(), ended.state()));
        convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
    }
}

/// The admission document of a convoy of `role` working on `branch` of `repository`, as the
/// previous generation froze it beside a record that stored neither.
fn admitted_before_roles_and_branches_were_stored(role: &str, repository: &str, branch: &str) -> AdmissionBytes {
    let bytes = AdmissionDocument {
        workflow_snapshot: WorkflowSnapshot {
            cascade: None,
            exit: None,
            turn_delivery: Default::default(),
            stall_nudges: Default::default(),
            supervision: None,
            vessels: Vec::new(),
        },
        placement_decision: None,
        placement_policy: None,
        role: role.into(),
        ensure_admission: None,
        naming: None,
        dispatching_principal_ref: PrincipalRef { namespace: "flotilla".into(), name: "operator".into() },
        continuation: None,
        inputs: Default::default(),
        repositories: vec![ConvoyRepositorySpec {
            url: String::new(),
            repo_ref: RepositoryKey(repository.into()),
            source_ref: String::new(),
            target_ref: String::new(),
            workspace_slug: String::new(),
            subpaths: Vec::new(),
        }],
        r#ref: Some(branch.into()),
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
    .encode()
    .expect("encode admission");
    AdmissionBytes::new(bytes)
}

// Behaviour: an open convoy the previous generation admitted, whose record stores neither its role
// nor its branches, still holds both: a launch of its role, or onto its branch, is refused.
#[tokio::test]
async fn an_open_convoy_admitted_before_roles_and_branches_were_stored_holds_both() {
    let dir = tempfile::tempdir().expect("tempdir");
    let convoys = Convoys::open("home-a", &service(&dir)).expect("convoys");
    convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
    let at = Timestamp(1);
    let elder = ConvoyRequest {
        launch_of: "elder".into(),
        admission: flotilla_schema::Frozen::new(admitted_before_roles_and_branches_were_stored("shared", "repo", "feature/x"))
            .expect("freeze"),
        ..request()
    };
    admit(&convoys, elder, at).expect("the previous generation's convoy");
    let held = HeldBranch { repository: "repo".into(), branch: "feature/x".into() };
    let of_role = ConvoyRequest { launch_of: "shared".into(), role: "shared".into(), ..request() };
    let on_branch = ConvoyRequest { launch_of: "other".into(), role: "other".into(), branches: vec![held], ..request() };
    for launch in [of_role, on_branch] {
        let refused = admit(&convoys, launch.clone(), at).expect_err("held by the previous generation's convoy");
        assert!(matches!(refused, WriteError::Log(_)), "{} refused by the rule: {refused:?}", launch.launch_of);
    }
    let free = ConvoyRequest { launch_of: "free".into(), role: "free".into(), ..request() };
    admit(&convoys, free, at).expect("a launch needing nothing it holds is admitted");
}

/// A store holding every decided kind, account bindings among them.
fn decided_service(dir: &tempfile::TempDir) -> Arc<Service> {
    let registry = flotilla_provisioning::stored::decided_registry().expect("registry");
    Arc::new(Service::open(&dir.path().join("decided.sqlite"), "home-a", registry).expect("store"))
}

/// `role`'s binding of `launch` to `credential`, chosen at `at`, as admission chooses one.
fn pending(launch: &str, role: &str, credential: &str, at: Timestamp) -> flotilla_resources::account_access::PendingBinding {
    use flotilla_resources::account_access::{
        binding_name, requester_address, AccessName, AccountBindingSpec, BindingState, CredentialName, PendingBinding, Selection,
    };
    let requirement = AccessName("claude:subscription".into());
    let spec = AccountBindingSpec {
        requester: requester_address(Some("fleet"), launch, role).expect("requester"),
        item: "claude-code".into(),
        requirement: requirement.clone(),
        credential: CredentialName(credential.into()),
        account: None,
        grants: Default::default(),
        candidates: [CredentialName(credential.into())].into(),
        exclusions: Default::default(),
        selection: Selection::Pin { pinned_by: "convoy start --account".into() },
        epochs: Default::default(),
        opened_at: at,
        state: flotilla_schema::State::new(BindingState::Open, at),
    };
    PendingBinding { name: binding_name(launch, role, &requirement), spec }
}

/// `launch`'s open bindings, as `(role, credential, version)`.
async fn open_bindings(accounts: &flotilla_provisioning::engine::account::EngineAccounts, launch: &str) -> Vec<(String, String, String)> {
    use flotilla_resources::account_access::{requester_parts, AccountRecords, BindingState};
    let bindings = accounts.convoy_bindings("flotilla", launch, true).await.expect("bindings");
    let mut open: Vec<_> = bindings
        .into_iter()
        .filter(|binding| matches!(binding.spec.state.value, BindingState::Open))
        .map(|binding| {
            (requester_parts(&binding.spec.requester).expect("requester").1, binding.spec.credential.0.to_string(), binding.version)
        })
        .collect();
    open.sort();
    open
}

// Behaviour (#5052): a launch's account bindings are written by the launch's own create, in its
// change, so no reader sees the launch without them. The launch's create takes its change and
// entry (2 and 3, after the reservation's 1) and the binding the next entry of that change (4).
// A launch the engine refuses opens none, and a requester already holding an open binding
// refuses the launch, naming it, rather than leaving admission's choice unbound.
#[tokio::test]
async fn a_launch_and_its_account_bindings_commit_in_one_write() {
    use flotilla_engine_convoys::admitting::Uniqueness;
    use flotilla_provisioning::engine::account::{EngineAccounts, LaunchBindings};
    use flotilla_resources::account_access::AccountRecords;
    let dir = tempfile::tempdir().expect("tempdir");
    let service = decided_service(&dir);
    let convoys = Convoys::open("home-a", &service).expect("open");
    let accounts = EngineAccounts::open(
        Arc::clone(&service),
        Arc::new(flotilla_store_testkit::VirtualClock::new(flotilla_store_testkit::fixed_now())),
    )
    .expect("accounts");
    let at = Timestamp(1);
    convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
    let fixer = ConvoyRequest { role: "fixer".into(), ..request() };

    let launch = convoys.reserve("c", at).expect("reserved");
    let bindings = LaunchBindings::of(&[pending(&launch, "coder", "claude-a", at)]);
    convoys.create_reserved_opening(&launch, fixer.clone(), Uniqueness::of(&fixer), bindings, at).expect("admitted");
    assert_eq!(convoys.launch(&launch).expect("the log reads").expect("admitted").version(), Version(3));
    assert_eq!(open_bindings(&accounts, &launch).await, vec![("coder".into(), "claude-a".into(), "4".into())]);

    // Another launch of the role is refused while the first is open: its binding is not opened.
    let refused = convoys.reserve("c", at).expect("reserved");
    let bindings = LaunchBindings::of(&[pending(&refused, "coder", "claude-b", at)]);
    convoys.create_reserved_opening(&refused, fixer.clone(), Uniqueness::of(&fixer), bindings, at).expect_err("the role is held");
    assert_eq!(open_bindings(&accounts, &refused).await, Vec::new(), "a refused launch opens no binding");

    // A requester already bound refuses the launch, and the launch is not written.
    let bound = convoys.reserve("d", at).expect("reserved");
    accounts.open("flotilla", vec![pending(&bound, "coder", "claude-c", at)]).await.expect("bound beforehand");
    let other = ConvoyRequest { launch_of: "d".into(), ..request() };
    let bindings = LaunchBindings::of(&[pending(&bound, "coder", "claude-d", Timestamp(2))]);
    let error = convoys.create_reserved_opening(&bound, other.clone(), Uniqueness::of(&other), bindings, at).expect_err("already bound");
    assert!(format!("{error:?}").contains("already holds open account binding"), "{error:?}");
    assert!(convoys.launch(&bound).expect("the log reads").is_none(), "the launch is not written");
    let held = open_bindings(&accounts, &bound).await;
    assert_eq!(held.iter().map(|(role, credential, _)| (role.as_str(), credential.as_str())).collect::<Vec<_>>(), [("coder", "claude-c")]);
}

// Behaviour (#5052): an edit opening bindings, as a roll's relaunch does, writes them in its first
// edge's transaction: a requester the launch has not bound is bound by it, and one already bound
// keeps its binding. An edit that applies no edge opens nothing and says so.
#[tokio::test]
async fn an_edit_opens_its_account_bindings_with_its_first_edge() {
    use flotilla_provisioning::engine::account::{EngineAccounts, LaunchBindings};
    let dir = tempfile::tempdir().expect("tempdir");
    let service = decided_service(&dir);
    let convoys = Convoys::open("home-a", &service).expect("open");
    let accounts = EngineAccounts::open(
        Arc::clone(&service),
        Arc::new(flotilla_store_testkit::VirtualClock::new(flotilla_store_testkit::fixed_now())),
    )
    .expect("accounts");
    let at = Timestamp(1);
    convoys.world(|world| world.projects.put(&Ref::new(address("fleet").as_str()), ()));
    let launch = convoys.reserve("c", at).expect("reserved");
    let bindings = LaunchBindings::of(&[pending(&launch, "coder", "claude-a", at)]);
    convoys
        .create_reserved_opening(&launch, request(), flotilla_engine_convoys::admitting::Uniqueness::of(&request()), bindings, at)
        .expect("admitted");

    let declare = |promise: u32, label: &str| Declare {
        promise: PromiseId(promise),
        label: label.into(),
        kind: "pr".into(),
        target: address("target"),
        owner: SeatName::new("coder", ""),
    };
    let rolled =
        LaunchBindings::of(&[pending(&launch, "coder", "claude-b", Timestamp(2)), pending(&launch, "reviewer", "claude-c", Timestamp(2))]);
    let (applied, ()) = convoys
        .edit_opening(&launch, Timestamp(2), rolled, |_, _| Ok((vec![declare(1, "first").into(), declare(2, "second").into()], ())))
        .expect("edited");
    assert_eq!(applied, 2);
    let convoy = convoys.launch(&launch).expect("the log reads").expect("held");
    // The launch's first edge takes change 5 and entry 6, the reviewer's binding entry 7 of that
    // change; the second edge change 8 and entry 9.
    assert_eq!(convoy.version(), Version(9));
    assert_eq!(
        open_bindings(&accounts, &launch).await,
        vec![("coder".into(), "claude-a".into(), "4".into()), ("reviewer".into(), "claude-c".into(), "7".into())],
        "the coder keeps its binding; the reviewer is bound by the first edge"
    );

    let unwritten = LaunchBindings::of(&[pending(&launch, "lead", "claude-d", Timestamp(3))]);
    let error = convoys.edit_opening(&launch, Timestamp(3), unwritten, |_, _| Ok((Vec::new(), ()))).expect_err("no edge");
    assert!(error.to_string().contains("its account bindings were not opened"), "{error}");
    assert_eq!(open_bindings(&accounts, &launch).await.len(), 2, "nothing opened");
}
