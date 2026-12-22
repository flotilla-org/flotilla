//! Accounts on a dummy fleet (#5140): dummy crews that need an account are bound, delivered,
//! limited and rebound as a real harness's are, with placeholder credentials.

use std::collections::BTreeSet;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND, FLEET_PROJECT};
use flotilla_protocol::{
    commands::{CommandValue, ExplainedAccountBinding},
    CommandAction,
};
use flotilla_resources::{
    dispatch_weights::FLEET_WEIGHTS, AtLimit, Convoy, ConvoyPhase, CredentialGrant, CredentialSpec, DispatchWeights, DispatchWeightsSpec,
    Message, ResourceObject, Weight,
};

use crate::{
    dummy_fleet::convoy_named,
    person_push::{get_page, person_inbox},
};

const ACCOUNTS: [&str; 3] = ["claude-a", "claude-b", "claude-c"];

/// One notice for every limited account, as two accounts whose weeks end together give (#5139).
const NOTICE: &str = "You've hit your weekly limit · resets Jan 5, 2031, 6pm (UTC)";

/// The setting that has crews on `account` stop at [`NOTICE`].
fn limited(account: &str) -> String {
    format!("[accounts.{account}]\nusage_limit = \"{NOTICE}\"\n")
}

/// The setting that has crews on `account` report `used` percent of its week used.
fn used(account: &str, used: f64) -> String {
    format!("[accounts.{account}.windows]\nseven_day = {{ used_percent = {used:?}, resets_at = \"2031-01-05T18:00:00Z\" }}\n")
}

/// A dummy fleet whose crews need a Claude subscription, with three placeholder accounts granted
/// to its project and configured by `accounts`.
async fn fleet(accounts: &str, weights: DispatchWeightsSpec) -> TestDaemon {
    // A crew thinks before it reaches its limit, so an operator can act between its start and that.
    let agent = format!("account_access = \"claude:subscription\"\nsession_start_delay_ms = 60000\n{accounts}");
    let fleet = TestDaemon::builder().agent(&agent).settings("[http]\nmetrics = true").start().await;
    for account in ACCOUNTS {
        // The placeholder token's text is the credential's name, which the crew knows it by.
        let token = fleet.config_dir().join(format!("{account}.token"));
        std::fs::write(&token, format!("{account}\n")).expect("placeholder token");
        let spec = serde_json::json!({
            "consumer": { "adapter": "claude-oauth", "account_email": format!("{account}@example.invalid") },
            "lifecycle": "static",
            "source": { "kind": "file", "path": token },
        });
        fleet.apply::<CredentialSpec>(account, serde_json::from_value(spec).expect("credential")).await;
    }
    grant(&fleet, &ACCOUNTS).await;
    fleet.apply::<DispatchWeights>(FLEET_WEIGHTS, weights).await;
    fleet
}

/// Grants the project `accounts`, and no other.
async fn grant(fleet: &TestDaemon, accounts: &[&str]) {
    let grant = serde_json::json!({ "credentials": accounts, "selector": { "projects": [FLEET_PROJECT] } });
    fleet.apply::<CredentialGrant>("accounts", serde_json::from_value(grant).expect("grant")).await;
}

fn weights(at_limit: AtLimit) -> DispatchWeightsSpec {
    DispatchWeightsSpec { at_limit, ..DispatchWeightsSpec::builtin() }
}

/// Starts a lone coder, its account pinned when `pin` names one, as `flotilla convoy start` does.
async fn start(fleet: &TestDaemon, name: &str, pin: Option<&str>) -> String {
    let mut action = catalog::dispatch(name, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut action else { unreachable!("a start") };
    intent.account_pins = pin.iter().map(|account| ("coder".to_owned(), (*account).to_owned())).collect();
    let started = fleet.execute(action).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    convoy_named(fleet, name).await
}

/// `flotilla convoy rebind`, to `account` when it names one.
async fn rebind(fleet: &TestDaemon, convoy: &str, account: Option<&str>) {
    let action = CommandAction::ConvoyRebind {
        namespace: Some(NAMESPACE.into()),
        name: convoy.to_owned(),
        role: "coder".into(),
        account: account.map(str::to_owned),
    };
    let rebound = fleet.execute(action).await;
    assert!(!matches!(rebound, CommandValue::Error { .. }), "rebind {convoy}: {rebound:?}");
}

/// The coder's bindings, as `flotilla convoy explain` shows them.
async fn bindings(fleet: &TestDaemon, convoy: &str) -> Vec<ExplainedAccountBinding> {
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.to_owned() };
    match fleet.execute(explain).await {
        CommandValue::ConvoyExplanation(explanation) => explanation.account_bindings,
        other => panic!("explain {convoy}: {other:?}"),
    }
}

