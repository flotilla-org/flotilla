//! Accounts on a dummy fleet (#5140): dummy crews that need an account are bound, delivered,
//! limited and rebound as a real harness's are, with placeholder credentials.

use flotilla_resources::convoy_reads::ConvoyRead;
use std::collections::BTreeSet;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND, FLEET_PROJECT};
use flotilla_protocol::{
    commands::{CommandValue, ExplainedAccountBinding},
    CommandAction, CrewAttention, CrewCommandContext,
};
use flotilla_resources::{
    dispatch_weights::FLEET_WEIGHTS, AtLimit, ConvoyPhase, CredentialGrant, CredentialSpec, DispatchWeights, DispatchWeightsSpec,
    FulfilmentKind, Host, Message, ResourceObject, Weight,
};

use crate::{
    dummy_fleet::convoy_named,
    message_delivery::operator_message,
    person_push::{get_page, person_inbox},
};

pub(crate) const ACCOUNTS: [&str; 3] = ["claude-a", "claude-b", "claude-c"];

/// One notice for every limited account, as two accounts whose weeks end together give (#5139).
pub(crate) const NOTICE: &str = "You've hit your weekly limit · resets Jan 5, 2031, 6pm (UTC)";

/// The setting that has crews on `account` stop at [`NOTICE`].
pub(crate) fn limited(account: &str) -> String {
    format!("[accounts.{account}]\nusage_limit = \"{NOTICE}\"\n")
}

/// The setting that has crews on `account` report `used` percent of its week used.
pub(crate) fn used(account: &str, used: f64) -> String {
    format!("[accounts.{account}.windows]\nseven_day = {{ used_percent = {used:?}, resets_at = \"2031-01-05T18:00:00Z\" }}\n")
}

/// A dummy fleet whose crews need a Claude subscription, with three placeholder accounts granted
/// to its project and configured by `accounts`.
async fn fleet(accounts: &str, weights: DispatchWeightsSpec) -> TestDaemon {
    fleet_merging(accounts, weights, "").await
}

/// [`fleet`], whose forge merges change requests as `change_request` sets.
pub(crate) async fn fleet_merging(accounts: &str, weights: DispatchWeightsSpec, change_request: &str) -> TestDaemon {
    // A crew thinks before it reaches its limit, so an operator can act between its start and that.
    let agent = format!("account_access = \"claude:subscription\"\nsession_start_delay_ms = 60000\n{accounts}");
    let fleet = TestDaemon::builder().agent(&agent).change_request(change_request).settings("[http]\nmetrics = true").start().await;
    declare(&fleet, weights).await;
    fleet
}

/// Declares the accounts on `fleet`'s host, granted to its project, drawn by `weights`, and waits
/// until the host reports that it holds them: a start is refused an account its host does not.
pub(crate) async fn declare(fleet: &TestDaemon, weights: DispatchWeightsSpec) {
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
    grant(fleet, &ACCOUNTS).await;
    fleet.apply::<DispatchWeights>(FLEET_WEIGHTS, weights).await;
    let holds = |host: &ResourceObject<Host>| {
        let held = host.status.as_ref().and_then(|status| status.held_credentials().ok()).unwrap_or_default();
        ACCOUNTS.iter().all(|account| held.contains(*account))
    };
    fleet.wait("the host holds the accounts", holds).await;
}

/// Grants the project `accounts`, and no other.
async fn grant(fleet: &TestDaemon, accounts: &[&str]) {
    let grant = serde_json::json!({ "credentials": accounts, "selector": { "projects": [FLEET_PROJECT] } });
    fleet.apply::<CredentialGrant>("accounts", serde_json::from_value(grant).expect("grant")).await;
}

pub(crate) fn weights(at_limit: AtLimit) -> DispatchWeightsSpec {
    DispatchWeightsSpec { at_limit, ..DispatchWeightsSpec::builtin() }
}

/// Starts a lone coder, its account pinned when `pin` names one, as `flotilla convoy start` does.
async fn start(fleet: &TestDaemon, name: &str, pin: Option<&str>) -> String {
    start_on(fleet, name, pin, DUMMY_FULFILMENT_KIND).await
}

