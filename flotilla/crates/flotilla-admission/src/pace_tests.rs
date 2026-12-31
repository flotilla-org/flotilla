//! The account draw by pace with a reserve (#5046), over fixed readings: the account furthest
//! behind its own pace is chosen, which keeps accounts on pace with windows that do not line up,
//! with no readings the draw is uniform, an account under the reserve or at a limit the fleet's metrics publish is not drawn, and readings
//! that cannot be read leave the start to go ahead on what the host holds itself.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use flotilla_resources::account_access::{AccessName, BindingState, CredentialName, Selection};
use flotilla_resources::account_usage::{Readings, UsageReadings, WindowReading};
use flotilla_resources::{DispatchWeightsSpec, Weight};
use flotilla_schema::Timestamp;

use crate::account_access::{judge_candidates, select, Candidate, Judged, Requester, RequesterAlternatives, Usage};
use crate::at_limit_tests::{limit_elsewhere, open_binding, project, start};
use crate::random::{RandomSource, SeededRandom};

const CREDENTIALS: [&str; 4] = ["claude-a", "claude-b", "claude-c", "claude-d"];

/// Fixed readings, whatever is asked.
struct Fixed(Readings);

#[async_trait::async_trait]
impl UsageReadings for Fixed {
    async fn readings(&self, _credentials: &[String]) -> Readings {
        self.0.clone()
    }
}

/// A seven-day window of `credential` with `used` percent used and `days_left` until it resets.
fn week(credential: &str, used: f64, days_left: i64, now: DateTime<Utc>) -> WindowReading {
    WindowReading {
        credential: credential.into(),
        host: None,
        source: "claude-code-status-line".into(),
        limit: None,
        window: "seven_day".into(),
        window_minutes: None,
        model: None,
        used_percent: used,
        resets_at: Some(now + Duration::days(days_left)),
        observed_at: now - Duration::minutes(5),
    }
}

fn alternatives() -> RequesterAlternatives {
    let requester = Requester {
        vessel: "work".into(),
        role: "coder".into(),
        item: "claude-code".into(),
        access: AccessName("claude:subscription".into()),
    };
    let candidate = Candidate { account: None, grants: BTreeMap::new(), epoch: 1, binaries: BTreeSet::new() };
    let candidates = CREDENTIALS.iter().map(|name| (CredentialName((*name).into()), candidate.clone())).collect();
    RequesterAlternatives { requester, candidates, exclusions: BTreeMap::new() }
}

fn drawn(alternatives: &RequesterAlternatives, judged: &Judged, seeds: std::ops::Range<u64>) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for seed in seeds {
        let selected = select(alternatives, None, judged, &SeededRandom::new(seed)).expect("drawn");
        *counts.entry(selected.credential.0.to_string()).or_default() += 1;
    }
    counts
}

