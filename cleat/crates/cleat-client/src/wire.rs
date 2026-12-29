//! One connection's bytes, for a transport that hands over what arrives: a
//! WebSocket, or any stream read on an event loop.

use std::io;

use cleat_protocol::{
    codec::{self, InvalidImage},
    message::{ClientMessage, DaemonMessage},
    packet::{PacketFrame, PacketSubscribeRequest},
};

use crate::handshake::{self, Connected, Handshake, HandshakeError};

/// What bytes from the daemon came to.
#[derive(Debug)]
pub enum Received {
    Connected(Connected),
    Message(DaemonMessage),
    InvalidImage(InvalidImage),
}

#[derive(Debug)]
enum State {
    Opening(Handshake),
    Open { buffer: Vec<u8>, views: bool },
}

#[derive(Debug)]
pub struct Wire(State);

impl Wire {
    /// A new connection, and the bytes to send first.
    pub fn open(subscribe: &PacketSubscribeRequest, output_context: &str) -> (Self, Vec<u8>) {
        (Self(State::Opening(Handshake::new(subscribe))), handshake::request(subscribe, output_context))
    }

    /// Take bytes that arrived. An error ends the connection.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<Received>, HandshakeError> {
        let mut received = Vec::new();
        let mut arrived = bytes;
        if let State::Opening(handshake) = &mut self.0 {
            let Some(connected) = handshake.receive(bytes)? else {
                return Ok(received);
            };
            let views = connected.views;
            let State::Opening(handshake) = std::mem::replace(&mut self.0, State::Open { buffer: Vec::new(), views }) else {
                unreachable!("matched above")
            };
            received.push(Received::Connected(connected));
            self.0 = State::Open { buffer: handshake.into_rest(), views };
            arrived = &[];
        }
        let State::Open { buffer, .. } = &mut self.0 else { unreachable!("opened above") };
        buffer.extend_from_slice(arrived);
        while let Some(frame) = PacketFrame::read_from_buffer(buffer).map_err(|err| HandshakeError::Failed(err.to_string()))? {
            match codec::decode(frame) {
                Ok(Some(message)) => received.push(Received::Message(message)),
                Ok(None) => {}
                Err(invalid) => received.push(Received::InvalidImage(invalid)),
            }
        }
        Ok(received)
    }

    /// The bytes to send for `message`.
    pub fn encode(&self, message: &ClientMessage) -> Result<Vec<u8>, String> {
        let State::Open { views, .. } = &self.0 else {
            return Err("the connection is not open".into());
        };
        encode(message, *views)
    }

    /// Why a read that failed stopped this connection.
    pub fn broken(&self, err: &io::Error) -> HandshakeError {
        match &self.0 {
            State::Opening(handshake) => handshake.broken(err),
            State::Open { .. } => HandshakeError::Failed(format!("read a packet frame: {err}")),
        }
    }

    /// Why the stream's end stopped this connection.
    pub fn closed(&self) -> HandshakeError {
        match &self.0 {
            State::Opening(handshake) => handshake.closed(),
            State::Open { .. } => HandshakeError::Failed("connection closed".into()),
        }
    }
}

pub(crate) fn encode(message: &ClientMessage, views: bool) -> Result<Vec<u8>, String> {
    let frame = codec::encode(message, views).map_err(|err| format!("encode packet frame: {err}"))?;
    let mut bytes = Vec::with_capacity(frame.encoded_len());
    frame.write(&mut bytes).map_err(|err| format!("encode packet frame: {err}"))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use cleat_protocol::packet::{ControlError, Resize, CHANNEL_CONTROL, MSG_CONTROL_ERROR, MSG_SESSION_IMAGE};

    use super::*;
    use crate::handshake::tests::opening;

    fn stream() -> Vec<u8> {
        let mut bytes = opening(16);
        let error = ControlError { channel: 1, message: "gone".into() };
        for frame in [
            PacketFrame::new(CHANNEL_CONTROL, MSG_CONTROL_ERROR, &error).unwrap(),
            PacketFrame { channel: 2, msg_type: 250, payload: vec![1, 2] },
            PacketFrame { channel: 2, msg_type: MSG_SESSION_IMAGE, payload: Vec::new() },
        ] {
            frame.write(&mut bytes).unwrap();
        }
        bytes
    }

    #[test]
    fn messages_come_out_whole_however_the_bytes_are_cut() {
        let subscribe = PacketSubscribeRequest { views: true, ..Default::default() };
        let bytes = stream();
        for size in [1, 2, 7, 64, bytes.len()] {
            let (mut wire, first) = Wire::open(&subscribe, handshake::REMOTE_OUTPUT_CONTEXT);
            assert!(first.starts_with(b"POST /connect HTTP/1.1\r\n"));
            let received: Vec<_> = bytes.chunks(size).flat_map(|chunk| wire.receive(chunk).unwrap()).collect();
            assert!(
                matches!(
                    &received[..],
                    [
                        Received::Connected(Connected { views: true, .. }),
                        Received::Message(DaemonMessage::ChannelError(error)),
                        Received::InvalidImage(InvalidImage { channel: 2, .. }),
                    ] if error.message == "gone"
                ),
                "{size} bytes at a time: {received:?}"
            );
        }
    }

    #[test]
    fn nothing_is_encoded_before_the_versions_are_agreed() {
        let (mut wire, _) = Wire::open(&PacketSubscribeRequest::default(), handshake::REMOTE_OUTPUT_CONTEXT);
        let message = ClientMessage::Resize { channel: 1, view: 0, size: Resize { cols: 80, rows: 24 } };
        assert!(wire.encode(&message).is_err());
        assert!(wire.closed().into_reason().contains("upgrade response"));
        wire.receive(&opening(15)).unwrap();
        assert!(wire.encode(&message).is_ok());
        assert_eq!(wire.closed().into_reason(), "connection closed");
    }
}
