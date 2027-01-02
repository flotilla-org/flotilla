//! A relay over a vendor's process stream, carried one of two ways: a
//! WebSocket whose JSON text frames carry a process's stdin one way and its
//! output the other (the module dials and attaches it, and supplies its
//! [`Framing`]), or a connection the vendor's server took over, stdin
//! unframed and output in multiplexed frames ([`multiplexed`]).
use super::Vendor;
use drydock_provider::{ByteStream, Message, WebSocket, spawn};
use futures::{FutureExt, SinkExt, StreamExt};
use serde::de::DeserializeOwned;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::oneshot,
};

/// The most stdin bytes one frame carries.
const STDIN_FRAME: usize = 32 << 10;

pub enum Frame {
    Stdout(Vec<u8>),
    Other,
    /// The process exited, or the vendor ended the stream.
    End,
}
/// A vendor's frames, `T` its output frame.
pub struct Framing<T> {
    pub vendor: Vendor,
    /// The frame carrying these stdin bytes; for none, the frame closing stdin.
    pub stdin: fn(&[u8]) -> serde_json::Value,
    /// What an output frame says; None when the relay cannot read it.
    pub output: fn(T) -> Option<Frame>,
}

/// A vendor's binary frames, each message one frame.
pub struct BinaryFraming {
    pub vendor: Vendor,
    /// The frame carrying these stdin bytes; for none, the frame closing stdin.
    pub stdin: fn(&[u8]) -> Vec<u8>,
    /// What an output frame says; None when the relay cannot read it.
    pub output: fn(&[u8]) -> Option<Frame>,
}

/// `near`, with `relay` carrying its other half until that ends or `near` is dropped. Only this
/// tells the two ends of a caller's writing apart, which `relay` reads alike: one that shuts its
/// writing down still gets output, and one that is gone leaves nothing running.
///
/// What was written before the drop is still sent, as far as the vendor takes it without a wait.
pub fn until_dropped(near: DuplexStream, relay: impl Future<Output = ()> + Send + 'static) -> ByteStream {
    let (held, dropped) = oneshot::channel();
    spawn(async move {
        let mut relay = Box::pin(relay);
        tokio::select! {
            () = &mut relay => {}
            _ = dropped => {
                let _ = relay.now_or_never();
            }
        }
    });
    Box::new(Near { stream: near, _held: held })
}
struct Near {
    stream: DuplexStream,
    /// Dropped with the stream, which its receiver sees.
    _held: oneshot::Sender<()>,
}
impl AsyncRead for Near {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buffer)
    }
}
impl AsyncWrite for Near {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// The process's stdin and stdout as a byte stream, until the process exits,
/// the vendor ends the stream, either side fails, or the stream is dropped.
/// Stdin closes when the stream's writing is shut down.
pub fn relay<T: DeserializeOwned + Send + 'static>(socket: WebSocket, framing: Framing<T>) -> ByteStream {
    let vendor = framing.vendor;
    let stdin = move |bytes: &[u8]| Message::Text((framing.stdin)(bytes).to_string());
    let output = move |message: Message| match message {
        Message::Text(text) => serde_json::from_str::<T>(&text).ok().and_then(framing.output),
        _ => {
            tracing::debug!("{vendor} sent a frame that is not text; the relay ends");
            None
        }
    };
    carry(socket, vendor, stdin, output)
}
/// [`relay`], over a WebSocket whose binary messages are the process's
/// frames. A text message is the vendor's own word about the session, and
/// carries nothing of the process's.
pub fn binary(socket: WebSocket, framing: BinaryFraming) -> ByteStream {
    let vendor = framing.vendor;
    let stdin = move |bytes: &[u8]| Message::Binary((framing.stdin)(bytes).into());
    let output = move |message: Message| match message {
        Message::Binary(bytes) => (framing.output)(&bytes),
        Message::Text(_) => Some(Frame::Other),
        _ => None,
    };
    carry(socket, vendor, stdin, output)
}
fn carry(
    socket: WebSocket,
    vendor: Vendor,
    stdin: impl Fn(&[u8]) -> Message + Send + 'static,
    output: impl Fn(Message) -> Option<Frame> + Send + 'static,
) -> ByteStream {
    let (near, far) = tokio::io::duplex(1 << 16);
    let (mut frames_out, mut frames_in) = socket.split();
    let (mut reader, mut writer) = tokio::io::split(far);
    let input = async move {
        let mut buffer = vec![0; STDIN_FRAME];
        loop {
            // Reading the local end of a duplex does not fail; if it did, its
            // end would be stdin's end all the same.
            let read = reader.read(&mut buffer).await.unwrap_or(0);
            if frames_out.send(stdin(&buffer[..read])).await.is_err() || read == 0 {
                break;
            }
        }
        // Stdin's end is not the relay's: output ends it, through the select below.
        std::future::pending::<()>().await
    };
    let output = async move {
        while let Some(Ok(message)) = frames_in.next().await {
            if message == Message::Close {
                break;
            }
            match output(message) {
                Some(Frame::Stdout(bytes)) if writer.write_all(&bytes).await.is_ok() => {}
                Some(Frame::Stdout(_) | Frame::End) => break,
                Some(Frame::Other) => {}
                None => {
                    tracing::debug!("{vendor} sent a frame the relay cannot read; the relay ends");
                    break;
                }
            }
        }
        let _ = writer.shutdown().await;
    };
    until_dropped(near, async move {
        tokio::select! {
            () = input => {}
            () = output => {}
        }
    })
}

