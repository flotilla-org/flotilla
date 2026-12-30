//! One reading of each reply `gh` returns. The call's accounting reads it first, and hands what it
//! read to the caller that awaits the call.
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

use chrono::{DateTime, Utc};
use flotilla_provider_runtime::{reply_field::Field, CommandOutput};
use flotilla_resources::clock;
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::Value;

use crate::github::{classify_rate_limit, GithubRateLimit};

/// What a reply says about the call that got it.
#[derive(Debug, Default)]
pub struct ReplyFacts {
    /// Zero where there was no HTTP response.
    pub status: u16,
    /// The header lines, status line included. Empty where there was no HTTP response.
    head: String,
    /// GraphQL's own price for the query, and the points it says are left.
    pub cost: Option<u64>,
    pub remaining: Option<u64>,
    /// GitHub's explanation of a failure.
    pub message: Option<String>,
    pub limit: Option<GithubRateLimit>,
}

impl ReplyFacts {
    pub(crate) fn head(raw: &str) -> Self {
        let status = raw.lines().next().and_then(|line| line.split_whitespace().nth(1)).and_then(|code| code.parse().ok()).unwrap_or(0);
        let head = if status == 0 { String::new() } else { sections(raw).0.to_owned() };
        Self { status, head, ..Self::default() }
    }

    /// A REST reply says nothing of its cost, so its body is read only for why the call failed.
    pub(crate) fn rest(raw: &str, succeeded: bool) -> Self {
        let facts = Self::head(raw);
        if facts.status == 0 || (facts.status < 400 && succeeded) {
            return facts;
        }
        facts.with_body::<RateLimitOnly>(raw, clock::now()).0
    }

    /// `T` is what is read of a query's data.
    pub(crate) fn graphql<T: GraphqlData>(raw: &str, received_at: DateTime<Utc>) -> (Self, Result<GraphqlBody<T>, serde_json::Error>) {
        Self::head(raw).with_body(raw, received_at)
    }

    fn with_body<T: GraphqlData>(mut self, raw: &str, received_at: DateTime<Utc>) -> (Self, Result<GraphqlBody<T>, serde_json::Error>) {
        // Without `--include` there is a body alone.
        let text = if self.status == 0 { raw } else { sections(raw).1 };
        let body = serde_json::from_str::<Field<GraphqlBody<T>>>(text).map(|body| body.into_value().unwrap_or_default());
        if let Ok(body) = &body {
            let limit = body.data.get().and_then(|data| data.rate_limit().get());
            self.cost = limit.and_then(|limit| limit.cost.get().copied());
            self.remaining = limit.and_then(|limit| limit.remaining.get().copied());
            self.message = body.message.get().cloned();
            if self.status != 0 {
                self.limit = classify_rate_limit(&self, body.errors(), received_at);
            }
        }
        (self, body)
    }

    /// The first value of the header `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers().find_map(|(key, value)| key.eq_ignore_ascii_case(name).then_some(value))
    }

    pub(crate) fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.head.lines().skip(1).filter_map(|line| line.split_once(':')).map(|(name, value)| (name, value.trim()))
    }

    /// The headers by name in lower case. Link is a list, so its repeated lines are joined; the
    /// last line of any other header stands.
    pub(crate) fn header_map(&self) -> HashMap<String, String> {
        let mut headers = HashMap::<String, String>::new();
        for (name, value) in self.headers() {
            let name = name.to_ascii_lowercase();
            match headers.get_mut(&name) {
                Some(prior) if name == "link" => {
                    prior.push_str(", ");
                    prior.push_str(value);
                }
                _ => {
                    headers.insert(name, value.to_owned());
                }
            }
        }
        headers
    }
}

/// The header lines of `raw` and its body.
fn sections(raw: &str) -> (&str, &str) {
    let (head, body) = raw.split_once("\r\n\r\n").or_else(|| raw.split_once("\n\n")).unwrap_or((raw, ""));
    (head, body.trim())
}

/// The body of `raw`, in the memory `raw` came in.
pub(crate) fn into_body(mut raw: String) -> String {
    let body = sections(&raw).1;
    let (start, length) = if body.is_empty() { (raw.len(), 0) } else { (body.as_ptr() as usize - raw.as_ptr() as usize, body.len()) };
    raw.truncate(start + length);
    raw.drain(..start);
    raw
}

/// What a query's reply holds beside its data. Errors keep every field, because they are quoted.
#[derive(Debug, Deserialize)]
#[serde(default, bound = "T: Deserialize<'de>")]
pub struct GraphqlBody<T> {
    pub data: Field<T>,
    pub errors: Field<Vec<Value>>,
    pub message: Field<String>,
}

impl<T> Default for GraphqlBody<T> {
    fn default() -> Self {
        Self { data: Field::Absent, errors: Field::Absent, message: Field::Absent }
    }
}

impl<T> GraphqlBody<T> {
    pub fn errors(&self) -> &[Value] {
        self.errors.as_deref().unwrap_or_default()
    }
}

/// The data one kind of query is read for.
pub trait GraphqlData: DeserializeOwned + Send + 'static {
    fn rate_limit(&self) -> &Field<RateLimit>;
}

