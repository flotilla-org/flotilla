//! A terminated destination: TLS ended under a minted leaf, each request
//! forwarded over the proxy's own TLS connection to the destination with the
//! client's bound credentials written on.

use std::{
    convert::Infallible,
    io,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use http::{HeaderMap, HeaderName, HeaderValue, Request, Response, StatusCode, Uri, Version, header};
use http_body_util::BodyExt;
use hyper::{
    body::Incoming,
    client::conn::{http1 as client_http1, http2 as client_http2},
    server::conn::{http1 as server_http1, http2 as server_http2},
    service::service_fn,
    upgrade::Upgraded,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use purser_types::destination;
use rustls::pki_types::ServerName;
use tokio::{io::copy_bidirectional, net::TcpStream, time::timeout};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tracing::{Instrument, field::Empty, info, info_span, warn};

use crate::{
    Shared, authority,
    connector::{self, bare},
    lifetime::Lifetime,
    proxy::{Body, Refusal},
    registry::{Admission, Target},
};

const TLS_TIMEOUT: Duration = Duration::from_secs(10);

pub type Upstream = TlsStream<TcpStream>;

const H2: &[u8] = b"h2";
/// Idle HTTP/1.1 connections kept per client connection; more are closed.
const IDLE_LIMIT: usize = 4;

/// Connects to the destination through the connector and completes TLS
/// with it, checking its certificate against the destination's name and
/// offering HTTP/2 unless `h1_only`.
pub async fn connect(shared: &Shared, admission: &Admission, target: &Target, h1_only: bool) -> Result<Upstream, Refusal> {
    let tcp = connector::connect(target, shared.rules(admission)).await?;
    let name = ServerName::try_from(bare(&target.0).to_owned()).map_err(|_| Refusal::BadHost)?;
    let tls = if h1_only { &shared.upstream_h1 } else { &shared.upstream_tls };
    match timeout(TLS_TIMEOUT, TlsConnector::from(tls.clone()).connect(name, tcp)).await {
        Ok(Ok(tls)) => Ok(tls),
        Ok(Err(error)) => Err(Refusal::Upstream(tls_error(&error))),
        Err(_) => Err(Refusal::Upstream("connection_timeout")),
    }
}

fn tls_error(error: &io::Error) -> &'static str {
    match error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(_)) => "tls_certificate_error",
        Some(rustls::Error::AlertReceived(_)) => "tls_alert_received",
        _ => "tls_protocol_error",
    }
}

struct Connection {
    shared: Arc<Shared>,
    lifetime: Lifetime,
    admission: Admission,
    target: Target,
    destination: String,
    /// The client's TLS asked for another name than the CONNECT's host.
    misdirected: bool,
    sni: String,
    pool: Arc<Pool>,
}

/// Ends the client's TLS and serves its requests until either side closes.
/// The client is offered HTTP/2 only when the destination chose it, so
/// neither side speaks HTTP/2 unless both can.
pub async fn serve(shared: Arc<Shared>, lifetime: Lifetime, admission: Admission, target: Target, upgraded: Upgraded, upstream: Upstream) {
    let ended = lifetime.clone();
    tokio::select! {
        () = serve_until_closed(shared, lifetime, admission, target, upgraded, upstream) => {},
        () = ended.ended() => info!("terminated connection closed after the grace"),
    }
}

async fn serve_until_closed(
    shared: Arc<Shared>,
    lifetime: Lifetime,
    admission: Admission,
    target: Target,
    upgraded: Upgraded,
    upstream: Upstream,
) {
    let alpn =
        if upstream.get_ref().1.alpn_protocol() == Some(H2) { vec![H2.to_vec(), b"http/1.1".to_vec()] } else { vec![b"http/1.1".to_vec()] };
    let mut misdirected = false;
    let mut sni = String::new();
    let accepted = authority::accept(TokioIo::new(upgraded), |hello| {
        // The leaf names what the client asked for, so a mismatch reaches
        // HTTP and is answered with 421 rather than failing the handshake.
        let name = hello.server_name().map(str::to_ascii_lowercase).unwrap_or_else(|| bare(&target.0).to_owned());
        misdirected = name != bare(&target.0);
        sni.clone_from(&name);
        shared.authority.server_config(&name, !misdirected, alpn)
    })
    .await;
    let tls = match accepted {
        Ok(tls) => tls,
        Err(error) => {
            info!(%error, "client TLS handshake failed");
            return;
        }
    };
    let pool = Arc::new(Pool::default());
    match handshake(upstream).await {
        Ok(sender) => pool.release(sender),
        Err(refusal) => warn!(?refusal, "upstream HTTP handshake failed"),
    }
    let destination = format!("{}:{}", target.0, target.1);
    let connection = Arc::new(Connection { shared, lifetime, admission, target, destination, misdirected, sni, pool });
    let service = service_fn(move |request| forward(connection.clone(), request));
    let client_h2 = tls.get_ref().1.alpn_protocol() == Some(H2);
    let io = TokioIo::new(tls);
    let served = if client_h2 {
        server_http2::Builder::new(TokioExecutor::new()).serve_connection(io, service).await
    } else {
        server_http1::Builder::new().serve_connection(io, service).with_upgrades().await
    };
    if let Err(error) = served {
        info!(%error, "terminated connection ended");
    }
}

