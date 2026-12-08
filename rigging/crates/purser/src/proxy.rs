//! The listener: one HTTP/1.1 `CONNECT` per connection, answered only once
//! the upstream side is ready, so a failure is a status rather than a
//! dropped connection.

use std::{convert::Infallible, io, sync::Arc};

use bytes::Bytes;
use http::{HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use purser_types::{Action, destination};
use rigging_http_serve::UnixServer;
use tokio::{
    io::{AsyncRead, AsyncWrite, copy_bidirectional},
    net::TcpListener,
};
use tracing::{Instrument, field::Empty, info, info_span, warn};

use crate::{
    Shared, connector,
    lifetime::Lifetime,
    registry::{Admission, Admit, Target},
    terminate,
};

pub type Body = BoxBody<Bytes, hyper::Error>;

/// Where harnesses connect.
pub enum Listener {
    Tcp(TcpListener),
    Unix(UnixServer),
}

/// Accepts until the proxy stops. `lifetime` is the proxy's: each
/// connection's tasks hold a copy, narrowed to its client once admitted.
pub async fn serve(listener: Listener, shared: Arc<Shared>, lifetime: Lifetime) -> io::Result<()> {
    loop {
        let accepted = async {
            match &listener {
                Listener::Tcp(listener) => listener.accept().await.map(|(stream, peer)| {
                    tokio::spawn(connection(stream, peer.to_string(), shared.clone(), lifetime.clone()));
                }),
                Listener::Unix(listener) => listener.accept().await.map(|stream| {
                    let peer = match stream.peer_cred() {
                        Ok(peer) => format!("unix uid={} pid={}", peer.uid(), peer.pid().unwrap_or_default()),
                        Err(_) => "unix".into(),
                    };
                    tokio::spawn(connection(stream, peer, shared.clone(), lifetime.clone()));
                }),
            }
        };
        tokio::select! {
            accepted = accepted => accepted?,
            () = lifetime.stopping() => return Ok(()),
        }
    }
}

async fn connection<IO>(stream: IO, peer: String, shared: Arc<Shared>, lifetime: Lifetime)
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let ended = lifetime.clone();
    let service = service_fn(move |request| {
        let (shared, lifetime) = (shared.clone(), lifetime.clone());
        async move { Ok::<_, Infallible>(connect(shared, lifetime, request).await) }
    });
    let connection = http1::Builder::new().serve_connection(TokioIo::new(stream), service).with_upgrades();
    tokio::select! {
        result = connection => if let Err(error) = result {
            info!(%peer, %error, "client connection ended");
        },
        () = ended.ended() => {},
    }
}

/// Why the proxy refused, as a status and an RFC 9209 `Proxy-Status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NotConnect,
    BadAuthority,
    /// The host cannot be a TLS server name.
    BadHost,
    Unauthenticated,
    NotNamed,
    Denied,
    /// Every address the destination resolved to is one the client may not reach.
    Prohibited,
    /// Inside a terminated connection: Host or SNI names another destination.
    Misdirected,
    /// Inside a terminated connection: the client or its destination was withdrawn.
    Withdrawn,
    /// The upstream connection failed; the error type is RFC 9209's.
    Upstream(&'static str),
}

impl Refusal {
    pub fn status(self) -> StatusCode {
        match self {
            Self::NotConnect | Self::NotNamed | Self::Denied | Self::Prohibited | Self::Withdrawn => StatusCode::FORBIDDEN,
            Self::Misdirected => StatusCode::MISDIRECTED_REQUEST,
            Self::BadAuthority | Self::BadHost => StatusCode::BAD_REQUEST,
            Self::Unauthenticated => StatusCode::PROXY_AUTHENTICATION_REQUIRED,
            Self::Upstream(_) => StatusCode::BAD_GATEWAY,
        }
    }

    fn proxy_status(self) -> String {
        let (error, details) = match self {
            Self::NotConnect => ("http_request_denied", "only CONNECT is proxied"),
            Self::BadAuthority => ("http_request_error", "CONNECT needs host:port"),
            Self::BadHost => ("http_request_error", "the host is not a valid TLS server name"),
            Self::Unauthenticated => ("http_request_denied", "missing or unknown client credential"),
            Self::NotNamed => ("http_request_denied", "destination not named for this client"),
            Self::Denied => ("http_request_denied", "destination denied"),
            Self::Prohibited => ("destination_ip_prohibited", "destination resolves to an address not allowed"),
            Self::Misdirected => ("http_request_denied", "Host, SNI and CONNECT authority disagree"),
            Self::Withdrawn => ("http_request_denied", "client or destination withdrawn"),
            Self::Upstream(error @ "tls_certificate_error") => {
                (error, "upstream certificate rejected; a root in upstream_roots must be a CA, not the leaf itself")
            }
            Self::Upstream(error) => (error, "upstream connection failed"),
        };
        format!("purser; error={error}; details=\"{details}\"")
    }

