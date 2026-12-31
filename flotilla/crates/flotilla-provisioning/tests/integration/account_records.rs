//! The account records contract (#3824 layer 1): the engine's records, the daemon's only path for
//! the account kinds, behind admission, the launch path, explain and the account controllers.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use flotilla_engine_store::stream::Service;
use flotilla_provisioning::engine::account::EngineAccounts;
use flotilla_resources::{
    account_access::{
        binding_name, requester_address, AccessName, AccountBindingSpec, AccountChange, AccountProvisionSpec, AccountRecords, BindingState,
        CredentialName, Delivered, EpochEntry, GrantName, GrantScope, PendingBinding, ProvisionPlan, ProvisionWrite, Selection, UpdateMode,
    },
    Clock,
};
use flotilla_schema::{Records, Ref, State, Timestamp};
use flotilla_store_testkit::PausedClock;
use futures::StreamExt;

const NS: &str = "flotilla";

fn access() -> AccessName {
    AccessName("claude-code:account".into())
}

fn at(micros: i64) -> Timestamp {
    Timestamp::from_micros(micros)
}

fn grants(names: &[&str]) -> BTreeMap<GrantName, GrantScope> {
    names.iter().map(|name| (GrantName((*name).into()), GrantScope { scope: "account".into() })).collect()
}

/// A requester's binding of `credential`, opened at `opened`.
fn pending(convoy: &str, role: &str, credential: &str, opened: i64) -> PendingBinding {
    let mut epochs = Records::new();
    epochs.append(1, EpochEntry { epoch: "1".into(), observed_at: at(opened) }).expect("epoch");
    PendingBinding {
        name: binding_name(convoy, role, &access()),
        spec: AccountBindingSpec {
            requester: requester_address(Some("demo"), convoy, role).expect("requester"),
            item: "claude-code".into(),
            requirement: access(),
            credential: CredentialName(credential.into()),
            account: Some("ada@example.com".into()),
            grants: grants(&["lab"]),
            selection: Selection::Draw { index: 0, chance_ppm: Some(1_000_000) },
            epochs,
            opened_at: at(opened),
            state: State::new(BindingState::Open, at(opened)),
        },
    }
}

fn provision(binding: &str, home: &str, delivered: Option<&str>) -> AccountProvisionSpec {
    AccountProvisionSpec {
        binding: Ref::new(binding, home),
        place: "env-1".into(),
        plan: ProvisionPlan {
            implementation: "claude-direct".into(),
            effective_access: "account".into(),
            mechanism: "oauth token".into(),
            update_mode: UpdateMode::Push,
        },
        home: "/homes/coder".into(),
        delivered: delivered.map(|generation| Delivered { epoch: "1".into(), generation: generation.into(), at: at(50) }),
    }
}

