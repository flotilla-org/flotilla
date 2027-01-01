//! JSON requests to a daemon: this host's own over its socket, or a home's front door through
//! Tender. Either serves the HTTP router (ADR 0065). `flotilla web login` and `flotilla-table` share it.

#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use bytes::Bytes;
#[cfg(unix)]
use flotilla_client::DaemonEndpoint;
#[cfg(unix)]
use flotilla_protocol::versions;
#[cfg(unix)]
pub use reqwest::Method;
#[cfg(unix)]
use reqwest::{
    header::{HeaderValue, ACCEPT, CONTENT_TYPE},
    Request, Url,
};
#[cfg(unix)]
use rigging_http_client::{ReqwestHttpClient, SendError};
use serde_json::Value as Json;

#[cfg(unix)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a request has no answer to read.
#[cfg(unix)]
pub enum Failed {
    /// The daemon was not reached, refused it, or answered what cannot be read.
    Answered(String),
    /// It was sent, or may have been, and no whole answer came: the daemon may have done it.
    Unanswered(String),
}

#[cfg(unix)]
impl From<String> for Failed {
    fn from(reason: String) -> Self {
        Self::Answered(reason)
    }
}

#[cfg(unix)]
impl From<Failed> for String {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Answered(reason) | Failed::Unanswered(reason) => reason,
        }
    }
}

/// Sends `method path` to `daemon` and returns its JSON answer. A refusal is an
/// error naming `what` was asked for, its status and the daemon's message.
#[cfg(unix)]
pub async fn request_json(daemon: &DaemonEndpoint, method: Method, path: &str, what: &str) -> Result<Json, String> {
    json(&request(daemon, method, path, what).await?, what)
}

/// Sends `method path` to `daemon` and returns its answer's lines, each a JSON
/// message, as a table's rows are streamed; refused as [`request_json`] is.
#[cfg(unix)]
pub async fn request_lines(daemon: &DaemonEndpoint, method: Method, path: &str, what: &str) -> Result<Vec<Json>, String> {
    let body = request(daemon, method, path, what).await?;
    body.split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .map(|line| serde_json::from_slice(line).map_err(|error| format!("daemon answer to {what} is not JSON lines: {error}")))
        .collect()
}

/// Posts `body` to `path` on `daemon` and returns its JSON answer, refusing as [`request_json`]
/// does. The daemon answers once the work is done, however long that takes, so no timeout is set.
#[cfg(unix)]
pub async fn post_json(daemon: &DaemonEndpoint, path: &str, body: &Json, what: &str) -> Result<Json, Failed> {
    let mut request = to(Method::POST, path)?;
    if let Some(agent) = super::connection::running_agent() {
        let agent = serde_json::to_vec(&agent).map_err(|error| format!("the agent this runs in: {error}"))?;
        let agent = HeaderValue::from_bytes(&agent).map_err(|error| format!("the agent this runs in: {error}"))?;
        request.headers_mut().insert(flotilla_protocol::AGENT_HEADER, agent);
    }
    request.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    *request.body_mut() = Some(body.to_string().into());
    Ok(json(&send(daemon, request, what).await?, what)?)
}

/// Sends `method path` to `daemon` and returns its answer as it came; refused as
/// [`request_json`] is.
#[cfg(unix)]
pub async fn request(daemon: &DaemonEndpoint, method: Method, path: &str, what: &str) -> Result<Bytes, String> {
    let mut request = to(method, path)?;
    *request.timeout_mut() = Some(REQUEST_TIMEOUT);
    Ok(send(daemon, request, what).await?)
}

/// The header saying which crew of a vessel asks, from this process's environment; none for a user.
pub fn crew_claims_header() -> Option<(&'static str, String)> {
    let claims = super::verbs::claims();
    (!claims.is_empty()).then(|| (flotilla_protocol::CREW_CLAIMS_HEADER, serde_json::json!(claims).to_string()))
}

#[cfg(unix)]
fn to(method: Method, path: &str) -> Result<Request, String> {
    let url = Url::parse(&format!("http://flotilla.local{path}")).map_err(|error| format!("request {path}: {error}"))?;
    let mut request = Request::new(method, url);
    request.headers_mut().insert(ACCEPT, HeaderValue::from_static("application/json"));
    let versions = HeaderValue::try_from(versions::ranges()).expect("version ranges are ASCII");
    request.headers_mut().insert(versions::HEADER, versions);
    if let Some((name, claims)) = crew_claims_header() {
        let claims = HeaderValue::try_from(claims).map_err(|error| format!("this crew's claims: {error}"))?;
        request.headers_mut().insert(name, claims);
    }
    Ok(request)
}

#[cfg(unix)]
async fn send(daemon: &DaemonEndpoint, request: Request, what: &str) -> Result<Bytes, Failed> {
    let open = daemon.http().ok_or_else(|| over_ssh(daemon))?;
    let answer = ReqwestHttpClient::over(open).send(request).await.map_err(|error| match error {
        SendError::NotOpened(error) => Failed::Answered(format!("could not reach the daemon at {daemon}: {error}")),
        error => Failed::Unanswered(format!("the daemon at {daemon} was asked for {what}, and {error}")),
    })?;
    let status = answer.status();
    let body = answer.into_body().whole().await.map_err(|error| Failed::Unanswered(format!("read daemon response ({status}): {error}")))?;
    if !status.is_success() {
        let message = refusal_message(&body);
        let message = if message.is_empty() { "no reason given" } else { &message };
        return Err(Failed::Answered(format!("daemon refused {what} ({status}): {message}")));
    }
    Ok(body)
}

#[cfg(unix)]
fn json(body: &[u8], what: &str) -> Result<Json, String> {
    serde_json::from_slice(body).map_err(|error| format!("daemon answer to {what} is not JSON: {error}"))
}

#[cfg(unix)]
pub(super) fn over_ssh(daemon: &DaemonEndpoint) -> String {
    format!("{daemon} is reached over ssh, which serves no verbs or tables")
}

/// What a refusal's body says: the router's JSON `message`, else its first non-blank line.
pub fn refusal_message(body: &[u8]) -> String {
    serde_json::from_slice::<Json>(body)
        .ok()
        .and_then(|body| body["message"].as_str().map(str::to_owned))
        .or_else(|| String::from_utf8_lossy(body).lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned))
        .unwrap_or_default()
}
