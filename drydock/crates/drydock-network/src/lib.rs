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
    *sent.body_mut() = request.body_mut().take().map(|content| match content.bytes() {
        Some(bytes) => bytes.clone().into(),
        None => reqwest::Body::wrap(content.body()),
    });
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

#[cfg(test)]
mod tests {
    use super::*;
    use drydock_provider::{Content, Pieces, Source};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Gives `self.0`, whatever length was said.
    struct Given(&'static [u8]);
    #[async_trait]
    impl Source for Given {
        async fn read(&self, _: u64, _: u64) -> io::Result<Pieces> {
            Ok(Box::pin(stream::iter([Ok(Bytes::from_static(self.0))])))
        }
    }
    /// A request of six bytes from `source`: what the server read, and the client's result.
    async fn sent(source: Given) -> (String, Result<http::Response<Bytes>, String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let mut request = Request::new(http::Method::PUT, url.parse().unwrap());
        *request.body_mut() = Some(Content::read_from(Arc::new(source), 6));
        let server = async {
            let (mut connection, _) = listener.accept().await.unwrap();
            let mut read = Vec::new();
            while !read.ends_with(b"abcdef") && connection.read_buf(&mut read).await.is_ok_and(|read| read > 0) {}
            if read.ends_with(b"abcdef") {
                connection.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await.unwrap();
            }
            String::from_utf8(read).unwrap()
        };
        let network = HostNetwork::new().unwrap();
        tokio::join!(server, network.fetch(request))
    }

    // So a vendor can tell a file that was cut off from a whole one.
    #[tokio::test]
    async fn a_body_read_from_a_source_states_its_length_and_ends_early_only_with_the_connection() {
        let (read, answer) = sent(Given(b"abcdef")).await;
        assert!(read.contains("content-length: 6\r\n") && read.ends_with("\r\n\r\nabcdef"), "{read}");
        assert_eq!(answer.unwrap().status(), 200);
        let (read, answer) = sent(Given(b"abc")).await;
        assert!(!read.contains("abcdef"), "{read}");
        answer.unwrap_err();
    }
}
