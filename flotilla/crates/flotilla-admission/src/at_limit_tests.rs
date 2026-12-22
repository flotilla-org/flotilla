//! A crew whose account reaches its usage limit (#5046): under `ask` it stays stopped and a person
//! is told once, with the reset, the usable accounts and the one action that moves it; under
//! `move` the binding pass draws another usable account and rebinds the crew, recording why, and
//! asks instead when none is usable. The limit is acted on at the edge the pass already records,
//! so a repeated notice acts no more.

use std::collections::BTreeMap;
use std::sync::Arc;

use flotilla_protocol::ConvoyStartIntent;
use flotilla_resources::account_access::{AccessName, BindingRecord, BindingState};
use flotilla_resources::attentions::{OpenAttention, Sender, Subject};
use flotilla_resources::dispatch_weights::FLEET_WEIGHTS;
use flotilla_resources::{AtLimit, DispatchWeights, DispatchWeightsSpec, InputMeta, PrincipalRef};
use flotilla_schema::{Ref, Timestamp};
use flotilla_state_machines::machines::agent_session::{Activity, AgentSessionRequest, ObservedStop};

use crate::account_access::BindingChange;
use crate::convoy_admission::HandlerContractFixture;
use crate::random::SeededRandom;

const NOTICE: &str = "You've hit your weekly limit · resets Jan 5, 2031, 6pm (UTC)";

/// The account pin fixture's project (one `coder` on Claude Code, four granted Claude accounts),
/// its fleet weights saying `at_limit`, and one convoy started on it; answers the fixture and the
/// launch.
async fn started(at_limit: AtLimit, seed: u64) -> (HandlerContractFixture, String) {
    let fixture = project(DispatchWeightsSpec { at_limit, ..DispatchWeightsSpec::builtin() }).await;
    let launch = start(&fixture, seed, "limited").await.expect("started");
    (fixture, launch)
}

/// The account pin fixture's project, its fleet weights `weights`.
pub(crate) async fn project(weights: DispatchWeightsSpec) -> HandlerContractFixture {
    let (written, _launches) = tokio::sync::mpsc::unbounded_channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let _ = release.send(());
    let fixture = crate::account_pin_tests::fixture(written, held).await;
    let meta = InputMeta::builder().name(FLEET_WEIGHTS.into()).build();
    fixture.engine.reads().listed::<DispatchWeights>().create("flotilla", &meta, weights).await.expect("weights");
    fixture
}

/// Starts convoy `name` on the project with the draws seeded by `seed`; answers its launch.
pub(crate) async fn start(fixture: &HandlerContractFixture, seed: u64, name: &str) -> Result<String, String> {
    fixture.owner.set_account_random(Arc::new(SeededRandom::new(seed)));
    let intent = ConvoyStartIntent::builder().project_ref("project".into()).name(name.into()).branch(name.into()).build();
    let (launch, ..) = fixture.owner.admit_convoy_start("flotilla", &intent, &PrincipalRef::implicit_for_namespace("flotilla")).await?;
    Ok(launch)
}

fn now(fixture: &HandlerContractFixture) -> Timestamp {
    let _ = fixture;
    Timestamp::from_datetime(&flotilla_resources::clock::now())
}

/// The coder's session reports that its harness stopped the turn at `notice`, resetting at
/// 2031-01-05T18:00:00Z, as Claude Code does (#4906), a minute after whatever came before.
async fn stop_at_limit(fixture: &HandlerContractFixture, launch: &str, notice: &str) {
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    let sessions = fixture.engine.messages.primitives().sessions();
    let request = AgentSessionRequest { started_by: None, convoy: Ref::new(launch, "host"), role: "coder".into(), vessel: None };
    sessions.ensure("coder-session", request, now(fixture)).expect("session");
    let resets_at = Timestamp::from_datetime(&"2031-01-05T18:00:00Z".parse().expect("time"));
    let stop = ObservedStop { notice: notice.into(), resets_at: Some(resets_at) };
    sessions.observe("coder-session", Activity::Working, "UserPromptSubmit".into(), now(fixture)).expect("working");
    sessions.observe_stop("coder-session", Activity::Idle, "StopFailure".into(), Some(stop), now(fixture)).expect("stopped");
}

async fn bindings(fixture: &HandlerContractFixture, launch: &str) -> Vec<BindingRecord> {
    fixture.engine.engine.ports.accounts.convoy_bindings("flotilla", launch, true).await.expect("bindings")
}

pub(crate) async fn open_binding(fixture: &HandlerContractFixture, launch: &str) -> BindingRecord {
    let open: Vec<BindingRecord> =
        bindings(fixture, launch).await.into_iter().filter(|binding| binding.spec.state.value.is_open()).collect();
    assert_eq!(open.len(), 1, "{open:#?}");
    open.into_iter().next().expect("open")
}

