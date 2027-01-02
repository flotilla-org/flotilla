use std::{future::pending, io, net::IpAddr, sync::Arc, thread, time::Duration};

use async_trait::async_trait;
use futures_channel::{mpsc, oneshot};
use futures_util::{
    SinkExt, StreamExt,
    future::{Either, select},
    pin_mut,
};
use rigging_stream::ByteStream;
use rustls::{ClientConfig, crypto::ring, pki_types::ServerName};
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::{
    net::TcpStream,
    runtime::{Builder, Handle},
    sync::OnceCell,
    time::{sleep, timeout},
};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{Message, http::Uri, protocol::WebSocketConfig},
};

use super::{HubPlatform, WebSocket, ends::ends};
use crate::Platform;

/// What a socket reads at once. Its buffers never shrink.
const BUFFER: usize = 16 * 1024;
/// The largest message a hub sends is its list of the keys that are out.
const MAX_MESSAGE: usize = 64 * 1024;
/// How long a socket has to send its last words once the program dropped it.
const LAST_WORDS: Duration = Duration::from_secs(10);

/// A [`HubPlatform`] over Tokio's sockets and clock, which any runtime, or none,
/// can use. They are on one thread of its own, so they don't depend on the
/// runtime that asked for them. It ends with the last thing that uses it.
#[derive(Clone)]
pub struct TokioPlatform {
    runtime: Handle,
    /// Each thing that uses the thread has one.
    user: mpsc::Sender<()>,
    /// Made when it is first needed, as it reads this system's certificates.
    tls: Arc<OnceCell<TlsConnector>>,
}

// rustls 0.23.48 deprecates ring's provider for lacking post-quantum key exchange; the
// workspace selects ring and keeps aws-lc-rs out of the graph, so this use is deliberate.
#[allow(deprecated)]
fn connector() -> io::Result<TlsConnector> {
    let mut tls = ClientConfig::builder_with_provider(Arc::new(ring::default_provider()))
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.with_platform_verifier())
        .map_err(io::Error::other)?
        .with_no_client_auth();
    // A WebSocket begins as an HTTP/1.1 request.
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(tls).into())
}

impl TokioPlatform {
    pub fn new() -> io::Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let (user, mut users) = mpsc::channel(0);
        let handle = runtime.handle().clone();
        thread::Builder::new()
            .name("hub-sockets".into())
            .spawn(move || runtime.block_on(async { while users.next().await.is_some() {} }))?;
        Ok(Self { runtime: handle, user, tls: Arc::default() })
    }

    async fn dial(tls: Arc<OnceCell<TlsConnector>>, url: String) -> io::Result<WebSocketStream<ByteStream>> {
        let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidInput, format!("{reason}: {url}"));
        let uri: Uri = url.parse().map_err(|_| invalid("not a URL"))?;
        let secure = match uri.scheme_str() {
            Some("wss") => true,
            Some("ws") => false,
            _ => return Err(invalid("not a WebSocket's URL")),
        };
        let host = uri.host().ok_or_else(|| invalid("no host"))?;
        let host = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
        let loopback = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback());
        if !secure && !loopback {
            return Err(invalid("only this machine may be reached unencrypted"));
        }
        let tcp = TcpStream::connect((host, uri.port_u16().unwrap_or(if secure { 443 } else { 80 }))).await?;
        tcp.set_nodelay(true)?;
        let stream: ByteStream = if secure {
            let name = ServerName::try_from(host.to_owned()).map_err(|_| invalid("not a server's name"))?;
            Box::new(tls.get_or_try_init(|| async { connector() }).await?.connect(name, tcp).await?)
        } else {
            Box::new(tcp)
        };
        let config = WebSocketConfig::default()
            .read_buffer_size(BUFFER)
            .write_buffer_size(BUFFER)
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        Ok(client_async_with_config(&url, stream, Some(config)).await.map_err(io::Error::other)?.0)
    }
}

/// Carries messages between the program's ends of two channels and the socket.
async fn carry(socket: WebSocketStream<ByteStream>, mut heard: mpsc::Sender<io::Result<Vec<u8>>>, mut saying: mpsc::Receiver<Vec<u8>>) {
    let (mut sink, mut source) = socket.split();
    let outward = async {
        while let Some(message) = saying.next().await {
            if sink.send(Message::Binary(message.into())).await.is_err() {
                // Why it ended is for the other direction to say.
                return pending().await;
            }
        }
        let _ = timeout(LAST_WORDS, sink.close()).await;
    };
    let inward = async {
        while let Some(message) = source.next().await {
            let message = match message {
                Ok(Message::Binary(message)) => Ok(message.into()),
                Ok(Message::Close(_)) => return,
                Ok(_) => continue,
                Err(error) => Err(io::Error::other(error)),
            };
            if heard.send(message).await.is_err() {
                // The program dropped it: what it said last is still sent.
                return pending().await;
            }
        }
    };
    pin_mut!(outward, inward);
    select(outward, inward).await;
}

#[async_trait]
impl Platform for TokioPlatform {
    async fn sleep(&self, time: Duration) {
        let (mut tell, told) = oneshot::channel::<()>();
        let user = self.user.clone();
        self.runtime.spawn(async move {
            let _user = user;
            let sleep = sleep(time);
            pin_mut!(sleep);
            // Gone with whoever waited for it.
            select(sleep, tell.cancellation()).await;
        });
        let _ = told.await;
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
        Ok(bytes)
    }
}

#[async_trait]
impl HubPlatform for TokioPlatform {
    async fn web_socket(&self, url: &str) -> io::Result<Box<dyn WebSocket>> {
        let (mut tell, told) = oneshot::channel();
        let (user, tls, url) = (self.user.clone(), self.tls.clone(), url.to_owned());
        self.runtime.spawn(async move {
            let _user = user;
            let dial = Self::dial(tls, url);
            pin_mut!(dial);
            let dialed = match select(dial, tell.cancellation()).await {
                Either::Left((dialed, _)) => dialed,
                Either::Right(_) => return,
            };
            let socket = match dialed {
                Ok(socket) => socket,
                Err(error) => {
                    let _ = tell.send(Err(error));
                    return;
                }
            };
            let (near, heard, saying) = ends();
            if tell.send(Ok(near)).is_ok() {
                carry(socket, heard, saying).await;
            }
        });
        Ok(Box::new(told.await.map_err(|_| io::Error::other("the sockets' thread is gone"))??))
    }
}