/// [`start`], its vessel placed by fulfilment kind `kind`.
pub(crate) async fn start_on(fleet: &TestDaemon, name: &str, pin: Option<&str>, kind: &str) -> String {
    let mut action = catalog::dispatch(name, CrewMix::Coder.workflow_name(), kind);
    let CommandAction::ConvoyStart { intent } = &mut action else { unreachable!("a start") };
    intent.account_pins = pin.iter().map(|account| ("coder".to_owned(), (*account).to_owned())).collect();
    let started = fleet.execute(action).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "start {name}: {started:?}");
    convoy_named(fleet, name).await
}

/// `flotilla convoy rebind`, to `account` when it names one.
pub(crate) async fn rebind(fleet: &TestDaemon, convoy: &str, account: Option<&str>) {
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
pub(crate) async fn bindings(fleet: &TestDaemon, convoy: &str) -> Vec<ExplainedAccountBinding> {
    let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: convoy.to_owned() };
    match fleet.execute(explain).await {
        CommandValue::ConvoyExplanation(explanation) => explanation.account_bindings,
        other => panic!("explain {convoy}: {other:?}"),
    }
}

/// The account the coder is on now.
pub(crate) async fn account(fleet: &TestDaemon, convoy: &str) -> String {
    let bindings = bindings(fleet, convoy).await;
    let open = bindings.iter().filter(|binding| binding.state == "open").map(|binding| binding.credential.clone()).collect::<Vec<_>>();
    <[String; 1]>::try_from(open).unwrap_or_else(|_| panic!("one open binding: {bindings:?}")).concat()
}

pub(crate) async fn landed(fleet: &TestDaemon, convoy: &str) {
    let done = |found: &ConvoyRead| found.phase == ConvoyPhase::Landed;
    fleet.wait_convoy_named(convoy, "the convoy landed", done).await;
}

/// Whether `body` tells a person that the coder stopped at `account`'s limit.
fn tells_of(body: &str, account: &str) -> bool {
    body.contains(&format!("stopped at its account's usage limit: {NOTICE}")) && body.contains(&format!("Account `{account}` resets at"))
}

