//! Codex logins on a dummy fleet: crews whose harness needs one are drawn, placed, delivered,
//! limited, rebound and revoked by the logins its credentials declare, as Claude's are by theirs.

use flotilla_daemon_testkit::{daemon::TestDaemon, front_door::invoke_verb};
use flotilla_dummy_fleet::{
    catalog::{DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND, FLEET_PROJECT},
    DUMMY_AGENT_ADAPTER,
};
use flotilla_resources::{
    dispatch_weights::FLEET_WEIGHTS, AtLimit, CredentialGrant, CredentialSpec, DispatchWeights, DispatchWeightsSpec, Host, ResourceObject,
};
use serde_json::json;

use crate::dummy_accounts::{account, bindings, landed, limited, logged_in, rebind, start_on, told, used, weights};

/// Writes `login`'s file as `codex login` leaves one, its access token expiring `hours` from now.
/// It holds no refresh token, so nothing here asks OpenAI for another.
fn write_login(fleet: &TestDaemon, login: &str, hours: i64) {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    let expires = flotilla_resources::clock::now() + chrono::Duration::hours(hours);
    let claims = URL_SAFE_NO_PAD.encode(json!({ "exp": expires.timestamp() }).to_string());
    let auth = json!({ "tokens": { "access_token": format!("header.{claims}.signature"), "account_id": login } });
    std::fs::write(fleet.config_dir().join(format!("{login}.json")), auth.to_string()).expect("login file");
}

/// Declares `login` with its file under the host's configuration.
async fn declare(fleet: &TestDaemon, login: &str) {
    let spec = json!({
        "consumer": { "adapter": "codex-oauth", "account_email": format!("{login}@example.invalid") },
        "source": { "kind": "file", "path": fleet.config_dir().join(format!("{login}.json")) },
        "lifecycle": "refreshable",
    });
    fleet.apply::<CredentialSpec>(login, serde_json::from_value(spec).expect("credential")).await;
}

/// Grants the fleet's project `logins`, and no other.
async fn grant(fleet: &TestDaemon, logins: &[&str]) {
    let grant = json!({ "credentials": logins, "selector": { "projects": [FLEET_PROJECT] } });
    fleet.apply::<CredentialGrant>("codex", serde_json::from_value(grant).expect("grant")).await;
}

/// Waits until the host says that it holds `login`, or that it does not.
async fn wait_held(fleet: &TestDaemon, login: &str, held: bool) {
    let says = |host: &ResourceObject<Host>| {
        host.status.as_ref().and_then(|status| status.held_credentials().ok()).is_some_and(|holds| holds.contains(login) == held)
    };
    fleet.wait("what the host holds", says).await;
}

/// Declares `logins` with live files, grants them to the fleet's project, and waits until the host
/// holds them.
pub(crate) async fn log_in(fleet: &TestDaemon, logins: &[&str]) {
    for login in logins {
        write_login(fleet, login, 200);
        declare(fleet, login).await;
    }
    grant(fleet, logins).await;
    for login in logins {
        wait_held(fleet, login, true).await;
    }
}

/// A dummy fleet whose crews need a Codex login, configured by `accounts`, with none declared.
async fn bare_fleet(accounts: &str) -> TestDaemon {
    let agent = format!("account_access = \"codex:login\"\nsession_start_delay_ms = 60000\n{accounts}");
    // Its change requests stay open, so a convoy lives until a test is done with it.
    let settings = "[http]\nmetrics = true";
    let merge = if accounts.is_empty() { "" } else { "merge_after_ms = 86400000" };
    TestDaemon::builder().agent(&agent).change_request(merge).settings(settings).start().await
}

/// [`bare_fleet`] with the logins `codex-a` and `codex-b`, granted and held, drawn by `weights`.
async fn fleet(accounts: &str, weights: DispatchWeightsSpec) -> TestDaemon {
    let fleet = bare_fleet(accounts).await;
    log_in(&fleet, &["codex-a", "codex-b"]).await;
    fleet.apply::<DispatchWeights>(FLEET_WEIGHTS, weights).await;
    fleet
}