/// The contract. Each step states the behaviour it checks.
async fn contract(accounts: &dyn AccountRecords) {
    let changes = accounts.changes(NS).await.expect("changes");

    // Opening binds a requester; its binding is found by requester and requirement, open.
    accounts.open(NS, vec![pending("convoy-a", "coder", "cred-1", 10)]).await.expect("open");
    let first = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert!(first.spec.state.value.is_open());
    assert_eq!(first.spec.credential.0, "cred-1");
    assert_eq!(accounts.binding(NS, &first.name).await.expect("by name"), Some(first.clone()));

    // A requester that holds an open binding keeps it: bindings are sticky (#3882).
    accounts.open(NS, vec![pending("convoy-a", "coder", "cred-2", 11)]).await.expect("open again");
    let kept = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert_eq!(kept.spec.credential.0, "cred-1", "the open binding is kept");
    assert_eq!(accounts.convoy_bindings(NS, "convoy-a", true).await.expect("local").len(), 1);
    assert!(accounts.convoy_bindings(NS, "convoy-b", false).await.expect("other").is_empty());
    let (using, bound) = accounts.bound_convoys(NS, &["cred-1".into()]).await.expect("bound convoys");
    assert_eq!(
        (using.into_iter().collect::<Vec<_>>(), bound.into_iter().collect::<Vec<_>>()),
        (vec!["convoy-a".to_owned()], vec!["convoy-a".to_owned()])
    );

    // A regrant records the grants that now authorise the credential.
    accounts.regrant(NS, &kept, grants(&["fleet"])).await.expect("regrant");
    let regranted = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert_eq!(regranted.spec.grants, grants(&["fleet"]));
    assert_ne!(regranted.version, kept.version, "a write moves the version");

    // A replacement login for the same account appends the next epoch.
    accounts.observe_epoch(NS, &regranted, EpochEntry { epoch: "2".into(), observed_at: at(20) }).await.expect("epoch");
    let epoched = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert_eq!(epoched.spec.epochs.iter().map(|row| row.record.epoch.as_str()).collect::<Vec<_>>(), ["1", "2"]);

    // A provision is recorded once per place: without `replace` an existing record is kept, with
    // it the record is brought to the new spec.
    accounts.record_provision(NS, "prov-1", "convoy-a", &provision(&epoched.name, &epoched.home, None), false).await.expect("record");
    accounts.record_provision(NS, "prov-1", "convoy-a", &provision(&epoched.name, &epoched.home, Some("g1")), false).await.expect("kept");
    let recorded = accounts.provision(NS, "prov-1").await.expect("read").expect("recorded");
    assert_eq!(recorded.spec.delivered, None, "without replace the existing record stays");
    accounts.record_provision(NS, "prov-1", "convoy-a", &provision(&epoched.name, &epoched.home, Some("g1")), true).await.expect("replace");
    let delivered = accounts.provision(NS, "prov-1").await.expect("read").expect("recorded");
    assert_eq!(delivered.spec.delivered.as_ref().map(|delivered| delivered.generation.as_str()), Some("g1"));
    assert_eq!(accounts.binding_provisions(NS, std::slice::from_ref(&epoched.name), false).await.expect("by binding").len(), 1);
    assert_eq!(accounts.local_provisions(NS).await.expect("local").len(), 1);

    // A write over a stale read is superseded and changes nothing.
    let cleared = provision(&epoched.name, &epoched.home, None);
    assert_eq!(accounts.update_provision(NS, &recorded, &cleared).await.expect("stale"), ProvisionWrite::Superseded);
    assert_eq!(accounts.update_provision(NS, &delivered, &cleared).await.expect("current"), ProvisionWrite::Written);
    assert_eq!(accounts.provision(NS, "prov-1").await.expect("read").expect("recorded").spec.delivered, None);

    // A rebind closes the open binding for `rebind`, kept for attribution, and opens the next.
    accounts.rebind(NS, pending("convoy-a", "coder", "cred-2", 30), Some(at(30)), at(30)).await.expect("rebind");
    let rebound = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert!(rebound.spec.state.value.is_open());
    assert_eq!(rebound.spec.credential.0, "cred-2");
    let all = accounts.convoy_bindings(NS, "convoy-a", false).await.expect("all");
    assert_eq!(all.len(), 2, "the closed binding is kept: {all:?}");
    let closed = all.iter().find(|binding| !binding.spec.state.value.is_open()).expect("closed");
    assert_eq!(closed.spec.state.value, BindingState::Closed { reason: "rebind".into(), delivered_until: Some(at(30)) });

    // Ending revokes the binding; the requester then reads its ended binding with the reason.
    accounts
        .end(NS, &rebound, BindingState::Revoked { reason: "no authorizing grant".into(), delivered_until: None }, at(40))
        .await
        .expect("revoke");
    let revoked = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert_eq!(revoked.spec.state.value.reason(), Some("no authorizing grant"));
    assert_eq!(revoked.spec.credential.0, "cred-2", "the latest binding is the requester's");

    // Removing a provision removes it; removing an absent one is done.
    accounts.delete_provision(NS, "prov-1").await.expect("delete");
    accounts.delete_provision(NS, "prov-1").await.expect("absent");
    assert_eq!(accounts.provision(NS, "prov-1").await.expect("read"), None);

    // Every write reaches the change stream, a binding's with its convoy.
    let seen = tokio::time::timeout(
        Duration::from_secs(10),
        changes
            .take_while(|change| {
                let found = matches!(change, Ok(AccountChange::Binding { convoy: Some(convoy), .. }) if convoy == "convoy-a");
                std::future::ready(!found)
            })
            .count(),
    )
    .await;
    assert!(seen.is_ok(), "a binding change of convoy-a arrives");
}

#[tokio::test(start_paused = true)]
async fn the_engine_keeps_the_account_records_contract() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::account::register(&mut kinds).expect("register");
    let service = Arc::new(Service::open(&directory.path().join("decided.sqlite"), "alpha", kinds).expect("store"));
    let clock: Arc<dyn Clock> = Arc::new(PausedClock::start());
    contract(&EngineAccounts::open(service, clock).expect("open")).await;
}

// Review of #3951: a rebind whose next binding would take a name already held (opened in the same
// microsecond as the open one) is refused before anything is written, so the requester stays
// bound to its open binding.
#[tokio::test(start_paused = true)]
async fn an_engine_rebind_that_cannot_open_leaves_the_binding_open() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::account::register(&mut kinds).expect("register");
    let service = Arc::new(Service::open(&directory.path().join("decided.sqlite"), "alpha", kinds).expect("store"));
    let accounts = EngineAccounts::open(service, Arc::new(PausedClock::start())).expect("open");
    accounts.open(NS, vec![pending("convoy-a", "coder", "cred-1", 10)]).await.expect("open");
    let refused = accounts.rebind(NS, pending("convoy-a", "coder", "cred-2", 10), None, at(10)).await;
    assert!(refused.is_err(), "a rebind onto a held name is refused");
    let bound = accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound");
    assert!(bound.spec.state.value.is_open());
    assert_eq!(bound.spec.credential.0, "cred-1");
}