/// One stream of a multiplexed process stream, as a frame header names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdin,
    Stdout,
    Stderr,
    /// The server's own error, which ends the stream.
    System,
}
/// A multiplexed frame's header: its stream, three zero bytes, and its
/// length as a big-endian 32-bit number. None for any other header.
pub fn frame_header(header: [u8; 8]) -> Option<(Stream, usize)> {
    let stream = match header[0] {
        0 => Stream::Stdin,
        1 => Stream::Stdout,
        2 => Stream::Stderr,
        3 => Stream::System,
        _ => return None,
    };
    let [_, 0, 0, 0, a, b, c, d] = header else { return None };
    Some((stream, u32::from_be_bytes([a, b, c, d]) as usize))
}
/// The largest frame read; a server writes far smaller ones.
const FRAME_LIMIT: usize = 16 << 20;
/// The next frame, or None at the stream's end between frames. A stream
/// that ends inside a frame is an error.
async fn read_frame(reader: &mut (impl tokio::io::AsyncRead + Unpin)) -> std::io::Result<Option<(Stream, Vec<u8>)>> {
    let mut header = [0; 8];
    if reader.read(&mut header[..1]).await? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..]).await?;
    let invalid = |what| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
    let (stream, length) = frame_header(header).ok_or_else(|| invalid("not a stream frame"))?;
    if length > FRAME_LIMIT {
        return Err(invalid("a stream frame over 16 MiB"));
    }
    let mut bytes = Vec::new();
    reader.take(length as u64).read_to_end(&mut bytes).await?;
    if bytes.len() < length {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Some((stream, bytes)))
}
/// A process's output from a multiplexed stream, appended to `chunks` as
/// (stderr, bytes) as it arrives, until the server ends the stream. A
/// server's error frame is the error it carries.
pub async fn read_output(mut stream: impl tokio::io::AsyncRead + Unpin, chunks: &mut Vec<(bool, Vec<u8>)>) -> std::io::Result<()> {
    while let Some((kind, bytes)) = read_frame(&mut stream).await? {
        match kind {
            Stream::Stdout | Stream::Stderr => chunks.push((kind == Stream::Stderr, bytes)),
            Stream::System => return Err(std::io::Error::other(String::from_utf8_lossy(&bytes).into_owned())),
            Stream::Stdin => {}
        }
    }
    Ok(())
}
/// A process's stdin and stdout over a connection a server took over: stdin
/// goes unframed, and output comes back in multiplexed frames, of which only
/// stdout is kept. The byte stream ends when the server ends the connection
/// or sends an error frame; its stdin's end half-closes the connection.
pub fn multiplexed(vendor: Vendor, connection: ByteStream) -> ByteStream {
    let (near, far) = tokio::io::duplex(1 << 16);
    let (mut from_server, mut to_server) = tokio::io::split(connection);
    let (mut reader, mut writer) = tokio::io::split(far);
    let input = async move {
        // Copying fails only when the connection does, which output sees too.
        if tokio::io::copy(&mut reader, &mut to_server).await.is_ok() {
            let _ = to_server.shutdown().await;
        }
        std::future::pending::<()>().await
    };
    let output = async move {
        loop {
            match read_frame(&mut from_server).await {
                Ok(Some((Stream::Stdout, bytes))) => {
                    if writer.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                Ok(Some((Stream::Stderr | Stream::Stdin, _))) => {}
                Ok(None) => break,
                Ok(Some((Stream::System, bytes))) => {
                    tracing::warn!(
                        "{vendor} ended the process stream with an error, so the relay ends: {}",
                        String::from_utf8_lossy(&bytes)
                    );
                    break;
                }
                Err(error) => {
                    tracing::warn!("{vendor} process stream failed, so the relay ends: {error}");
                    break;
                }
            }
        }
        let _ = writer.shutdown().await;
    };
    until_dropped(near, async move {
        tokio::select! {
            () = input => {}
            () = output => {}
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::channel::mpsc;
    use std::time::Duration;

    #[test]
    fn frame_headers() {
        assert_eq!(frame_header([1, 0, 0, 0, 0, 0, 1, 2]), Some((Stream::Stdout, 258)));
        assert_eq!(frame_header([2, 0, 0, 0, 0, 0, 0, 0]), Some((Stream::Stderr, 0)));
        assert_eq!(frame_header([3, 0, 0, 0, 0, 0, 0, 5]), Some((Stream::System, 5)));
        // Anything else is not a frame: a fourth stream, or padding that isn't zero.
        assert_eq!(frame_header([4, 0, 0, 0, 0, 0, 0, 1]), None);
        assert_eq!(frame_header([1, 0, 1, 0, 0, 0, 0, 1]), None);
    }

    // Output keeps stdout and stderr in arrival order, and a server's error
    // frame is an error with its text.
    #[tokio::test]
    async fn output_reads() {
        let frames = [&[1, 0, 0, 0, 0, 0, 0, 1, b'a'][..], &[2, 0, 0, 0, 0, 0, 0, 1, b'b'], &[1, 0, 0, 0, 0, 0, 0, 1, b'c']].concat();
        let mut chunks = Vec::new();
        read_output(Box::new(std::io::Cursor::new(frames.clone())), &mut chunks).await.unwrap();
        assert_eq!(chunks, [(false, b"a".to_vec()), (true, b"b".to_vec()), (false, b"c".to_vec())]);
        let failed = [frames, vec![3, 0, 0, 0, 0, 0, 0, 2, b'n', b'o']].concat();
        let error = read_output(Box::new(std::io::Cursor::new(failed)), &mut Vec::new()).await.unwrap_err();
        assert_eq!(error.to_string(), "no");
    }

    // Only an end between frames is the stream's end; an end inside a frame,
    // or a frame over the limit, is an error.
    #[tokio::test]
    async fn frame_reads() {
        let mut whole: &[u8] = &[1, 0, 0, 0, 0, 0, 0, 2, b'h', b'i'];
        assert_eq!(read_frame(&mut whole).await.unwrap(), Some((Stream::Stdout, b"hi".to_vec())));
        assert_eq!(read_frame(&mut whole).await.unwrap(), None);
        for mut cut in [&[1, 0, 0][..], &[1, 0, 0, 0, 0, 0, 0, 2, b'h'], &[1, 0, 0, 0, 2, 0, 0, 0]] {
            assert!(read_frame(&mut cut).await.is_err(), "{cut:?}");
        }
    }
    /// The vendor's end of a WebSocket in memory, whose messages wait for it to read them.
    struct FarEnd {
        sent: mpsc::Receiver<Message>,
        sends: mpsc::Sender<std::io::Result<Message>>,
    }
    struct Socket(mpsc::Sender<Message>, mpsc::Receiver<std::io::Result<Message>>);
    impl futures::Stream for Socket {
        type Item = std::io::Result<Message>;
        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            self.1.poll_next_unpin(cx)
        }
    }
    impl futures::Sink<Message> for Socket {
        type Error = std::io::Error;
        fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            self.0.poll_ready(cx).map_err(std::io::Error::other)
        }
        fn start_send(mut self: Pin<&mut Self>, message: Message) -> std::io::Result<()> {
            self.0.start_send(message).map_err(std::io::Error::other)
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }
    /// A relay whose frames are the process's bytes as they are.
    fn over_a_websocket() -> (ByteStream, FarEnd) {
        let ((to, sent), (sends, from)) = (mpsc::channel(0), mpsc::channel(0));
        let framing =
            BinaryFraming { vendor: Vendor("Test"), stdin: |bytes| bytes.to_vec(), output: |bytes| Some(Frame::Stdout(bytes.to_vec())) };
        (binary(Box::pin(Socket(to, from)), framing), FarEnd { sent, sends })
    }
    /// Longer than any wait: the paused clock gets there once nothing else can happen.
    async fn soon<T>(what: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(3600), what).await.expect("nothing more happens")
    }
    /// Returns once sending the relay something it skips fails. Tries on the paused clock.
    async fn closed(mut fails: impl AsyncFnMut() -> bool) {
        soon(async {
            while !fails().await {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        })
        .await;
    }

    // The far end never ends output here, as a process that ignores its stdin's end does not.
    #[tokio::test(start_paused = true)]
    async fn closing_our_direction_leaves_output_running_and_a_drop_ends_the_relay() {
        let (mut relay, mut vendor) = over_a_websocket();
        relay.write_all(b"last").await.unwrap();
        relay.shutdown().await.unwrap();
        assert_eq!(soon(vendor.sent.next()).await, Some(Message::Binary(b"last".as_slice().into())));
        assert_eq!(soon(vendor.sent.next()).await, Some(Message::Binary(Default::default())), "stdin's end");
        let mut output = [0; 4];
        vendor.sends.send(Ok(Message::Binary(b"more".as_slice().into()))).await.unwrap();
        soon(relay.read_exact(&mut output)).await.unwrap();
        assert_eq!(&output, b"more");
        drop(relay);
        assert_eq!(soon(vendor.sent.next()).await, None);
    }
    #[tokio::test(start_paused = true)]
    async fn and_so_over_a_connection_the_server_took_over() {
        let (near, server) = tokio::io::duplex(64);
        let (mut relay, (mut from, mut to)) = (multiplexed(Vendor("Test"), Box::new(near)), tokio::io::split(server));
        relay.write_all(b"last").await.unwrap();
        relay.shutdown().await.unwrap();
        let mut input = Vec::new();
        soon(from.read_to_end(&mut input)).await.unwrap();
        assert_eq!(input, b"last");
        to.write_all(&[1, 0, 0, 0, 0, 0, 0, 4]).await.unwrap();
        to.write_all(b"more").await.unwrap();
        let mut output = [0; 4];
        soon(relay.read_exact(&mut output)).await.unwrap();
        assert_eq!(&output, b"more");
        drop(relay);
        closed(async || to.write_all(&[2, 0, 0, 0, 0, 0, 0, 0]).await.is_err()).await;
    }
    #[tokio::test(start_paused = true)]
    async fn a_drop_sends_what_was_written_and_ends_a_relay_whose_far_end_reads_nothing() {
        let (mut relay, mut vendor) = over_a_websocket();
        relay.write_all(b"last").await.unwrap();
        drop(relay);
        assert_eq!(soon(vendor.sent.next()).await, Some(Message::Binary(b"last".as_slice().into())));
        soon(async { while vendor.sent.next().await.is_some() {} }).await;

        let (mut relay, mut vendor) = over_a_websocket();
        // More than the socket and the relay hold together.
        assert!(tokio::time::timeout(Duration::from_secs(1), relay.write_all(&[7; 1 << 20])).await.is_err());
        drop(relay);
        // Closed, though the vendor has read nothing.
        closed(async || vendor.sends.send(Ok(Message::Text(String::new()))).await.is_err()).await;
    }
    #[tokio::test(start_paused = true)]
    async fn a_drop_ends_a_connection_whose_server_reads_nothing() {
        let (near, mut server) = tokio::io::duplex(64);
        let mut relay = multiplexed(Vendor("Test"), Box::new(near));
        assert!(tokio::time::timeout(Duration::from_secs(1), relay.write_all(&[7; 1 << 20])).await.is_err());
        drop(relay);
        closed(async || server.write_all(&[2, 0, 0, 0, 0, 0, 0, 0]).await.is_err()).await;
    }
}
