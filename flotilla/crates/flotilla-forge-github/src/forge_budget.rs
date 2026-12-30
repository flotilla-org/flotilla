//! Hourly accounting at the gh subprocess boundary, a row per identity and budget.
//! An identity is a credential slot: this host's `gh` login ([`HOST_IDENTITY`]) or a named
//! credential ([`crate::credential_runner`]), not a resolved GitHub username. Account changes
//! within an hour share that slot.
//! CLI subcommands can use either API; only explicit `gh api` calls identify a
//! REST/GraphQL budget. Other gh reads/writes are unclassified CLI attempts.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use flotilla_protocol::ForgeBudgetRow;
use flotilla_provider_runtime::{count_forge_call, CommandAttempt, CommandRewrite, CommandRunner, ForgeCaller, RefusableCall};

use crate::reply::{for_accounting, RateLimitOnly, ReplyFacts};

/// The identity of calls made with this host's own `gh` login.
pub const HOST_IDENTITY: &str = "host gh login";

#[derive(Clone, Default)]
pub struct ForgeBudgets {
    state: Arc<Mutex<BudgetState>>,
}
#[derive(Default)]
struct BudgetState {
    rows: BTreeMap<String, ForgeBudgetRow>,
    totals: BTreeMap<String, ForgeBudgetRow>,
}
impl ForgeBudgets {
    fn budget(cmd: &str, args: &[&str]) -> Option<&'static str> {
        if cmd != "gh" {
            return None;
        }
        match args.first().copied()? {
            "api" => Some(if args.contains(&"graphql") { "GraphQL" } else { "REST" }),
            "pr" | "issue" => Some("CLI"),
            _ => None,
        }
    }
    #[cfg(test)]
    fn after(&self, cmd: &str, args: &[&str], raw: &str) {
        let Some(budget) = Self::budget(cmd, args) else { return };
        self.after_for(HOST_IDENTITY, budget, &read_reply(Some(budget), raw, true));
    }
    fn after_for(&self, identity: &str, budget: &str, reply: &ReplyFacts) {
        let now = flotilla_resources::clock::now();
        let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let BudgetState { rows, totals } = &mut *state;
        let key = format!("{identity}/{budget}");
        let row = rows.entry(key.clone()).or_insert_with(|| ForgeBudgetRow {
            host: String::new(),
            identity: identity.into(),
            budget: budget.into(),
            window_start: now,
            calls: 0,
            reported_cost: 0,
            unreported_calls: 0,
            remaining: None,
            retry_at: None,
        });
        if now.signed_duration_since(row.window_start).num_seconds() >= 3600 {
            row.window_start = now;
            row.calls = 0;
            row.reported_cost = 0;
            row.unreported_calls = 0;
        }
        row.calls += 1;
        let cost = if budget == "REST" {
            // Conservative attempt accounting: a non-HTTP failure (including
            // spawn/transport errors) may have reached GitHub, so count one.
            Some(if reply.status == 304 { 0 } else { 1 })
        } else if budget == "GraphQL" {
            reply.cost
        } else {
            None
        };
        if let Some(cost) = cost {
            row.reported_cost += cost;
        } else {
            row.unreported_calls += 1;
        }
        row.remaining = reply.header("x-ratelimit-remaining").and_then(|value| value.parse().ok()).or(reply.remaining).or(row.remaining);
        let totals =
            totals.entry(key.clone()).or_insert_with(|| ForgeBudgetRow { calls: 0, reported_cost: 0, unreported_calls: 0, ..row.clone() });
        totals.calls += 1;
        totals.reported_cost += cost.unwrap_or(0);
        totals.unreported_calls += u64::from(cost.is_none());
        // The latest response's own retry time: set only when GitHub limited the call and said
        // when to retry, and cleared by any response that was not limited.
        row.retry_at = reply.limit.as_ref().and_then(|limit| limit.retry_at);
    }
    /// Process lifetime counters; unlike fleet window rows these never reset hourly.
    pub fn counter_rows(&self, host: &str) -> Vec<ForgeBudgetRow> {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .totals
            .values()
            .cloned()
            .map(|mut row| {
                row.host = host.into();
                row
            })
            .collect()
    }
    pub fn rows(&self, host: &str) -> Vec<ForgeBudgetRow> {
        let state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .rows
            .values()
            .cloned()
            .map(|mut row| {
                row.host = host.into();
                row
            })
            .collect()
    }
}
/// The HTTP method a `gh` invocation sends (#4853 D11), from its arguments alone: `gh api`'s
/// `-X`/`--method`, else POST when it sends fields or a body and GET when it does not, as gh
/// chooses. GraphQL, and gh's other commands, which speak GraphQL, are POST.
pub(crate) fn gh_method(args: &[&str]) -> &'static str {
    if args.first() != Some(&"api") || args.contains(&"graphql") {
        return "POST";
    }
    let mut sends_body = false;
    let mut arguments = args.iter().skip(1);
    while let Some(argument) = arguments.next() {
        let explicit = match *argument {
            "-X" | "--method" => arguments.next().copied(),
            other => other.strip_prefix("--method=").or_else(|| other.strip_prefix("-X").filter(|method| !method.is_empty())),
        };
        if let Some(method) = explicit {
            return match method.to_ascii_uppercase().as_str() {
                "GET" => "GET",
                "POST" => "POST",
                "PUT" => "PUT",
                "PATCH" => "PATCH",
                "DELETE" => "DELETE",
                "HEAD" => "HEAD",
                _ => "OTHER",
            };
        }
        let short = ["-f", "-F"].iter().any(|flag| argument.starts_with(flag));
        let long = ["--field", "--raw-field", "--input"].iter().any(|flag| *argument == *flag || argument.starts_with(&format!("{flag}=")));
        if short || long {
            sends_body = true;
        }
    }
    if sends_body {
        "POST"
    } else {
        "GET"
    }
}

