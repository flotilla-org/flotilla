//! Sprites' relay, the same source compiled in and as WASM. `carry` is
//! drydock-host's `kit::relay::carry` and `framing` its `sprites::FRAMING`; what
//! differs is that the socket is any stream and sink of messages, and that who
//! runs a spawned task is handed in.
use async_trait::async_trait;
use futures::{Sink, SinkExt, Stream, StreamExt, future::BoxFuture};
use std::{io, pin::Pin};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const STDIN_FRAME: usize = 32 << 10;

pub trait ReadWrite: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ReadWrite for T {}
pub type ByteStream = Box<dyn ReadWrite>;

#[derive(Debug)]
pub enum Message {
    Binary(Vec<u8>),
    Text(String),
    Close,
}
pub trait Messages: Stream<Item = io::Result<Message>> + Sink<Message, Error = io::Error> + Send {}
impl<T: Stream<Item = io::Result<Message>> + Sink<Message, Error = io::Error> + Send> Messages for T {}
pub type Socket = Pin<Box<dyn Messages>>;

#[derive(Debug)]
pub enum DialError {
    Refused { status: u16, body: String },
    Io(String),
}
#[async_trait]
pub trait Host: Send + Sync {
    async fn dial(&self, url: &str, headers: Vec<(String, String)>) -> Result<Socket, DialError>;
    fn spawn(&self, task: BoxFuture<'static, ()>);
}

/// What `Sprites::relay` does: dial exec with the credential, then carry.
pub async fn relay(host: &dyn Host, url: &str, credential: &str) -> Result<ByteStream, String> {
    let url = format!("{url}?cmd=/opt/drydock/drydock-agent&cmd=--bridge&user=root");
    let headers = vec![("authorization".into(), format!("Bearer {credential}")), ("sprites-api-beta".into(), "2026-12-01".into())];
    let socket = host.dial(&url, headers).await.map_err(|error| match error {
        DialError::Refused { status, body } => format!("Sprites exec WebSocket HTTP {status}: {body}"),
        DialError::Io(error) => format!("Sprites exec WebSocket transport failed: {error}"),
    })?;
    let (stream, task) = carry(socket);
    host.spawn(Box::pin(task));
    Ok(stream)
}

enum Frame {
    Stdout(Vec<u8>),
    Other,
    End,
}
fn stdin(bytes: &[u8]) -> Message {
    Message::Binary(if bytes.is_empty() { vec![4] } else { [&[0][..], bytes].concat() })
}
fn output(message: Message) -> Option<Frame> {
    let Message::Binary(frame) = message else { return Some(Frame::Other) };
    match frame.split_first() {
        Some((1, bytes)) => Some(Frame::Stdout(bytes.to_vec())),
        Some((2, _)) => Some(Frame::Other),
        Some((3, _)) => Some(Frame::End),
        _ => None,
    }
}
fn carry(socket: Socket) -> (ByteStream, impl Future<Output = ()> + Send + 'static) {
    let (near, far) = tokio::io::duplex(1 << 16);
    let (mut frames_out, mut frames_in) = socket.split();
    let (mut reader, mut writer) = tokio::io::split(far);
    let input = async move {
        let mut buffer = vec![0; STDIN_FRAME];
        loop {
            let read = reader.read(&mut buffer).await.unwrap_or(0);
            if frames_out.send(stdin(&buffer[..read])).await.is_err() || read == 0 {
                break;
            }
        }
        std::future::pending::<()>().await
    };
    let output = async move {
        while let Some(Ok(message)) = frames_in.next().await {
            if let Message::Close = message {
                break;
            }
            match output(message) {
                Some(Frame::Stdout(bytes)) if writer.write_all(&bytes).await.is_ok() => {}
                Some(Frame::Other) => {}
                _ => break,
            }
        }
        let _ = writer.shutdown().await;
    };
    let task = async move {
        futures::future::select(Box::pin(input), Box::pin(output)).await;
    };
    (Box::new(near), task)
}