// Behaviour: two rebinds of one requester's requirement, racing, leave it with exactly one open
// binding, from its first rebind on: each finds what is open and writes its close and its next
// binding in one write, which finds no other open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn racing_rebinds_leave_one_open_binding() {
    let directory = tempfile::tempdir().expect("temp dir");
    let mut kinds = flotilla_schema::KindRegistry::new();
    flotilla_provisioning::stored::account::register(&mut kinds).expect("register");
    let service = Arc::new(Service::open(&directory.path().join("decided.sqlite"), "alpha", kinds).expect("store"));
    let accounts = Arc::new(EngineAccounts::open(service, Arc::new(PausedClock::start())).expect("open"));
    for round in 0..16 {
        let rebind = |credential: &'static str, opened: i64| {
            let accounts = Arc::clone(&accounts);
            tokio::spawn(async move { accounts.rebind(NS, pending("convoy-a", "coder", credential, opened), None, at(opened)).await })
        };
        let base = 100 + round * 10;
        let (first, second) = tokio::join!(rebind("cred-2", base), rebind("cred-3", base + 1));
        assert!(first.expect("first").is_ok() || second.expect("second").is_ok(), "one rebind at least is taken");
        let bindings = accounts.convoy_bindings(NS, "convoy-a", true).await.expect("bindings");
        let open = bindings.iter().filter(|binding| binding.spec.state.value.is_open()).count();
        assert_eq!(open, 1, "round {round}: {bindings:?}");
    }
}

/// A store holding the provisioning kinds, the account kinds among them, beside the engine's production kinds, AgentSession among them.
fn decided(directory: &std::path::Path) -> Arc<Service> {
    let mut kinds = flotilla_state_machines::kinds().expect("engine kinds");
    flotilla_provisioning::stored::register(&mut kinds).expect("register");
    Arc::new(Service::open(&directory.join("decided.sqlite"), "alpha", kinds).expect("store"))
}