/// Reads the reply to a call on `budget`: `raw` is its output, or the error where it has none.
fn read_reply(budget: Option<&str>, raw: &str, succeeded: bool) -> Arc<ReplyFacts> {
    for_accounting(
        raw,
        succeeded,
        match budget {
            Some("GraphQL") => |raw, _| ReplyFacts::graphql::<RateLimitOnly>(raw, flotilla_resources::clock::now()).0,
            Some("REST") => ReplyFacts::rest,
            _ => |raw, _| ReplyFacts::head(raw),
        },
    )
}

/// An interrupted subprocess may already have reached GitHub. Record the
/// attempt without inventing a received response or GraphQL cost.
#[derive(bon::Builder)]
pub(crate) struct BudgetAttempt<'a> {
    budgets: &'a ForgeBudgets,
    identity: &'a str,
    budget: Option<&'static str>,
    caller: Arc<str>,
    command_kind: String,
    method: &'static str,
    trace_pending: bool,
}
impl BudgetAttempt<'_> {
    pub(crate) fn new<'a>(budgets: &'a ForgeBudgets, identity: &'a str, cmd: &str, args: &[&str]) -> BudgetAttempt<'a> {
        let caller = flotilla_provider_runtime::forge_caller();
        // Only static command categories are logged; arguments may contain secrets.
        let command_kind = match args.first().copied() {
            Some("api") if args.contains(&"graphql") => "api graphql",
            Some("api") => "api REST",
            Some("pr") => "pr",
            Some("issue") => "issue",
            _ => "other",
        }
        .to_string();
        BudgetAttempt::builder()
            .budgets(budgets)
            .identity(identity)
            .maybe_budget(ForgeBudgets::budget(cmd, args))
            .caller(caller)
            .command_kind(command_kind)
            .method(gh_method(args))
            .trace_pending(cmd == "gh")
            .build()
    }
    /// Accounts for the call by one reading of its reply, which it returns.
    pub(crate) fn settle(mut self, raw: &str, succeeded: bool) -> Arc<ReplyFacts> {
        let budget = self.budget.take();
        if budget.is_none() && !self.trace_pending {
            return Arc::default();
        }
        let reply = read_reply(budget, raw, succeeded);
        if let Some(budget) = budget {
            self.budgets.after_for(self.identity, budget, &reply);
        }
        if std::mem::take(&mut self.trace_pending) {
            self.emit(budget.unwrap_or("CLI"), &reply, if succeeded { "success" } else { "error" });
        }
        reply
    }
    fn emit(&self, budget: &str, response: &ReplyFacts, outcome: &str) {
        let caller = Arc::clone(&self.caller);
        count_forge_call(ForgeCaller { caller, identity: self.identity.to_owned(), budget: budget.to_owned() });
        let charged_cost = match budget {
            "REST" => Some(u64::from(response.status != 304)),
            "GraphQL" => response.cost,
            _ => None,
        };
        let cost_basis = match (budget, response.status, charged_cost) {
            ("REST", 0, _) => "attempt_estimate",
            ("REST", 304, _) => "not_modified",
            ("REST", _, _) => "http_response_estimate",
            ("GraphQL", _, Some(_)) => "reported",
            _ => "unreported",
        };
        tracing::info!(target: "flotilla::forge_call", caller = &*self.caller, identity = self.identity, budget,
            method = self.method, command_kind = %self.command_kind, status = %if response.status == 0 { outcome.to_string() } else { response.status.to_string() },
            charged_cost = %charged_cost.map(|cost| cost.to_string()).unwrap_or_else(|| "unknown".into()), cost_basis, not_modified = response.status == 304, "forge call");
    }
}
impl CommandAttempt for BudgetAttempt<'_> {
    fn finish(self: Box<Self>, raw: &str, succeeded: bool) {
        self.settle(raw, succeeded);
    }
}
impl Drop for BudgetAttempt<'_> {
    fn drop(&mut self) {
        if let Some(budget) = self.budget {
            self.budgets.after_for(self.identity, budget, &ReplyFacts::default());
        }
        if self.trace_pending {
            self.emit(self.budget.unwrap_or("CLI"), &ReplyFacts::default(), "cancelled");
        }
    }
}

