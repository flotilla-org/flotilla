//! HTTP over a Unix socket, read whole or a line at a time as it streams.

use std::path::Path;

#[cfg(unix)]
use crate::frontend::daemon_http::refusal_message;

/// `GET target` from the daemon on `socket`; a refusal is an error naming the daemon's message.
pub async fn get(socket: &Path, target: &str) -> Result<reqwest::Response, String> {
    get_from(socket, "flotilla.local", target, "application/x-ndjson").await
}

/// `GET target` from the server on `socket` as `host`, accepting `accept`.
#[cfg(not(unix))]
pub async fn get_from(socket: &Path, _host: &str, target: &str, _accept: &str) -> Result<reqwest::Response, String> {
    Err(format!("{target} is read over the Unix socket {}, which this platform does not host", socket.display()))
}

/// `GET target` from the server on `socket` as `host`, accepting `accept`.
#[cfg(unix)]
pub async fn get_from(socket: &Path, host: &str, target: &str, accept: &str) -> Result<reqwest::Response, String> {
    let client = rigging_tls::client_builder().unix_socket(socket).build().map_err(|error| format!("build an HTTP client: {error}"))?;
    let response = client
        .get(format!("http://{host}{target}"))
        .header("accept", accept)
        .send()
        .await
        .map_err(|error| format!("could not reach {}: {error}", socket.display()))?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let body = response.bytes().await.unwrap_or_default();
    Err(format!("{} refused {target} ({status}): {}", socket.display(), refusal_message(&body)))
}

/// A response body read a line at a time as it streams.
pub struct Lines {
    response: reqwest::Response,
    buffer: Vec<u8>,
}

impl Lines {
    pub fn new(response: reqwest::Response) -> Self {
        Self { response, buffer: Vec::new() }
    }

    /// The next non-empty line, none once the body ends.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        loop {
            if let Some(end) = self.buffer.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).take(end).collect();
                if !line.is_empty() {
                    return Ok(Some(line));
                }
                continue;
            }
            match self.response.chunk().await.map_err(|error| error.to_string())? {
                Some(bytes) => self.buffer.extend_from_slice(&bytes),
                None if self.buffer.is_empty() => return Ok(None),
                None => return Ok(Some(std::mem::take(&mut self.buffer))),
            }
        }
    }
}
