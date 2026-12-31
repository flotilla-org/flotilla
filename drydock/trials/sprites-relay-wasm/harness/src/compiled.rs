//! The relay compiled in: tungstenite's socket straight to the shared source.
use drydock_transport::websocket::{DialError as Refusal, TlsDialer, WebSocketDialer, tungstenite};
use futures::{SinkExt, StreamExt, future::BoxFuture};
use relay::{ByteStream, DialError, Host, Message, Socket};
use std::io;
pub struct Compiled(pub TlsDialer);
pub fn headers(headers: Vec<(String, String)>) -> tungstenite::http::HeaderMap {
    use tungstenite::http::{HeaderName, HeaderValue};
    headers.into_iter().map(|(n, v)| (n.parse::<HeaderName>().unwrap(), v.parse::<HeaderValue>().unwrap())).collect()
}
#[async_trait::async_trait]
impl Host for Compiled {
    async fn dial(&self, url: &str, h: Vec<(String, String)>) -> Result<Socket, DialError> {
        let socket = self.0.dial(url, headers(h)).await.map_err(|e| match e {
            Refusal::Refused { status, body } => DialError::Refused { status, body },
            Refusal::Io(e) => DialError::Io(e.to_string()),
        })?;
        let socket = socket
            .filter_map(async |m| match m {
                Ok(tungstenite::Message::Binary(b)) => Some(Ok(Message::Binary(b.into()))),
                Ok(tungstenite::Message::Text(t)) => Some(Ok(Message::Text(t.to_string()))),
                Ok(tungstenite::Message::Close(_)) => Some(Ok(Message::Close)),
                Ok(_) => None,
                Err(e) => Some(Err(io::Error::other(e))),
            })
            .sink_map_err(io::Error::other)
            .with(async |m| {
                Ok::<_, io::Error>(match m {
                    Message::Binary(b) => tungstenite::Message::binary(b),
                    Message::Text(t) => tungstenite::Message::text(t),
                    Message::Close => tungstenite::Message::Close(None),
                })
            });
        Ok(Box::pin(socket))
    }
    fn spawn(&self, task: BoxFuture<'static, ()>) {
        tokio::spawn(task);
    }
}
pub async fn open(host: &Compiled, url: &str) -> Result<ByteStream, String> {
    relay::relay(host, url, "key-1").await
}
