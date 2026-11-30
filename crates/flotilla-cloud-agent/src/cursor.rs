use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use async_trait::async_trait;
use serde::Deserialize;
use tracing::warn;

use crate::RepoCriteria;
use flotilla_protocol::{CloudAgentSession, SessionStatus};
use flotilla_provider_runtime::http_execute;
use flotilla_provider_runtime::scan_cache::SharedScan;
use flotilla_provider_runtime::HttpClient;

const AGENTS_CACHE_TTL: Duration = Duration::from_secs(60);

pub struct CursorCodingAgent {
    provider_name: String,
    api_key: String,
    http: Arc<dyn HttpClient>,
    agents_cache: SharedScan<Vec<CursorAgent>>,
    auth_warned: AtomicBool,
}

impl CursorCodingAgent {
    pub fn new(provider_name: String, api_key: String, http: Arc<dyn HttpClient>) -> Self {
        Self { provider_name, api_key, http, agents_cache: SharedScan::new(AGENTS_CACHE_TTL), auth_warned: AtomicBool::new(false) }
    }

    async fn fetch_agents(&self) -> Result<Vec<CursorAgent>, String> {
        let api_key = &self.api_key;
        let mut cursor: Option<String> = None;
        let mut all_agents = Vec::new();

        // Cursor API supports pagination; cap pages to avoid runaway loops.
        for _ in 0..20 {
            let mut url = "https://api.cursor.com/v0/agents?limit=100".to_string();
            if let Some(ref c) = cursor {
                url.push_str("&cursor=");
                url.push_str(&urlencoding::encode(c));
            }

            let request = super::REQUEST_FACTORY
                .get(&url)
                .basic_auth(api_key, None::<&str>)
                .build()
                .map_err(|e| format!("request build error: {e}"))?;
            let resp = http_execute!(self.http, request)?;
            let status = resp.status().as_u16();
            if status == 401 || status == 403 {
                return Err(format!("authentication error (HTTP {status})"));
            }
            if !resp.status().is_success() {
                let body = String::from_utf8_lossy(resp.body()).to_string();
                return Err(format!("agent list failed (HTTP {status}): {body}"));
            }

            let page: ListAgentsResponse = serde_json::from_slice(resp.body()).map_err(|e| format!("agent list parse error: {e}"))?;
            all_agents.extend(page.agents);
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }

        Ok(all_agents)
    }
}