    pub fn respond(self) -> Response<Body> {
        let mut response = Response::new(full(self.status().canonical_reason().unwrap_or("refused")));
        *response.status_mut() = self.status();
        let headers = response.headers_mut();
        headers.insert("proxy-status", HeaderValue::from_str(&self.proxy_status()).expect("ASCII"));
        if self == Self::Unauthenticated {
            headers.insert(header::PROXY_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"purser\""));
        }
        response
    }
}

pub fn full(text: &'static str) -> Body {
    Full::new(Bytes::from_static(text.as_bytes())).map_err(|never| match never {}).boxed()
}

async fn connect(shared: Arc<Shared>, lifetime: Lifetime, request: Request<Incoming>) -> Response<Body> {
    let span = info_span!("connect", client = Empty, group = Empty, destination = Empty, action = Empty, status = Empty);
    let response = async {
        let (admission, target) = match admit(&shared, &request) {
            Ok(admitted) => admitted,
            Err(refusal) => return refusal.respond(),
        };
        record_client(&admission.client, admission.group.as_deref());
        tracing::Span::current().record("action", admission.action.as_str());
        let lifetime = lifetime.for_client(admission.close.clone());
        match admission.action {
            Action::Tunnel => match connector::connect(&target, shared.rules(&admission)).await {
                Ok(mut upstream) => {
                    tokio::spawn(
                        async move {
                            // Nothing is read before splicing, so a server that speaks first is heard.
                            let splice = async {
                                match hyper::upgrade::on(request).await {
                                    Ok(upgraded) => {
                                        if let Err(error) = copy_bidirectional(&mut TokioIo::new(upgraded), &mut upstream).await {
                                            info!(%error, "tunnel ended");
                                        }
                                    }
                                    Err(error) => warn!(%error, "CONNECT upgrade failed"),
                                }
                            };
                            tokio::select! {
                                () = splice => {},
                                () = lifetime.ended() => info!("tunnel closed after the grace"),
                            }
                        }
                        .in_current_span(),
                    );
                    Response::new(Body::default())
                }
                Err(refusal) => refusal.respond(),
            },
            Action::Terminate => match terminate::connect(&shared, &admission, &target, false).await {
                Ok(upstream) => {
                    let shared = shared.clone();
                    tokio::spawn(
                        async move {
                            match hyper::upgrade::on(request).await {
                                Ok(upgraded) => terminate::serve(shared, lifetime, admission, target, upgraded, upstream).await,
                                Err(error) => warn!(%error, "CONNECT upgrade failed"),
                            }
                        }
                        .in_current_span(),
                    );
                    Response::new(Body::default())
                }
                Err(refusal) => refusal.respond(),
            },
            Action::Deny => Refusal::Denied.respond(),
        }
    }
    .instrument(span.clone())
    .await;
    span.record("status", response.status().as_u16());
    span.in_scope(|| info!("CONNECT answered"));
    response
}

fn record_client(client: &str, group: Option<&str>) {
    let span = tracing::Span::current();
    span.record("client", client);
    if let Some(group) = group {
        span.record("group", group);
    }
}

fn admit(shared: &Shared, request: &Request<Incoming>) -> Result<(Admission, Target), Refusal> {
    if request.method() != Method::CONNECT {
        return Err(Refusal::NotConnect);
    }
    let target = request.uri().authority().and_then(|authority| destination(authority.as_str())).ok_or(Refusal::BadAuthority)?;
    tracing::Span::current().record("destination", format!("{}:{}", target.0, target.1));
    let admission =
        shared.registry.admit(request.headers().get(header::PROXY_AUTHORIZATION), &target).map_err(|refused| match refused {
            Admit::Unauthenticated => Refusal::Unauthenticated,
            Admit::NotNamed { client, group } => {
                record_client(&client, group.as_deref());
                Refusal::NotNamed
            }
        })?;
    Ok((admission, target))
}