/// GraphQL's `rateLimit`, where a query asks for it.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct RateLimit {
    cost: Field<u64>,
    remaining: Field<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct RateLimitOnly {
    rate_limit: Field<RateLimit>,
}

impl GraphqlData for RateLimitOnly {
    fn rate_limit(&self) -> &Field<RateLimit> {
        &self.rate_limit
    }
}

type Read<B> = fn(&str, bool) -> (ReplyFacts, B);

/// A caller awaiting a reply: how it reads one, and what the call's accounting read for it.
struct Awaiting<B> {
    read: Read<B>,
    found: Mutex<Option<(Arc<ReplyFacts>, B)>>,
}

impl<B> Awaiting<B> {
    fn reading(&self, raw: &str, succeeded: bool) -> (Arc<ReplyFacts>, B) {
        let (facts, body) = (self.read)(raw, succeeded);
        (Arc::new(facts), body)
    }
}

trait Reader: Send + Sync {
    fn read(&self, raw: &str, succeeded: bool) -> Arc<ReplyFacts>;
}

impl<B: Send> Reader for Awaiting<B> {
    fn read(&self, raw: &str, succeeded: bool) -> Arc<ReplyFacts> {
        let reading = self.reading(raw, succeeded);
        let facts = Arc::clone(&reading.0);
        *self.found.lock().unwrap_or_else(PoisonError::into_inner) = Some(reading);
        facts
    }
}

tokio::task_local! {
    static AWAITING: Arc<dyn Reader>;
}

/// The reply as the caller awaiting it reads it, or by `otherwise` where none does.
pub(crate) fn for_accounting(raw: &str, succeeded: bool, otherwise: fn(&str, bool) -> ReplyFacts) -> Arc<ReplyFacts> {
    AWAITING.try_with(|caller| caller.read(raw, succeeded)).unwrap_or_else(|_| Arc::new(otherwise(raw, succeeded)))
}

/// Runs one `gh api` call and reads its reply by `read`, unless the call's accounting has.
pub(crate) async fn awaited<B: Send + 'static>(
    read: Read<B>,
    call: impl Future<Output = Result<CommandOutput, String>>,
) -> Result<(CommandOutput, Arc<ReplyFacts>, B), String> {
    let caller = Arc::new(Awaiting { read, found: Mutex::default() });
    let output = AWAITING.scope(caller.clone(), call).await?;
    let found = caller.found.lock().unwrap_or_else(PoisonError::into_inner).take();
    let (facts, body) = found.unwrap_or_else(|| caller.reading(&output.stdout, output.success()));
    Ok((output, facts, body))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use flotilla_provider_runtime::{run_output, CommandRunner};
    use flotilla_replay_testkit::testing::MockRunner;

    use super::*;
    use crate::forge_budget::{BudgetedRunner, ForgeBudgets};

    #[test]
    fn a_body_keeps_its_text_and_loses_its_headers() {
        for (raw, body) in [
            ("HTTP/2 200 OK\r\nA: b\r\n\r\n [1]\n", "[1]"),
            ("HTTP/2 200 OK\nA: b\n\n[\"é\"]", "[\"é\"]"),
            ("HTTP/2 304 Not Modified\r\n\r\n", ""),
            ("HTTP/2 304 Not Modified", ""),
            ("", ""),
        ] {
            assert_eq!(into_body(raw.to_owned()), body, "{raw:?}");
        }
    }

    // Behaviour: a call through an accounting runner is read once, and through any other by its caller.
    #[tokio::test]
    async fn a_reply_is_read_once_whether_or_not_the_runner_accounts_for_it() {
        thread_local!(static READINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });
        let read: Read<usize> = |raw, _| {
            READINGS.set(READINGS.get() + 1);
            let (facts, body) = ReplyFacts::graphql::<RateLimitOnly>(raw, clock::now());
            (facts, body.expect("JSON").errors().len())
        };
        let reply = "HTTP/2 200 OK\r\nX-RateLimit-Remaining: 9\r\n\r\n{\"data\":{\"rateLimit\":{\"cost\":3}},\"errors\":[{}]}";
        for accounted in [true, false] {
            READINGS.set(0);
            let budgets = ForgeBudgets::default();
            let gh: Arc<dyn CommandRunner> = Arc::new(MockRunner::new(vec![Ok(reply.into())]));
            let runner = if accounted { Arc::new(BudgetedRunner { inner: gh, budgets: budgets.clone() }) } else { gh };
            let call = async { run_output!(runner, "gh", &["api", "graphql"], Path::new("/")) };
            let (_, facts, errors) = awaited(read, call).await.expect("reply");
            assert_eq!((facts.status, facts.cost, facts.header("x-ratelimit-remaining"), errors), (200, Some(3), Some("9"), 1));
            assert_eq!(READINGS.get(), 1, "accounted: {accounted}");
            let rows = budgets.rows("host").iter().map(|row| (row.reported_cost, row.remaining)).collect::<Vec<_>>();
            assert_eq!(rows, if accounted { vec![(3, Some(9))] } else { vec![] });
        }
    }
}
