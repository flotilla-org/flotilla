//! Usage windows a running crew reports (#5045), recorded against its account. The account is
//! named by the managed credential the crew's role is bound to, never by a credential value or an
//! email: a reading from a session with no open binding for its harness names no account, so it
//! is not recorded.

use std::{collections::BTreeMap, sync::Arc};

use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::UsageWindowReport;
use tracing::debug;

/// The credential AgentSession `session`'s role is bound to for `item`, the harness adapter that
/// declares the access (`claude-code`), if an open binding names one.
pub(crate) async fn bound_credential(
    daemon: &InProcessDaemon,
    namespace: &str,
    session: &str,
    item: &str,
) -> Result<Option<String>, String> {
    let sessions = Arc::clone(daemon.message_primitives().sessions());
    let name = session.to_owned();
    // A store read: off the async workers.
    let record = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || sessions.get(&name)))
        .await
        .map_err(|error| error.to_string())??;
    let Some(record) = record else { return Ok(None) };
    let spec = record.spec();
    let (Some(convoy), Some(role)) = (spec.convoy.as_ref(), spec.role.as_ref()) else { return Ok(None) };
    let declarations = daemon.discovery_runtime().account_declarations();
    let Some(access) = declarations.access(item) else { return Ok(None) };
    // As its launch reads it: a binding is its convoy's home's, which need not be this host (#5188).
    let binding = daemon.account_records().requester_binding(namespace, convoy.name.as_ref(), role.as_ref(), access).await?;
    Ok(binding.filter(|binding| binding.spec.state.value.is_open()).map(|binding| binding.spec.credential.0.to_string()))
}

/// Records what AgentSession `session`, running `item`, reported, against the credential its
/// role is bound to; drops it when no binding names one.
pub(crate) async fn record_session_usage(
    daemon: &InProcessDaemon,
    namespace: &str,
    session: &str,
    item: &str,
    usage: &[UsageWindowReport],
) -> Result<(), String> {
    if usage.is_empty() {
        return Ok(());
    }
    match bound_credential(daemon, namespace, session, item).await? {
        Some(credential) => daemon.account_usage().record(&credential, usage, flotilla_resources::clock::now()),
        None => debug!(%session, %item, "usage reported by a session with no bound credential; not recorded"),
    }
    Ok(())
}

/// [`record_session_usage`] for the crew in terminal session `session_name`, whose item is the
/// adapter its launch runs, a harness may report over another's hooks, or `item`, the hook's own
/// harness, when its launch recorded none.
pub(crate) async fn record_terminal_usage(
    daemon: &InProcessDaemon,
    namespace: &str,
    session_name: &str,
    item: Option<&str>,
    usage: &[UsageWindowReport],
) -> Result<(), String> {
    let launch = crate::agent_attention::current_launch(daemon.lifecycle_reads(), session_name).await?;
    let Some(launch) = launch.as_ref() else { return Ok(()) };
    let item = launch.agent().map(|agent| agent.adapter.as_str()).or(item);
    let Some((session, item)) = launch.crew_id().zip(item) else { return Ok(()) };
    record_session_usage(daemon, namespace, session, item, usage).await
}

/// How long a draw waits for the metrics query before it goes ahead without it (#5046).
pub(crate) const QUERY_BOUND: std::time::Duration = std::time::Duration::from_secs(2);
/// How long one query's answer serves later draws of the same accounts.
pub(crate) const QUERY_CACHE_FOR: std::time::Duration = std::time::Duration::from_secs(30);
/// How far back the query looks: the longest usage window a vendor reports, a week.
const LOOKBACK: &str = "7d";

/// The series a reading is joined from, each looked up by its labels less the host-wide ones.
const USED: &str = "flotilla_account_usage_used_percent";
const RESETS: &str = "flotilla_account_usage_resets_at_seconds";
const OBSERVED: &str = "flotilla_account_usage_observed_at_seconds";
const LIMIT: &str = "flotilla_account_limit_resets_at_seconds";

/// The accounts' usage as a draw reads it (#5046): this host's own crews' readings always, and
/// with a configured Prometheus-compatible query URL, every host's as the metrics server holds
/// them, asked at decision time for all candidates at once, bounded by [`QUERY_BOUND`] and kept
/// for [`QUERY_CACHE_FOR`]. When the query cannot be answered the draw goes ahead on this host's
/// own readings, saying why.
pub(crate) struct FleetUsage {
    local: Arc<flotilla_resources::account_usage::AccountUsage>,
    query: Option<MetricsQuery>,
}

