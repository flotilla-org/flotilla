//! An account's pace and reserve (#5046): how much of its allowance it has to spare, judged from
//! the usage readings its harnesses reported, so a new crew goes to the account furthest behind its
//! own pace ([`weights`]) and never to one too close to a limit.
//!
//! For each window, pace is the share of the window that has passed less the share of the
//! allowance used, in points: three days into a week with 20% used is 23 points spare. An account
//! is judged in its own windows, which need not line up with another's, and by its tightest. A
//! window with no reading, or whose reading's window has since reset, counts as on pace (0). An
//! account is only read while a crew runs on it, so an idle one's last reading still holds until
//! its window resets. One with no current reading at all, and no open crew given it since its last,
//! is [`AccountPace::unread`] and takes the next crew, which reads it: otherwise it would lose to
//! any account with some to spare, and never be read. With no readings and no crews every account
//! is unread and the draw is uniform. A
//! reading over [`READING_GOOD_FOR_SECONDS`] old stops counting in its account's favour only while
//! a crew given the account since it is open: that crew uses the account and nothing reports it, so
//! an account whose readings stop takes one crew at a time, not every crew. It still counts against
//! its account, as use only rises within a window. Until the
//! sources are reconciled the newest reading of a window is used, whichever source sent it, and its
//! source is recorded.
//!
//! The reserve is a percentage in the weights document: an account with less than that left in
//! any window takes no new crews, so running crews are not all cut off together.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use flotilla_resources::account_usage::{Readings, WindowReading};

// An account's judgement is the decision document's (#5047): one type, logged and kept.
pub use flotilla_protocol::decisions::{AccountPace, WindowJudged};

/// How old an account's reading may be while a crew given the account since it is open: a day.
/// While a crew held an account its reading was under 15 hours old at every draw from 24 to 25
/// December 2026, and under 7 hours at nine in ten.
const READING_GOOD_FOR_SECONDS: i64 = 24 * 60 * 60;

/// The rule that chooses among the usable accounts, whole: each one's weight in the draw, in
/// `paces`' order, from all their judgements together. The account with the most to spare takes
/// every new crew until it no longer has, which keeps each account on pace with its own window:
/// with enough work every window ends used up, and with less none runs out while another has
/// room. Accounts tied for the most share the draw evenly, as all of them do with no readings.
/// The unread accounts come first, and share the draw while there are any.
pub fn weights(paces: &[&AccountPace]) -> Vec<f64> {
    if paces.iter().any(|pace| pace.unread) {
        return paces.iter().map(|pace| if pace.unread { 1.0 } else { 0.0 }).collect();
    }
    let most = paces.iter().map(|pace| pace.pace).fold(f64::NEG_INFINITY, f64::max);
    paces.iter().map(|pace| if pace.pace == most { 1.0 } else { 0.0 }).collect()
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
/// `newest_crew` is when the newest crew still open on it was given it.
pub fn judge(
    credential: &str,
    readings: &Readings,
    newest_crew: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    reserve: Option<f64>,
) -> AccountPace {
    let mut judged = AccountPace::default();
    let mut tightest: Option<f64> = None;
    for reading in current(credential, readings, now) {
        let pace = window_length(&reading.window, reading.window_minutes).zip(reading.resets_at).map(|(length, resets)| {
            let left = (resets - now).num_seconds() as f64 / length.num_seconds() as f64;
            let passed = (1.0 - left).clamp(0.0, 1.0);
            passed * 100.0 - reading.used_percent
        });
        let age_seconds = (now - reading.observed_at).num_seconds();
        let unreported = age_seconds > READING_GOOD_FOR_SECONDS && newest_crew.is_some_and(|given| given > reading.observed_at);
        let discounted = unreported && pace.is_some_and(|pace| pace > 0.0);
        if let Some(pace) = pace {
            let counted = if discounted { 0.0 } else { pace };
            tightest = Some(tightest.map_or(counted, |held| held.min(counted)));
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
            age_seconds,
            resets_at: reading.resets_at.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            pace,
            discounted: discounted.then(|| "over a day old, and a crew given the account since is open".to_owned()),
        });
    }
    judged.pace = tightest.unwrap_or(0.0);
    let last_read = readings.windows.iter().filter(|reading| reading.credential == credential).map(|reading| reading.observed_at).max();
    let awaited = newest_crew.is_some_and(|given| last_read.is_none_or(|read| given > read));
    // Readings that could not be fetched say nothing of whether the account has any.
    judged.unread = judged.windows.is_empty() && !awaited && readings.unavailable.is_none();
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
        let pace = judge("a", &readings, None, now, None).pace;
        assert!((pace - (300.0 / 7.0 - 20.0)).abs() < 1e-9, "{pace}");
        let five = reading("a", "five_hour", 90.0, 1, now, now);
        let readings = Readings { windows: vec![week, five], ..Readings::default() };
        let judged = judge("a", &readings, None, now, None);
        assert!((judged.pace - -10.0).abs() < 1e-9, "{judged:?}");
        assert_eq!(judged.windows.len(), 2);
    }

    // Behaviour (#5046): what counts as on pace and what the judgement keeps. Generator: up to six
    // readings of two accounts over two windows from two sources, each used 0..=100%, resetting
    // before or after now, received up to two days ago, and an account's newest open crew, if any,
    // given it in those two days. For each account: its pace is the tightest pace among the newest
    // reading of each window not yet reset, one over a day old counting as 0 at most when the crew
    // was given the account after it, or 0 when none has one; a reading
    // whose window has reset counts as no reading, and an account with no other is unread unless
    // its newest open crew was given it after the last of them; under a reserve exactly the accounts with a
    // current window holding less than the reserve left are under it.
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
                let observed = now - Duration::minutes(tc.draw(gs::integers::<i64>().min_value(0).max_value(2 * 24 * 60)));
                let mut reading = reading(credential, window, used, resets, observed, now);
                reading.source = ["claude-code-status-line", "other"][tc.draw(gs::integers::<usize>().max_value(1))].into();
                reading
            })
            .collect();
        let reserve = tc.draw(gs::booleans()).then(|| f64::from(tc.draw(gs::integers::<u8>().max_value(50))));
        let readings = Readings { windows: windows.clone(), ..Readings::default() };
        for credential in ["a", "b"] {
            let newest_crew = tc
                .draw(gs::booleans())
                .then(|| now - Duration::minutes(tc.draw(gs::integers::<i64>().min_value(0).max_value(2 * 24 * 60))));
            let judged = judge(credential, &readings, newest_crew, now, reserve);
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
                    let pace = (1.0 - left).clamp(0.0, 1.0) * 100.0 - reading.used_percent;
                    if now - reading.observed_at > Duration::days(1) && newest_crew.is_some_and(|given| given > reading.observed_at) {
                        pace.min(0.0)
                    } else {
                        pace
                    }
                })
                .collect();
            let expected = paces.iter().copied().reduce(f64::min).unwrap_or(0.0);
            assert!((judged.pace - expected).abs() < 1e-9, "{credential}: {judged:?} against {expected}");
            assert_eq!(judged.windows.len(), newest.len(), "{credential}: one judged reading per current window");
            let last = windows.iter().filter(|reading| reading.credential == credential).map(|reading| reading.observed_at).max();
            let awaited = newest_crew.is_some_and(|given| Some(given) > last);
            assert_eq!(judged.unread, newest.is_empty() && !awaited, "{credential}: {judged:?}");
            let under = reserve.is_some_and(|reserve| newest.values().any(|reading| 100.0 - reading.used_percent < reserve));
            assert_eq!(judged.under_reserve.is_some(), under, "{credential}: {judged:?}");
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
