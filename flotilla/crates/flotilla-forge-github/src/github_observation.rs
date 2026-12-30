use std::{future::Future, sync::Arc, time::Instant};

use flotilla_provider_runtime::{CommandOutput, ObservationError};
use flotilla_resources::clock;

use crate::reply::{awaited, GraphqlBody, GraphqlData, ReplyFacts};

/// A query's reply: what it says of the call, and the data `T` it was asked for.
#[derive(bon::Builder)]
pub struct ParsedObservationResponse<T> {
    pub facts: Arc<ReplyFacts>,
    pub success: bool,
    pub stderr: String,
    pub body: Result<GraphqlBody<T>, serde_json::Error>,
}
impl<T: GraphqlData> ParsedObservationResponse<T> {
    /// The reply to `call`, a `gh api graphql --include`.
    pub async fn read(call: impl Future<Output = Result<CommandOutput, String>>) -> Result<Self, String> {
        let (output, facts, body) = awaited(|raw, _| ReplyFacts::graphql(raw, clock::now()), call).await?;
        Ok(Self::builder().facts(facts).success(output.success()).stderr(output.stderr).body(body).build())
    }
    pub fn into_body(self) -> Result<GraphqlBody<T>, ObservationError> {
        self.body.map_err(|error| format!("decode GitHub GraphQL observation: {error}").into())
    }
}

#[derive(Clone, Copy)]
pub enum QueryShape {
    BoundBatch,
    HistoryComments,
    HistoryReviews,
    HistoryThreads,
    HistoryThreadComments,
    HistoryChecks,
}
impl QueryShape {
    fn as_str(self) -> &'static str {
        match self {
            Self::BoundBatch => "bound-batch",
            Self::HistoryComments => "history-comments",
            Self::HistoryReviews => "history-reviews",
            Self::HistoryThreads => "history-threads",
            Self::HistoryThreadComments => "history-thread-comments",
            Self::HistoryChecks => "history-checks",
        }
    }
    fn is_history(self) -> bool {
        !matches!(self, Self::BoundBatch)
    }
}

/// One repository observation, including all history follow-ups. Logs contain
/// budget headers and forge errors, never credentials, query text, or PR bodies.
#[derive(bon::Builder)]
pub struct ObservationTelemetry<'a> {
    scope: &'a str,
    subjects: usize,
    #[builder(default = Instant::now())]
    started: Instant,
    #[builder(default)]
    calls: usize,
    #[builder(default)]
    history_calls: usize,
    #[builder(default)]
    cost: u64,
    #[builder(default)]
    unknown_cost_calls: usize,
}

impl<'a> ObservationTelemetry<'a> {
    pub fn new(scope: &'a str, subjects: usize) -> Self {
        Self::builder().scope(scope).subjects(subjects).build()
    }

    pub fn call(&mut self, shape: QueryShape, subjects: usize) -> ObservationCall<'_, 'a> {
        ObservationCall { telemetry: self, pending: Some((shape, subjects, Instant::now())) }
    }

    pub fn record<T>(
        &mut self,
        shape: QueryShape,
        subjects: usize,
        parsed: Option<&ParsedObservationResponse<T>>,
        elapsed: std::time::Duration,
    ) {
        self.calls += 1;
        self.history_calls += usize::from(shape.is_history());
        let facts = parsed.map(|parsed| &*parsed.facts);
        let header = |name| facts.and_then(|facts| facts.header(name));
        let cost = facts.and_then(|facts| facts.cost);
        if let Some(cost) = cost {
            self.cost += cost;
        } else {
            self.unknown_cost_calls += 1;
        }
        let errors = parsed.and_then(|parsed| parsed.body.as_ref().ok()).map_or(&[][..], GraphqlBody::errors);
        let error_types = errors.iter().filter_map(|error| error["type"].as_str()).collect::<Vec<_>>();
        let error_messages = errors.iter().filter_map(|error| error["message"].as_str()).collect::<Vec<_>>();
        let limit = facts.and_then(|facts| facts.limit.as_ref());
        tracing::info!(
            observer = "change request", scope = %self.scope, query_shape = shape.as_str(), subject_count = subjects,
            status = ?facts.map(|facts| facts.status).filter(|status| *status != 0), transport_failure = parsed.is_none(),
            x_ratelimit_limit = ?header("x-ratelimit-limit"),
            x_ratelimit_remaining = ?header("x-ratelimit-remaining"),
            x_ratelimit_used = ?header("x-ratelimit-used"),
            x_ratelimit_reset = ?header("x-ratelimit-reset"),
            x_ratelimit_resource = ?header("x-ratelimit-resource"),
            retry_after = ?header("retry-after"),
            graphql_error_types = ?error_types, graphql_error_messages = ?error_messages,
            rest_error_message = ?facts.and_then(|facts| facts.message.as_deref()),
            rate_limit_kind = ?limit.as_ref().map(|limit| limit.kind.as_str()),
            response_class = if let Some(limit) = &limit { limit.kind.as_str() } else if parsed.is_none() || parsed.is_some_and(|parsed| !parsed.success || parsed.facts.status >= 400 || parsed.body.is_err()) || !errors.is_empty() { "other-error" } else { "success" },
            retry_source = ?limit.as_ref().map(|limit| limit.retry_source.as_str()),
            retry_at = ?limit.as_ref().and_then(|limit| limit.retry_at),
            cost = ?cost, elapsed_ms = elapsed.as_millis() as u64,
            "GitHub change request observation call"
        );
    }
}