impl FleetUsage {
    pub(crate) fn new(
        local: Arc<flotilla_resources::account_usage::AccountUsage>,
        query_url: Option<&str>,
        http: Arc<dyn flotilla_provider_runtime::HttpClient>,
    ) -> Result<Self, String> {
        let query = query_url
            .map(|url| {
                let url = url::Url::parse(url).map_err(|error| format!("[admission] usage_query_url: {error}"))?;
                Ok::<_, String>(MetricsQuery { url, http, cache: tokio::sync::Mutex::new(None) })
            })
            .transpose()?;
        Ok(Self { local, query })
    }
}

#[async_trait::async_trait]
impl flotilla_resources::account_usage::UsageReadings for FleetUsage {
    async fn readings(&self, credentials: &[String]) -> flotilla_resources::account_usage::Readings {
        let mut readings =
            flotilla_resources::account_usage::Readings { windows: self.local.window_readings(credentials), ..Default::default() };
        if let Some(query) = &self.query {
            match query.read(credentials).await {
                Ok(fleet) => {
                    readings.windows.extend(fleet.windows);
                    readings.limits = fleet.limits;
                }
                Err(error) => {
                    debug!(%error, "account usage readings unavailable; drawing on this host's own");
                    readings.unavailable = Some(error);
                }
            }
        }
        readings
    }
}

/// An instant query's samples, each its labels and value.
type Samples = Vec<(BTreeMap<String, String>, f64)>;

/// What one answer of the query held, kept for later draws.
type Cached = (tokio::time::Instant, Vec<String>, Result<flotilla_resources::account_usage::Readings, String>);

struct MetricsQuery {
    /// The query endpoint, such as `https://metrics.example/api/v1/query`.
    url: url::Url,
    http: Arc<dyn flotilla_provider_runtime::HttpClient>,
    cache: tokio::sync::Mutex<Option<Cached>>,
}

impl MetricsQuery {
    /// The readings and limits of `credentials`, from the cache while it is fresh for the same
    /// accounts, else asked again within [`QUERY_BOUND`]. A failure is kept as long as an answer,
    /// so a metrics server that is down costs a draw the bound once per [`QUERY_CACHE_FOR`].
    async fn read(&self, credentials: &[String]) -> Result<flotilla_resources::account_usage::Readings, String> {
        let mut cache = self.cache.lock().await;
        let mut wanted = credentials.to_vec();
        wanted.sort();
        if let Some((at, held, answer)) = cache.as_ref() {
            if *held == wanted && at.elapsed() < QUERY_CACHE_FOR {
                return answer.clone();
            }
        }
        let answer = match tokio::time::timeout(QUERY_BOUND, self.ask(&wanted)).await {
            Ok(answer) => answer,
            Err(_) => Err(format!("the metrics query did not answer within {}s", QUERY_BOUND.as_secs())),
        };
        *cache = Some((tokio::time::Instant::now(), wanted, answer.clone()));
        answer
    }

    async fn ask(&self, credentials: &[String]) -> Result<flotilla_resources::account_usage::Readings, String> {
        let selector = credential_selector(credentials);
        let series = [USED, RESETS, OBSERVED, LIMIT].map(|name| self.instant(format!("last_over_time({name}{selector}[{LOOKBACK}])")));
        let [used, resets, observed, limits] = futures::future::join_all(series).await.try_into().expect("four queries");
        let (used, resets, observed, limits) = (used?, resets?, observed?, limits?);
        Ok(join_series(used, resets, observed, limits))
    }