// Behaviour (#5046): with no readings every account is on pace and the draw is uniform, the same
// index for the same seed. With readings the account furthest behind its pace takes every crew,
// whatever the seed (claude-a, 50 points spare: 60% of its week passed, 10% used), and it is the
// draw's only odds. Without it, the two on pace, claude-b and claude-c, share the draw, and
// claude-d, ahead of its pace with 80% used, gets none.
#[tokio::test(start_paused = true)]
async fn the_account_furthest_behind_its_pace_is_chosen_and_ties_are_drawn_evenly() {
    let mut set = alternatives();
    let now = flotilla_resources::clock::now();
    let at = Timestamp::from_datetime(&now);
    let none = judge_candidates(Usage::none(), &BTreeMap::new(), std::slice::from_ref(&set), at).await;
    for seed in 0..64 {
        let selected = select(&set, None, &none, &SeededRandom::new(seed)).expect("drawn");
        let index = SeededRandom::new(seed).below(4);
        let Selection::Draw { index: drawn, chance_ppm } = selected.selection else { panic!("seed {seed}: a draw") };
        assert_eq!((drawn, chance_ppm), (index, Some(250_000)), "seed {seed}: the uniform draw, one in four");
        assert_eq!(selected.credential.0.as_ref(), CREDENTIALS[index as usize]);
    }

    // Three of five days' worth of the week passed: 60%, exactly.
    let five_days = |credential, used| WindowReading { window_minutes: Some(5 * 24 * 60), ..week(credential, used, 2, now) };
    let windows = vec![five_days("claude-a", 10.0), five_days("claude-b", 60.0), five_days("claude-c", 60.0), five_days("claude-d", 80.0)];
    let usage = Usage { readings: &Fixed(Readings { windows, ..Readings::default() }), reserve: None };
    let judged = judge_candidates(usage, &BTreeMap::new(), std::slice::from_ref(&set), at).await;
    assert_eq!(drawn(&set, &judged, 0..200), BTreeMap::from([("claude-a".to_owned(), 200)]));
    let selected = select(&set, None, &judged, &SeededRandom::new(1)).expect("drawn");
    assert_eq!(selected.selection, Selection::Draw { index: 0, chance_ppm: Some(1_000_000) });
    assert_eq!(selected.working.odds, BTreeMap::from([("claude-a".to_owned(), 1.0)]));
    assert_eq!(selected.working.paces.len(), 4, "the paces say why the others had no chance");

    set.exclusions.insert(CredentialName("claude-a".into()), "at its usage limit".into());
    let counts = drawn(&set, &judged, 0..200);
    assert_eq!(counts.keys().map(String::as_str).collect::<Vec<_>>(), ["claude-b", "claude-c"], "{counts:?}");
    assert!(counts.values().all(|count| *count > 60), "the tie is drawn evenly: {counts:?}");
}

// Behaviour: an idle account is still drawn, and one whose readings stop takes one crew at a time.
// claude-a was last read two days ago, 50 points behind its pace, and claude-b now, 10 behind; the
// others are ahead, claude-c by an old reading. With no crew on it claude-a takes the first start.
// While that crew is open and nothing newer is read, claude-b takes the next ones, and explain says
// why. When it ends, claude-a takes the next again.
#[tokio::test(start_paused = true)]
async fn an_old_reading_counts_until_a_crew_given_the_account_since_is_open() {
    let fixture = project(DispatchWeightsSpec::builtin()).await;
    let now = flotilla_resources::clock::now();
    let read = |credential, used, days_old| WindowReading {
        window_minutes: Some(5 * 24 * 60),
        observed_at: now - Duration::days(days_old),
        ..week(credential, used, 2, now)
    };
    let windows = vec![read("claude-a", 10.0, 2), read("claude-b", 50.0, 0), read("claude-c", 90.0, 2), read("claude-d", 80.0, 0)];
    fixture.owner.set_usage_readings(Arc::new(Fixed(Readings { windows, ..Readings::default() })));
    let kept = crate::decision_tests::keep(&fixture);
    let first = start(&fixture, 1, "old-reading-1").await.expect("started");
    let given = open_binding(&fixture, &first).await;
    assert_eq!(given.spec.credential.0.as_ref(), "claude-a");
    for seed in 2..4 {
        let launch = start(&fixture, seed, &format!("old-reading-{seed}")).await.expect("started");
        assert_eq!(open_binding(&fixture, &launch).await.spec.credential.0.as_ref(), "claude-b", "seed {seed}");
        let pace = crate::decision_tests::pace(&kept, &launch, "claude-a").await.expect("claude-a is judged");
        assert_eq!(pace.pace, 0.0);
        assert!(pace.windows[0].discounted.is_some(), "{pace:?}");
    }
    let at = Timestamp::from_datetime(&flotilla_resources::clock::now());
    let ended = BindingState::Closed { reason: "teardown".into(), delivered_until: None };
    fixture.engine.engine.ports.accounts.end("flotilla", &given, ended, at).await.expect("ended");
    let next = start(&fixture, 4, "old-reading-4").await.expect("started");
    assert_eq!(open_binding(&fixture, &next).await.spec.credential.0.as_ref(), "claude-a");
}

