//! The machine's end: streams as the caller opens them.

use std::{future::poll_fn, io, task::Poll, time::Duration};

use bytes::Bytes;
use h2::server::{self, Connection};
use http::{Method, Response, StatusCode};
use rigging_stream::ByteStream;
use tender_protocol::Key;
use tender_types::Fingerprint;
use tokio_rustls::TlsStream;

use crate::{
    CONNECTION_WINDOW, HEADERS, MAX_STREAMS, SEND_BUFFER, STREAM_WINDOW, Sleep,
    pulse::{Noting, Patience, Pulse},
    stream::{Driven, Lost, Stream},
    tls,
};

/// A caller with no stream in use has nobody to answer for it, and opens
/// another connection when it needs one.
const PATIENCE: Patience = Patience { quiet: Duration::from_secs(30), answer: Duration::from_secs(60) };

type Line = Connection<Noting<TlsStream<ByteStream>>, Bytes>;

/// One caller's connection. Dropping it ends every stream on it.
pub struct Host {
    /// `None` once it has ended, which its streams are then told.
    connection: Option<(Line, Pulse)>,
    caller: Fingerprint,
    lost: Lost,
}

impl Host {
    /// Takes nothing but this encryption over `stream`. It waits for as long as
    /// the far end does, so a limit is the program's to set.
    pub async fn accept(key: &Key, stream: ByteStream, sleep: Sleep) -> io::Result<Self> {
        let (stream, caller) = tls::accept(key, stream).await?;
        let (stream, seen) = Noting::new(stream);
        let mut connection = server::Builder::new()
            .max_concurrent_streams(MAX_STREAMS)
            .initial_window_size(STREAM_WINDOW)
            .max_header_list_size(HEADERS)
            .max_send_buffer_size(SEND_BUFFER)
            // A program may drop all its streams at once.
            .max_pending_accept_reset_streams(MAX_STREAMS as usize)
            .handshake(stream)
            .await
            .map_err(io::Error::other)?;
        let ping = connection.ping_pong().ok_or_else(|| io::Error::other("no pings"))?;
        let pulse = Pulse::new(ping, seen, sleep, PATIENCE);
        Ok(Self { connection: Some((connection, pulse)), caller, lost: Lost::default() })
    }

    /// The key that the far end proved. It may be anyone's.
    pub fn caller(&self) -> &Fingerprint {
        &self.caller
    }

    /// Lets the caller have as much in flight as its streams allow. Until then
    /// it is HTTP/2's least, 64 KiB, for all of them together.
    pub fn trust(&mut self) {
        if let Some((connection, _)) = &mut self.connection {
            connection.set_target_window_size(CONNECTION_WINDOW);
        }
    }

    /// The next stream the caller opens. It must be waited on for as long as any
    /// stream is in use, for it also moves their bytes. The error is why the
    /// connection was lost, and every stream on it then gives that too; `None`
    /// is that the caller closed it.
    pub async fn next(&mut self) -> io::Result<Option<ByteStream>> {
        let ended = loop {
            let Some((connection, pulse)) = &mut self.connection else { return Ok(None) };
            let next = poll_fn(|context| {
                if let Poll::Ready(next) = connection.poll_accept(context) {
                    return Poll::Ready(next.transpose().map_err(|error| error.to_string()));
                }
                pulse.poll_lost(context).map(|()| Err("the far end stopped answering".to_owned()))
            });
            let (request, mut answer) = match next.await {
                Ok(Some(opened)) => opened,
                Ok(None) => break None,
                Err(reason) => break Some(reason),
            };
            let connects = request.method() == Method::CONNECT;
            let mut response = Response::new(());
            *response.status_mut() = if connects { StatusCode::OK } else { StatusCode::METHOD_NOT_ALLOWED };
            // One that fails was given up by the caller, and the next may be there.
            if let Ok(send) = answer.send_response(response, !connects)
                && connects
            {
                return Ok(Some(Box::new(Stream::new(send, request.into_body(), self.lost.clone(), Driven))));
            }
        };
        self.lost.set(ended.as_deref().unwrap_or("the far end closed it"));
        self.connection = None;
        match ended {
            Some(_) => Err(self.lost.error("")),
            None => Ok(None),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.lost.set("this end closed it");
    }
}
