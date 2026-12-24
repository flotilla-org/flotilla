//! JSON requests to a daemon over a Unix socket: this host's own, or this machine's Binding of a
//! home's front door. Either serves the HTTP router (ADR 0065). `flotilla web login` and `flotilla-table` share it.

#[cfg(unix)]
use std::{path::Path, time::Duration};

#[cfg(unix)]
pub use reqwest::Method;
use serde_json::Value as Json;

#[cfg(unix)]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Sends `method path` to the daemon on `socket` and returns its JSON answer. A refusal is an
/// error naming `what` was asked for, its status and the daemon's message.
#[cfg(unix)]
pub async fn request_json(socket: &Path, method: Method, path: &str, what: &str) -> Result<Json, String> {
    let body = request(socket, method, path, what).await?;
    serde_json::from_slice(&body).map_err(|error| format!("daemon answer to {what} is not JSON: {error}"))
}

/// Sends `method path` to the daemon on `socket` and returns its answer's lines, each a JSON
/// message, as a table's rows are streamed; refused as [`request_json`] is.
#[cfg(unix)]
pub async fn request_lines(socket: &Path, method: Method, path: &str, what: &str) -> Result<Vec<Json>, String> {
    let body = request(socket, method, path, what).await?;
    body.split(|byte| *byte == b'\n')
        .filter(|line| !line.iter().all(u8::is_ascii_whitespace))
        .map(|line| serde_json::from_slice(line).map_err(|error| format!("daemon answer to {what} is not JSON lines: {error}")))
        .collect()
}

#[cfg(unix)]
async fn request(socket: &Path, method: Method, path: &str, what: &str) -> Result<bytes::Bytes, String> {
    let client = rigging_tls::client_builder()
        .unix_socket(socket)
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| format!("build daemon HTTP client: {error}"))?;
    let response = client
        .request(method, format!("http://flotilla.local{path}"))
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| format!("could not reach the daemon at {}: {error}", socket.display()))?;
    let status = response.status();
    let body = response.bytes().await.map_err(|error| format!("read daemon response ({status}): {error}"))?;
    if !status.is_success() {
        let message = refusal_message(&body);
        let message = if message.is_empty() { "no reason given" } else { &message };
        return Err(format!("daemon refused {what} ({status}): {message}"));
    }
    Ok(body)
}

/// Posts `body` to `path` on the daemon on `socket` and returns its JSON answer, refusing as
/// [`request_json`] does. The daemon answers once the work is done, however long that takes, so
/// no timeout is set.
#[cfg(unix)]
pub async fn post_json(socket: &Path, path: &str, body: &Json, what: &str) -> Result<Json, String> {
    let client = rigging_tls::client_builder().unix_socket(socket).build().map_err(|error| format!("build daemon HTTP client: {error}"))?;
    let response = client
        .post(format!("http://flotilla.local{path}"))
        .header("accept", "application/json")
        .json(body)
        .send()
        .await
        .map_err(|error| format!("could not reach the daemon at {}: {error}", socket.display()))?;
    let status = response.status();
    let body = response.bytes().await.map_err(|error| format!("read daemon response ({status}): {error}"))?;
    if !status.is_success() {
        let message = refusal_message(&body);
        let message = if message.is_empty() { "no reason given" } else { &message };
        return Err(format!("daemon refused {what} ({status}): {message}"));
    }
    serde_json::from_slice(&body).map_err(|error| format!("daemon answer to {what} is not JSON: {error}"))
}

/// What a refusal's body says: the router's JSON `message`, else its first non-blank line.
pub fn refusal_message(body: &[u8]) -> String {
    serde_json::from_slice::<Json>(body)
        .ok()
        .and_then(|body| body["message"].as_str().map(str::to_owned))
        .or_else(|| String::from_utf8_lossy(body).lines().map(str::trim).find(|line| !line.is_empty()).map(str::to_owned))
        .unwrap_or_default()
}