/// The outcome of `verb` for a lone task in the fleet's project, its harness named by `agent`.
async fn task(fleet: &TestDaemon, verb: &str, agent: Option<&str>) -> serde_json::Value {
    let directory = tempfile::Builder::new().prefix("ca-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("main.sock");
    let _serving = fleet.serve_socket(&socket);
    let mut params = json!({ "brief": "Do it.", "workflow": flotilla_resources::TASK_WORKFLOW, "placement": DUMMY_FULFILMENT_KIND });
    if let Some(agent) = agent {
        params["agent"] = json!(agent);
    }
    let (status, answer) = invoke_verb(&socket, verb, &format!("project:{FLEET_PROJECT}"), params).await;
    assert_eq!(status, 200, "{answer}");
    answer["outcomes"][0].clone()
}

/// Asserts that a preview and a start, naming the harness or leaving it drawn, are each refused
/// for `reason`.
async fn assert_refused(fleet: &TestDaemon, reason: &str) {
    for agent in [None, Some(DUMMY_AGENT_ADAPTER)] {
        let preview = task(fleet, "convoy.preview", agent).await["result"].clone();
        assert_eq!(preview["ready"], json!(false), "{preview}");
        assert!(preview["refusals"].to_string().contains(reason), "{agent:?}: {}", preview["refusals"]);
        let start = task(fleet, "convoy.start", agent).await;
        assert_eq!(start["status"], json!("refused"), "{start}");
        assert!(start["reason"].as_str().unwrap_or_default().contains(reason), "{agent:?}: {start}");
    }
    assert!(fleet.convoys().is_empty(), "nothing is admitted");
}

// Behaviour (#4377): with no Codex login granted, a preview and a start of a crew that needs one are
// refused with the reason. Once one is granted, crews are placed with it in a container and in
// a cloud sandbox, and do their work.
#[tokio::test(start_paused = true)]
async fn a_codex_crew_starts_wherever_its_granted_login_is_held() {
    let fleet = bare_fleet("").await;
    fleet
        .apply::<DispatchWeights>(
            FLEET_WEIGHTS,
            serde_json::from_value(json!({
                "models": { "code": { "fam-a": 1.0 } },
                "harnesses": { DUMMY_AGENT_ADAPTER: { "weight": 1.0, "models": { "fam-a": "a" } } },
            }))
            .expect("weights"),
        )
        .await;
    assert_refused(&fleet, "codex:login").await;

    write_login(&fleet, "codex-a", 200);
    declare(&fleet, "codex-a").await;
    grant(&fleet, &["codex-a"]).await;
    wait_held(&fleet, "codex-a", true).await;
    assert_eq!(task(&fleet, "convoy.preview", None).await["result"]["ready"], json!(true));
    for kind in [DUMMY_FULFILMENT_KIND, DUMMY_CLOUD_FULFILMENT_KIND] {
        let convoy = start_on(&fleet, &format!("on-{kind}"), None, kind).await;
        assert_eq!(account(&fleet, &convoy).await, "codex-a", "{kind}");
        landed(&fleet, &convoy).await;
    }
}

// Behaviour (#4377): a login whose access token has expired, and that nothing refreshed, is one the
// host does not hold: starts are refused for it. Once its file has a live login it is held and used.
#[tokio::test(start_paused = true)]
async fn a_dead_codex_login_is_not_held_until_its_file_has_a_live_one() {
    let fleet = bare_fleet("").await;
    write_login(&fleet, "codex-a", -1);
    declare(&fleet, "codex-a").await;
    grant(&fleet, &["codex-a"]).await;
    // The host has seen the declaration once it holds another declared after it.
    write_login(&fleet, "codex-b", 200);
    declare(&fleet, "codex-b").await;
    wait_held(&fleet, "codex-b", true).await;
    wait_held(&fleet, "codex-a", false).await;
    let refused = task(&fleet, "convoy.start", Some(DUMMY_AGENT_ADAPTER)).await;
    assert_eq!(refused["status"], json!("refused"), "{refused}");
    assert!(refused["reason"].as_str().unwrap_or_default().contains("codex-a"), "{refused}");

    write_login(&fleet, "codex-a", 200);
    wait_held(&fleet, "codex-a", true).await;
    let convoy = start_on(&fleet, "live-again", None, DUMMY_FULFILMENT_KIND).await;
    assert_eq!(account(&fleet, &convoy).await, "codex-a");
    landed(&fleet, &convoy).await;
}

// Behaviour (#4377): a Codex crew stopped at its account's limit has a person told, with the login
// usable instead; the rebind that names it restarts the crew logged in to it; and once that login's
// grant is withdrawn, its binding is revoked.
#[tokio::test(start_paused = true)]
async fn a_codex_crew_is_limited_rebound_and_revoked() {
    let accounts = limited("codex-a") + &used("codex-b", 20.0);
    let fleet = fleet(&accounts, weights(AtLimit::Ask)).await;
    let convoy = start_on(&fleet, "limited", Some("codex-a"), DUMMY_FULFILMENT_KIND).await;
    let asked = told(&fleet, "codex-a").await;
    assert!(asked.contains("Usable accounts now: `codex-b`"), "{asked}");

    let since = flotilla_resources::clock::now();
    rebind(&fleet, &convoy, Some("codex-b")).await;
    logged_in(&fleet, "codex-b", 2, since).await;
    assert_eq!(account(&fleet, &convoy).await, "codex-b");

    grant(&fleet, &["codex-a"]).await;
    let mut bound = bindings(&fleet, &convoy).await;
    for _ in 0..60 {
        if bound.iter().any(|binding| binding.credential == "codex-b" && binding.state != "open") {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        bound = bindings(&fleet, &convoy).await;
    }
    panic!("the binding outlived its grant: {bound:?}");
}

// Behaviour (#4377): with a reserve kept, a Codex account whose crews report it used up to that is
// drawn by no new crew.
#[tokio::test(start_paused = true)]
async fn a_codex_account_near_its_limit_is_kept_in_reserve() {
    let weights = DispatchWeightsSpec { reserve_percent: Some(flotilla_resources::Weight(10.0)), ..weights(AtLimit::Ask) };
    let fleet = fleet(&(used("codex-a", 95.0) + &used("codex-b", 20.0)), weights).await;
    for (launch, login) in [(1, "codex-a"), (2, "codex-b")] {
        let since = flotilla_resources::clock::now();
        start_on(&fleet, &format!("reporting-{login}"), Some(login), DUMMY_FULFILMENT_KIND).await;
        logged_in(&fleet, login, launch, since).await;
    }
    for name in ["first", "second", "third", "fourth"] {
        let drawn = start_on(&fleet, name, None, DUMMY_FULFILMENT_KIND).await;
        assert_eq!(account(&fleet, &drawn).await, "codex-b");
    }
}