async fn told(fixture: &HandlerContractFixture) -> Vec<OpenAttention> {
    fixture.engine.messages.attentions().open("flotilla", Some(Sender::Capabilities), None).await.expect("attentions")
}

/// Records on an earlier convoy's binding of `credential` a usage limit that resets in a day.
pub(crate) async fn limit_elsewhere(fixture: &HandlerContractFixture, credential: &str) {
    use crate::account_access::{binding_record, Candidate, Requester, RequesterAlternatives, Selected};
    use flotilla_resources::account_access::{CredentialName, Selection, UsageLimitEntry};
    let accounts = &fixture.engine.engine.ports.accounts;
    let access = AccessName("claude:subscription".into());
    let convoy = format!("earlier-{credential}");
    let requester = Requester { vessel: "work".into(), role: "coder".into(), item: "claude-code".into(), access: access.clone() };
    let name = CredentialName(credential.to_owned().into());
    let candidate = Candidate { account: None, grants: BTreeMap::new(), epoch: 1, binaries: Default::default() };
    let alternatives =
        RequesterAlternatives { requester, candidates: BTreeMap::from([(name.clone(), candidate)]), exclusions: BTreeMap::new() };
    let selected = Selected { credential: name, selection: Selection::Draw { index: 0, chance_ppm: None }, working: Default::default() };
    accounts
        .open("flotilla", vec![binding_record(Some("project"), &convoy, &alternatives, selected, now(fixture)).expect("binding")])
        .await
        .expect("open");
    let binding = accounts.requester_binding("flotilla", &convoy, "coder", &access).await.expect("read").expect("bound");
    let resets = Timestamp::from_datetime(&(flotilla_resources::clock::now() + chrono::Duration::days(1)));
    let limit = UsageLimitEntry { notice: "You've hit your weekly limit".into(), resets_at: resets, observed_at: now(fixture) };
    assert!(accounts.observe_limit("flotilla", &binding, limit).await.expect("limit"));
}

// Behaviour (#5046, `ask`, the default): the pass that records the limit tells a person once, in
// the convoy's dispatching principal's inbox, from the fleet's capabilities role about the seat:
// the harness's notice, the account's reset, the other accounts usable now, and the one command
// that moves it; and no account email. The binding stays as it was. The notice repeated, and the
// pass run again, tell no more. Taking the action rebinds the crew to a usable account and
// withdraws the message.
#[tokio::test(start_paused = true)]
async fn under_ask_a_crew_at_its_limit_tells_a_person_once_and_its_action_moves_it() {
    let (fixture, launch) = started(AtLimit::Ask, 3).await;
    let bound = open_binding(&fixture, &launch).await;
    let credential = bound.spec.credential.0.to_string();
    stop_at_limit(&fixture, &launch, NOTICE).await;

    let changes = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("pass");
    assert!(changes.iter().any(|(_, change)| matches!(change, BindingChange::LimitObserved(_))), "{changes:?}");
    assert!(changes.iter().any(|(_, change)| matches!(change, BindingChange::Asked(_))), "{changes:?}");
    let told_once = told(&fixture).await;
    assert_eq!(told_once.len(), 1, "{told_once:#?}");
    let message = &told_once[0];
    assert_eq!(message.subject, Subject::ConvoyRole { convoy: launch.clone(), role: "coder".into() });
    assert!(message.reason.contains(NOTICE), "{}", message.reason);
    assert!(message.reason.contains(&format!("Account `{credential}` resets at 2031-01-05T18:00:00Z")), "{}", message.reason);
    for other in ["claude-a", "claude-b", "claude-c", "claude-d"].into_iter().filter(|other| *other != credential) {
        assert!(message.reason.contains(&format!("`{other}`")), "{other} is usable: {}", message.reason);
    }
    assert!(message.reason.ends_with(&format!("To move it: flotilla convoy rebind {launch} --role coder")), "{}", message.reason);
    assert!(!message.reason.contains("@example.com"), "no account email: {}", message.reason);
    assert_eq!(open_binding(&fixture, &launch).await.name, bound.name, "the crew stays on its account");

    // The same notice again, and the pass again: nothing more.
    stop_at_limit(&fixture, &launch, NOTICE).await;
    let again = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("pass");
    assert!(again.is_empty(), "{again:?}");
    assert_eq!(told(&fixture).await, told_once);

    // The action moves the crew, and the message is withdrawn.
    let moved = fixture.owner.rebind_account("flotilla", &launch, "coder", None).await.expect("the action");
    assert_ne!(moved.credential.0.to_string(), credential, "the limited account is not drawn again");
    assert_eq!(open_binding(&fixture, &launch).await.spec.credential, moved.credential);
    assert!(told(&fixture).await.is_empty(), "the message is withdrawn once the crew moved");
}

