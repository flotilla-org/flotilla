//! The server's end of one surface WebSocket, and what it holds between messages.
//!
//! tungstenite copies each message into a buffer that grows to the largest one sent and never shrinks.
//! So it reads, and writes control frames alone; a message goes to the stream from the bytes it was
//! encoded into. A client is sent the same frames either way: one for each message.
use std::sync::{Arc, LazyLock};

use bytes::Buf;
use futures::{SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use rigging_alloc::held::{Claim, Figure};
use rigging_http_wire::Encoding;
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::{
    tungstenite::{
        protocol::{
            frame::{
                coding::{Data, OpCode},
                FrameHeader,
            },
            Role, WebSocketConfig,
        },
        Error, Message as Frame,
    },
    WebSocketStream,
};

use super::surface::{FRAME_LIMIT, WRITE_LIMIT};
use crate::server::tables::Sent;

/// What is read at once. A larger client message has the buffer grow to hold it.
const READ: usize = 4 << 10;

/// The part of the process's memory that connections are.
pub(super) const PART: &str = "live table connections";

/// A claim of `bytes` for live table connections, `connections` of them new.
pub(super) fn claim(bytes: usize, connections: usize) -> Claim {
    static FIGURE: LazyLock<Arc<Figure>> = LazyLock::new(|| Figure::new(PART));
    FIGURE.claim(bytes, connections)
}

pub(super) struct Socket {
    socket: WebSocketStream<TokioIo<Upgraded>>,
    /// The read buffer, which stays as large as the largest client message had it grow.
    held: Claim,
}

impl Socket {
    pub(super) async fn new(upgraded: Upgraded) -> Self {
        let config =
            WebSocketConfig::default().read_buffer_size(READ).max_frame_size(Some(FRAME_LIMIT)).max_message_size(Some(FRAME_LIMIT));
        let socket = WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config)).await;
        Self { socket, held: claim(READ, 0) }
    }

    pub(super) async fn next(&mut self) -> Option<Result<Frame, Error>> {
        let frame = self.socket.next().await;
        if let Some(Ok(frame)) = &frame {
            self.held.set(self.held.bytes().max(frame.len() as i64) as usize);
        }
        frame
    }

    /// Sends a control frame within [`WRITE_LIMIT`]; false when it failed or the client stopped reading.
    pub(super) async fn control(&mut self, frame: Frame) -> bool {
        let sent = tokio::time::timeout(WRITE_LIMIT, self.socket.send(frame));
        matches!(sent.await, Ok(Ok(())))
    }

    /// Sends one message as `encoding` wrote it, within [`WRITE_LIMIT`]. After a false, as
    /// [`control`](Self::control) gives one, part of it may be sent: nothing can follow it.
    pub(super) async fn message(&mut self, encoding: Encoding, message: &Sent) -> bool {
        let sent = tokio::time::timeout(WRITE_LIMIT, write(&mut self.socket, encoding, message));
        matches!(sent.await, Ok(Ok(())))
    }
}

async fn write(socket: &mut WebSocketStream<TokioIo<Upgraded>>, encoding: Encoding, message: &Sent) -> Result<(), Error> {
    let Sent { head, rest, .. } = message;
    let data = match encoding {
        Encoding::Cbor => Data::Binary,
        Encoding::Json => Data::Text,
    };
    let mut header = Vec::new();
    FrameHeader { opcode: OpCode::Data(data), ..FrameHeader::default() }.format((head.len() + rest.len()) as u64, &mut header)?;
    // A pong the client was slow to take may be half written.
    socket.flush().await?;
    let stream = socket.get_mut();
    stream.write_all_buf(&mut header.chain(&head[..]).chain(&rest[..])).await?;
    Ok(stream.flush().await?)
}
