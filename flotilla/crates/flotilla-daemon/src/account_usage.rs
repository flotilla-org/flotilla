//! Usage windows a running crew reports (#5045), recorded against its account. The account is
//! named by the managed credential the crew's role is bound to, never by a credential value or an
//! email: a reading from a session with no open binding for its harness names no account, so it
//! is not recorded.

use std::{collections::BTreeMap, path::Path, sync::Arc};

use flotilla_config::AdmissionConfig;
use flotilla_core::in_process::InProcessDaemon;
use flotilla_protocol::UsageWindowReport;
use tracing::{debug, info, warn};

use crate::token_file::TokenFile;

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

/// The metrics a reading is joined from, by their labels less the metric's name.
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
        config: &AdmissionConfig,
        config_dir: &Path,
        http: Arc<dyn flotilla_provider_runtime::HttpClient>,
    ) -> Result<Self, String> {
        let query = config
            .usage_query_url
            .as_deref()
            .map(|url| {
                let url = url::Url::parse(url).map_err(|error| format!("[admission] usage_query_url: {error}"))?;
                let token_file = config.usage_query_token_file.as_deref().map(|file| TokenFile::new(config_dir, file));
                Ok::<_, String>(MetricsQuery { url, token_file, http, cache: tokio::sync::Mutex::new(None) })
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
                Err(error) => readings.unavailable = Some(error),
            }
        }
        readings
    }
}

/// An instant query's samples, each its labels, `__name__` among them, and value.
type Samples = Vec<(BTreeMap<String, String>, f64)>;

/// What one answer of the query held, kept for later draws.
type Cached = (tokio::time::Instant, Vec<String>, Result<flotilla_resources::account_usage::Readings, String>);

struct MetricsQuery {
    /// The query endpoint, such as `https://metrics.example/api/v1/query`.
    url: url::Url,
    token_file: Option<TokenFile>,
    http: Arc<dyn flotilla_provider_runtime::HttpClient>,
    cache: tokio::sync::Mutex<Option<Cached>>,
}

impl MetricsQuery {
    /// The readings and limits of `credentials`, from the cache while it is fresh for the same
    /// accounts, else asked again within [`QUERY_BOUND`]. A failure is kept as long as an answer,
    /// so a metrics server that is down costs a draw the bound once per [`QUERY_CACHE_FOR`], and
    /// tells the next answer whether it starts or ends the readings being unavailable.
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
        let was_unavailable = matches!(cache.as_ref(), Some((_, _, Err(_))));
        match &answer {
            Err(error) if !was_unavailable => warn!(%error, "account usage readings unavailable; drawing on this host's own"),
            Ok(_) if was_unavailable => info!("account usage readings are back"),
            _ => {}
        }
        *cache = Some((tokio::time::Instant::now(), wanted, answer.clone()));
        answer
    }

    /// One query for every series of `credentials`. The server may answer another: see [`join_series`].
    async fn ask(&self, credentials: &[String]) -> Result<flotilla_resources::account_usage::Readings, String> {
        let names = [USED, RESETS, OBSERVED, LIMIT].join("|");
        let query = format!("last_over_time({{__name__=~\"{names}\",credential=~\"{}\"}}[{LOOKBACK}])", credential_pattern(credentials));
        let mut url = self.url.clone();
        url.query_pairs_mut().append_pair("query", &query);
        let mut request = reqwest::Request::new(reqwest::Method::GET, url);
        if let Some(token_file) = &self.token_file {
            request.headers_mut().insert(reqwest::header::AUTHORIZATION, token_file.authorization().await?);
        }
        let label = flotilla_provider_runtime::ChannelLabel::Http("account-usage-query".into());
        let response = self.http.execute(request, &label).await.map_err(|error| format!("the metrics query failed: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("the metrics query answered {}", response.status()));
        }
        Ok(join_series(parse_vector(response.body())?, credentials))
    }
}

/// A PromQL regex matching exactly `credentials`, escaped as it stands in a string.
fn credential_pattern(credentials: &[String]) -> String {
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
    names.join("|")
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
            let labels = metric.iter().filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned()))).collect();
            let value = sample.get("value")?.get(1)?.as_str()?.parse::<f64>().ok()?;
            Some((labels, value))
        })
        .collect())
}