/// The host's runner: its `gh` calls are made with the host login and accounted to it.
pub struct BudgetedRunner {
    pub inner: Arc<dyn CommandRunner>,
    pub budgets: ForgeBudgets,
}
#[async_trait]
impl CommandRewrite for BudgetedRunner {
    const REFUSED: &'static [RefusableCall] = &[];

    fn inner(&self) -> &dyn CommandRunner {
        &*self.inner
    }

    fn attempt(&self, cmd: &str, args: &[&str]) -> Option<Box<dyn CommandAttempt + '_>> {
        Some(Box::new(BudgetAttempt::new(&self.budgets, HOST_IDENTITY, cmd, args)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // #4853 D11: the method a gh invocation sends, read as gh reads its arguments.
    #[test]
    fn a_gh_invocation_names_the_method_it_sends() {
        for (args, method) in [
            (&["api", "repos/o/r/issues/1"][..], "GET"),
            (&["api", "--include", "repos/o/r/issues"], "GET"),
            (&["api", "repos/o/r/issues", "-f", "title=x"], "POST"),
            (&["api", "repos/o/r/issues", "-ftitle=x"], "POST"),
            (&["api", "repos/o/r/issues", "--raw-field=title=x"], "POST"),
            (&["api", "repos/o/r/issues", "--input", "-"], "POST"),
            (&["api", "-X", "PATCH", "repos/o/r/issues/1", "-f", "state=closed"], "PATCH"),
            (&["api", "repos/o/r/issues", "-f", "q=x", "-X", "GET"], "GET"),
            (&["api", "--method=delete", "repos/o/r/labels/x"], "DELETE"),
            (&["api", "-XPUT", "repos/o/r/topics"], "PUT"),
            (&["api", "graphql", "-f", "query=q"], "POST"),
            (&["pr", "view", "1"], "POST"),
        ] {
            assert_eq!(gh_method(args), method, "{args:?}");
        }
    }
    // The response comes from the gh/network boundary. A budget row reports the retry time GitHub
    // gave for its latest limited response, invents none for a limit without one, and gates no
    // later call: the next response replaces what the row says.
    #[test]
    fn retry_time_is_only_what_github_said() {
        let budgets = ForgeBudgets::default();
        let reset = chrono::DateTime::<chrono::Utc>::from_timestamp(1_800_000_000, 0).expect("timestamp");
        let limited = format!(
            "HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {}\r\n\r\n{{\"message\":\"API rate limit exceeded\"}}",
            reset.timestamp()
        );
        budgets.after("gh", &["api", "graphql"], &limited);
        assert_eq!(budgets.rows("host")[0].retry_at.map(|at| at.timestamp()), Some(reset.timestamp()));

        budgets.after("gh", &["api", "graphql"], "{\"data\":{\"rateLimit\":{\"cost\":1,\"remaining\":4999}}}");
        assert_eq!(budgets.rows("host")[0].retry_at, None, "a response that was not limited clears the retry time");

        let untimed =
            "HTTP/2 403 Forbidden\r\nX-RateLimit-Remaining: 4999\r\n\r\n{\"message\":\"You have exceeded a secondary rate limit\"}";
        budgets.after("gh", &["api", "graphql"], untimed);
        let row = &budgets.rows("host")[0];
        assert_eq!(row.retry_at, None, "a limit without Retry-After has no retry time");
        assert_eq!(row.calls, 3);
    }
    // Reported GraphQL points and calls without reported cost are distinct.
    // Generate zero-cost responses, large costs, and duplicate sequential calls.
    #[hegel::test]
    fn generated_forge_cost_accounting(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let cost = tc.draw(gs::integers::<u64>().min_value(0).max_value(1000));
        let count = tc.draw(gs::integers::<u64>().min_value(0).max_value(20));
        let budgets = ForgeBudgets::default();
        let raw = format!("{{\"data\":{{\"rateLimit\":{{\"cost\":{cost},\"remaining\":123}}}}}}");
        for _ in 0..count {
            budgets.after("gh", &["api", "graphql"], &raw);
        }
        budgets.after("gh", &["api", "graphql"], "{}");
        let rows = budgets.rows("host");
        assert_eq!(rows[0].reported_cost, cost * count);
        assert_eq!(rows[0].calls, count + 1);
        assert_eq!(rows[0].unreported_calls, 1);
        assert_eq!(rows[0].host, "host");
        budgets.after("gh", &["api", "repos/org/repo"], "HTTP/2 304 Not Modified\r\n\r\n");
        assert_eq!(budgets.rows("host")[1].reported_cost, 0);
        for row in budgets.state.lock().unwrap().rows.values_mut() {
            row.window_start -= chrono::Duration::hours(1);
        }
        budgets.after("gh", &["api", "graphql"], &raw);
        assert_eq!(budgets.rows("host")[0].calls, 1);
        assert_eq!(budgets.rows("host")[0].reported_cost, cost);
        // Lifetime counters survive the hourly window reset, including unknown costs.
        let total = &budgets.counter_rows("host")[0];
        assert_eq!(total.calls, count + 2);
        assert_eq!(total.reported_cost, cost * (count + 1));
        assert_eq!(total.unreported_calls, 1);
    }
    // Cancellation accounting must survive an already poisoned diagnostics
    // mutex during unwinding, count the attempt, and leave cost unknown.
    #[tokio::test]
    async fn cancelled_attempt_survives_poisoned_budget_lock() {
        let budgets = ForgeBudgets::default();
        let state = budgets.state.clone();
        assert!(std::thread::spawn(move || {
            let _guard = state.lock().unwrap();
            panic!("poison diagnostics lock");
        })
        .join()
        .is_err());
        let attempt = BudgetAttempt::new(&budgets, HOST_IDENTITY, "gh", &["api", "graphql"]);
        drop(attempt);
        let row = budgets.rows("host").pop().expect("cancelled attempt row");
        assert_eq!(row.calls, 1);
        assert_eq!(row.unreported_calls, 1);
        assert_eq!(row.reported_cost, 0);
    }

    // REST diagnostics conservatively count attempts, including HTTP failures
    // and failures whose transport result cannot prove that no request arrived.
    #[hegel::test]
    fn rest_failure_attempt_accounting(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let status = tc.draw(gs::integers::<u16>().min_value(400).max_value(599));
        let budgets = ForgeBudgets::default();
        budgets.after("gh", &["api", "repos/org/repo"], &format!("HTTP/2 {status} Error\r\n\r\n{{}}"));
        budgets.after("gh", &["api", "repos/org/repo"], "failed to spawn gh");
        budgets.after("gh", &["api", "repos/org/repo"], "connection reset by peer");
        let row = &budgets.rows("host")[0];
        assert_eq!(row.calls, 3);
        assert_eq!(row.reported_cost, 3);
        assert_eq!(row.unreported_calls, 0);
    }

    // CLI subcommands may use REST, GraphQL or both. Their observed attempts
    // must not fabricate either protocol's reported cost. Generate read/write verbs.
    #[hegel::test]
    fn cli_attempts_remain_unclassified(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let verb = tc.draw(gs::integers::<usize>().min_value(0).max_value(6));
        let verbs = ["view", "list", "create", "close", "edit", "merge", "reopen"];
        let budgets = ForgeBudgets::default();
        for entity in ["pr", "issue"] {
            budgets.after("gh", &[entity, verbs[verb]], "{}");
        }
        let rows = budgets.rows("host");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].budget, "CLI");
        assert_eq!(rows[0].calls, 2);
        assert_eq!(rows[0].reported_cost, 0);
        assert_eq!(rows[0].unreported_calls, 2);
    }
}