/// The account the coder is on now.
async fn account(fleet: &TestDaemon, convoy: &str) -> String {
    let bindings = bindings(fleet, convoy).await;
    let open = bindings.iter().filter(|binding| binding.state == "open").map(|binding| binding.credential.clone()).collect::<Vec<_>>();
    <[String; 1]>::try_from(open).unwrap_or_else(|_| panic!("one open binding: {bindings:?}")).concat()
}

async fn landed(fleet: &TestDaemon, convoy: &str) {
    let done = |found: &ResourceObject<Convoy>| {
        found.metadata.name == convoy && found.status.as_ref().is_some_and(|status| status.phase == ConvoyPhase::Landed)
    };
    fleet.wait("the convoy landed", done).await;
}

/// Whether `body` tells a person that the coder stopped at `account`'s limit.
fn tells_of(body: &str, account: &str) -> bool {
    body.contains(&format!("stopped at its account's usage limit: {NOTICE}")) && body.contains(&format!("Account `{account}` resets at"))
}

/// Waits until a person is told that the coder stopped at `account`'s limit, and returns what
/// they are told: the one message about limits that waits for them.
async fn told(fleet: &TestDaemon, account: &str) -> String {
    fleet.wait("the person told of the limit", |message: &ResourceObject<Message>| tells_of(&message.spec.body, account)).await;
    let waiting =
        person_inbox(fleet).await.into_iter().map(|item| item.body).filter(|body| body.contains("usage limit")).collect::<Vec<_>>();
    <[String; 1]>::try_from(waiting).unwrap_or_else(|waiting| panic!("one message waits: {waiting:?}")).concat()
}

/// Every message a person has been sent about an account's limit, waiting or not.
async fn limit_messages(fleet: &TestDaemon) -> usize {
    fleet.list::<Message>().await.iter().filter(|message| message.spec.body.contains("usage limit")).count()
}

// Behaviour (#5140): a dummy crew that needs an account starts on one its project is granted, drawn
// or, with `--account`, pinned, as `flotilla convoy explain` shows it with where it was delivered,
// and does its work.
#[tokio::test(start_paused = true)]
async fn a_dummy_crew_works_on_an_account_it_was_granted() {
    let fleet = fleet("", weights(AtLimit::Ask)).await;
    let drawn = start(&fleet, "drawn", None).await;
    assert!(ACCOUNTS.contains(&account(&fleet, &drawn).await.as_str()));
    landed(&fleet, &drawn).await;
    for pin in ACCOUNTS {
        let pinned = start(&fleet, &format!("pinned-{pin}"), Some(pin)).await;
        assert_eq!(account(&fleet, &pinned).await, pin);
        landed(&fleet, &pinned).await;
        let bound = bindings(&fleet, &pinned).await;
        assert!(bound[0].delivered_until.is_some(), "the account was delivered to its crew: {bound:?}");
    }
}

// Behaviour (#5140, #5139): under `ask` a crew stopped at its account's limit stays stopped and a
// person is told once, with the accounts usable now and the command that moves it. That command
// moves the crew, which starts again on the new account; at that account's limit the person is told
// again, though its notice and reset are the first's. Limited accounts are not drawn again, and
// the crew carries on once on an account that is not limited.
#[tokio::test(start_paused = true)]
async fn asked_at_each_limit_a_person_moves_the_crew_until_it_carries_on() {
    let fleet = fleet(&(limited("claude-a") + &limited("claude-b")), weights(AtLimit::Ask)).await;
    let convoy = start(&fleet, "asked", Some("claude-a")).await;
    let asked = told(&fleet, "claude-a").await;
    assert!(asked.contains("Usable accounts now: `claude-b`, `claude-c`"), "{asked}");
    assert!(asked.contains(&format!("flotilla convoy rebind {convoy} --role coder")), "{asked}");
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    assert_eq!((account(&fleet, &convoy).await.as_str(), limit_messages(&fleet).await), ("claude-a", 1), "it waits, and asks once");

    rebind(&fleet, &convoy, Some("claude-b")).await;
    let asked = told(&fleet, "claude-b").await;
    assert!(asked.contains("Usable accounts now: `claude-c`."), "{asked}");
    assert_eq!(limit_messages(&fleet).await, 2);

    rebind(&fleet, &convoy, None).await;
    assert_eq!(account(&fleet, &convoy).await, "claude-c", "the draw leaves out both limited accounts");
    landed(&fleet, &convoy).await;
    assert_eq!(limit_messages(&fleet).await, 2, "nothing more is asked");
    let next = start(&fleet, "next", None).await;
    assert_eq!(account(&fleet, &next).await, "claude-c", "a new crew's draw leaves them out too");
}