/// Dropping an in-flight query records unknown cost before its cycle aggregate.
pub struct ObservationCall<'call, 'scope> {
    telemetry: &'call mut ObservationTelemetry<'scope>,
    pending: Option<(QueryShape, usize, Instant)>,
}
impl ObservationCall<'_, '_> {
    pub fn finish<T>(mut self, parsed: Option<&ParsedObservationResponse<T>>) {
        if let Some((shape, subjects, started)) = self.pending.take() {
            self.telemetry.record(shape, subjects, parsed, started.elapsed());
        }
    }
}
impl Drop for ObservationCall<'_, '_> {
    fn drop(&mut self) {
        if let Some((shape, subjects, started)) = self.pending.take() {
            self.telemetry.record::<()>(shape, subjects, None, started.elapsed());
        }
    }
}

impl Drop for ObservationTelemetry<'_> {
    fn drop(&mut self) {
        tracing::info!(
            observer = "change request", scope = %self.scope, subject_count = self.subjects,
            calls = self.calls, history_calls = self.history_calls,
            cost = self.cost, unknown_cost_calls = self.unknown_cost_calls,
            elapsed_ms = self.started.elapsed().as_millis() as u64,
            "GitHub change request observation cycle"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::reply::RateLimitOnly;

    fn parsed(stdout: &str, stderr: &str, exit_code: i32) -> ParsedObservationResponse<RateLimitOnly> {
        let (facts, body) = ReplyFacts::graphql(stdout, clock::now());
        ParsedObservationResponse::builder().facts(facts.into()).success(exit_code == 0).stderr(stderr.into()).body(body).build()
    }

    fn record(
        telemetry: &mut ObservationTelemetry<'_>,
        shape: QueryShape,
        subjects: usize,
        raw: Option<&str>,
        elapsed: std::time::Duration,
    ) {
        let parsed = raw.map(|stdout| parsed(stdout, "", 0));
        telemetry.record(shape, subjects, parsed.as_ref(), elapsed);
    }

    #[derive(Clone)]
    struct LogWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("logs").extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    // #2499: operators can account for the whole cycle, including failed and
    // unknown-cost calls, without logging authentication headers or PR bodies.
    // Constant enum mapping: exhaust all five shapes, including malformed/transport failures.
    #[test]
    fn call_and_cycle_logs_account_for_cost_without_credentials_or_content() {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let writer = LogWriter(logs.clone());
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut telemetry = ObservationTelemetry::new("team/one", 6);
            record(&mut telemetry, QueryShape::BoundBatch, 6, Some("HTTP/2 200 OK\r\nAuthorization: Bearer secret-token\r\nX-RateLimit-Limit: 5000\r\nX-RateLimit-Remaining: 4989\r\nX-RateLimit-Used: 11\r\nX-RateLimit-Reset: 1893456000\r\nX-RateLimit-Resource: graphql\r\n\r\n{\"data\":{\"rateLimit\":{\"cost\":2},\"body\":\"private-review-body\"}}"), std::time::Duration::ZERO);
            record(&mut telemetry, QueryShape::HistoryComments, 1, Some("HTTP/2 200 OK\r\nX-RateLimit-Remaining: 4989\r\nRetry-After: 30\r\n\r\n{\"errors\":[{\"type\":\"RATE_LIMITED\",\"message\":\"secondary rate limit\"}]}"), std::time::Duration::ZERO);
            record(&mut telemetry, QueryShape::HistoryReviews, 1, None, std::time::Duration::ZERO);
            record(
                &mut telemetry,
                QueryShape::HistoryThreads,
                1,
                Some("HTTP/2 200 OK\r\n\r\n{\"data\":{\"rateLimit\":{\"cost\":3}}}"),
                std::time::Duration::ZERO,
            );
            record(
                &mut telemetry,
                QueryShape::HistoryThreadComments,
                1,
                Some("HTTP/2 502 Bad Gateway\r\nRetry-After: 5\r\n\r\nnot JSON"),
                std::time::Duration::ZERO,
            );
            // A failed subprocess can still return valid JSON with measured cost.
            // It must remain an error event, and stderr is not telemetry content.
            let failed =
                parsed("HTTP/2 200 OK\r\nX-RateLimit-Used: 99\r\n\r\n{\"data\":{\"rateLimit\":{\"cost\":1}}}", "private-stderr", 1);
            telemetry.record(QueryShape::BoundBatch, 0, Some(&failed), std::time::Duration::ZERO);
        });
        let text = String::from_utf8(logs.lock().expect("logs").clone()).expect("utf8");
        assert_eq!(text.lines().count(), 7, "six calls and one aggregate: {text}");
        for field in [
            "status=Some(200)",
            "x_ratelimit_limit=Some(\"5000\")",
            "x_ratelimit_remaining=Some(\"4989\")",
            "x_ratelimit_used=Some(\"11\")",
            "x_ratelimit_reset=Some(\"1893456000\")",
            "x_ratelimit_resource=Some(\"graphql\")",
            "retry_after=Some(\"30\")",
            "graphql_error_types=[\"RATE_LIMITED\"]",
            "graphql_error_messages=[\"secondary rate limit\"]",
            "rate_limit_kind=Some(\"secondary\")",
            "retry_source=Some(\"retry-after\")",
            "transport_failure=true",
            "subject_count=6",
            "calls=6",
            "history_calls=4",
            "cost=6",
            "unknown_cost_calls=3",
        ] {
            assert!(text.contains(field), "missing {field}: {text}");
        }
        let cycle = text.lines().find(|line| line.contains("observation cycle")).expect("cycle event");
        for field in ["calls=6", "history_calls=4", "cost=6", "unknown_cost_calls=3"] {
            assert!(cycle.contains(field), "wrong aggregate {field}: {cycle}");
        }
        for shape in ["bound-batch", "history-comments", "history-reviews", "history-threads", "history-thread-comments"] {
            assert_eq!(
                text.lines().filter(|line| line.contains(&format!("query_shape=\"{shape}\" "))).count(),
                if shape == "bound-batch" { 2 } else { 1 },
                "shape: {shape}"
            );
        }
        let malformed = text.lines().find(|line| line.contains("status=Some(502)")).expect("malformed response event");
        assert!(malformed.contains("response_class=\"other-error\"") && malformed.contains("retry_after=Some(\"5\")"), "{malformed}");
        let failed = text.lines().find(|line| line.contains("cost=Some(1)")).expect("failed process event retains cost");
        assert!(
            failed.contains("response_class=\"other-error\"")
                && failed.contains("transport_failure=false")
                && failed.contains("x_ratelimit_used=Some(\"99\")"),
            "{failed}"
        );
        assert!(!text.contains("private-stderr"), "stderr must not be added to telemetry");
        let transport = text.lines().find(|line| line.contains("transport_failure=true")).expect("transport failure event");
        assert!(transport.contains("status=None"), "a failed transport has no HTTP response status: {transport}");
        assert!(!text.contains("secret-token") && !text.contains("private-review-body"), "logs must omit credentials and review content");
    }
    // A cancelled query may have spent points without returning headers/cost.
    // Its call and cycle must report one attempt with unknown cost, not zero.
    #[test]
    fn cancelled_call_is_visible_with_unknown_cost() {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let writer = LogWriter(logs.clone());
        let subscriber = tracing_subscriber::fmt().without_time().with_ansi(false).with_writer(move || writer.clone()).finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut telemetry = ObservationTelemetry::new("team/repo", 20);
            let call = telemetry.call(QueryShape::BoundBatch, 20);
            drop(call);
        });
        let text = String::from_utf8(logs.lock().expect("logs").clone()).expect("utf8");
        assert_eq!(text.lines().count(), 2);
        for field in ["status=None", "cost=None", "calls=1", "unknown_cost_calls=1", "history_calls=0"] {
            assert!(text.contains(field), "missing {field}: {text}");
        }
    }
}