async fn forward(connection: Arc<Connection>, request: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let admission = &connection.admission;
    let span = info_span!(
        "request",
        client = admission.client.as_str(),
        group = admission.group.as_deref(),
        destination = connection.destination.as_str(),
        action = "terminate",
        method = request.method().as_str(),
        path = request.uri().path(),
        status = Empty,
    );
    let response = send(&connection, request).instrument(span.clone()).await.unwrap_or_else(Refusal::respond);
    span.record("status", response.status().as_u16());
    span.in_scope(|| info!("request answered"));
    Ok(response)
}

async fn send(connection: &Connection, mut request: Request<Incoming>) -> Result<Response<Body>, Refusal> {
    let Some(authority) = request_authority(&request) else {
        info!("misdirected: Host and :authority disagree, or no Host");
        return Err(Refusal::Misdirected);
    };
    if connection.misdirected {
        info!(sni = connection.sni.as_str(), "misdirected: SNI names another host");
        return Err(Refusal::Misdirected);
    }
    if destination_of(&authority).as_ref() != Some(&connection.target) {
        info!(authority = authority.as_str(), "misdirected: the request names another host");
        return Err(Refusal::Misdirected);
    }
    let injections = connection
        .shared
        .registry
        .request(&connection.admission.client, connection.admission.epoch, &connection.target)
        .map_err(|_| Refusal::Withdrawn)?;
    let client_version = request.version();
    let upgrade = upgrade_protocol(&request);
    let trailers = wants_trailers(request.headers());
    strip_hop_by_hop(request.headers_mut());
    if trailers {
        request.headers_mut().insert(header::TE, HeaderValue::from_static("trailers"));
    }
    for (name, value) in injections {
        // `insert` replaces every value the client sent under that name.
        request.headers_mut().insert(name, value);
    }
    if let Some(protocol) = upgrade {
        return send_upgrade(connection, request, &authority, protocol).await;
    }
    let mut sender = connection.pool.take(connection).await?;
    fit(&mut request, sender.version(), &authority)?;
    let response = sender.send(request).await.map_err(|_| Refusal::Upstream("connection_terminated"))?;
    connection.pool.release(sender);
    let mut response = response.map(|body| body.boxed());
    strip_hop_by_hop(response.headers_mut());
    *response.version_mut() = client_version;
    Ok(response)
}

/// An HTTP/1.1 upgrade, such as a WebSocket: sent over a connection of its
/// own, and once both sides switch, spliced as bytes.
async fn send_upgrade(
    connection: &Connection,
    mut request: Request<Incoming>,
    authority: &str,
    protocol: HeaderValue,
) -> Result<Response<Body>, Refusal> {
    let client_side = hyper::upgrade::on(&mut request);
    request.headers_mut().insert(header::UPGRADE, protocol);
    request.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    let upstream = connect(&connection.shared, &connection.admission, &connection.target, true).await?;
    let mut sender = handshake(upstream).await?;
    fit(&mut request, Version::HTTP_11, authority)?;
    let mut response = sender.send(request).await.map_err(|_| Refusal::Upstream("connection_terminated"))?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS {
        strip_hop_by_hop(response.headers_mut());
        return Ok(response.map(|body| body.boxed()));
    }
    let upstream_side = hyper::upgrade::on(&mut response);
    let lifetime = connection.lifetime.clone();
    tokio::spawn(
        async move {
            let splice = async {
                match tokio::try_join!(client_side, upstream_side) {
                    Ok((client, upstream)) => {
                        if let Err(error) = copy_bidirectional(&mut TokioIo::new(client), &mut TokioIo::new(upstream)).await {
                            info!(%error, "upgraded connection ended");
                        }
                    }
                    Err(error) => info!(%error, "upgrade not completed"),
                }
            };
            tokio::select! {
                () = splice => {},
                () = lifetime.ended() => info!("upgraded connection closed after the grace"),
            }
        }
        .in_current_span(),
    );
    Ok(response.map(|body| body.boxed()))
}

/// The protocol an HTTP/1.1 request asks to switch to. An HTTP/2 extended
/// CONNECT (a WebSocket over HTTP/2) is never offered to the client, since
/// hyper's server leaves it off, so clients fall back to HTTP/1.1 upgrades.
fn upgrade_protocol(request: &Request<Incoming>) -> Option<HeaderValue> {
    let asks = request
        .headers()
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.split(',').any(|token| token.trim().eq_ignore_ascii_case("upgrade")));
    (request.version() == Version::HTTP_11 && asks).then(|| request.headers().get(header::UPGRADE).cloned()).flatten()
}

fn wants_trailers(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::TE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.split(',').any(|token| token.trim().eq_ignore_ascii_case("trailers")))
}

