//! One connection's bytes, for a transport that hands over what arrives: a
//! WebSocket, or any stream read on an event loop.

use std::io;

use cleat_protocol::{
    message::{ClientMessage, DaemonMessage, InvalidImage},
    packet::PacketSubscribeRequest,
};

use crate::{
    handshake::{self, Connected, Handshake, HandshakeError},
    speech::{Heard, Hearer, Speaker},
};

/// What an idle connection holds for the bytes that come next.
pub(crate) const IDLE_READ: usize = 4 * 1024;

/// What bytes from the daemon came to.
#[derive(Debug)]
pub enum Received {
    Connected(Connected),
    Message(DaemonMessage),
    InvalidImage(InvalidImage),
}

#[derive(Debug)]
enum State {
    Opening(Box<Handshake>),
    Open { buffer: Vec<u8>, speaker: Option<Speaker>, hearer: Hearer },
}

#[derive(Debug)]
pub struct Wire(State);

impl Wire {
    /// A new connection, and the bytes to send first.
    pub fn open(subscribe: &PacketSubscribeRequest, output_context: &str) -> (Self, Vec<u8>) {
        (Self(State::Opening(Box::new(Handshake::new(subscribe)))), handshake::request(subscribe, output_context))
    }

    /// Take bytes that arrived. An error ends the connection.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<Vec<Received>, HandshakeError> {
        let mut received = Vec::new();
        if let State::Opening(handshake) = &mut self.0 {
            let Some(connected) = handshake.receive(bytes)? else {
                return Ok(received);
            };
            received.push(Received::Connected(connected));
            let opened = std::mem::replace(handshake, Box::new(Handshake::new(&PacketSubscribeRequest::default())));
            let (speaker, hearer, buffer) = opened.into_speech().expect("a connection is open once both sides agreed");
            self.0 = State::Open { buffer, speaker: Some(speaker), hearer };
        } else if let State::Open { buffer, .. } = &mut self.0 {
            buffer.extend_from_slice(bytes);
        }
        let State::Open { buffer, hearer, .. } = &mut self.0 else { unreachable!("opened above") };
        while let Some(heard) = hearer.take(buffer).map_err(HandshakeError::Failed)? {
            match heard {
                Heard::Message(message) => received.push(Received::Message(*message)),
                Heard::InvalidImage(invalid) => received.push(Received::InvalidImage(invalid)),
                Heard::Unknown => {}
            }
        }
        // A large message's room is not kept for the next one.
        if buffer.is_empty() && buffer.capacity() > IDLE_READ {
            *buffer = Vec::new();
        }
        Ok(received)
    }

    /// The bytes to send for `message`.
    pub fn encode(&mut self, message: &ClientMessage) -> Result<Vec<u8>, String> {
        match &mut self.0 {
            State::Open { speaker: Some(speaker), .. } => speaker.encode(message),
            _ => Err("the connection is not open".into()),
        }
    }

    /// What encodes the messages of an open connection, for another thread to
    /// have from now on.
    pub fn take_speaker(&mut self) -> Option<Speaker> {
        match &mut self.0 {
            State::Open { speaker, .. } => speaker.take(),
            State::Opening(_) => None,
        }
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

#[cfg(all(test, feature = "packets"))]
mod tests {
    use cleat_protocol::packet::{ControlError, PacketFrame, Resize, CHANNEL_CONTROL, MSG_CONTROL_ERROR, MSG_SESSION_IMAGE};

    use super::*;
    use crate::handshake::tests::opening;

    fn stream() -> Vec<u8> {
        let mut bytes = opening(16);
        let error = ControlError::new(1, "gone");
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
