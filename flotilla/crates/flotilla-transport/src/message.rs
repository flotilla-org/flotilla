#[cfg(unix)]
use std::path::Path;
use std::{io::Cursor, pin::Pin, sync::OnceLock};

use flotilla_protocol::{
    framing::{message_line, write_line},
    versions::Interface,
    Message,
};
#[cfg(unix)]
use tokio::net::UnixStream;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader, BufWriter},
    sync::Mutex,
};

use crate::memory::{memory_session_pair, Session};
#[cfg(unix)]
use crate::traffic::Tracked;

type StreamReader = tokio::io::Lines<BufReader<tokio::io::Chain<Cursor<Vec<u8>>, Pin<Box<dyn AsyncRead + Send>>>>>;

enum MessageSessionInner {
    Memory(Session<Message>),
    Stream { reader: Box<Mutex<StreamReader>>, writer: Mutex<BufWriter<Pin<Box<dyn AsyncWrite + Send>>>> },
}

pub struct MessageSession {
    inner: MessageSessionInner,
    /// The interface spoken over it, and the version of that its two sides agreed.
    agreed: OnceLock<(Interface, u32)>,
}

impl MessageSession {
    fn new(inner: MessageSessionInner) -> Self {
        Self { inner, agreed: OnceLock::new() }
    }

    /// Writes from here on as the two sides agreed: `version` of `interface`.
    pub fn agreed(&self, interface: Interface, version: u32) {
        self.agreed.set((interface, version)).expect("a session's sides say Hello once");
    }

    pub async fn read(&self) -> Result<Option<Message>, String> {
        match &self.inner {
            MessageSessionInner::Memory(session) => session.reader.recv().await,
            MessageSessionInner::Stream { reader, .. } => match reader.lock().await.next_line().await {
                // Parse failures are treated as fatal protocol errors so higher layers can
                // tear down the session instead of continuing on a desynchronized stream.
                Ok(Some(line)) => serde_json::from_str(&line).map(Some).map_err(|e| format!("failed to parse message: {e}")),
                Ok(None) => Ok(None),
                Err(e) => Err(format!("failed to read message: {e}")),
            },
        }
    }

    pub async fn write(&self, msg: Message) -> Result<(), String> {
        match &self.inner {
            MessageSessionInner::Memory(session) => session.writer.send(msg).await,
            MessageSessionInner::Stream { writer, .. } => {
                let line = match self.agreed.get() {
                    Some((interface, version)) => interface.speaking(*version, || message_line(&msg)),
                    None => message_line(&msg),
                }?;
                write_line(&mut *writer.lock().await, &line).await
            }
        }
    }
}

#[cfg(unix)]
pub async fn connect_unix_message_session(socket_path: &Path) -> Result<MessageSession, String> {
    // A connection is traffic before its first byte: the listener's runtime wakes to accept it.
    crate::traffic::moved();
    let stream = UnixStream::connect(socket_path).await.map_err(|e| format!("failed to connect to {}: {e}", socket_path.display()))?;
    Ok(unix_message_session(stream))
}

#[cfg(unix)]
pub fn unix_message_session(stream: UnixStream) -> MessageSession {
    unix_message_session_with_prefix(stream, Vec::new())
}

#[cfg(unix)]
pub fn unix_message_session_with_prefix(stream: UnixStream, prefix: Vec<u8>) -> MessageSession {
    let (read_half, write_half) = stream.into_split();
    stream_message_session_with_prefix(Tracked::new(read_half), Tracked::new(write_half), prefix)
}

/// Construct a newline-delimited JSON session over independently owned streams.
pub fn stream_message_session<R, W>(reader: R, writer: W) -> MessageSession
where
    R: AsyncRead + Send + 'static,
    W: AsyncWrite + Send + 'static,
{
    stream_message_session_with_prefix(reader, writer, Vec::new())
}

/// Replay bytes consumed during protocol detection before reading the stream.
pub fn stream_message_session_with_prefix<R, W>(reader: R, writer: W, prefix: Vec<u8>) -> MessageSession
where
    R: AsyncRead + Send + 'static,
    W: AsyncWrite + Send + 'static,
{
    let reader: Pin<Box<dyn AsyncRead + Send>> = Box::pin(reader);
    let writer: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(writer);
    MessageSession::new(MessageSessionInner::Stream {
        reader: Box::new(Mutex::new(BufReader::new(Cursor::new(prefix).chain(reader)).lines())),
        writer: Mutex::new(BufWriter::new(writer)),
    })
}

pub fn message_session_pair() -> (MessageSession, MessageSession) {
    let (left, right) = memory_session_pair();
    (MessageSession::new(MessageSessionInner::Memory(left)), MessageSession::new(MessageSessionInner::Memory(right)))
}
