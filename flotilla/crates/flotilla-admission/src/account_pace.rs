//! An account's pace and reserve (#5046): how much of its allowance it has to spare, judged from
//! the usage readings its harnesses reported, so the account draw favours the accounts with more to
//! spare and skips one too close to a limit.
//!
//! For each window, pace is the share of the window that has passed less the share of the
//! allowance used, in points: three days into a week with 20% used is 23 points spare. An account
//! is judged in its own windows, which need not line up with another's, and by its tightest. A
//! window with no reading, or whose reading's window has since reset, counts as on pace (0), so
//! with no readings at all every account is on pace and the draw is uniform, as before. Until the
//! sources are reconciled the newest reading of a window is used, whichever source sent it, and its
//! source is recorded.
//!
//! The reserve is a percentage in the weights document: an account with less than that left in
//! any window takes no new crews, so running crews are not all cut off together.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use flotilla_resources::account_usage::{Readings, WindowReading};
use serde::Serialize;

/// One window as the judgement used it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WindowJudged {
    pub window: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Where the reading came from: its source, and the host that received it when not this one.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub used_percent: f64,
    /// How long before the judgement the reading was received, in seconds.
    pub age_seconds: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<String>,
    /// The window's pace in points; none when its length or reset is unknown, which counts as on
    /// pace.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pace: Option<f64>,
}

/// One account's judgement.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct AccountPace {
    /// The tightest window's pace in points; 0 (on pace) with no window that has one.
    pub pace: f64,
    /// Each window read, newest reading per window.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub windows: Vec<WindowJudged>,
    /// Why the account is under the reserve, when it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub under_reserve: Option<String>,
}

impl AccountPace {
    /// The account's weight in the draw: 100 plus its pace, so an account 23 points spare weighs
    /// 123 against an on-pace account's 100, and never below 1, so a draw can still reach an account
    /// far behind its pace while it keeps its reserve.
    pub fn weight(&self) -> f64 {
        (100.0 + self.pace).max(1.0)
    }
}

/// How long `window` is: as the vendor states it in minutes, or by Claude Code's names for its
/// windows (`five_hour`, `seven_day` and its per-model `seven_day_*`), which state no length.
pub fn window_length(window: &str, minutes: Option<i64>) -> Option<Duration> {
    if let Some(minutes) = minutes.filter(|minutes| *minutes > 0) {
        return Some(Duration::minutes(minutes));
    }
    if window == "five_hour" {
        Some(Duration::hours(5))
    } else if window == "seven_day" || window.starts_with("seven_day_") {
        Some(Duration::days(7))
    } else {
        None
    }
}

/// One window of an account: its metered limit, name, stated length and model.
type WindowKey<'a> = (Option<&'a str>, &'a str, Option<i64>, Option<&'a str>);

/// The newest reading of each of `credential`'s windows in `readings` whose window has not reset
/// by `now`.
fn current<'a>(credential: &str, readings: &'a Readings, now: DateTime<Utc>) -> Vec<&'a WindowReading> {
    let mut newest: BTreeMap<WindowKey<'_>, &WindowReading> = BTreeMap::new();
    for reading in readings.windows.iter().filter(|reading| reading.credential == credential) {
        if reading.resets_at.is_some_and(|resets| resets <= now) {
            continue;
        }
        let key = (reading.limit.as_deref(), reading.window.as_str(), reading.window_minutes, reading.model.as_deref());
        if newest.get(&key).is_none_or(|held| held.observed_at < reading.observed_at) {
            newest.insert(key, reading);
        }
    }
    newest.into_values().collect()
}

