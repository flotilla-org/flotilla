use std::{fmt, path::Path};

use reqwest::{
    Method, Request, Url,
    header::{self, HeaderValue},
};
use rigging_http_client::{HttpClient, ReqwestHttpClient, StreamingBody, http_channel_label};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    BINDINGS, Binding, CLIENTS, CONTROLLERS, CREDENTIALS, Client, ClientSet, Connected, Credential, EVENTS, ErrorBody, STATUS, Status,
};

/// A client for Purser's control socket.
pub struct Control(ReqwestHttpClient);

#[derive(Debug)]
pub enum ControlError {
    /// The socket could not be reached or answered something unreadable.
    Transport(String),
    Refused {
        status: u16,
        body: ErrorBody,
    },
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => write!(f, "control socket: {error}"),
            Self::Refused { status, body } => write!(f, "refused with {status} {}: {}", body.code, body.message),
        }
    }
}

impl std::error::Error for ControlError {}

impl ControlError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Refused { status, .. } => Some(*status),
            Self::Transport(_) => None,
        }
    }
}

impl Control {
    pub fn new(socket: &Path) -> Result<Self, ControlError> {
        ReqwestHttpClient::local(socket).map(Self).map_err(ControlError::Transport)
    }

    pub async fn status(&self) -> Result<Status, ControlError> {
        self.call::<(), _>(Method::GET, STATUS, None).await
    }

    pub async fn put_client(&self, id: &str, client: &Client) -> Result<(), ControlError> {
        self.call(Method::PUT, &object(CLIENTS, id), Some(client)).await
    }

    /// Opens the controller's event stream and reads its first event. The
    /// controller's clients are kept until the returned [`Events`] is dropped
    /// or the stream ends.
    pub async fn events(&self, controller: &str) -> Result<(Connected, Events), ControlError> {
        let path = format!("{EVENTS}?controller={}", escape(controller));
        let response = self.0.execute_streaming(self.request(Method::GET, &path, None::<&()>)?, &label(&Method::GET, EVENTS)).await;
        let response = response.map_err(ControlError::Transport)?;
        let status = response.status();
        let mut events = Events { body: response.into_body(), buffer: Vec::new() };
        if !status.is_success() {
            let mut body = Vec::new();
            while let Some(chunk) = events.body.chunk().await.map_err(ControlError::Transport)? {
                body.extend_from_slice(&chunk);
                if body.len() > MAX_LINE {
                    break;
                }
            }
            return Err(refused(status.as_u16(), &body));
        }
        let line = events.line().await?.ok_or_else(|| ControlError::Transport("the event stream ended before its first event".into()))?;
        let connected = serde_json::from_slice(&line).map_err(|error| ControlError::Transport(error.to_string()))?;
        Ok((connected, events))
    }

    /// Deletes the controller's clients that `clients` leaves out.
    pub async fn put_controller_clients(&self, controller: &str, clients: &[String]) -> Result<(), ControlError> {
        let path = format!("{}/clients", object(CONTROLLERS, controller));
        self.call(Method::PUT, &path, Some(&ClientSet { clients: clients.to_vec() })).await
    }

    pub async fn delete_client(&self, id: &str) -> Result<(), ControlError> {
        self.call::<(), _>(Method::DELETE, &object(CLIENTS, id), None).await
    }

    pub async fn put_credential(&self, id: &str, credential: &Credential) -> Result<(), ControlError> {
        self.call(Method::PUT, &object(CREDENTIALS, id), Some(credential)).await
    }

    pub async fn delete_credential(&self, id: &str) -> Result<(), ControlError> {
        self.call::<(), _>(Method::DELETE, &object(CREDENTIALS, id), None).await
    }

    pub async fn put_binding(&self, id: &str, binding: &Binding) -> Result<(), ControlError> {
        self.call(Method::PUT, &object(BINDINGS, id), Some(binding)).await
    }

    pub async fn delete_binding(&self, id: &str) -> Result<(), ControlError> {
        self.call::<(), _>(Method::DELETE, &object(BINDINGS, id), None).await
    }

    async fn call<T: Serialize, R: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&T>) -> Result<R, ControlError> {
        let request = self.request(method.clone(), path, body)?;
        // The transport's error names only the URL, which holds no secret.
        let response = self.0.execute(request, &label(&method, path)).await.map_err(ControlError::Transport)?;
        let status = response.status();
        if status.is_success() {
            return serde_json::from_slice(response.body()).map_err(|error| ControlError::Transport(error.to_string()));
        }
        Err(refused(status.as_u16(), response.body()))
    }

    fn request<T: Serialize>(&self, method: Method, path: &str, body: Option<&T>) -> Result<Request, ControlError> {
        let url =
            Url::parse("http://purser/").and_then(|base| base.join(path)).map_err(|error| ControlError::Transport(error.to_string()))?;
        let mut request = Request::new(method, url);
        request.headers_mut().insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        if let Some(body) = body {
            request.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            let bytes = serde_json::to_vec(body).map_err(|error| ControlError::Transport(error.to_string()))?;
            *request.body_mut() = Some(bytes.into());
        }
        Ok(request)
    }
}

/// The most bytes read of one event, or of a refusal's body.
const MAX_LINE: usize = 64 * 1024;

/// A controller's open event stream.
pub struct Events {
    body: StreamingBody,
    buffer: Vec<u8>,
}

impl Events {
    /// Resolves when the stream ends: the proxy stopped, or the connection
    /// to it broke.
    pub async fn ended(mut self) -> ControlError {
        loop {
            match self.line().await {
                Ok(Some(_)) => {}
                Ok(None) => return ControlError::Transport("the event stream ended".into()),
                Err(error) => return error,
            }
        }
    }

    async fn line(&mut self) -> Result<Option<Vec<u8>>, ControlError> {
        loop {
            if let Some(end) = self.buffer.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.buffer.drain(..=end).collect();
                if line.trim_ascii().is_empty() {
                    continue;
                }
                return Ok(Some(line));
            }
            if self.buffer.len() > MAX_LINE {
                return Err(ControlError::Transport("an event is longer than the limit".into()));
            }
            match self.body.chunk().await.map_err(ControlError::Transport)? {
                Some(chunk) => self.buffer.extend_from_slice(&chunk),
                None => return Ok(None),
            }
        }
    }
}

fn label(method: &Method, path: &str) -> rigging_http_client::ChannelLabel {
    http_channel_label(method.as_str(), path)
}

fn refused(status: u16, body: &[u8]) -> ControlError {
    let body = serde_json::from_slice(body).unwrap_or_else(|_| ErrorBody { code: "unreadable".into(), message: String::new() });
    ControlError::Refused { status, body }
}

/// Ids are opaque, so each is one escaped path segment.
fn object(collection: &str, id: &str) -> String {
    format!("{collection}/{}", escape(id))
}

fn escape(id: &str) -> String {
    let mut escaped = String::new();
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            escaped.push(byte as char);
        } else {
            escaped.push_str(&format!("%{byte:02X}"));
        }
    }
    escaped
}
