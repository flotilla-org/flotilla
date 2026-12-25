//! The control API of the account's Tender, as a service that publishes
//! through it uses it: who this instance is, what it publishes, and who is
//! behind a connection Tender made to a published endpoint. [`TenderWatch`] says
//! when to look again.

use std::{collections::BTreeSet, error, fmt, path::Path};

use reqwest::{Method, Request, StatusCode, Url, header};
use rigging_http_client::{HttpClient, ReqwestHttpClient, http_channel_label};
use rigging_process::busy;
use serde::{Serialize, de::DeserializeOwned};
use tender_types::{
    Fingerprint, Publication, PublicationId,
    api::{
        AUDIENCE, BINDINGS, BindingEntry, Caller, DIAGNOSTICS, Diagnostics, ErrorBody, IDENTITY, Instance, PUBLICATIONS, PUBLISH,
        PublicationList, PublishEndpoint, SetAudience, TRUSTED, TrustedMember, WITHDRAW, caller_path,
    },
    paths::control_socket,
};

mod watch;
pub use watch::TenderWatch;

const JSON: &str = "application/json";

#[derive(Debug)]
pub enum ControlError {
    Unreachable(String),
    Refused { status: StatusCode, code: String, message: String },
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(reason) => f.write_str(reason),
            Self::Refused { status, code, message } => write!(f, "{status} {code}: {message}"),
        }
    }
}

impl error::Error for ControlError {}

/// Tender's control API on its control socket.
pub struct TenderControl(ReqwestHttpClient);

impl TenderControl {
    /// The control API of the Tender whose runtime directory is `runtime`.
    /// Nothing is dialled until a call is made.
    pub fn open(runtime: &Path) -> Result<Self, String> {
        ReqwestHttpClient::local(&control_socket(runtime)).map(Self)
    }

    pub async fn identity(&self) -> Result<Instance, ControlError> {
        self.call(Method::GET, IDENTITY, None::<&()>).await
    }

    pub async fn publications(&self) -> Result<PublicationList, ControlError> {
        self.call(Method::GET, PUBLICATIONS, None::<&()>).await
    }

    /// This machine's Bindings, as this instance lists them.
    pub async fn bindings(&self) -> Result<Vec<BindingEntry>, ControlError> {
        self.call(Method::GET, BINDINGS, None::<&()>).await
    }

    /// This instance, and how its following of each Trusted Group member stands.
    pub async fn diagnostics(&self) -> Result<Diagnostics, ControlError> {
        self.call(Method::GET, DIAGNOSTICS, None::<&()>).await
    }

    /// The members of this instance's Trusted Group, by the names it gave them.
    pub async fn trusted(&self) -> Result<Vec<TrustedMember>, ControlError> {
        self.call(Method::GET, TRUSTED, None::<&()>).await
    }

    /// Who is behind the open connection Tender made from client socket `socket` to an endpoint
    /// this instance publishes; none when Tender made no such connection, or it has closed.
    pub async fn caller(&self, socket: &Path) -> Result<Option<Caller>, ControlError> {
        match self.call(Method::GET, &caller_path(socket), None::<&()>).await {
            Err(ControlError::Refused { status: StatusCode::NOT_FOUND, .. }) => Ok(None),
            answered => answered.map(Some),
        }
    }

    pub async fn publish(&self, request: &PublishEndpoint) -> Result<Publication, ControlError> {
        self.call(Method::POST, PUBLISH, Some(request)).await
    }

    pub async fn withdraw(&self, id: &PublicationId) -> Result<(), ControlError> {
        self.call(Method::POST, WITHDRAW, Some(id)).await
    }

    /// Replaces the audience of `id`, a live publication of this instance's own, in place: only the
    /// streams of callers no longer admitted close. None when this Tender is older than
    /// [`AUDIENCE`], where a publication changes its audience only by being published again.
    pub async fn set_audience(&self, id: &PublicationId, audience: &BTreeSet<Fingerprint>) -> Result<Option<Publication>, ControlError> {
        let request = SetAudience { id: id.clone(), audience: audience.clone() };
        match self.call(Method::POST, AUDIENCE, Some(&request)).await {
            Err(ControlError::Refused { status: StatusCode::NOT_FOUND, code, .. }) if code != "unknown_publication" => Ok(None),
            answered => answered.map(Some),
        }
    }

    fn request(method: Method, path: &str, body: Option<&impl Serialize>, accept: &'static str) -> Result<Request, ControlError> {
        let url = Url::parse(&format!("http://tender{path}")).map_err(|error| ControlError::Unreachable(error.to_string()))?;
        let mut request = Request::new(method, url);
        request.headers_mut().insert(header::ACCEPT, header::HeaderValue::from_static(accept));
        if let Some(body) = body {
            let bytes = serde_json::to_vec(body).map_err(|error| ControlError::Unreachable(error.to_string()))?;
            request.headers_mut().insert(header::CONTENT_TYPE, header::HeaderValue::from_static(JSON));
            *request.body_mut() = Some(bytes.into());
        }
        Ok(request)
    }

    async fn call<R: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&impl Serialize>) -> Result<R, ControlError> {
        // Tender is another process: the runtime waits on it as its own work, so a paused test
        // clock does not run past a deadline set around the call, such as a front-door call's
        // while it finds the home's Binding (flotilla#4861).
        let _busy = busy::busy();
        let request = Self::request(method.clone(), path, body, JSON)?;
        let response = self.0.execute(request, &http_channel_label(method.as_str(), path)).await.map_err(ControlError::Unreachable)?;
        let status = response.status();
        if status.is_success() {
            return serde_json::from_slice(response.body())
                .map_err(|error| ControlError::Unreachable(format!("unexpected answer from Tender: {error}")));
        }
        let ErrorBody { code, message } = serde_json::from_slice(response.body()).unwrap_or_else(|_| ErrorBody {
            code: status.as_str().to_owned(),
            message: String::from_utf8_lossy(response.body()).into_owned(),
        });
        Err(ControlError::Refused { status, code, message })
    }
}