// Behaviour: an account whose usage is not known takes a crew first, to be read, and one at a time.
// claude-a's only reading is of a week that has reset, claude-b has 50 points to spare, and the
// others are ahead. claude-a takes the first start, and while that crew is open and nothing has read it,
// claude-b takes the next. When the readings could not all be fetched, an account without one may
// have one, so it does not come first.
#[tokio::test(start_paused = true)]
async fn an_account_whose_usage_is_not_known_takes_one_crew_first() {
    let fixture = project(DispatchWeightsSpec::builtin()).await;
    let now = flotilla_resources::clock::now();
    let read = |credential, used| WindowReading { window_minutes: Some(5 * 24 * 60), ..week(credential, used, 2, now) };
    let reset = WindowReading { resets_at: Some(now - Duration::hours(1)), observed_at: now - Duration::days(1), ..read("claude-a", 90.0) };
    let windows = vec![reset, read("claude-b", 10.0), read("claude-c", 80.0), read("claude-d", 80.0)];
    let unfetched = Readings { windows: windows.clone(), unavailable: Some("timed out".into()), ..Readings::default() };
    fixture.owner.set_usage_readings(Arc::new(Fixed(unfetched)));
    for (seed, readings, expected) in [(1, None, "claude-b"), (2, Some(windows), "claude-a"), (3, None, "claude-b")] {
        if let Some(windows) = readings {
            fixture.owner.set_usage_readings(Arc::new(Fixed(Readings { windows, ..Readings::default() })));
        }
        let launch = start(&fixture, seed, &format!("unread-{seed}")).await.expect("started");
        assert_eq!(open_binding(&fixture, &launch).await.spec.credential.0.as_ref(), expected, "seed {seed}");
    }
}

// Behaviour (#5046): choosing the furthest behind keeps every account on pace with its own week.
// Four accounts whose weeks reset on different days start on pace, and crews of one point each
// arrive as fast as the four allowances together allow. Over five weeks no account is ever more
// than three points off its pace, so each week ends all but used up and none runs out early.
#[tokio::test(start_paused = true)]
async fn accounts_with_staggered_weeks_all_stay_on_pace() {
    const WEEK: i64 = 7 * 24;
    let set = alternatives();
    let start = flotilla_resources::clock::now();
    let passed = |account: usize, hour: i64| (hour + account as i64 * 42).rem_euclid(WEEK);
    let mut used: Vec<f64> = (0..CREDENTIALS.len()).map(|account| passed(account, 0) as f64 * 100.0 / WEEK as f64).collect();
    let mut arrived = 0;
    for hour in 1..=5 * WEEK {
        let now = start + Duration::hours(hour);
        for (account, used) in used.iter_mut().enumerate() {
            if passed(account, hour) == 0 {
                *used = 0.0;
            }
        }
        // Four allowances of 100 crews each a week.
        while arrived * WEEK < hour * 400 {
            arrived += 1;
            let windows = CREDENTIALS.iter().enumerate().map(|(account, name)| WindowReading {
                resets_at: Some(now + Duration::hours(WEEK - passed(account, hour))),
                ..week(name, used[account], 0, now)
            });
            let usage = Usage { readings: &Fixed(Readings { windows: windows.collect(), ..Readings::default() }), reserve: None };
            let judged = judge_candidates(usage, &BTreeMap::new(), std::slice::from_ref(&set), Timestamp::from_datetime(&now)).await;
            let Selection::Draw { index, .. } = select(&set, None, &judged, &SeededRandom::new(arrived as u64)).expect("drawn").selection
            else {
                panic!("a draw")
            };
            used[index as usize] += 1.0;
        }
        for (account, used) in used.iter().enumerate() {
            let off = passed(account, hour) as f64 * 100.0 / WEEK as f64 - used;
            assert!(off.abs() <= 3.0, "hour {hour}: {} is {off} points off its pace", CREDENTIALS[account]);
        }
    }
}

