//! Open one connection on a blocking stream, for a program that then reads the
//! packets itself.

use std::io::{Read, Write};

use cleat_protocol::packet::PacketSubscribeRequest;

use crate::handshake::{self, Connected, Handshake, HandshakeError};

/// How often an address is opened again because its process was replaced.
pub(crate) const SUPERSEDED_RETRIES: u32 = 3;

/// Open streams with `open` until one leads to the daemon's present process,
/// and go through its handshake. Nothing past the handshake is read.
pub fn connect<S: Read + Write>(
    mut open: impl FnMut() -> Result<S, String>,
    subscribe: &PacketSubscribeRequest,
    output_context: &str,
) -> Result<(S, Connected), HandshakeError> {
    let mut attempt = 0;
    loop {
        let mut stream = open().map_err(HandshakeError::Unreached)?;
        match shake_hands(&mut stream, subscribe, output_context) {
            Ok(connected) => return Ok((stream, connected)),
            Err(HandshakeError::Superseded) if attempt < SUPERSEDED_RETRIES => attempt += 1,
            Err(err) => return Err(err),
        }
    }
}

fn shake_hands(
    stream: &mut (impl Read + Write),
    subscribe: &PacketSubscribeRequest,
    output_context: &str,
) -> Result<Connected, HandshakeError> {
    let request = handshake::request(subscribe, output_context);
    stream.write_all(&request).map_err(|err| HandshakeError::Unreached(format!("write packet upgrade request: {err}")))?;
    let mut handshake = Handshake::new(subscribe);
    let mut buffer = [0; 4096];
    loop {
        let wanted = handshake.wanted().min(buffer.len());
        let read = match stream.read(&mut buffer[..wanted]) {
            Ok(0) => return Err(handshake.closed()),
            Ok(read) => read,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(handshake.broken(&err)),
        };
        if let Some(connected) = handshake.receive(&buffer[..read])? {
            return Ok(connected);
        }
    }
}

#[cfg(all(test, feature = "packets"))]
mod tests {
    use std::io::{self, Cursor};

    use super::*;
    use crate::handshake::{tests::opening, REMOTE_OUTPUT_CONTEXT};

    #[test]
    fn a_reset_after_a_refusal_does_not_hide_the_reason() {
        struct Reset;
        impl Read for Reset {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionReset.into())
            }
        }
        let refusal = b"HTTP/1.1 409 Conflict\r\n\r\n{\"error\":\"it shows its own output\"}";
        let mut stream = Answers(Cursor::new(refusal.to_vec()).chain(Reset));
        let err = shake_hands(&mut stream, &PacketSubscribeRequest::default(), REMOTE_OUTPUT_CONTEXT).unwrap_err();
        assert_eq!(err.into_reason(), "it shows its own output");
    }

    /// A stream that answers with what it holds, whatever it is told.
    struct Answers<R>(R);

    impl<R: Read> Read for Answers<R> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buffer)
        }
    }

    impl<R> Write for Answers<R> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_replaced_process_is_asked_again_at_the_same_address() {
        let superseded = b"HTTP/1.1 421 Misdirected Request\r\n\r\n".to_vec();
        let subscribe = PacketSubscribeRequest::default();
        let mut answers = vec![[&opening(16)[..], b"next"].concat(), superseded.clone(), superseded.clone()];
        let open = || Ok(Answers(Cursor::new(answers.pop().unwrap())));
        let (mut stream, _) = connect(open, &subscribe, REMOTE_OUTPUT_CONTEXT).unwrap();
        let mut rest = String::new();
        stream.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "next", "it read past the directory");

        let mut opened = 0;
        let open = || {
            opened += 1;
            Ok(Answers(Cursor::new(superseded.clone())))
        };
        assert!(connect(open, &subscribe, REMOTE_OUTPUT_CONTEXT).is_err());
        assert_eq!(opened, 4);
    }
}