// Behaviour (#5140): under `move` a crew at its account's limit moves by itself to a usable account
// and carries on, asking no one. One whose account a person pinned is not moved: it asks.
#[tokio::test(start_paused = true)]
async fn a_crew_moves_by_itself_unless_its_account_is_pinned() {
    let fleet = fleet(&limited("claude-a"), weights(AtLimit::Move)).await;
    let pinned = start(&fleet, "pinned", Some("claude-a")).await;
    // The only account granted as it starts is the one it is drawn; both limits are reached later.
    grant(&fleet, &["claude-a"]).await;
    let moved = start(&fleet, "moved", None).await;
    assert_eq!(account(&fleet, &moved).await, "claude-a");
    grant(&fleet, &ACCOUNTS).await;
    landed(&fleet, &moved).await;
    let bound = bindings(&fleet, &moved).await;
    assert_eq!(bound.len(), 2, "it moved once: {bound:?}");
    let closed = bound.iter().find(|binding| binding.credential == "claude-a").expect("the first account");
    assert!(closed.reason.as_ref().is_some_and(|reason| reason.contains(NOTICE)), "{closed:?}");

    let asked = told(&fleet, "claude-a").await;
    assert!(asked.contains("the role's account is pinned to `claude-a`") && asked.contains(&pinned), "{asked}");
    assert_eq!((account(&fleet, &pinned).await.as_str(), limit_messages(&fleet).await), ("claude-a", 1));
}

// Behaviour (#5139): under `move` a crew moves at each account's limit, though every account gives
// the same notice and reset, and a person is asked once when no account is left.
#[tokio::test(start_paused = true)]
async fn a_crew_moves_at_each_limit_and_asks_once_no_account_is_left() {
    let accounts = ACCOUNTS.map(limited).concat();
    let fleet = fleet(&accounts, weights(AtLimit::Move)).await;
    let convoy = start(&fleet, "everywhere", None).await;
    fleet.wait("the person asked", |message: &ResourceObject<Message>| message.spec.body.contains("No other account is usable")).await;
    let bound = bindings(&fleet, &convoy).await;
    let tried = bound.iter().map(|binding| binding.credential.as_str()).collect::<BTreeSet<_>>();
    assert_eq!((bound.len(), tried), (3, ACCOUNTS.into()), "it was on each account once: {bound:?}");
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    assert_eq!(limit_messages(&fleet).await, 1, "it asks once");
}

/// `/metrics`, as a scraper on this host reads it.
async fn metrics(fleet: &TestDaemon) -> String {
    let sockets = tempfile::Builder::new().prefix("da-").tempdir_in("/tmp").expect("socket directory");
    let socket = sockets.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let (status, text) = get_page(&socket, "/metrics").await;
    assert_eq!(status, hyper::StatusCode::OK, "{text}");
    text
}

// Behaviour (#5140): what dummy crews report of their accounts is what a real harness's crews
// report. The usage windows and limits are on `/metrics` by credential, never by the account's
// email, and with a reserve kept, an account reported as used up to it takes no new crews.
#[tokio::test(start_paused = true)]
async fn an_account_reported_nearly_used_up_is_kept_in_reserve_and_on_metrics() {
    let accounts = used("claude-a", 95.0) + &used("claude-b", 20.0) + &limited("claude-c");
    let weights = DispatchWeightsSpec { reserve_percent: Some(Weight(10.0)), ..weights(AtLimit::Ask) };
    let fleet = fleet(&accounts, weights).await;
    for pin in ["claude-a", "claude-b"] {
        let reporting = start(&fleet, &format!("reporting-{pin}"), Some(pin)).await;
        landed(&fleet, &reporting).await;
    }
    start(&fleet, "limited", Some("claude-c")).await;
    told(&fleet, "claude-c").await;

    let text = metrics(&fleet).await;
    let resets = "2031-01-05T18:00:00Z".parse::<chrono::DateTime<chrono::Utc>>().expect("time").timestamp() as f64;
    for (series, account, value) in [
        ("flotilla_account_usage_used_percent", "claude-a", 95.0),
        ("flotilla_account_usage_used_percent", "claude-b", 20.0),
        ("flotilla_account_usage_resets_at_seconds", "claude-a", resets),
        ("flotilla_account_limit_resets_at_seconds", "claude-c", resets),
    ] {
        let found = |line: &&str| {
            line.starts_with(series) && line.contains(account) && line.rsplit(' ').next().and_then(|text| text.parse().ok()) == Some(value)
        };
        assert_eq!(text.lines().filter(found).count(), 1, "{series} of {account}: {text}");
    }
    assert!(!text.contains("example.invalid"), "no account's email: {text}");

    // One is in its reserve and one at its limit: every draw is of the third.
    for name in ["first", "second", "third"] {
        let drawn = start(&fleet, name, None).await;
        assert_eq!(account(&fleet, &drawn).await, "claude-b");
    }
}
