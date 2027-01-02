use crate::{Program, frames};
use async_trait::async_trait;
use bytes::Bytes;
use drydock_provider::{ByteStream, Content, DialError, Network, Piece, Pieces, Request, Source, WebSocket};
use http::{HeaderMap, HeaderName, HeaderValue, Response};
use rigging_part::{Joined, pipe};
use std::{io, sync::Arc};
use tokio_util::io::ReaderStream;
use url::Url;

/// The network a loaded provider reaches: drydock-host's.
pub struct Reached(pub Arc<dyn Program>);

type Headers = Vec<(String, Vec<u8>)>;
/// Headers as they cross.
fn crossing(headers: &HeaderMap) -> Headers {
    headers.iter().map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec())).collect()
}
/// Headers that crossed, each marked as holding a secret: the mark does not cross.
pub fn crossed(headers: Headers) -> Result<HeaderMap, String> {
    headers
        .into_iter()
        .map(|(name, value)| {
            let mut value = HeaderValue::from_bytes(&value).map_err(|_| "a header's value is not one".to_owned())?;
            value.set_sensitive(true);
            Ok((HeaderName::from_bytes(name.as_bytes()).map_err(|_| "a header's name is not one".to_owned())?, value))
        })
        .collect()
}
/// A request's content as it crosses: bytes, and then some of a file that drydock-host has, by its
/// number there, where to start and how many bytes.
pub type Crossing = Vec<(Vec<u8>, Option<(u64, u64, u64)>)>;
fn crossing_content(content: &Content) -> Result<Crossing, String> {
    let mut crossing = Crossing::new();
    for piece in content.pieces() {
        match piece {
            Piece::Bytes(bytes) => crossing.push((bytes.to_vec(), None)),
            Piece::Read { source, start, length } => {
                let file = source.held().ok_or("a request from a provider file can send only its own bytes and those of a put")?;
                let file = Some((file, *start, *length));
                match crossing.last_mut() {
                    Some((_, after @ None)) => *after = file,
                    _ => crossing.push((Vec::new(), file)),
                }
            }
        }
    }
    Ok(crossing)
}
/// The content that drydock-host has as the number `file`.
pub(crate) fn held(program: Arc<dyn Program>, file: u64, length: u64) -> Content {
    Content::read_from(Arc::new(Held { program, file }), length)
}
struct Held {
    program: Arc<dyn Program>,
    file: u64,
}
#[async_trait]
impl Source for Held {
    async fn read(&self, start: u64, length: u64) -> io::Result<Pieces> {
        let reader = self.program.read(self.file, start, length).await?.map_err(io::Error::other)?;
        Ok(Box::pin(ReaderStream::with_capacity(reader, drydock_provider::PIECE)))
    }
    fn held(&self) -> Option<u64> {
        Some(self.file)
    }
}
type Asked = (String, String, Headers, Option<Crossing>, Option<u64>);
fn asked(request: Request) -> Result<Asked, String> {
    let timeout = request.timeout().map(|timeout| timeout.as_millis().try_into().unwrap_or(u64::MAX));
    let content = request.body().map(crossing_content).transpose()?;
    Ok((request.method().to_string(), request.url().to_string(), crossing(request.headers()), content, timeout))
}
fn answer<T>(status: u16, headers: Headers, content: T) -> Result<Response<T>, String> {
    let mut response = Response::new(content);
    *response.status_mut() = status.try_into().map_err(|_| "not an HTTP status".to_owned())?;
    *response.headers_mut() = crossed(headers)?;
    Ok(response)
}
#[async_trait]
impl Network for Reached {
    async fn fetch(&self, request: Request) -> Result<Response<Bytes>, String> {
        let (method, url, headers, content, timeout) = asked(request)?;
        let answered = self.0.fetch(method, url, headers, content, timeout).await.map_err(|gone| gone.to_string())?;
        let (status, headers, content) = answered?;
        answer(status, headers, content.into())
    }
    async fn open(&self, request: Request) -> Result<Response<ByteStream>, String> {
        let (method, url, headers, content, timeout) = asked(request)?;
        let answered = self.0.open(method, url, headers, content, timeout).await.map_err(|gone| gone.to_string())?;
        let (status, headers, reader) = answered?;
        // Nothing is written to an answer.
        answer(status, headers, Box::new(Joined { reader, writer: pipe(1).0 }) as ByteStream)
    }
    async fn websocket(&self, url: &Url, headers: HeaderMap) -> Result<WebSocket, DialError> {
        let (writer, outgoing) = pipe(frames::WAITING);
        match self.0.websocket(url.to_string(), crossing(&headers), outgoing).await {
            Ok(Ok(reader)) => Ok(frames::socket(reader, writer)),
            Ok(Err((Some(status), body))) => Err(DialError::Refused { status, body }),
            Ok(Err((None, reason))) => Err(DialError::Io(reason)),
            Err(gone) => Err(DialError::Io(gone.to_string())),
        }
    }
}
