#![allow(dead_code)]

use std::{
    convert::Infallible,
    fs::{self, DirBuilder, Permissions},
    future::Future,
    net::SocketAddr,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{
    body::{Frame, Incoming},
    client::conn::{http1 as client_http1, http2 as client_http2},
    service::service_fn,
};
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::conn::auto,
};
use purser::{Running, authority, authority::Authority, config::Config};
use purser_types::{Action, Client, Control, Credential, Destination, Events, Form, Header, Material};
use rustls::{ClientConfig, RootCertStore, crypto::ring, pki_types::CertificateDer, pki_types::ServerName, pki_types::pem::PemObject};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_rustls::{TlsConnector, client::TlsStream};

pub type Body = BoxBody<Bytes, hyper::Error>;
pub type Handler = Arc<dyn Fn(Request<Incoming>) -> Pin<Box<dyn Future<Output = Response<Body>> + Send>> + Send + Sync>;

pub const SECRET: &str = "client-secret";
/// The controller the lab holds a stream open for, and puts its clients under.
pub const CONTROLLER: &str = "tests";

pub fn full(bytes: impl Into<Bytes>) -> Body {
    Full::new(bytes.into()).map_err(|never| match never {}).boxed()
}

/// A proxy, its own directory and an upstream CA, all in a temporary directory.
pub struct Lab {
    pub dir: TempDir,
    pub config: Config,
    pub proxy: Running,
    pub control: Control,
    /// [`CONTROLLER`]'s open event stream; dropping it starts the lease of
    /// the clients put under it.
    pub held: Option<Events>,
    /// The CA under which upstream servers' certificates are issued.
    pub upstream_certificate: PathBuf,
    upstream_ca: Arc<Authority>,
}

impl Lab {
    pub async fn start() -> Self {
        Self::start_with(|_| {}).await
    }

    pub async fn start_with(adjust: impl FnOnce(&mut Config)) -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let private = dir.path().join("private");
        DirBuilder::new().mode(0o700).create(&private).expect("private directory");
        let (ca_certificate, ca_key) = authority::generate(&private, "Test proxy CA").expect("proxy CA");
        let upstream_dir = dir.path().join("upstream");
        fs::create_dir(&upstream_dir).expect("upstream directory");
        let (upstream_certificate, upstream_key) = authority::generate(&upstream_dir, "Test upstream CA").expect("upstream CA");
        let upstream_ca = Arc::new(Authority::load(&upstream_certificate, &upstream_key, provider()).expect("upstream authority"));
        let mut config = Config {
            listen: Some("127.0.0.1:0".parse().expect("address")),
            proxy_socket: None,
            control_socket: private.join("control.sock"),
            ca_certificate,
            ca_key,
            upstream_roots: Some(upstream_certificate.clone()),
            lease_seconds: 3600,
            grace_seconds: 30,
            allow_loopback: true,
        };
        adjust(&mut config);
        let proxy = Running::start(&config).await.expect("proxy starts");
        let control = Control::new(&config.control_socket).expect("control client");
        let (_, held) = control.events(CONTROLLER).await.expect("controller stream");
        Self { dir, config, proxy, control, held: Some(held), upstream_certificate, upstream_ca }
    }

    pub fn proxy_ca(&self) -> &Path {
        &self.config.ca_certificate
    }

    /// A TLS server for `localhost` on a port of its own, trusted by the proxy.
    pub async fn upstream(&self, alpn: &[&[u8]], handler: Handler) -> Upstream {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("upstream listener");
        let address = listener.local_addr().expect("upstream address");
        let config = self
            .upstream_ca
            .server_config("localhost", true, alpn.iter().map(|protocol| protocol.to_vec()).collect())
            .expect("upstream TLS");
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { return };
                let config = config.clone();
                let handler = handler.clone();
                tokio::spawn(async move {
                    let Ok(tls) = tokio_rustls::TlsAcceptor::from(config).accept(stream).await else { return };
                    let service = service_fn(move |request| {
                        let handler = handler.clone();
                        async move { Ok::<_, Infallible>(handler(request).await) }
                    });
                    let _ = auto::Builder::new(TokioExecutor::new()).serve_connection_with_upgrades(TokioIo::new(tls), service).await;
                });
            }
        });
        Upstream { address, task }
    }

    /// Puts a client named `id` whose secret is [`SECRET`], and which may
    /// reach each of its destinations on loopback.
    pub async fn client(&self, id: &str, destinations: Vec<Destination>) {
        let private = destinations.iter().map(|named| format!("{}:{}", named.host, named.port)).collect();
        self.control.put_client(id, &client(destinations, private)).await.expect("client put");
    }

    pub async fn credential(&self, id: &str, destination: &str, form: Form, material: &str) {
        let credential = Credential {
            destinations: vec![destination.into()],
            header: Header { name: "authorization".into(), form },
            material: Material(material.into()),
            generation: 1,
            expires_at: None,
        };
        self.control.put_credential(id, &credential).await.expect("credential put");
    }

    /// `CONNECT` to `authority` as `client`, or anonymously.
    pub async fn connect(&self, authority: &str, client: Option<(&str, &str)>) -> (Head, TcpStream) {
        let stream = TcpStream::connect(self.proxy.address().expect("TCP listener")).await.expect("proxy reachable");
        connect_over(stream, authority, client).await
    }

    /// `CONNECT` as `client` with [`SECRET`], then TLS to `name` trusting the
    /// proxy's CA, offering `alpn`.
    pub async fn tls(&self, authority: &str, client: &str, name: &str, alpn: &[&[u8]]) -> TlsStream<TcpStream> {
        let (head, stream) = self.connect(authority, Some((client, SECRET))).await;
        assert_eq!(head.status, 200, "CONNECT refused: {head:?}");
        tls_over(stream, self.proxy_ca(), name, alpn).await.expect("TLS through the proxy")
    }
}