// Behaviour (#5046, `move`): the pass that records the limit rebinds the crew to another usable
// account with nobody acting, the closed binding recording why, and tells no one. A repeated
// notice moves it no more: the new binding opened after the notice was reported. Over seeds the
// draw lands on each of the other accounts and never the limited one.
#[tokio::test(start_paused = true)]
async fn under_move_a_crew_at_its_limit_moves_to_another_account_once() {
    let mut landed = std::collections::BTreeSet::new();
    for seed in 0..6 {
        let (fixture, launch) = started(AtLimit::Move, seed).await;
        let bound = open_binding(&fixture, &launch).await;
        stop_at_limit(&fixture, &launch, NOTICE).await;
        let changes = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("pass");
        let to = changes
            .iter()
            .find_map(|(_, change)| match change {
                BindingChange::Moved { to, .. } => Some(to.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("seed {seed}: moved: {changes:?}"));
        assert_ne!(to, bound.spec.credential.0.to_string(), "seed {seed}");
        let rebound = open_binding(&fixture, &launch).await;
        assert_eq!(rebound.spec.credential.0.to_string(), to, "seed {seed}");
        let closed = bindings(&fixture, &launch).await.into_iter().find(|binding| binding.name == bound.name).expect("kept");
        match &closed.spec.state.value {
            BindingState::Closed { reason, .. } => {
                assert!(reason.starts_with("moved at its usage limit (at_limit: move)") && reason.contains(NOTICE), "{reason}")
            }
            other => panic!("seed {seed}: closed for the move: {other:?}"),
        }
        assert!(told(&fixture).await.is_empty(), "seed {seed}: nobody is asked");

        stop_at_limit(&fixture, &launch, NOTICE).await;
        let again = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("pass");
        assert!(again.is_empty(), "seed {seed}: {again:?}");
        assert_eq!(open_binding(&fixture, &launch).await.name, rebound.name, "seed {seed}: moved once");
        landed.insert(to);
    }
    assert!(landed.len() > 1, "the move is a draw: {landed:?}");
}

// Behaviour (#5046): under `move` with no other account usable, the crew stays and a person is
// asked, told why it could not move.
#[tokio::test(start_paused = true)]
async fn under_move_with_no_account_usable_it_asks() {
    let (fixture, launch) = started(AtLimit::Move, 1).await;
    let bound = open_binding(&fixture, &launch).await;
    for other in ["claude-a", "claude-b", "claude-c", "claude-d"].into_iter().filter(|other| *other != bound.spec.credential.0.as_ref()) {
        limit_elsewhere(&fixture, other).await;
    }
    stop_at_limit(&fixture, &launch, NOTICE).await;
    let changes = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("pass");
    assert!(changes.iter().any(|(_, change)| matches!(change, BindingChange::Asked(_))), "{changes:?}");
    assert_eq!(open_binding(&fixture, &launch).await.name, bound.name, "the crew stays");
    let told = told(&fixture).await;
    assert_eq!(told.len(), 1, "{told:#?}");
    assert!(told[0].reason.contains("No other account is usable now"), "{}", told[0].reason);
    assert!(told[0].reason.contains("at_limit is `move`, but it could not move"), "{}", told[0].reason);
}

// Behaviour (#5046, with #5044's pin): under `move`, a role a person pinned to an account with
// `convoy start --account` is not moved off it, though other accounts are usable: the pin is the
// person's choice, so the person is asked, told the account is pinned.
#[tokio::test(start_paused = true)]
async fn under_move_a_pinned_crew_at_its_limit_asks() {
    let fixture = project(DispatchWeightsSpec { at_limit: AtLimit::Move, ..DispatchWeightsSpec::builtin() }).await;
    let intent = ConvoyStartIntent::builder()
        .project_ref("project".into())
        .name("pinned".into())
        .branch("pinned".into())
        .account_pins(vec![("coder".into(), "claude-b".to_owned())])
        .build();
    let (launch, ..) =
        fixture.owner.admit_convoy_start("flotilla", &intent, &PrincipalRef::implicit_for_namespace("flotilla")).await.expect("started");
    let bound = open_binding(&fixture, &launch).await;
    assert_eq!(bound.spec.credential.0.as_ref(), "claude-b");
    stop_at_limit(&fixture, &launch, NOTICE).await;
    let changes = fixture.owner.reconcile_convoy_accounts("flotilla", &launch).await.expect("pass");
    assert!(changes.iter().any(|(_, change)| matches!(change, BindingChange::Asked(_))), "{changes:?}");
    assert_eq!(open_binding(&fixture, &launch).await.name, bound.name, "the pinned crew stays");
    let told = told(&fixture).await;
    assert_eq!(told.len(), 1, "{told:#?}");
    assert!(told[0].reason.contains("Usable accounts now: `claude-a`, `claude-c`, `claude-d`."), "{}", told[0].reason);
    assert!(told[0].reason.contains("could not move: the role's account is pinned to `claude-b`"), "{}", told[0].reason);
}