// Behaviour (#5046): an account with less than the reserve left in any window is not drawn, and the
// reason is recorded: in the start's working and in its launch's decision document (#5047). It is the
// furthest behind its pace here, an hour before its reset with 5% left, so only the reserve keeps it
// out; the others, on pace, are each drawn over seeds.
#[tokio::test(start_paused = true)]
async fn an_account_under_the_reserve_is_not_drawn_and_the_reason_is_recorded() {
    let fixture = project(DispatchWeightsSpec { reserve_percent: Some(Weight(10.0)), ..DispatchWeightsSpec::builtin() }).await;
    let now = flotilla_resources::clock::now();
    let nearly_over = WindowReading { resets_at: Some(now + Duration::hours(1)), ..week("claude-a", 95.0, 0, now) };
    let readings = Readings { windows: vec![nearly_over], ..Readings::default() };
    fixture.owner.set_usage_readings(Arc::new(Fixed(readings)));
    let kept = crate::decision_tests::keep(&fixture);
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _default = tracing::dispatcher::set_default(&dispatch);
    let mut landed = BTreeSet::new();
    for seed in 0..12 {
        let launch = start(&fixture, seed, &format!("reserve-{seed}")).await.expect("started");
        let bound = open_binding(&fixture, &launch).await;
        assert_ne!(bound.spec.credential.0.as_ref(), "claude-a", "seed {seed}");
        let reason = crate::decision_tests::exclusion(&kept, &launch, "claude-a").await.expect("the reason is recorded");
        assert!(reason.starts_with("under the 10% reserve: `seven_day` has 5% left"), "{reason}");
        landed.insert(bound.spec.credential.0.to_string());
    }
    assert_eq!(landed, BTreeSet::from(["claude-b", "claude-c", "claude-d"].map(String::from)));
    let logs = logs.text();
    assert!(logs.contains("under the 10% reserve"), "the working names the reserve: {logs}");
    assert!(logs.contains("\"source\":\"claude-code-status-line\"") && logs.contains("age_seconds"), "the working names readings: {logs}");
}

// Behaviour (#5046, readings across hosts): a limit another host published keeps this host from
// drawing that account through the metrics alone, naming them; and with the readings unavailable
// the start still goes ahead, its working says so, and a limit this host holds itself is respected.
#[tokio::test(start_paused = true)]
async fn a_published_limit_excludes_and_unavailable_readings_leave_the_hosts_own() {
    let fixture = project(DispatchWeightsSpec::builtin()).await;
    let resets = flotilla_resources::clock::now() + Duration::hours(3);
    let readings = Readings { limits: BTreeMap::from([("claude-b".to_owned(), resets)]), ..Readings::default() };
    fixture.owner.set_usage_readings(Arc::new(Fixed(readings)));
    let kept = crate::decision_tests::keep(&fixture);
    for seed in 0..8 {
        let launch = start(&fixture, seed, &format!("published-{seed}")).await.expect("started");
        let bound = open_binding(&fixture, &launch).await;
        assert_ne!(bound.spec.credential.0.as_ref(), "claude-b", "seed {seed}");
        let reason = crate::decision_tests::exclusion(&kept, &launch, "claude-b").await.expect("excluded");
        assert!(reason.ends_with("as the fleet's metrics report"), "{reason}");
    }

    limit_elsewhere(&fixture, "claude-c").await;
    let unavailable = Readings { unavailable: Some("the metrics query timed out after 2s".into()), ..Readings::default() };
    fixture.owner.set_usage_readings(Arc::new(Fixed(unavailable)));
    let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::INFO);
    let _default = tracing::dispatcher::set_default(&dispatch);
    for seed in 0..8 {
        let launch = start(&fixture, seed, &format!("unavailable-{seed}")).await.expect("the start goes ahead");
        assert_ne!(open_binding(&fixture, &launch).await.spec.credential.0.as_ref(), "claude-c", "seed {seed}: the host's own limit holds");
    }
    assert!(logs.text().contains("the metrics query timed out after 2s"), "the working says readings were unavailable: {}", logs.text());
}
