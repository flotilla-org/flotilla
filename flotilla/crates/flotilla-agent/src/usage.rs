//! Usage windows as harnesses report them (#5045): read from what a running session already
//! hands Flotilla, never polled, and kept as the vendor wrote them. A window a payload does not
//! carry yields no report: absent, not zero.

use flotilla_protocol::UsageWindowReport;
use serde_json::Value;

/// Claude Code's status line input, which carries `rate_limits` (CLAUDE_CODE_VERIFIED 2.1.337).
pub const CLAUDE_CODE_STATUS_LINE_SOURCE: &str = "claude-code-status-line";

/// The windows in a Claude Code status line input's `rate_limits` (CLAUDE_CODE_VERIFIED 2.1.337,
/// code.claude.com/docs/en/statusline): each window is an object keyed by the vendor's name
/// (`five_hour`, `seven_day`, or `spend_limit` behind a gateway) with `used_percentage` and
/// `resets_at` in Unix seconds. `rate_limits` is absent until the session's first API response, and
/// each window may be absent on its own. The windows name no model.
pub fn claude_code_status_line_usage(input: &Value) -> Vec<UsageWindowReport> {
    let Some(windows) = input.get("rate_limits").and_then(Value::as_object) else { return Vec::new() };
    windows
        .iter()
        .filter_map(|(window, figures)| {
            let used_percent = figures.get("used_percentage")?.as_number()?.clone();
            Some(UsageWindowReport {
                source: CLAUDE_CODE_STATUS_LINE_SOURCE.to_owned(),
                window: window.clone(),
                limit: None,
                window_minutes: None,
                model: None,
                used_percent,
                resets_at: figures.get("resets_at").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// The Claude Agent SDK's `rate_limit_event`, which carries `unifiedWindows` (CLAUDE_CODE_VERIFIED).
pub const CLAUDE_AGENT_SDK_SOURCE: &str = "claude-agent-sdk";

/// The windows in the `rate_limit_info` of a Claude Agent SDK `rate_limit_event`: each of its
/// `unifiedWindows` is keyed by the name the status line gives it, with the share used
/// (`utilization`, from 0 to 1) and `resetsAt` in Unix seconds.
pub fn claude_agent_sdk_usage(info: &Value) -> Vec<UsageWindowReport> {
    let Some(windows) = info.get("unifiedWindows").and_then(Value::as_object) else { return Vec::new() };
    windows
        .iter()
        .filter_map(|(window, figures)| {
            // To the hundredth of a percent, so the share of a binary fraction reads as it was written.
            let used_percent = (figures.get("utilization")?.as_f64()? * 10_000.0).round() / 100.0;
            Some(UsageWindowReport {
                source: CLAUDE_AGENT_SDK_SOURCE.to_owned(),
                window: window.clone(),
                limit: None,
                window_minutes: None,
                model: None,
                used_percent: serde_json::Number::from_f64(used_percent)?,
                resets_at: figures.get("resetsAt").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// The `rate_limits` of the token-count events in a Codex session log (CODEX_VERIFIED).
pub const CODEX_SESSION_LOG_SOURCE: &str = "codex-session-log";
/// The app-server's `account/rateLimits/read` and `account/rateLimits/updated` (CODEX_VERIFIED).
pub const CODEX_APP_SERVER_SOURCE: &str = "codex-app-server";

/// The field names of one Codex `RateLimitSnapshot` wire shape: the session log writes the
/// protocol crate's snake_case, the app-server's v2 protocol camelCase.
struct CodexSnapshotFields {
    source: &'static str,
    limit_id: &'static str,
    model: &'static str,
    used_percent: &'static str,
    window_minutes: &'static str,
    resets_at: &'static str,
}

const CODEX_SESSION_LOG_FIELDS: CodexSnapshotFields = CodexSnapshotFields {
    source: CODEX_SESSION_LOG_SOURCE,
    limit_id: "limit_id",
    model: "normal_model_slug",
    used_percent: "used_percent",
    window_minutes: "window_minutes",
    resets_at: "resets_at",
};

const CODEX_APP_SERVER_FIELDS: CodexSnapshotFields = CodexSnapshotFields {
    source: CODEX_APP_SERVER_SOURCE,
    limit_id: "limitId",
    model: "normalModelSlug",
    used_percent: "usedPercent",
    window_minutes: "windowDurationMins",
    resets_at: "resetsAt",
};

/// The windows of one Codex `RateLimitSnapshot` (codex-rs/protocol/src/protocol.rs, and the
/// app-server's v2 `account.rs`, at CODEX_VERIFIED): its `primary` and `secondary` windows, each
/// with the share used, its length in minutes and its reset in Unix seconds, under the metered
/// limit `limit_id` names. A null or absent window is no report: a sparse update says nothing of it.
fn codex_snapshot_usage(snapshot: &Value, fields: &CodexSnapshotFields) -> Vec<UsageWindowReport> {
    let text = |name: &str| snapshot.get(name).and_then(Value::as_str).map(str::to_owned);
    ["primary", "secondary"]
        .into_iter()
        .filter_map(|window| {
            let figures = snapshot.get(window)?;
            Some(UsageWindowReport {
                source: fields.source.to_owned(),
                window: window.to_owned(),
                limit: text(fields.limit_id),
                window_minutes: figures.get(fields.window_minutes).and_then(Value::as_i64),
                model: text(fields.model),
                used_percent: figures.get(fields.used_percent)?.as_number()?.clone(),
                resets_at: figures.get(fields.resets_at).and_then(Value::as_i64),
            })
        })
        .collect()
}

/// The windows the last token-count event with rate limits in a Codex session log reported.
/// Each line of the log is `{"timestamp", "type": "event_msg", "payload": {"type": "token_count",
/// "info", "rate_limits"}}` for such an event; `rate_limits` may be null. `log` may begin
/// mid-line, as a tail read does: a line that does not parse is skipped.
pub fn codex_session_log_usage(log: &[u8]) -> Vec<UsageWindowReport> {
    log.split(|byte| *byte == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .filter(|line| line.get("type").and_then(Value::as_str) == Some("event_msg"))
        .filter_map(|line| line.get("payload").cloned())
        .filter(|payload| payload.get("type").and_then(Value::as_str) == Some("token_count"))
        .find_map(|payload| payload.get("rate_limits").filter(|limits| limits.is_object()).cloned())
        .map(|limits| codex_snapshot_usage(&limits, &CODEX_SESSION_LOG_FIELDS))
        .unwrap_or_default()
}

/// The windows in what the Codex app-server reported: an `account/rateLimits/updated`
/// notification's params (`{"rateLimits"}`) or an `account/rateLimits/read` result, which adds
/// `rateLimitsByLimitId`, a snapshot for each metered limit.
pub fn codex_app_server_usage(reported: &Value) -> Vec<UsageWindowReport> {
    let by_limit = reported.get("rateLimitsByLimitId").and_then(Value::as_object).into_iter().flat_map(|limits| limits.values());
    reported
        .get("rateLimits")
        .into_iter()
        .chain(by_limit)
        .filter(|snapshot| snapshot.is_object())
        .flat_map(|snapshot| codex_snapshot_usage(snapshot, &CODEX_APP_SERVER_FIELDS))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Value {
        serde_json::from_str(text).expect("fixture is JSON")
    }

    /// What each report says, in a form a test can state: (source, limit, window, minutes, model,
    /// used, resets).
    type Said = (String, Option<String>, String, Option<i64>, Option<String>, String, Option<i64>);

    fn said(reports: Vec<UsageWindowReport>) -> Vec<Said> {
        reports
            .into_iter()
            .map(|r| (r.source, r.limit, r.window, r.window_minutes, r.model, r.used_percent.to_string(), r.resets_at))
            .collect()
    }

    #[test]
    fn a_recorded_claude_code_status_line_reports_only_the_windows_it_carries() {
        // Recorded from Claude Code 2.1.337 on a crew setup token (#5045): after the first reply
        // its `rate_limits` held `seven_day` alone.
        let input = json(include_str!("../tests/fixtures/claude-code-2.1.337/status-line-after-reply.json"));
        assert_eq!(
            said(claude_code_status_line_usage(&input)),
            [(CLAUDE_CODE_STATUS_LINE_SOURCE.into(), None, "seven_day".into(), None, None, "3".into(), Some(1_798_268_400))]
        );
    }

    #[test]
    fn a_claude_code_status_line_before_the_first_reply_reports_nothing() {
        // Recorded with the one above, before the session's first API response: no `rate_limits`.
        let input = json(include_str!("../tests/fixtures/claude-code-2.1.337/status-line-before-reply.json"));
        assert_eq!(input.get("rate_limits"), None);
        assert!(claude_code_status_line_usage(&input).is_empty());
    }

    // Behaviour (#5410): what the SDK said of the account's windows, recorded from Claude Code
    // against a server of our own (`record-turns.mjs`), reads as its status line's do; an event
    // that names no window reports none.
    #[test]
    fn a_recorded_agent_sdk_rate_limit_event_reports_the_windows_it_carries() {
        let recorded = |log: &str| {
            let line = log.lines().map(json).find(|line| line["type"] == "rate_limit_event").expect("a rate limit event");
            said(claude_agent_sdk_usage(&line["rate_limit_info"]))
        };
        let window = |name: &str, used: &str, resets| {
            (CLAUDE_AGENT_SDK_SOURCE.to_owned(), None, name.to_owned(), None, None, used.to_owned(), Some(resets))
        };
        assert_eq!(
            recorded(include_str!("../../../../fearnought/feeders/claude-sdk/recordings/claude-code-2.1.354/ok.jsonl")),
            [window("five_hour", "25.0", 1_798_083_000), window("seven_day", "93.0", 1_798_308_000)]
        );
        assert!(recorded(include_str!("../../../../fearnought/feeders/claude-sdk/recordings/claude-code-2.1.354/weekly.jsonl")).is_empty());
    }

    #[test]
    fn a_codex_session_log_reports_its_last_token_count_with_rate_limits() {
        // openai/codex's own rollout line (not a recording: see the fixture's README), after a
        // partial line as a tail read starts and before a later token count with none.
        let line = include_str!("../tests/fixtures/codex-published/rollout-token-count.jsonl");
        let log = format!(
            "ial line\"}}\n{line}{}\n",
            r#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","info":null,"rate_limits":null}}"#
        );
        assert_eq!(
            said(codex_session_log_usage(log.as_bytes())),
            [
                (CODEX_SESSION_LOG_SOURCE.into(), None, "primary".into(), Some(60), None, "0.0".into(), Some(1_800_000_000)),
                (CODEX_SESSION_LOG_SOURCE.into(), None, "secondary".into(), Some(10_080), None, "12.5".into(), Some(1_800_100_000)),
            ]
        );
        assert!(codex_session_log_usage(b"").is_empty());
    }

    #[test]
    fn the_codex_app_server_reports_each_limit_and_only_the_windows_an_update_names() {
        // The app-server docs' example exchange (not a recording: see the fixture's README).
        let read = json(include_str!("../tests/fixtures/codex-published/app-server-rate-limits-read.json"));
        let codex = (CODEX_APP_SERVER_SOURCE.to_owned(), Some("codex".to_owned()), "primary".to_owned(), Some(15), None, "25".to_owned());
        let other =
            (CODEX_APP_SERVER_SOURCE.to_owned(), Some("codex_other".to_owned()), "primary".to_owned(), Some(60), None, "42".to_owned());
        let at = |(source, limit, window, minutes, model, used): (String, Option<String>, String, Option<i64>, Option<String>, String),
                  resets| { (source, limit, window, minutes, model, used, Some(resets)) };
        assert_eq!(
            said(codex_app_server_usage(&read["result"])),
            [at(codex.clone(), 1_730_947_200), at(codex.clone(), 1_730_947_200), at(other, 1_730_950_800)]
        );
        let updated = json(include_str!("../tests/fixtures/codex-published/app-server-rate-limits-updated.json"));
        let mut update = codex;
        update.5 = "31".into();
        assert_eq!(said(codex_app_server_usage(&updated["params"])), [at(update, 1_730_948_100)]);
    }
}