// Behaviour (#4906): the usage limit a requester's harness reports is read from its AgentSession
// only while the notice states a reset, wakes the convoy's bindings, is appended once to the open
// binding (the same one again records nothing), and stays the credential's after a rebind closes
// that binding, so a later draw still finds it.
//
// It is a report of the credential the session's launch was given (#5139): what the first
// credential's harness reports after a rebind is not the second's, and the second's harness is
// believed though its notice and reset are the first's.
#[tokio::test(start_paused = true)]
async fn a_reported_usage_limit_is_recorded_on_the_binding_its_harness_ran_on() {
    use flotilla_provisioning_testkit::TerminalsFixture;
    use flotilla_resources::account_access::UsageLimitEntry;
    use flotilla_resources::terminal_records::{TerminalRecords, TerminalRenewal};
    use flotilla_state_machines::{
        machines::agent_session::{Activity, AgentSession, AgentSessionRequest, MemoryAgentSessionWorld, Observe, ObservedStop},
        Home,
    };
    const NOTICE: &str = "You've hit your weekly limit · resets Dec 21, 6pm (UTC)";
    let directory = tempfile::tempdir().expect("temp dir");
    let service = decided(directory.path());
    let accounts = EngineAccounts::open(Arc::clone(&service), Arc::new(PausedClock::start())).expect("open");
    let terminals = TerminalsFixture::over_service(&service);
    let changes = accounts.changes(NS).await.expect("changes");
    let sessions =
        Home::<AgentSession, flotilla_engine_store::StoreLog>::with_log("alpha", flotilla_engine_store::StoreLog::new(service.store()))
            .expect("sessions");
    let world = MemoryAgentSessionWorld::default();
    let observe = |session: &str, stop: Option<ObservedStop>, now: i64| {
        let (activity, cause) = if stop.is_some() { (Activity::Idle, "StopFailure") } else { (Activity::Working, "UserPromptSubmit") };
        let edge = Observe { activity, cause: cause.into(), stop };
        sessions.apply(session, edge, &world, at(now)).expect("observed");
    };
    let stopped = || Some(ObservedStop { notice: NOTICE.into(), resets_at: Some(at(500)) });
    let limit_at = |observed: i64| UsageLimitEntry { notice: NOTICE.into(), resets_at: at(500), observed_at: at(observed) };
    let bound = || async { accounts.requester_binding(NS, "convoy-a", "coder", &access()).await.expect("read").expect("bound") };
    let records = &accounts;
    let reported = |binding| async move { records.reported_limit(NS, &binding).await.expect("reported") };
    let session = |name: &str, now: i64| {
        let request = AgentSessionRequest { started_by: None, convoy: Ref::new("convoy-a", "alpha"), role: "coder".into(), vessel: None };
        sessions.create(name, request.into(), &world, at(now)).expect("session");
    };

    accounts.open(NS, vec![pending("convoy-a", "coder", "cred-1", 10)]).await.expect("open");
    let one = bound().await;
    let request = TerminalsFixture::agent("vessel", "coder", "env-1");
    let first = terminals.request(&request);
    accounts.record_provision(NS, "one", "convoy-a", &provision(&one.name, "alpha", Some("generation")), false).await.expect("delivered");
    terminals.ready(&first, &first, &Default::default());
    session(&first, 11);

    // A notice that states no reset is no limit to record.
    observe(&first, Some(ObservedStop { notice: "API Error: Request rejected (429)".into(), resets_at: None }), 15);
    assert_eq!(reported(one.clone()).await, None);
    observe(&first, stopped(), 20);
    assert_eq!(reported(one.clone()).await, Some(limit_at(20)));
    assert!(accounts.observe_limit(NS, &one, limit_at(20)).await.expect("recorded"), "the limit is appended");
    assert!(!accounts.observe_limit(NS, &bound().await, limit_at(20)).await.expect("again"), "the same limit records nothing");
    let by_credential = BTreeMap::from([(CredentialName("cred-1".into()), limit_at(20))]);
    assert_eq!(accounts.credential_limits(NS).await.expect("limits"), by_credential);

    accounts.rebind(NS, pending("convoy-a", "coder", "cred-2", 30), None, at(30)).await.expect("rebind");
    let two = bound().await;
    assert_eq!(accounts.credential_limits(NS).await.expect("limits"), by_credential, "the closed binding keeps its limit");
    assert!(!accounts.observe_limit(NS, &two, limit_at(20)).await.expect("before opening"), "an earlier notice is not cred-2's");
    // The first credential's harness still runs, and reports again.
    observe(&first, None, 35);
    observe(&first, stopped(), 40);
    assert_eq!(reported(two.clone()).await, None, "it runs on cred-1");

    // It is stopped, and the next launch runs on the second.
    terminals.exited(&first, "stopped to move");
    let TerminalRenewal::Started(second) = terminals.terminals.renew(&request.session).expect("renewed") else { panic!("the last ended") };
    accounts.record_provision(NS, "two", "convoy-a", &provision(&two.name, "alpha", Some("generation")), false).await.expect("delivered");
    terminals.ready(&second, &second, &Default::default());
    session(&second, 50);
    observe(&second, stopped(), 60);
    assert_eq!(reported(two.clone()).await, Some(limit_at(60)), "the same notice, from a harness on cred-2");

    // The session's notice woke its convoy's bindings.
    let woken = tokio::time::timeout(
        Duration::from_secs(10),
        changes
            .take_while(|change| {
                let found = matches!(change, Ok(AccountChange::Limit { convoy, .. }) if convoy == "convoy-a");
                std::future::ready(!found)
            })
            .count(),
    )
    .await;
    assert!(woken.is_ok(), "the reported limit wakes convoy-a");
}

// Behaviour: an account's newest open binding is the latest opened of those still open, and an
// account with none open has none.
#[tokio::test(start_paused = true)]
async fn the_newest_open_binding_of_a_credential_is_the_latest_still_open() {
    let directory = tempfile::tempdir().expect("temp dir");
    let accounts = EngineAccounts::open(decided(directory.path()), Arc::new(PausedClock::start())).expect("open");
    let bindings = [("convoy-a", "cred-1", 10), ("convoy-b", "cred-1", 20), ("convoy-c", "cred-2", 30)];
    accounts.open(NS, bindings.map(|(convoy, credential, at)| pending(convoy, "coder", credential, at)).into()).await.expect("open");
    let (one, two) = (CredentialName("cred-1".into()), CredentialName("cred-2".into()));
    let asked = [one.clone(), two.clone(), CredentialName("cred-3".into())].into();
    let newest = accounts.newest_open(NS, &asked).await.expect("newest");
    assert_eq!(newest, BTreeMap::from([(one.clone(), at(20)), (two, at(30))]));
    for convoy in ["convoy-b", "convoy-c"] {
        let binding = accounts.requester_binding(NS, convoy, "coder", &access()).await.expect("read").expect("bound");
        accounts.end(NS, &binding, BindingState::Closed { reason: "teardown".into(), delivered_until: None }, at(40)).await.expect("ended");
    }
    assert_eq!(accounts.newest_open(NS, &asked).await.expect("newest"), BTreeMap::from([(one, at(10))]));
}