pub struct Upstream {
    pub address: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Upstream {
    pub fn authority(&self) -> String {
        format!("localhost:{}", self.address.port())
    }
}

impl Drop for Upstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// rustls 0.23.48 deprecates ring's provider for lacking post-quantum key exchange; the
// workspace selects ring and keeps aws-lc-rs out of the graph, so this use is deliberate.
#[allow(deprecated)]
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(ring::default_provider())
}

/// `CONNECT` to `authority` over `stream`, as `client` or anonymously.
pub async fn connect_over<IO>(mut stream: IO, authority: &str, client: Option<(&str, &str)>) -> (Head, IO)
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut request = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if let Some((id, secret)) = client {
        request.push_str(&format!("Proxy-Authorization: Basic {}\r\n", STANDARD.encode(format!("{id}:{secret}"))));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.expect("CONNECT sent");
    let head = read_head(&mut stream).await;
    (head, stream)
}

pub async fn tls_over<IO>(stream: IO, ca: &Path, name: &str, alpn: &[&[u8]]) -> std::io::Result<TlsStream<IO>>
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut roots = RootCertStore::empty();
    for certificate in CertificateDer::pem_file_iter(ca).expect("CA file") {
        roots.add(certificate.expect("CA certificate")).expect("root");
    }
    let mut config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
    TlsConnector::from(Arc::new(config)).connect(ServerName::try_from(name.to_owned()).expect("name"), stream).await
}

/// An HTTP/2 client over `io`.
pub async fn http2<IO>(io: IO) -> client_http2::SendRequest<Body>
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = client_http2::handshake(TokioExecutor::new(), TokioIo::new(io)).await.expect("HTTP/2 handshake");
    tokio::spawn(connection);
    sender
}

/// A request body fed chunk by chunk through the sender.
pub fn channel_body() -> (mpsc::Sender<Bytes>, Body) {
    let (sender, receiver) = mpsc::channel(4);
    (sender, Channel(receiver).boxed())
}

struct Channel(mpsc::Receiver<Bytes>);

/// A request body of exactly these frames, trailers included.
pub fn frames(frames: Vec<Frame<Bytes>>) -> Body {
    Frames(frames.into()).boxed()
}

struct Frames(std::collections::VecDeque<Frame<Bytes>>);

impl hyper::body::Body for Frames {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        Poll::Ready(self.0.pop_front().map(Ok))
    }
}

impl hyper::body::Body for Channel {
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        self.0.poll_recv(context).map(|chunk| chunk.map(|chunk| Ok(Frame::data(chunk))))
    }
}

