//! Tender's control API over its control socket.

use std::{collections::BTreeSet, error, fmt, path::Path};

use http::Response;
use reqwest::{Method, Request, StatusCode, Url, header};
use rigging_http_client::{ReqwestHttpClient, SendError, StreamingBody};
use rigging_process::busy;
use serde::{Serialize, de::DeserializeOwned};
use tender_types::{
    Fingerprint, Publication, PublicationId,
    api::{
        APPROVE_REPLY, AUDIENCE, ApproveReply, BINDINGS, BindingEntry, CONFIRM_INVITE, Caller, ConfirmInvite, DIAGNOSTICS, DeviceSignature,
        Diagnostics, EVENTS, ErrorBody, IDENTITY, Instance, Invite, OPEN_INVITE, OpenInvite, PUBLICATIONS, PUBLISH, PublicationList,
        PublishEndpoint, READ_INVITE, READ_REPLY, ReadInvite, ReadReply, Reply, SIGN_DEVICE, SetAudience, SignDevice, TRUSTED,
        TrustedInstance, TrustedMember, UNTRUST, Untrust, WITHDRAW, caller_path,
    },
    paths::control_socket,
};

const JSON: &str = "application/json";
const JSON_LINES: &str = "application/jsonl";

#[derive(Debug)]
pub enum ControlError {
    /// Nothing answered at the control socket, so nothing was asked.
    NotRunning(String),
    Unreachable(String),
    Refused {
        status: StatusCode,
        code: String,
        message: String,
    },
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning(reason) | Self::Unreachable(reason) => f.write_str(reason),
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

    /// This instance's signature on a Muster device's first change or its offer of itself, which
    /// must list this instance's key.
    pub async fn sign_device(&self, request: &SignDevice) -> Result<DeviceSignature, ControlError> {
        self.call(Method::POST, SIGN_DEVICE, Some(request)).await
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

    /// What the invite `link` says. Changes nothing.
    pub async fn read_invite(&self, link: &str) -> Result<Invite, ControlError> {
        self.call(Method::POST, READ_INVITE, Some(&ReadInvite { invite: link.into() })).await
    }

    /// This machine's reply to an invite, made with its keys. Trusts nobody.
    pub async fn open_invite(&self, request: &OpenInvite) -> Result<Reply, ControlError> {
        self.call(Method::POST, OPEN_INVITE, Some(request)).await
    }

    /// Trusts the machine that invited this one, a person having compared `check`.
    pub async fn confirm_invite(&self, check: &str) -> Result<TrustedMember, ControlError> {
        self.call(Method::POST, CONFIRM_INVITE, Some(&ConfirmInvite { check: check.into() })).await
    }

    /// What the reply `link` to an invite made here says. Changes nothing.
    pub async fn read_reply(&self, link: &str) -> Result<Reply, ControlError> {
        self.call(Method::POST, READ_REPLY, Some(&ReadReply { reply: link.into() })).await
    }

    /// Lets in the machine that made the reply `link`, a person having compared `check`.
    pub async fn approve_reply(&self, link: &str, check: &str) -> Result<TrustedMember, ControlError> {
        let request = ApproveReply { reply: link.into(), check: check.into(), tender: None };
        self.call(Method::POST, APPROVE_REPLY, Some(&request)).await
    }

    /// Trusts `instance`. A member already there takes the name and route given here.
    pub async fn trust(&self, instance: &TrustedInstance) -> Result<TrustedMember, ControlError> {
        self.call(Method::POST, TRUSTED, Some(instance)).await
    }

    /// Stops trusting a member, which closes its links. False when it was not one.
    pub async fn untrust(&self, fingerprint: &Fingerprint) -> Result<bool, ControlError> {
        match self.call::<()>(Method::POST, UNTRUST, Some(&Untrust { fingerprint: fingerprint.clone() })).await {
            Err(ControlError::Refused { status: StatusCode::NOT_FOUND, code, .. }) if code == "not_member" => Ok(false),
            answered => answered.map(|()| true),
        }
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
        let request = Self::request(method, path, body, JSON)?;
        let (head, body) = self.send(request).await?.into_parts();
        let body = body.whole().await.map_err(ControlError::Unreachable)?;
        if head.status.is_success() {
            return serde_json::from_slice(&body)
                .map_err(|error| ControlError::Unreachable(format!("unexpected answer from Tender: {error}")));
        }
        Err(refused(head.status, &body))
    }

    /// The feed of what changes, one JSON [`Event`](tender_types::api::Event) a line.
    pub(crate) async fn events(&self) -> Result<StreamingBody, ControlError> {
        let (head, body) = self.send(Self::request(Method::GET, EVENTS, None::<&()>, JSON_LINES)?).await?.into_parts();
        if head.status.is_success() {
            return Ok(body);
        }
        Err(refused(head.status, &body.whole().await.map_err(ControlError::Unreachable)?))
    }

    async fn send(&self, request: Request) -> Result<Response<StreamingBody>, ControlError> {
        self.0.send(request).await.map_err(|error| match error {
            SendError::NotOpened(error) => ControlError::NotRunning(error.to_string()),
            error => ControlError::Unreachable(error.to_string()),
        })
    }
}

fn refused(status: StatusCode, body: &[u8]) -> ControlError {
    let ErrorBody { code, message } = serde_json::from_slice(body)
        .unwrap_or_else(|_| ErrorBody { code: status.as_str().to_owned(), message: String::from_utf8_lossy(body).into_owned() });
    ControlError::Refused { status, code, message }
}