/// Judges `credential` from `readings` at `now`, against `reserve` percent when one is kept.
pub fn judge(credential: &str, readings: &Readings, now: DateTime<Utc>, reserve: Option<f64>) -> AccountPace {
    let mut judged = AccountPace::default();
    let mut tightest: Option<f64> = None;
    for reading in current(credential, readings, now) {
        let pace = window_length(&reading.window, reading.window_minutes).zip(reading.resets_at).map(|(length, resets)| {
            let left = (resets - now).num_seconds() as f64 / length.num_seconds() as f64;
            let passed = (1.0 - left).clamp(0.0, 1.0);
            passed * 100.0 - reading.used_percent
        });
        if let Some(pace) = pace {
            tightest = Some(tightest.map_or(pace, |held| held.min(pace)));
        }
        let left = 100.0 - reading.used_percent;
        if let Some(reserve) = reserve.filter(|reserve| left < *reserve) {
            if judged.under_reserve.is_none() {
                judged.under_reserve =
                    Some(format!("under the {reserve}% reserve: `{}` has {left}% left, as {} reported", reading.window, reading.source));
            }
        }
        judged.windows.push(WindowJudged {
            window: reading.window.clone(),
            limit: reading.limit.clone(),
            model: reading.model.clone(),
            source: reading.source.clone(),
            host: reading.host.clone(),
            used_percent: reading.used_percent,
            age_seconds: (now - reading.observed_at).num_seconds(),
            resets_at: reading.resets_at.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            pace,
        });
    }
    judged.pace = tightest.unwrap_or(0.0);
    judged
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;

    fn reading(
        credential: &str,
        window: &str,
        used: f64,
        resets_in_hours: i64,
        observed: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> WindowReading {
        WindowReading {
            credential: credential.into(),
            host: None,
            source: "claude-code-status-line".into(),
            limit: None,
            window: window.into(),
            window_minutes: None,
            model: None,
            used_percent: used,
            resets_at: Some(now + Duration::hours(resets_in_hours)),
            observed_at: observed,
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_900_000_000, 0).expect("time")
    }

    // Behaviour (#5046): the issue's example. Three days into a week with 20% used is 23 points
    // spare (3/7 is 42.86%, less 20); an account is judged by its tightest window, here a five-hour
    // window 4 hours in with 90% used, 10 points behind.
    #[test]
    fn pace_is_time_passed_less_allowance_used_and_the_tightest_window_judges() {
        let now = now();
        let week = reading("a", "seven_day", 20.0, 4 * 24, now, now);
        let readings = Readings { windows: vec![week.clone()], ..Readings::default() };
        let pace = judge("a", &readings, now, None).pace;
        assert!((pace - (300.0 / 7.0 - 20.0)).abs() < 1e-9, "{pace}");
        let five = reading("a", "five_hour", 90.0, 1, now, now);
        let readings = Readings { windows: vec![week, five], ..Readings::default() };
        let judged = judge("a", &readings, now, None);
        assert!((judged.pace - -10.0).abs() < 1e-9, "{judged:?}");
        assert_eq!(judged.windows.len(), 2);
    }

    // Behaviour (#5046): what counts as on pace and what the judgement keeps. Generator: up to six
    // readings of two accounts over two windows from two sources, each used 0..=100%, resetting
    // before or after now, received at various times. For each account: its pace is the tightest
    // pace among the newest reading of each window not yet reset, or 0 when none has one; a reading
    // whose window has reset counts as no reading; under a reserve exactly the accounts with a
    // current window holding less than the reserve left are under it; and the weight is never
    // below 1.
    #[hegel::test]
    fn an_account_is_judged_by_the_newest_current_reading_of_each_window(tc: hegel::TestCase) {
        let now = now();
        let count = tc.draw(gs::integers::<usize>().max_value(6));
        let windows: Vec<WindowReading> = (0..count)
            .map(|_| {
                let credential = ["a", "b"][tc.draw(gs::integers::<usize>().max_value(1))];
                let window = ["five_hour", "seven_day"][tc.draw(gs::integers::<usize>().max_value(1))];
                let used = f64::from(tc.draw(gs::integers::<u8>().max_value(100)));
                let resets = tc.draw(gs::integers::<i64>().min_value(-2).max_value(100));
                let observed = now - Duration::minutes(tc.draw(gs::integers::<i64>().min_value(0).max_value(600)));
                let mut reading = reading(credential, window, used, resets, observed, now);
                reading.source = ["claude-code-status-line", "other"][tc.draw(gs::integers::<usize>().max_value(1))].into();
                reading
            })
            .collect();
        let reserve = tc.draw(gs::booleans()).then(|| f64::from(tc.draw(gs::integers::<u8>().max_value(50))));
        let readings = Readings { windows: windows.clone(), ..Readings::default() };
        for credential in ["a", "b"] {
            let judged = judge(credential, &readings, now, reserve);
            let mut newest: BTreeMap<&str, &WindowReading> = BTreeMap::new();
            for reading in windows.iter().filter(|r| r.credential == credential && r.resets_at.is_none_or(|at| at > now)) {
                if newest.get(reading.window.as_str()).is_none_or(|held| held.observed_at < reading.observed_at) {
                    newest.insert(&reading.window, reading);
                }
            }
            let paces: Vec<f64> = newest
                .values()
                .map(|reading| {
                    let length = window_length(&reading.window, None).expect("known window");
                    let left = (reading.resets_at.expect("reset") - now).num_seconds() as f64 / length.num_seconds() as f64;
                    (1.0 - left).clamp(0.0, 1.0) * 100.0 - reading.used_percent
                })
                .collect();
            let expected = paces.iter().copied().reduce(f64::min).unwrap_or(0.0);
            assert!((judged.pace - expected).abs() < 1e-9, "{credential}: {judged:?} against {expected}");
            assert_eq!(judged.windows.len(), newest.len(), "{credential}: one judged reading per current window");
            let under = reserve.is_some_and(|reserve| newest.values().any(|reading| 100.0 - reading.used_percent < reserve));
            assert_eq!(judged.under_reserve.is_some(), under, "{credential}: {judged:?}");
            assert!(judged.weight() >= 1.0);
        }
    }

    #[test]
    fn a_window_is_as_long_as_stated_else_as_claude_code_names_it() {
        assert_eq!(window_length("primary", Some(300)), Some(Duration::hours(5)));
        assert_eq!(window_length("five_hour", None), Some(Duration::hours(5)));
        assert_eq!(window_length("seven_day_opus", None), Some(Duration::days(7)));
        assert_eq!(window_length("spend_limit", None), None);
    }
}