#[derive(Debug, Deserialize)]
struct ListAgentsResponse {
    #[serde(default)]
    agents: Vec<CursorAgent>,
    #[serde(default, rename = "nextCursor")]
    next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct CursorAgent {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    status: String,
    #[serde(default, rename = "createdAt")]
    created_at: String,
    #[serde(default)]
    source: CursorSource,
    #[cfg(test)]
    #[serde(default)]
    target: CursorTarget,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CursorSource {
    #[serde(default)]
    repository: String,
}

#[cfg(test)]
#[derive(Debug, Clone, Default, Deserialize)]
struct CursorTarget {
    #[serde(default, rename = "branchName")]
    branch_name: String,
}

impl CursorAgent {
    fn session_status(&self) -> SessionStatus {
        match self.status.as_str() {
            "CREATING" | "RUNNING" => SessionStatus::Running,
            "EXPIRED" => SessionStatus::Expired,
            "FINISHED" | "STOPPED" | "FAILED" => SessionStatus::Idle,
            _ => SessionStatus::Idle,
        }
    }

    #[cfg(test)]
    fn branch(&self) -> Option<&str> {
        if self.target.branch_name.is_empty() {
            None
        } else {
            Some(self.target.branch_name.as_str())
        }
    }

    fn repo_slug(&self) -> Option<String> {
        repo_slug_from_cursor_repository(&self.source.repository)
    }
}

fn repo_slug_from_cursor_repository(repository: &str) -> Option<String> {
    let s = repository.trim().trim_end_matches(".git").trim_matches('/');
    if s.is_empty() {
        return None;
    }

    if let Some(rest) = s.strip_prefix("git@") {
        if let Some((_, path)) = rest.split_once(':') {
            if path.contains('/') {
                return Some(path.to_string());
            }
        }
    }

    if let Some(rest) = s.strip_prefix("https://").or_else(|| s.strip_prefix("http://")) {
        if let Some((_, path)) = rest.split_once('/') {
            if path.contains('/') {
                return Some(path.trim_matches('/').to_string());
            }
        }
    }

    // `github.com/owner/repo` -> `owner/repo`
    if let Some((host, path)) = s.split_once('/') {
        if host.contains('.') && path.contains('/') {
            return Some(path.to_string());
        }
    }

    // Already in owner/repo shape.
    if s.contains('/') {
        return Some(s.to_string());
    }

    None
}

#[async_trait]
impl super::CloudAgentService for CursorCodingAgent {
    async fn list_sessions(&self, criteria: &RepoCriteria) -> Result<Vec<(String, CloudAgentSession)>, String> {
        let agents = match self.agents_cache.get_or_scan(|| self.fetch_agents()).await {
            Ok(agents) => agents,
            Err(e) if e.contains("authentication") => {
                if !self.auth_warned.swap(true, Ordering::Relaxed) {
                    warn!(provider = "cursor", "Cursor sessions unavailable: check CURSOR_API_KEY is valid");
                }
                return Ok(vec![]);
            }
            Err(e) => return Err(e),
        };

        let Some(ref slug) = criteria.repo_slug else {
            return Ok(vec![]);
        };

        let provider_name = &self.provider_name;
        Ok(agents
            .into_iter()
            .filter(|a| a.repo_slug().is_some_and(|r| r == *slug))
            .map(|a| {
                let title = if a.name.is_empty() { a.id.clone() } else { a.name.clone() };

                (
                    a.id.clone(),
                    CloudAgentSession {
                        title,
                        status: a.session_status(),
                        model: None,
                        // Cursor API has no updatedAt; createdAt is the best proxy.
                        updated_at: if a.created_at.is_empty() { None } else { Some(a.created_at) },
                        provider_name: provider_name.clone(),
                        provider_display_name: "Cursor".into(),
                        item_noun: "Agent".into(),
                    },
                )
            })
            .collect())
    }

    async fn archive_session(&self, _session_id: &str) -> Result<(), String> {
        Err("archiving Cursor sessions is not supported".to_string())
    }

    async fn attach_command(&self, session_id: &str) -> Result<String, String> {
        Ok(format!("agent --resume {session_id}"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::CloudAgentService;

    fn cursor_agent(status: &str, repository: &str, branch: &str) -> CursorAgent {
        CursorAgent {
            id: "bc-1".to_string(),
            name: "Session".to_string(),
            status: status.to_string(),
            created_at: "2026-01-01T00:00:00.000Z".to_string(),
            source: CursorSource { repository: repository.to_string() },
            target: CursorTarget { branch_name: branch.to_string() },
        }
    }

    #[test]
    fn repo_slug_from_cursor_repository_cases() {
        let cases = [
            ("github.com/owner/repo", Some("owner/repo")),
            ("https://github.com/owner/repo.git", Some("owner/repo")),
            ("git@github.com:owner/repo.git", Some("owner/repo")),
            ("git@github.com:owner/repo", Some("owner/repo")),
            ("owner/repo", Some("owner/repo")),
            ("http://github.com/owner/repo", Some("owner/repo")),
            ("https://github.com/owner/repo/", Some("owner/repo")),
            ("  owner/repo  ", Some("owner/repo")),
            ("", None),
            ("repo-only", None),
        ];
        for (input, expected) in cases {
            assert_eq!(repo_slug_from_cursor_repository(input), expected.map(str::to_string), "{input}");
        }
    }

    #[test]
    fn cursor_agent_maps_status_branch_and_repo() {
        let status_cases = [
            ("CREATING", SessionStatus::Running),
            ("RUNNING", SessionStatus::Running),
            ("FINISHED", SessionStatus::Idle),
            ("STOPPED", SessionStatus::Idle),
            ("FAILED", SessionStatus::Idle),
            ("EXPIRED", SessionStatus::Expired),
            ("UNKNOWN_STATUS", SessionStatus::Idle),
        ];
        for (status, expected) in status_cases {
            assert_eq!(cursor_agent(status, "", "").session_status(), expected, "{status}");
        }

        let agent = cursor_agent("RUNNING", "github.com/owner/repo", "feature/one");
        assert_eq!(agent.branch(), Some("feature/one"));
        assert_eq!(agent.repo_slug(), Some("owner/repo".to_string()));
    }

    #[test]
    fn cursor_agent_empty_branch_returns_none() {
        let agent = cursor_agent("RUNNING", "", "");
        assert!(agent.branch().is_none());
    }

    #[test]
    fn cursor_agent_repo_slug_delegates() {
        let agent = cursor_agent("FINISHED", "https://github.com/owner/repo.git", "");
        assert_eq!(agent.repo_slug(), Some("owner/repo".to_string()));
    }

    #[test]
    fn cursor_agent_empty_repo_returns_none() {
        let agent = cursor_agent("RUNNING", "", "");
        assert!(agent.repo_slug().is_none());
    }

    struct MockHttpClient;

    #[async_trait::async_trait]
    impl flotilla_provider_runtime::HttpClient for MockHttpClient {
        async fn execute(
            &self,
            _request: reqwest::Request,
            _label: &flotilla_provider_runtime::ChannelLabel,
        ) -> Result<http::Response<bytes::Bytes>, String> {
            Err("mock: not called".into())
        }
    }

    fn cursor_service() -> CursorCodingAgent {
        let http: Arc<dyn flotilla_provider_runtime::HttpClient> = Arc::new(MockHttpClient);
        CursorCodingAgent::new("cursor".into(), "test-key".into(), http)
    }

    struct CountingCursorHttp {
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl flotilla_provider_runtime::HttpClient for CountingCursorHttp {
        async fn execute(
            &self,
            _request: reqwest::Request,
            _label: &flotilla_provider_runtime::ChannelLabel,
        ) -> Result<http::Response<bytes::Bytes>, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            Ok(http::Response::builder()
                .status(200)
                .body(bytes::Bytes::from_static(
                    br#"{"agents":[{"id":"one","name":"One","status":"RUNNING","source":{"repository":"owner/a"},"target":{"branchName":"main"}}]}"#,
                ))
                .expect("Cursor response"))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_repo_projections_share_one_account_wide_agent_fetch() {
        let http = Arc::new(CountingCursorHttp { calls: AtomicUsize::new(0) });
        let agent = CursorCodingAgent::new("cursor".into(), "test-key".into(), http.clone());
        let repo_a = RepoCriteria { repo_slug: Some("owner/a".into()) };
        let repo_b = RepoCriteria { repo_slug: Some("owner/b".into()) };

        let (first, second) = tokio::join!(agent.list_sessions(&repo_a), agent.list_sessions(&repo_b));

        assert_eq!(first.expect("first repo projection").len(), 1);
        assert!(second.expect("second repo projection").is_empty());
        assert_eq!(http.calls.load(Ordering::SeqCst), 1, "account-wide fetch should be shared before filtering by repo");
    }

    #[tokio::test]
    async fn archive_session_returns_error() {
        let agent = cursor_service();
        let result = agent.archive_session("any-id").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not supported"));
    }

    #[tokio::test]
    async fn attach_command_formats_resume() {
        let agent = cursor_service();
        let cmd = agent.attach_command("sess-42").await.unwrap();
        assert_eq!(cmd, "agent --resume sess-42");
    }
    // Cursor's agent-list boundary uses HTTP Basic authentication and a limit
    // query: https://cursor.com/docs/cloud-agent/api/v0
    // Glue: listing an empty page exercises the single outbound request builder.
    #[tokio::test]
    #[cfg_attr(feature = "skip-no-sandbox-tests", ignore = "requires loopback listener")]
    async fn agent_list_satisfies_http_contract() {
        use axum::{routing::get, Router};
        use http::{HeaderMap, StatusCode, Uri};

        use flotilla_replay_testkit::http_contract::StandIn;
        async fn receive(headers: HeaderMap, uri: Uri) -> (StatusCode, &'static str) {
            if headers.get("authorization").is_some_and(|v| v == "Basic dGVzdC1rZXk6") && uri.query() == Some("limit=100") {
                (StatusCode::OK, r#"{"agents":[]}"#)
            } else {
                (StatusCode::UNAUTHORIZED, "invalid agent-list request")
            }
        }
        let server = StandIn::start("https://api.cursor.com", Router::new().route("/v0/agents", get(receive))).await;
        let provider = CursorCodingAgent::new("cursor".into(), "test-key".into(), server.http.clone());
        assert!(provider.fetch_agents().await.expect("accepted request").is_empty());
    }
}
