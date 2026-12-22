//! What this daemon's crews last reported of their accounts' usage windows (#5045).
//!
//! Readings are telemetry: held in memory, published on `/metrics`, neither stored nor
//! replicated, and lost on restart. They arrive only when a running session reports them.
//! Each source keeps its own readings, so a later source never overwrites another, and each
//! window is the vendor's own, never merged with another or derived.

use std::{collections::BTreeMap, sync::Mutex};

use chrono::{DateTime, Utc};
use flotilla_protocol::UsageWindowReport;

/// One window of one account, as one source names it. The account is named by its managed
/// credential, never by a credential value or an email.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct UsageKey {
    pub credential: String,
    pub source: String,
    pub limit: Option<String>,
    pub window: String,
    pub window_minutes: Option<i64>,
    pub model: Option<String>,
}

/// The figures a source last reported for a window, and when this daemon received them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageReading {
    pub used_percent: serde_json::Number,
    pub resets_at: Option<i64>,
    pub observed_at: DateTime<Utc>,
}

#[derive(Default)]
pub struct AccountUsage {
    readings: Mutex<BTreeMap<UsageKey, UsageReading>>,
}

impl AccountUsage {
    /// Records each window one report from a session using `credential` carried, replacing that
    /// window's earlier reading. A window the report does not carry keeps its last reading:
    /// Codex's updates are sparse, and a Claude Code session reports nothing before its first
    /// response.
    pub fn record(&self, credential: &str, reports: &[UsageWindowReport], observed_at: DateTime<Utc>) {
        let mut readings = self.readings.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        for report in reports {
            let key = UsageKey {
                credential: credential.to_owned(),
                source: report.source.clone(),
                limit: report.limit.clone(),
                window: report.window.clone(),
                window_minutes: report.window_minutes,
                model: report.model.clone(),
            };
            readings.insert(key, UsageReading { used_percent: report.used_percent.clone(), resets_at: report.resets_at, observed_at });
        }
    }

    /// Every reading held, in key order. A reading whose stated reset has passed is still the
    /// vendor's last word on its window, kept as it was reported; its reset time and when it was
    /// received tell a reader how old it is.
    pub fn readings(&self) -> Vec<(UsageKey, UsageReading)> {
        let readings = self.readings.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        readings.iter().map(|(key, reading)| (key.clone(), reading.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::*;

    // Behaviour (#5045): each window holds what its source last reported for its account, and
    // nothing else: a later report replaces only the windows it carries (a sparse report keeps
    // the rest), a source never overwrites another source's or another account's window, an
    // empty report changes nothing, and an unreported window has no reading. The generator draws
    // short sequences of reports over two credentials, two sources, three windows and two limits,
    // so keys collide and repeat, with empty reports and reports repeating a window.
    #[hegel::test]
    fn each_window_holds_what_its_source_last_reported(tc: hegel::TestCase) {
        let usage = AccountUsage::default();
        let mut model = BTreeMap::<UsageKey, UsageReading>::new();
        let pick = |tc: &hegel::TestCase, of: &[&str]| of[tc.draw(gs::integers::<usize>().min_value(0).max_value(of.len() - 1))].to_owned();
        for step in 0..tc.draw(gs::integers::<i64>().min_value(1).max_value(8)) {
            let credential = pick(&tc, &["claude-a", "claude-b"]);
            let observed_at = DateTime::from_timestamp(1_800_000_000 + step, 0).expect("time");
            let reports = (0..tc.draw(gs::integers::<usize>().min_value(0).max_value(3)))
                .map(|_| UsageWindowReport {
                    source: pick(&tc, &["claude-code-status-line", "codex-app-server"]),
                    window: pick(&tc, &["five_hour", "seven_day", "primary"]),
                    limit: tc.draw(gs::booleans()).then(|| "codex".to_owned()),
                    window_minutes: None,
                    model: None,
                    used_percent: tc.draw(gs::integers::<u64>().min_value(0).max_value(101)).into(),
                    resets_at: tc.draw(gs::booleans()).then_some(1_800_000_000),
                })
                .collect::<Vec<_>>();
            usage.record(&credential, &reports, observed_at);
            for report in &reports {
                let key = UsageKey {
                    credential: credential.clone(),
                    source: report.source.clone(),
                    limit: report.limit.clone(),
                    window: report.window.clone(),
                    window_minutes: report.window_minutes,
                    model: report.model.clone(),
                };
                model.insert(key, UsageReading { used_percent: report.used_percent.clone(), resets_at: report.resets_at, observed_at });
            }
            assert_eq!(usage.readings(), model.clone().into_iter().collect::<Vec<_>>(), "after step {step}");
        }
    }
}
