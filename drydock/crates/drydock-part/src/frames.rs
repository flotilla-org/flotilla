//! A WebSocket's messages as bytes: for each, a byte that says what it is, its length as a
//! little-endian 32-bit number, and its content.
use crate::Reader;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use drydock_provider::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use rigging_part::{Joined, Writer, pipe};
use std::io;
use tokio_util::codec::{Decoder, Encoder, Framed, FramedRead, FramedWrite};

const TEXT: u8 = 0;
const BINARY: u8 = 1;
const CLOSE: u8 = 2;
const HEAD: usize = 5;
/// How much of a socket's messages waits for its reader.
pub(crate) const WAITING: usize = 64 << 10;

struct Frames;
impl Encoder<Message> for Frames {
    type Error = io::Error;
    fn encode(&mut self, message: Message, to: &mut BytesMut) -> io::Result<()> {
        let (kind, content) = match message {
            Message::Text(text) => (TEXT, text.into()),
            Message::Binary(bytes) => (BINARY, bytes),
            Message::Close => (CLOSE, Bytes::new()),
        };
        to.reserve(HEAD + content.len());
        to.put_u8(kind);
        to.put_u32_le(content.len().try_into().map_err(io::Error::other)?);
        to.put(content);
        Ok(())
    }
}
impl Decoder for Frames {
    type Item = Message;
    type Error = io::Error;
    fn decode(&mut self, from: &mut BytesMut) -> io::Result<Option<Message>> {
        let Some((&[kind, ref length @ ..], _)) = from.split_first_chunk::<HEAD>() else { return Ok(None) };
        let length = u32::from_le_bytes(*length) as usize;
        if from.len() < HEAD + length {
            from.reserve(HEAD + length - from.len());
            return Ok(None);
        }
        from.advance(HEAD);
        let content = from.split_to(length).freeze();
        Ok(Some(match kind {
            TEXT => Message::Text(String::from_utf8(content.into()).map_err(io::Error::other)?),
            BINARY => Message::Binary(content),
            _ => Message::Close,
        }))
    }
}

/// The socket whose messages are read from `reader` and written to `writer`.
pub(crate) fn socket(reader: Reader, writer: Writer) -> WebSocket {
    Box::pin(Framed::new(Joined { reader, writer }, Frames))
}
/// Carries `socket` as bytes: `outgoing` to it, and its messages in the answer. It is closed when
/// `outgoing` ends, and dropped with the answer.
pub fn carry(socket: WebSocket, outgoing: Reader) -> Reader {
    let (mut to, mut from) = socket.split();
    let (writer, incoming) = pipe(WAITING);
    let (mut writer, mut outgoing) = (FramedWrite::new(writer, Frames), FramedRead::new(outgoing, Frames));
    crate::provided::with(incoming, async move {
        let sending = async {
            while let Some(Ok(message)) = outgoing.next().await {
                if to.send(message).await.is_err() {
                    break;
                }
            }
            let _ = to.close().await;
            // The socket's own end is for the messages below to say.
            std::future::pending::<()>().await
        };
        let receiving = async {
            while let Some(message) = from.next().await {
                let message = match message {
                    Ok(message) => message,
                    Err(error) => return writer.get_mut().end(Err(error.to_string())),
                };
                if writer.send(message).await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            () = sending => {}
            () = receiving => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn messages_cross_whole_and_a_failure_says_why() {
        // The vendor's end is a socket of these too.
        let ((vendor_writes, vendor_sent), (to_vendor, vendor_reads)) = (pipe(WAITING), pipe(WAITING));
        let mut vendor = Framed::new(Joined { reader: vendor_reads, writer: vendor_writes }, Frames);
        let (writer, outgoing) = pipe(WAITING);
        let mut socket = super::socket(carry(super::socket(vendor_sent, to_vendor), outgoing), writer);
        for message in [Message::Text("a".into()), Message::Binary(vec![7; 3 * WAITING].into())] {
            let (sent, received) = tokio::join!(vendor.send(message.clone()), socket.next());
            sent.unwrap();
            assert_eq!(received.unwrap().unwrap(), message);
            let (sent, received) = tokio::join!(socket.send(message.clone()), vendor.next());
            sent.unwrap();
            assert_eq!(received.unwrap().unwrap(), message);
        }
        vendor.get_mut().writer.end(Err("cut off".into()));
        drop(vendor);
        assert_eq!(socket.next().await.unwrap().unwrap_err().to_string(), "cut off");
    }
}