/// Waits until a person is told that the coder stopped at `account`'s limit, and returns what
/// they are told: the one message about limits that waits for them.
pub(crate) async fn told(fleet: &TestDaemon, account: &str) -> String {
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
        // Its seat's binding is closed as the crew is released, after the convoy lands.
        let mut bound = bindings(&fleet, &pinned).await;
        for _ in 0..60 {
            if bound[0].delivered_until.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            bound = bindings(&fleet, &pinned).await;
        }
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
pub(crate) async fn metrics(fleet: &TestDaemon) -> String {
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

/// The kind `there` places its convoys' vessels on `here` with.
const ON_HERE: &str = "on-here";

/// Waits until `/metrics` of `fleet`'s host shows `used` percent of `account`'s week used.
async fn usage_on(fleet: &TestDaemon, account: &str, used: f64) {
    let line = |text: &str| {
        text.lines().any(|line| {
            line.starts_with("flotilla_account_usage_used_percent")
                && line.contains(account)
                && line.rsplit(' ').next().and_then(|value| value.parse().ok()) == Some(used)
        })
    };
    let mut text = String::new();
    // A crew reports its account's usage before its turn ends, which changes its session.
    let read = async {
        let mut sessions = fleet.watch_table("agent_session").await;
        loop {
            text = metrics(fleet).await;
            if line(&text) {
                return;
            }
            sessions.next().await;
        }
    };
    let found = tokio::time::timeout(std::time::Duration::from_secs(600), read).await;
    let shown = text.lines().filter(|line| line.starts_with("flotilla_account_")).collect::<Vec<_>>();
    assert!(found.is_ok(), "{account}'s usage never showed: {shown:?}");
}

// Behaviour (#5188): a crew placed away from its convoy's home has its usage recorded on the host it
// runs on, under the credential its convoy's home bound it to; after a rebind, under the new one's.
#[tokio::test(start_paused = true)]
async fn a_crew_away_from_its_convoys_home_has_its_usage_recorded_where_it_runs() {
    let accounts = used("claude-a", 44.0) + &used("claude-b", 20.0);
    let agent = format!("account_access = \"claude:subscription\"\nsession_start_delay_ms = 60000\n{accounts}");
    // Its change request stays open, so the convoy lives through the rebind.
    let host =
        |settings| TestDaemon::builder().agent(&agent).change_request("merge_after_ms = 86400000").settings(settings).tender(true).start();
    // The host whose project is the older is the project's home, and so its convoys'.
    let there = host("host_name = \"there\"\n[http]\nmetrics = true").await;
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let here = host("host_name = \"here\"\n[http]\nmetrics = true").await;
    declare(&there, weights(AtLimit::Ask)).await;
    declare(&here, weights(AtLimit::Ask)).await;
    let own = here.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("here's own kind");
    here.apply::<FulfilmentKind>(ON_HERE, catalog::fulfilment_kind(&own.spec.host_ref)).await;
    TestDaemon::trust(&there, &here).await;
    there
        .wait("here's host probed for its kind", |host: &ResourceObject<Host>| {
            let facts = host.status.as_ref().and_then(|status| status.fulfilment_facts.get(ON_HERE));
            host.metadata.name == own.spec.host_ref && facts.is_some_and(|facts| !facts.harnesses.is_empty())
        })
        .await;

    let convoy = start_on(&there, "away", Some("claude-a"), ON_HERE).await;
    usage_on(&here, "claude-a", 44.0).await;
    rebind(&there, &convoy, Some("claude-b")).await;
    usage_on(&here, "claude-b", 20.0).await;
    assert_eq!((there.counts().sessions_launched, here.counts().sessions_launched), (0, 2), "both launches ran on here");
}

// Behaviour (#5189, #5489): a turn typed to a crew stopped at its account's limit is never taken. When a
// rebind ends that launch, the turn waits for the next, which shows an empty composer but drops input
// until it submits its launch prompt. It is typed there once, after that prompt, and only that launch's
// taking it up confirms it; the convoy then lands without waiting out the turn's hold.
#[tokio::test(start_paused = true)]
async fn a_turn_held_over_a_rebind_reaches_the_next_launch_once() {
    let fleet = fleet(&limited("claude-a"), weights(AtLimit::Ask)).await;
    let convoy = start(&fleet, "held", Some("claude-a")).await;
    told(&fleet, "claude-a").await;
    let project = flotilla_address::Address::project(FLEET_PROJECT).expect("the fleet project");
    let inbox = flotilla_resources::convoy::engine::seat_address(&project, &convoy, "coder").expect("the coder's seat");
    let document = operator_message("while-limited", &inbox.to_string());
    let applied = fleet.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
    assert!(!matches!(applied, CommandValue::Error { .. }), "the message is admitted: {applied:?}");
    let field = |row: &flotilla_protocol::table::Row, field: &str| {
        row.get(field).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
    };
    let ours = |row: &flotilla_protocol::table::Row| field(row, "resource.name").ends_with("/message:while-limited");
    // Typing gives up on a sign that the turn was taken well within this. A nudge the stopped crew is
    // sent as well can go in the same turn or in one of its own.
    tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    let typed = fleet.counts().turns_received;
    assert!(typed >= 1, "the turn is typed to the stopped launch");
    let held = fleet.rows("message", "").await.into_iter().find(ours).expect("the message");
    assert_eq!(field(&held, "state"), "Pending", "nothing took it: {held:?}");

    let moved = tokio::time::Instant::now();
    rebind(&fleet, &convoy, Some("claude-b")).await;
    fleet.wait_row("the message received", "message", "", |row| ours(row) && !field(row, "receiver_id").is_empty()).await;
    assert_eq!(fleet.counts().sessions_launched, 2, "by the next launch");
    landed(&fleet, &convoy).await;
    assert_eq!(fleet.counts().turns_received, typed + 1, "the next launch is typed one turn");
    let hold = flotilla_resources::delivery_hold::DELIVERY_HOLD_FOR.to_std().expect("a hold");
    assert!(moved.elapsed() < hold, "nothing waited out the hold: {:?}", moved.elapsed());
}

// Behaviour: a limit a person is asked about is asked no longer once the convoy ends, however it
// ends.
#[tokio::test(start_paused = true)]
async fn a_convoys_end_withdraws_what_it_asked_about_its_accounts_limit() {
    use crate::stalls_to_people::{end, End};
    for (name, how) in [("abandoned", End::Abandoned), ("landed", End::Landed)] {
        let fleet = fleet(&limited("claude-a"), weights(AtLimit::Ask)).await;
        let convoy = start(&fleet, name, Some("claude-a")).await;
        told(&fleet, "claude-a").await;
        end(&fleet, &convoy, how).await;
        for _ in 0..60 {
            if person_inbox(&fleet).await.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        let waiting = person_inbox(&fleet).await;
        assert!(waiting.is_empty(), "{name}: {waiting:?}");
    }
}

/// Waits until the coder's launch number `launch` is logged in to `account`: started, and
/// reporting that account's usage since `since`, which only a harness that read the account's
/// token does. A launch without a login works on all the same, so its convoy landing shows nothing.
pub(crate) async fn logged_in(fleet: &TestDaemon, account: &str, launch: u64, since: chrono::DateTime<chrono::Utc>) {
    let mut seen = String::new();
    for _ in 0..60 {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        seen = metrics(fleet).await;
        let read = seen.lines().filter(|line| line.starts_with("flotilla_account_usage_observed_at_seconds") && line.contains(account));
        let read = read.filter_map(|line| line.rsplit(' ').next()?.parse::<f64>().ok()).fold(0.0, f64::max);
        if fleet.counts().sessions_launched == launch && read > since.timestamp() as f64 {
            return;
        }
    }
    let usage = seen.lines().filter(|line| line.starts_with("flotilla_account_usage_")).collect::<Vec<_>>();
    panic!("launch {launch} never reported {account}'s usage since {since}: {:?}; {usage:?}", fleet.counts());
}

// Behaviour (#5169): a rebind restarts the crew logged in to the account it names, whether that is
// the one the crew has, another, or the first again; and so does every relaunch after it.
#[tokio::test(start_paused = true)]
async fn a_rebound_crew_is_logged_in_and_so_is_each_relaunch() {
    // Its change request stays open, so the convoy lives through every relaunch.
    let accounts = ACCOUNTS.map(|account| used(account, 20.0)).concat();
    let fleet = fleet_merging(&accounts, weights(AtLimit::Ask), "merge_after_ms = 86400000").await;
    let mut since = flotilla_resources::clock::now();
    let convoy = start(&fleet, "rebound", Some("claude-a")).await;
    logged_in(&fleet, "claude-a", 1, since).await;
    let mut launch = 1;
    for account in ["claude-a", "claude-b", "claude-a"] {
        since = flotilla_resources::clock::now();
        rebind(&fleet, &convoy, Some(account)).await;
        launch += 1;
        logged_in(&fleet, account, launch, since).await;
        since = flotilla_resources::clock::now();
        assert!(fleet.end_crew(&convoy, "coder"), "the coder runs on {account}");
        launch += 1;
        logged_in(&fleet, account, launch, since).await;
    }
}

// Behaviour (#5169): a crew whose login has gone is not launched without one. The launch is refused,
// and the crew's attention asks for a person and says why.
#[tokio::test(start_paused = true)]
async fn a_launch_without_a_login_is_refused_and_the_crew_says_why() {
    let accounts = ACCOUNTS.map(|account| used(account, 20.0)).concat();
    let fleet = fleet_merging(&accounts, weights(AtLimit::Ask), "merge_after_ms = 86400000").await;
    let since = flotilla_resources::clock::now();
    let convoy = start(&fleet, "logged-out", Some("claude-a")).await;
    logged_in(&fleet, "claude-a", 1, since).await;
    let vessel = crate::text(&crate::crew_terminal(&fleet, &convoy, "coder").await, "vessel").to_owned();

    std::fs::write(fleet.config_dir().join("claude-a.token"), "").expect("the login is emptied");
    assert!(fleet.end_crew(&convoy, "coder"));
    let refused = fleet.wait_convoy_named(&convoy, "the refused launch", |found| found.phase == ConvoyPhase::Failed);
    refused.await;
    let context = CrewCommandContext {
        namespace: Some(NAMESPACE.into()),
        convoy: Some(convoy.clone()),
        vessel_ref: Some(vessel),
        role: Some("coder".into()),
        ..CrewCommandContext::default()
    };
    let CommandValue::CrewList(list) = fleet.execute(CommandAction::QueryCrewList { context }).await else { panic!("a crew list") };
    let coder = list.members.iter().find(|member| member.role == "coder").expect("the coder");
    assert_eq!(coder.attention, Some(CrewAttention::NeedsInput), "{coder:?}");
    assert!(coder.reason.as_deref().is_some_and(|reason| reason.contains("empty")), "{coder:?}");
    assert_eq!(fleet.counts().sessions_launched, 1, "no harness started without its login");
}