/// The readings and limits `samples` hold of `credentials`: each used-percent sample is one
/// window's reading, joined by its labels with its reset and when its host received it. A sample
/// says itself which metric and account it is of, and any other is ignored: a server may hold its
/// caller to these metrics by answering one fixed query, of every account, whatever it is asked.
fn join_series(samples: Samples, credentials: &[String]) -> flotilla_resources::account_usage::Readings {
    use chrono::DateTime;
    let (mut used, mut resets, mut observed, mut limits) = (Vec::new(), BTreeMap::new(), BTreeMap::new(), Vec::new());
    for (mut labels, value) in samples {
        let Some(name) = labels.remove("__name__") else { continue };
        if !labels.get("credential").is_some_and(|credential| credentials.contains(credential)) {
            continue;
        }
        match name.as_str() {
            USED => used.push((labels, value)),
            RESETS => drop(resets.insert(labels, value)),
            OBSERVED => drop(observed.insert(labels, value)),
            LIMIT => limits.push((labels, value)),
            _ => {}
        }
    }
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
    use std::{sync::Mutex, time::Duration};

    use flotilla_provider_runtime::{ChannelLabel, HttpClient};
    use flotilla_resources::account_usage::{AccountUsage, Readings, UsageReadings};

    use super::*;

    /// How the metrics server takes a query.
    #[derive(Default)]
    enum Server {
        #[default]
        Answers,
        /// Refuses with a 401 all but this `Authorization`.
        Wants(&'static str),
        Unreachable,
        Silent,
    }

    /// The network boundary: a metrics server that ignores the query it is sent, answering every
    /// series it holds.
    #[derive(Default)]
    struct Metrics {
        series: Mutex<Vec<serde_json::Value>>,
        server: Mutex<Server>,
        /// Each request's query and `Debug` text.
        asked: Mutex<Vec<(String, String)>>,
    }

    impl Metrics {
        fn hold(&self, name: &str, mut labels: serde_json::Value, value: f64) {
            labels["__name__"] = name.into();
            self.series.lock().expect("series").push(serde_json::json!({"metric": labels, "value": [1_900_000_000, value.to_string()]}));
        }

        fn is(&self, server: Server) {
            *self.server.lock().expect("server") = server;
        }

        fn asked(&self) -> usize {
            self.asked.lock().expect("asked").len()
        }
    }

    #[async_trait::async_trait]
    impl HttpClient for Metrics {
        async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
            assert_eq!((request.method().as_str(), request.url().path()), ("GET", "/api/v1/query"));
            let query = request.url().query_pairs().find(|(name, _)| name == "query").map(|(_, query)| query.into_owned()).expect("query");
            self.asked.lock().expect("asked").push((query, format!("{request:?}")));
            let respond = |status: u16, body: String| Ok(http::Response::builder().status(status).body(body.into()).expect("response"));
            let silent = match &*self.server.lock().expect("server") {
                Server::Answers => false,
                Server::Wants(authorization) => {
                    if request.headers().get("authorization").is_none_or(|sent| sent != authorization) {
                        return respond(401, String::new());
                    }
                    false
                }
                Server::Unreachable => return Err("connection refused".to_owned()),
                Server::Silent => true,
            };
            if silent {
                std::future::pending::<()>().await;
            }
            let result = self.series.lock().expect("series").clone();
            respond(200, serde_json::json!({"status": "success", "data": {"resultType": "vector", "result": result}}).to_string())
        }
    }

    fn fleet(local: AccountUsage, metrics: &Arc<Metrics>, token_file: Option<&Path>) -> FleetUsage {
        let config = AdmissionConfig {
            usage_query_url: Some("https://metrics.test/api/v1/query".into()),
            usage_query_token_file: token_file.map(Path::to_path_buf),
            ..AdmissionConfig::default()
        };
        // The token file is named whole, so the config directory is never read.
        FleetUsage::new(Arc::new(local), &config, Path::new("/nowhere"), Arc::clone(metrics) as Arc<dyn HttpClient>).expect("usage")
    }

    fn credentials() -> Vec<String> {
        vec!["claude-a".into(), "claude-b.x".into()]
    }

    /// A host whose own crew reported 7% of `claude-a`'s five hours used.
    fn own_reading() -> AccountUsage {
        let local = AccountUsage::default();
        let report = UsageWindowReport {
            source: "claude-code-status-line".into(),
            window: "five_hour".into(),
            limit: None,
            window_minutes: None,
            model: None,
            used_percent: 7.into(),
            resets_at: None,
        };
        local.record("claude-a", &[report], chrono::DateTime::from_timestamp(1_900_000_000, 0).expect("time"));
        local
    }

    // Behaviour: a reading another host published, and a limit another host's crew
    // reported, are read through the metrics alone, beside this host's own; so a host that
    // restarted reads its earlier readings back. One query names exactly the four metrics and the
    // candidates, escaped. The server ignores it and answers every series it has: each sample is
    // read as the metric it names, and another account's, another metric's and an unnamed one are
    // left out.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_answers_every_series_gives_the_candidates_readings_alone() {
        let metrics = Arc::new(Metrics::default());
        let window = |credential: &str| serde_json::json!({"host": "b5", "credential": credential, "source": "claude-code-status-line", "window": "seven_day", "job": "flotillad"});
        let limit = |credential: &str| serde_json::json!({"host": "b3", "credential": credential});
        for (credential, used) in [("claude-a", 42.0), ("claude-unasked", 99.0)] {
            metrics.hold(OBSERVED, window(credential), 1_899_999_000.0);
            metrics.hold(LIMIT, limit(if credential == "claude-a" { "claude-b.x" } else { credential }), 1_900_050_000.0);
            metrics.hold("flotilla_account_unasked", window(credential), 13.0);
            metrics.hold(USED, window(credential), used);
            metrics.hold(RESETS, window(credential), 1_900_100_000.0);
        }
        metrics.series.lock().expect("series").push(serde_json::json!({"metric": window("claude-a"), "value": [1_900_000_000, "77"]}));

        let at = |seconds| chrono::DateTime::from_timestamp(seconds, 0).expect("time");
        let published = flotilla_resources::account_usage::WindowReading {
            credential: "claude-a".into(),
            host: Some("b5".into()),
            source: "claude-code-status-line".into(),
            limit: None,
            window: "seven_day".into(),
            window_minutes: None,
            model: None,
            used_percent: 42.0,
            resets_at: Some(at(1_900_100_000)),
            observed_at: at(1_899_999_000),
        };
        let own = own_reading().window_readings(&credentials());
        for (local, own) in [(own_reading(), own), (AccountUsage::default(), Vec::new())] {
            let expected = Readings {
                windows: own.into_iter().chain([published.clone()]).collect(),
                limits: BTreeMap::from([("claude-b.x".to_owned(), at(1_900_050_000))]),
                unavailable: None,
            };
            assert_eq!(fleet(local, &metrics, None).readings(&credentials()).await, expected);
        }
        let asked = metrics.asked.lock().expect("asked");
        let query = r#"last_over_time({__name__=~"flotilla_account_usage_used_percent|flotilla_account_usage_resets_at_seconds|flotilla_account_usage_observed_at_seconds|flotilla_account_limit_resets_at_seconds",credential=~"claude-a|claude-b\\.x"}[7d])"#;
        assert_eq!(asked.iter().map(|(query, _)| query.as_str()).collect::<Vec<_>>(), [query, query], "one query a host");
        assert!(asked.iter().all(|(_, request)| !request.contains("authorization")), "no token configured, none sent: {asked:?}");
    }

    // Behaviour: the token file's token is sent, and a token written over it is sent by the
    // next query, once the cache has run out.
    #[tokio::test(start_paused = true)]
    async fn a_replaced_token_is_sent_by_the_next_query() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("metrics-token");
        std::fs::write(&file, "made-up-one\n").expect("token");
        let metrics = Arc::new(Metrics::default());
        metrics.is(Server::Wants("Bearer made-up-one"));
        let usage = fleet(AccountUsage::default(), &metrics, Some(&file));
        assert_eq!(usage.readings(&credentials()).await.unavailable, None);

        std::fs::write(&file, "made-up-two\n").expect("token");
        metrics.is(Server::Wants("Bearer made-up-two"));
        tokio::time::sleep(QUERY_CACHE_FOR - Duration::from_millis(1)).await;
        assert_eq!((usage.readings(&credentials()).await.unavailable, metrics.asked()), (None, 1), "the cached answer serves");
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!((usage.readings(&credentials()).await.unavailable, metrics.asked()), (None, 2), "the new token is accepted");
    }

    // Behaviour: whatever keeps the readings away, a draw gets this host's own within
    // the bound, saying why; the failure is kept for the cache's time, so the next draw does not
    // ask again, and asked afresh after it. It is logged once when it starts and once when readings
    // return, and again for a later failure. The token is in no log, reason or request's `Debug`.
    #[tokio::test(start_paused = true)]
    async fn unavailable_readings_leave_the_hosts_own_and_are_logged_once() {
        const TOKEN: &str = "made-up-secret";
        const WANTED: Server = Server::Wants("Bearer made-up-secret");
        let good = format!("{TOKEN}\n");
        let unsendable = format!("{TOKEN}\nmore");
        for (case, token, server, why) in [
            ("no file", None, WANTED, "metrics-token: "),
            ("a file that is no header", Some(&unsendable), WANTED, "holds no header value"),
            ("a refusal", Some(&good), Server::Wants("Bearer another"), "401"),
            ("no connection", Some(&good), Server::Unreachable, "connection refused"),
            ("no answer", Some(&good), Server::Silent, "did not answer within 2s"),
        ] {
            let (dispatch, logs) = flotilla_log_testkit::capture(tracing::Level::TRACE);
            let _default = tracing::dispatcher::set_default(&dispatch);
            let logged = |text: &str| logs.lines().iter().filter(|line| line.contains(text)).count();
            let dir = tempfile::tempdir().expect("tempdir");
            let file = dir.path().join("metrics-token");
            if let Some(token) = token {
                std::fs::write(&file, token).expect("token");
            }
            let metrics = Arc::new(Metrics::default());
            metrics.is(server);
            let usage = fleet(own_reading(), &metrics, Some(&file));
            for query in 1..=3 {
                let started = tokio::time::Instant::now();
                let readings = usage.readings(&credentials()).await;
                assert!(started.elapsed() <= QUERY_BOUND + Duration::from_millis(1), "{case}: {:?}", started.elapsed());
                assert_eq!((readings.windows.len(), readings.limits.len()), (1, 0), "{case}: the host's own readings stand");
                let reason = readings.unavailable.expect(case);
                assert!(reason.contains(why) && !reason.contains(TOKEN), "{case}: {reason}");
                let (again, asked) = (tokio::time::Instant::now(), metrics.asked());
                assert_eq!(usage.readings(&credentials()).await.unavailable, Some(reason), "{case}: the failure is kept");
                assert_eq!((again.elapsed(), metrics.asked()), (Duration::ZERO, asked), "{case}: nothing is asked again");
                assert_eq!(logged("readings unavailable"), 1, "{case}, query {query}: {}", logs.text());
                tokio::time::sleep(QUERY_CACHE_FOR).await;
            }

            std::fs::write(&file, &good).expect("token");
            metrics.is(WANTED);
            for _ in 0..2 {
                assert_eq!(usage.readings(&credentials()).await.unavailable, None, "{case}: asked afresh once the cache is stale");
                assert_eq!((logged("readings unavailable"), logged("readings are back")), (1, 1), "{case}: {}", logs.text());
                tokio::time::sleep(QUERY_CACHE_FOR).await;
            }
            metrics.is(Server::Unreachable);
            assert!(usage.readings(&credentials()).await.unavailable.is_some(), "{case}");
            assert_eq!(logged("readings unavailable"), 2, "{case}: a later failure is logged: {}", logs.text());

            assert!(!logs.text().contains(TOKEN), "{case}: {}", logs.text());
            let asked = metrics.asked.lock().expect("asked");
            assert!(asked.iter().all(|(_, request)| request.contains("authorization") && !request.contains(TOKEN)), "{case}: {asked:?}");
        }
    }
}