/// An HTTP/1.1 client over `io`.
pub async fn http1<IO>(io: IO) -> client_http1::SendRequest<Body>
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (sender, connection) = client_http1::handshake(TokioIo::new(io)).await.expect("HTTP/1.1 handshake");
    tokio::spawn(connection.with_upgrades());
    sender
}

/// A driver's configuration for one client terminating `upstream`, with
/// `extra` top-level keys.
pub fn drive_config(lab: &Lab, upstream: &Upstream, token: &Path, extra: &str) -> purser::drive::DriveConfig {
    let config = format!(
        r#"
        control_socket = "{control}"
        proxy = "{proxy}"
        ca_certificate = "{ca}"
        client = "harness"
        private = ["{authority}"]
        {extra}
        [[destination]]
        host = "localhost"
        port = {port}
        action = "terminate"
        [credential]
        id = "token"
        destinations = ["{authority}"]
        header = {{ name = "authorization", form = "bearer" }}
        material_file = "{token}"
        [harness.env]
        CLAUDE_CODE_OAUTH_TOKEN = "placeholder"
        "#,
        control = lab.config.control_socket.display(),
        proxy = lab.proxy.address().expect("TCP listener"),
        ca = lab.proxy_ca().display(),
        port = upstream.address.port(),
        authority = upstream.authority(),
        token = token.display(),
    );
    toml::from_str(&config).expect("driver config")
}

/// A client under [`CONTROLLER`] whose secret is [`SECRET`].
pub fn client(destinations: Vec<Destination>, private: Vec<String>) -> Client {
    Client {
        controller: CONTROLLER.into(),
        group: Some("tests".into()),
        credential_sha256: hex(&Sha256::digest(SECRET)),
        destinations,
        private,
        unnamed: None,
        lease_seconds: None,
    }
}

/// A plain TCP server that runs `serve` on each connection.
pub async fn tcp_server<F, Fut>(serve: F) -> (SocketAddr, tokio::task::JoinHandle<()>)
where
    F: Fn(TcpStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("listener");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream));
        }
    });
    (address, task)
}

pub fn terminate(authority: &str) -> Destination {
    destination(authority, Action::Terminate)
}

pub fn destination(authority: &str, action: Action) -> Destination {
    let (host, port) = authority.rsplit_once(':').expect("host:port");
    Destination { host: host.into(), port: port.parse().expect("port"), action }
}

/// Answers with the request's method, path and headers as JSON.
pub fn echo_headers() -> Handler {
    Arc::new(|request: Request<Incoming>| {
        Box::pin(async move {
            let headers: Vec<(String, String)> = request
                .headers()
                .iter()
                .map(|(name, value)| (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned()))
                .collect();
            let body = serde_json::json!({
                "method": request.method().as_str(),
                "path": request.uri().path(),
                "version": format!("{:?}", request.version()),
                "headers": headers,
            });
            Response::new(full(body.to_string()))
        })
    })
}

pub async fn json(response: Response<Incoming>) -> serde_json::Value {
    let body = response.into_body().collect().await.expect("body").to_bytes();
    serde_json::from_slice(&body).expect("JSON body")
}

/// Values of `name` among an echoed request's headers.
pub fn header_values(echo: &serde_json::Value, name: &str) -> Vec<String> {
    echo["headers"]
        .as_array()
        .expect("headers")
        .iter()
        .filter(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str().expect("value").to_owned())
        .collect()
}

#[derive(Debug)]
pub struct Head {
    pub status: u16,
    pub text: String,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.text.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

/// Reads a response head byte by byte, so nothing after it is consumed.
pub async fn read_head<IO: tokio::io::AsyncRead + Unpin>(stream: &mut IO) -> Head {
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        let byte = stream.read_u8().await.expect("response head");
        bytes.push(byte);
    }
    let text = String::from_utf8(bytes).expect("ASCII head");
    let status = text.split(' ').nth(1).and_then(|status| status.parse().ok()).expect("status");
    Head { status, text }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn private_dir(base: &Path, name: &str) -> PathBuf {
    let path = base.join(name);
    fs::create_dir(&path).expect("directory");
    fs::set_permissions(&path, Permissions::from_mode(0o700)).expect("mode");
    path
}