/// Shapes a request for the version the upstream connection speaks: an
/// absolute URI and no Host for HTTP/2, an origin-form URI and a Host for
/// HTTP/1.1.
fn fit(request: &mut Request<Incoming>, version: Version, authority: &str) -> Result<(), Refusal> {
    let path = request.uri().path_and_query().map_or("/", |path| path.as_str()).to_owned();
    let uri = if version == Version::HTTP_2 {
        request.headers_mut().remove(header::HOST);
        format!("https://{authority}{path}")
    } else {
        let host = HeaderValue::from_str(authority).map_err(|_| Refusal::Misdirected)?;
        request.headers_mut().insert(header::HOST, host);
        path
    };
    *request.uri_mut() = uri.parse::<Uri>().map_err(|_| Refusal::Misdirected)?;
    *request.version_mut() = version;
    Ok(())
}

/// The authority a request names: its URI's if absolute, else its Host.
/// A request naming two that differ names none.
fn request_authority(request: &Request<Incoming>) -> Option<String> {
    let host = request.headers().get(header::HOST).map(|host| host.to_str().ok().map(str::to_ascii_lowercase));
    match (request.uri().authority(), host) {
        (_, Some(None)) => None,
        (Some(authority), Some(Some(host))) if authority.as_str().to_ascii_lowercase() != host => None,
        (Some(authority), _) => Some(authority.as_str().to_owned()),
        (None, host) => host.flatten(),
    }
}

/// An authority as a destination, with HTTPS's port when none is given.
fn destination_of(authority: &str) -> Option<Target> {
    destination(authority).or_else(|| destination(&format!("{authority}:443")))
}

enum Sender {
    H1(client_http1::SendRequest<Incoming>),
    H2(client_http2::SendRequest<Incoming>),
}

impl Sender {
    fn version(&self) -> Version {
        match self {
            Self::H1(_) => Version::HTTP_11,
            Self::H2(_) => Version::HTTP_2,
        }
    }

    async fn send(&mut self, request: Request<Incoming>) -> hyper::Result<Response<Incoming>> {
        match self {
            Self::H1(sender) => sender.send_request(request).await,
            Self::H2(sender) => sender.send_request(request).await,
        }
    }
}

async fn handshake(upstream: Upstream) -> Result<Sender, Refusal> {
    let refused = |_| Refusal::Upstream("http_protocol_error");
    if upstream.get_ref().1.alpn_protocol() == Some(H2) {
        let (sender, driver) = client_http2::handshake(TokioExecutor::new(), TokioIo::new(upstream)).await.map_err(refused)?;
        tokio::spawn(async move {
            if let Err(error) = driver.await {
                info!(%error, "upstream connection ended");
            }
        });
        return Ok(Sender::H2(sender));
    }
    let (sender, driver) = client_http1::handshake(TokioIo::new(upstream)).await.map_err(refused)?;
    tokio::spawn(async move {
        if let Err(error) = driver.with_upgrades().await {
            info!(%error, "upstream connection ended");
        }
    });
    Ok(Sender::H1(sender))
}

/// Connections to the destination: one shared HTTP/2 connection, or idle
/// HTTP/1.1 ones.
#[derive(Default)]
struct Pool {
    h2: Mutex<Option<client_http2::SendRequest<Incoming>>>,
    idle: Mutex<Vec<client_http1::SendRequest<Incoming>>>,
}

impl Pool {
    async fn take(&self, connection: &Connection) -> Result<Sender, Refusal> {
        if let Some(sender) = self.h2.lock().expect("pool").clone().filter(|sender| !sender.is_closed()) {
            return Ok(Sender::H2(sender));
        }
        while let Some(sender) = self.idle.lock().expect("pool").pop() {
            if sender.is_ready() {
                return Ok(Sender::H1(sender));
            }
        }
        let sender = handshake(connect(&connection.shared, &connection.admission, &connection.target, false).await?).await?;
        if let Sender::H2(shared) = &sender {
            *self.h2.lock().expect("pool") = Some(shared.clone());
        }
        Ok(sender)
    }

    /// Keeps an HTTP/2 connection for every request, and returns an
    /// HTTP/1.1 one once its response has been read to the end.
    fn release(self: &Arc<Self>, sender: Sender) {
        match sender {
            Sender::H2(sender) => {
                let mut h2 = self.h2.lock().expect("pool");
                if h2.as_ref().is_none_or(|held| held.is_closed()) {
                    *h2 = Some(sender);
                }
            }
            Sender::H1(mut sender) => {
                let pool: Weak<Self> = Arc::downgrade(self);
                tokio::spawn(async move {
                    if sender.ready().await.is_ok()
                        && let Some(pool) = pool.upgrade()
                    {
                        let mut idle = pool.idle.lock().expect("pool");
                        if idle.len() < IDLE_LIMIT {
                            idle.push(sender);
                        }
                    }
                });
            }
        }
    }
}

/// Removes the headers that describe one hop, not the message.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let listed: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in listed {
        headers.remove(name);
    }
    for name in [
        header::CONNECTION,
        header::PROXY_AUTHORIZATION,
        header::PROXY_AUTHENTICATE,
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
    ] {
        headers.remove(name);
    }
    for name in ["keep-alive", "proxy-connection"] {
        headers.remove(name);
    }
}
