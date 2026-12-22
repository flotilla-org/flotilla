//! The account draw by pace with a reserve (#5046), over fixed readings: accounts with more to
//! spare are drawn more often, with no readings the draw is the uniform one it always was, an
//! account under the reserve or at a limit the fleet's metrics publish is not drawn, and readings
//! that cannot be read leave the start to go ahead on what the host holds itself.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use flotilla_resources::account_access::{AccessName, CredentialName, Selection};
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

// Behaviour (#5046): with no readings every account is on pace and the draw is exactly the uniform
// draw it was, the same index for the same seed; with fixed readings and fixed seeds, the account
// with the most to spare (claude-a, 50 points: 60% of its week passed, 10% used) is drawn more often
// than the on-pace ones, and the one behind its pace (claude-d, 20 points behind: 80% used) least.
#[tokio::test(start_paused = true)]
async fn accounts_with_more_to_spare_are_drawn_more_often_and_with_no_readings_uniformly() {
    let set = alternatives();
    let now = flotilla_resources::clock::now();
    let at = Timestamp::from_datetime(&now);
    let none = judge_candidates(Usage::none(), std::slice::from_ref(&set), at).await;
    for seed in 0..64 {
        let selected = select(&set, None, &none, &SeededRandom::new(seed)).expect("drawn");
        let index = SeededRandom::new(seed).below(4);
        let Selection::Draw { index: drawn, chance_ppm } = selected.selection else { panic!("seed {seed}: a draw") };
        assert_eq!((drawn, chance_ppm), (index, Some(250_000)), "seed {seed}: the uniform draw, one in four");
        assert_eq!(selected.credential.0.as_ref(), CREDENTIALS[index as usize]);
    }

    // 4.2 of 7 days passed: 60%.
    let days_left = |passed: f64| ((1.0 - passed) * 7.0 * 24.0) as i64;
    let readings = Readings {
        windows: vec![
            WindowReading { resets_at: Some(now + Duration::hours(days_left(0.6))), ..week("claude-a", 10.0, 0, now) },
            WindowReading { resets_at: Some(now + Duration::hours(days_left(0.6))), ..week("claude-b", 60.0, 0, now) },
            WindowReading { resets_at: Some(now + Duration::hours(days_left(0.6))), ..week("claude-d", 80.0, 0, now) },
        ],
        ..Readings::default()
    };
    let usage = Usage { readings: &Fixed(readings), reserve: None };
    let judged = judge_candidates(usage, std::slice::from_ref(&set), at).await;
    let counts = drawn(&set, &judged, 0..2000);
    let [a, b, c, d] = CREDENTIALS.map(|name| counts.get(name).copied().unwrap_or_default());
    assert!(a > b && a > c, "the account most to spare is drawn most: {counts:?}");
    assert!(d < b && d < c, "the account furthest behind is drawn least: {counts:?}");
    // Weights 150, 100, 100 (no reading) and 80: claude-a's share is 150/430.
    let share = a as f64 / 2000.0;
    assert!((share - 150.0 / 430.0).abs() < 0.04, "{share} against {}: {counts:?}", 150.0 / 430.0);
}

// Behaviour (#5046): an account with less than the reserve left in any window is not drawn, and the
// reason is recorded: in the start's working and in its launch's decision document (#5047). The accounts the host
// holds are otherwise usable, so over seeds each of the others is drawn.
#[tokio::test(start_paused = true)]
async fn an_account_under_the_reserve_is_not_drawn_and_the_reason_is_recorded() {
    let fixture = project(DispatchWeightsSpec { reserve_percent: Some(Weight(10.0)), ..DispatchWeightsSpec::builtin() }).await;
    let now = flotilla_resources::clock::now();
    let readings = Readings { windows: vec![week("claude-a", 95.0, 1, now), week("claude-b", 50.0, 1, now)], ..Readings::default() };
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
