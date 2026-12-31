//! The [`Network`] a provider compiled into this program reaches its vendor through: Rigging's HTTP
//! client, and drydock-transport's WebSocket dialer.
use async_trait::async_trait;
use bytes::Bytes;
use drydock_provider::{ByteStream, DialError, Message, Network, Request, WebSocket};
use drydock_transport::websocket::{self, TlsDialer, WebSocketDialer, tungstenite};
use futures::{Sink, Stream, stream};
use http::HeaderMap;
use rigging_http_client::{HttpClient, ReqwestHttpClient, http_channel_label};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use url::Url;

pub struct HostNetwork {
    http: Arc<dyn HttpClient>,
    dialer: Arc<dyn WebSocketDialer>,
}
impl HostNetwork {
    /// Verified TLS, no proxy, no redirects and no retries.
    pub fn new() -> Result<Self, String> {
        Self::over(Arc::new(ReqwestHttpClient::restricted(None, None)?))
    }
    /// HTTP through `http`, such as a recording's.
    pub fn over(http: Arc<dyn HttpClient>) -> Result<Self, String> {
        Ok(Self { http, dialer: Arc::new(TlsDialer::new().map_err(|error| error.to_string())?) })
    }
}

fn outgoing(mut request: Request) -> reqwest::Request {
    let mut sent = reqwest::Request::new(request.method().clone(), request.url().clone());
    *sent.timeout_mut() = request.timeout().copied();
    *sent.body_mut() = request.body_mut().take().map(Into::into);
    *sent.headers_mut() = std::mem::take(request.headers_mut());
    sent
}

#[async_trait]
impl Network for HostNetwork {
    async fn fetch(&self, request: Request) -> Result<http::Response<Bytes>, String> {
        let label = http_channel_label(request.method().as_str(), request.url().as_str());
        self.http.execute(outgoing(request), &label).await
    }
    async fn open(&self, request: Request) -> Result<http::Response<ByteStream>, String> {
        let label = http_channel_label(request.method().as_str(), request.url().as_str());
        let response = self.http.execute_streaming(outgoing(request), &label).await?;
        Ok(response.map(|body| {
            drydock_provider::chunks(stream::unfold(Some(body), |body| async move {
                let mut body = body?;
                match body.chunk().await {
                    Ok(Some(chunk)) => Some((Ok(chunk), Some(body))),
                    Ok(None) => None,
                    Err(error) => Some((Err(io::Error::other(error)), None)),
                }
            }))
        }))
    }
    async fn websocket(&self, url: &Url, headers: HeaderMap) -> Result<WebSocket, DialError> {
        match self.dialer.dial(url.as_str(), headers).await {
            Ok(socket) => Ok(messages(socket)),
            Err(websocket::DialError::Refused { status, body }) => Err(DialError::Refused { status, body }),
            Err(websocket::DialError::Io(error)) => Err(DialError::Io(error.to_string())),
        }
    }
}

/// A dialled WebSocket as a provider reads and writes one.
pub fn messages(socket: websocket::WebSocket) -> WebSocket {
    Box::pin(Messages(socket))
}
struct Messages(websocket::WebSocket);
impl Stream for Messages {
    type Item = io::Result<Message>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            return Poll::Ready(match std::task::ready!(Pin::new(&mut self.0).poll_next(cx)) {
                Some(Ok(tungstenite::Message::Text(text))) => Some(Ok(Message::Text(text.as_str().to_owned()))),
                Some(Ok(tungstenite::Message::Binary(bytes))) => Some(Ok(Message::Binary(bytes))),
                Some(Ok(tungstenite::Message::Close(_))) => Some(Ok(Message::Close)),
                Some(Ok(_)) => continue,
                Some(Err(error)) => Some(Err(io::Error::other(error))),
                None => None,
            });
        }
    }
}
impl Sink<Message> for Messages {
    type Error = io::Error;
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_ready(cx).map_err(io::Error::other)
    }
    fn start_send(mut self: Pin<&mut Self>, message: Message) -> io::Result<()> {
        let message = match message {
            Message::Text(text) => tungstenite::Message::text(text),
            Message::Binary(bytes) => tungstenite::Message::Binary(bytes),
            Message::Close => tungstenite::Message::Close(None),
        };
        Pin::new(&mut self.0).start_send(message).map_err(io::Error::other)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx).map_err(io::Error::other)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_close(cx).map_err(io::Error::other)
    }
}
