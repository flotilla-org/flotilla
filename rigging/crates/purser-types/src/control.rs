use std::{fmt, path::Path};

use reqwest::{
    Method, Request, Url,
    header::{self, HeaderValue},
};
use rigging_http_client::{HttpClient, ReqwestHttpClient, http_channel_label};
use serde::{Serialize, de::DeserializeOwned};

use crate::{BINDINGS, Binding, CLIENTS, CREDENTIALS, Client, Credential, ErrorBody, Lease, STATUS, Status};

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

    pub async fn put_client(&self, id: &str, client: &Client) -> Result<Lease, ControlError> {
        self.call(Method::PUT, &object(CLIENTS, id), Some(client)).await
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
        let url =
            Url::parse("http://purser/").and_then(|base| base.join(path)).map_err(|error| ControlError::Transport(error.to_string()))?;
        let mut request = Request::new(method.clone(), url);
        request.headers_mut().insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        if let Some(body) = body {
            request.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            let bytes = serde_json::to_vec(body).map_err(|error| ControlError::Transport(error.to_string()))?;
            *request.body_mut() = Some(bytes.into());
        }
        // The transport's error names only the URL, which holds no secret.
        let response = self.0.execute(request, &http_channel_label(method.as_str(), path)).await.map_err(ControlError::Transport)?;
        let status = response.status();
        if status.is_success() {
            return serde_json::from_slice(response.body()).map_err(|error| ControlError::Transport(error.to_string()));
        }
        let body =
            serde_json::from_slice(response.body()).unwrap_or_else(|_| ErrorBody { code: "unreadable".into(), message: String::new() });
        Err(ControlError::Refused { status: status.as_u16(), body })
    }
}

/// Ids are opaque, so each is one escaped path segment.
fn object(collection: &str, id: &str) -> String {
    let mut path = String::from(collection);
    path.push('/');
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            path.push(byte as char);
        } else {
            path.push_str(&format!("%{byte:02X}"));
        }
    }
    path
}