    /// One instant query's samples, each as its labels and value.
    async fn instant(&self, query: String) -> Result<Samples, String> {
        let mut url = self.url.clone();
        url.query_pairs_mut().append_pair("query", &query);
        let request = reqwest::Request::new(reqwest::Method::GET, url);
        let label = flotilla_provider_runtime::ChannelLabel::Http("account-usage-query".into());
        let response = self.http.execute(request, &label).await.map_err(|error| format!("the metrics query failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("the metrics query answered {}", response.status()));
        }
        parse_vector(response.body())
    }
}

/// `{credential=~"…"}` naming exactly `credentials`, each escaped for a PromQL regex in a string.
fn credential_selector(credentials: &[String]) -> String {
    let names: Vec<String> =
        credentials
            .iter()
            .map(|name| {
                name.chars()
                    .map(|character| {
                        if character.is_ascii_alphanumeric() || character == '-' {
                            character.to_string()
                        } else {
                            format!("\\\\{character}")
                        }
                    })
                    .collect()
            })
            .collect();
    format!("{{credential=~\"{}\"}}", names.join("|"))
}

/// A Prometheus instant query's vector: `{"status":"success","data":{"resultType":"vector",
/// "result":[{"metric":{…},"value":[t,"v"]}]}}`.
fn parse_vector(body: &[u8]) -> Result<Samples, String> {
    let answer: serde_json::Value = serde_json::from_slice(body).map_err(|error| format!("the metrics query answered no JSON: {error}"))?;
    if answer.get("status").and_then(serde_json::Value::as_str) != Some("success") {
        return Err("the metrics query did not succeed".to_owned());
    }
    let result = answer.pointer("/data/result").and_then(serde_json::Value::as_array).ok_or("the metrics query answered no vector")?;
    Ok(result
        .iter()
        .filter_map(|sample| {
            let metric = sample.get("metric")?.as_object()?;
            let labels = metric
                .iter()
                .filter(|(name, _)| name.as_str() != "__name__")
                .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                .collect();
            let value = sample.get("value")?.get(1)?.as_str()?.parse::<f64>().ok()?;
            Some((labels, value))
        })
        .collect())
}

/// The readings and limits the series hold: each used-percent sample is one window's reading,
/// joined by its labels with its reset and when its host received it.
fn join_series(used: Samples, resets: Samples, observed: Samples, limits: Samples) -> flotilla_resources::account_usage::Readings {
    use chrono::DateTime;
    let resets: BTreeMap<_, _> = resets.into_iter().collect();
    let observed: BTreeMap<_, _> = observed.into_iter().collect();
    let windows = used
        .into_iter()
        .filter_map(|(labels, used_percent)| {
            let observed_at = DateTime::from_timestamp(*observed.get(&labels)? as i64, 0)?;
            Some(flotilla_resources::account_usage::WindowReading {
                credential: labels.get("credential")?.clone(),
                host: labels.get("host").cloned(),
                source: labels.get("source")?.clone(),
                limit: labels.get("limit").cloned(),
                window: labels.get("window")?.clone(),
                window_minutes: labels.get("window_minutes").and_then(|minutes| minutes.parse().ok()),
                model: labels.get("model").cloned(),
                used_percent,
                resets_at: resets.get(&labels).and_then(|at| DateTime::from_timestamp(*at as i64, 0)),
                observed_at,
            })
        })
        .collect();
    let mut by_credential = BTreeMap::new();
    for (labels, resets_at) in limits {
        let (Some(credential), Some(at)) = (labels.get("credential"), DateTime::from_timestamp(resets_at as i64, 0)) else { continue };
        let held = by_credential.entry(credential.clone()).or_insert(at);
        *held = (*held).max(at);
    }
    flotilla_resources::account_usage::Readings { windows, limits: by_credential, unavailable: None }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use flotilla_provider_runtime::{ChannelLabel, HttpClient};
    use flotilla_resources::account_usage::{AccountUsage, UsageReadings};

    use super::*;

    /// A stand-in for the metrics server's query endpoint: it answers each instant query with the
    /// series it holds of that query's metric, or never answers while `silent`.
    #[derive(Default)]
    struct Metrics {
        /// Metric name → samples, each its labels and value.
        series: Mutex<BTreeMap<String, Vec<(serde_json::Value, f64)>>>,
        silent: std::sync::atomic::AtomicBool,
        asked: Mutex<Vec<String>>,
    }

    impl Metrics {
        fn hold(&self, name: &str, labels: serde_json::Value, value: f64) {
            self.series.lock().expect("series").entry(name.to_owned()).or_default().push((labels, value));
        }
    }

    #[async_trait::async_trait]
    impl HttpClient for Metrics {
        async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            if self.silent.load(std::sync::atomic::Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            assert_eq!((request.method().as_str(), request.url().path()), ("GET", "/api/v1/query"));
            let query = request.url().query_pairs().find(|(name, _)| name == "query").map(|(_, query)| query.into_owned()).expect("query");
            self.asked.lock().expect("asked").push(query.clone());
            let name = query.strip_prefix("last_over_time(").and_then(|rest| rest.split('{').next()).expect("a metric").to_owned();
            let result: Vec<serde_json::Value> = self
                .series
                .lock()
                .expect("series")
                .get(&name)
                .into_iter()
                .flatten()
                .map(|(labels, value)| serde_json::json!({"metric": labels, "value": [1_900_000_000, value.to_string()]}))
                .collect();
            let body = serde_json::json!({"status": "success", "data": {"resultType": "vector", "result": result}});
            Ok(http::Response::builder().status(200).body(bytes::Bytes::from(body.to_string())).expect("response"))
        }
    }

    fn fleet(local: Arc<AccountUsage>, metrics: &Arc<Metrics>) -> FleetUsage {
        FleetUsage::new(local, Some("https://metrics.test/api/v1/query"), Arc::clone(metrics) as Arc<dyn HttpClient>).expect("usage")
    }

    fn credentials() -> Vec<String> {
        vec!["claude-a".into(), "claude-b.x".into()]
    }

    // Behaviour (#5046): a reading another host published, and a limit another host's crew
    // reported, are read through the metrics alone, joined by their labels with the host that
    // received them; the query names exactly the candidates, escaped. This host's own readings are
    // read beside them. A host that restarted (its own readings gone) reads its earlier reading
    // back from the metrics, which looked back over the longest window.
    #[tokio::test(start_paused = true)]
    async fn readings_and_limits_published_by_any_host_are_read_through_the_metrics() {
        let metrics = Arc::new(Metrics::default());
        let labels = serde_json::json!({"__name__": "x", "host": "b5", "credential": "claude-a", "source": "claude-code-status-line", "window": "seven_day", "job": "flotillad"});
        metrics.hold(USED, labels.clone(), 42.0);
        metrics.hold(RESETS, labels.clone(), 1_900_100_000.0);
        metrics.hold(OBSERVED, labels, 1_899_999_000.0);
        metrics.hold(LIMIT, serde_json::json!({"host": "b3", "credential": "claude-b.x"}), 1_900_050_000.0);
        let local = Arc::new(AccountUsage::default());
        let report = flotilla_protocol::UsageWindowReport {
            source: "claude-code-status-line".into(),
            window: "five_hour".into(),
            limit: None,
            window_minutes: None,
            model: None,
            used_percent: 7.into(),
            resets_at: None,
        };
        local.record("claude-a", &[report], chrono::DateTime::from_timestamp(1_900_000_000, 0).expect("time"));

        let readings = fleet(Arc::clone(&local), &metrics).readings(&credentials()).await;
        assert_eq!(readings.unavailable, None);
        assert_eq!(readings.windows.len(), 2, "{readings:?}");
        let published = readings.windows.iter().find(|reading| reading.host.as_deref() == Some("b5")).expect("b5's reading");
        assert_eq!((published.window.as_str(), published.used_percent), ("seven_day", 42.0));
        assert_eq!(published.resets_at.map(|at| at.timestamp()), Some(1_900_100_000));
        assert_eq!(published.observed_at.timestamp(), 1_899_999_000);
        assert!(readings.windows.iter().any(|reading| reading.host.is_none() && reading.window == "five_hour"), "the host's own");
        assert_eq!(readings.limits.get("claude-b.x").map(|at| at.timestamp()), Some(1_900_050_000));
        let asked = metrics.asked.lock().expect("asked").clone();
        assert_eq!(asked.len(), 4);
        assert!(asked.iter().all(|query| query.ends_with(r#"{credential=~"claude-a|claude-b\\.x"}[7d])"#)), "{asked:?}");

        // Restarted: nothing of its own, the earlier reading read back.
        let restarted = fleet(Arc::new(AccountUsage::default()), &metrics).readings(&credentials()).await;
        assert!(restarted.windows.iter().any(|reading| reading.host.as_deref() == Some("b5")), "{restarted:?}");
    }

    // Behaviour (#5046): with the endpoint not answering, the readings come back within the bound,
    // saying they were unavailable, with this host's own; the failure is kept for the cache's time,
    // so the next draw does not wait again, and asked afresh after it.
    #[tokio::test(start_paused = true)]
    async fn an_unreachable_endpoint_answers_within_the_bound_with_the_hosts_own() {
        let metrics = Arc::new(Metrics::default());
        metrics.silent.store(true, std::sync::atomic::Ordering::SeqCst);
        let local = Arc::new(AccountUsage::default());
        let report = flotilla_protocol::UsageWindowReport {
            source: "claude-code-status-line".into(),
            window: "seven_day".into(),
            limit: None,
            window_minutes: None,
            model: None,
            used_percent: 7.into(),
            resets_at: None,
        };
        local.record("claude-a", &[report], chrono::Utc::now());
        let usage = fleet(local, &metrics);
        let started = tokio::time::Instant::now();
        let readings = usage.readings(&credentials()).await;
        assert!(started.elapsed() <= QUERY_BOUND + std::time::Duration::from_millis(1), "{:?}", started.elapsed());
        assert_eq!(readings.unavailable.as_deref(), Some("the metrics query did not answer within 2s"));
        assert_eq!(readings.windows.len(), 1, "the host's own readings stand");

        let again = tokio::time::Instant::now();
        assert!(usage.readings(&credentials()).await.unavailable.is_some());
        assert_eq!(again.elapsed(), std::time::Duration::ZERO, "the failure is kept: no second wait");

        metrics.silent.store(false, std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(QUERY_CACHE_FOR).await;
        assert_eq!(usage.readings(&credentials()).await.unavailable, None, "asked afresh once the cache is stale");
    }
}
