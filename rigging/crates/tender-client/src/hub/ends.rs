use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

use futures_channel::mpsc;
use futures_util::{Sink, Stream};

/// How many messages wait between a socket and the program.
const WAITING: usize = 4;

/// The program's ends of two channels to whatever holds the socket, which may be
/// where the program isn't.
pub(super) struct Ends {
    heard: mpsc::Receiver<io::Result<Vec<u8>>>,
    say: mpsc::Sender<Vec<u8>>,
}

/// Where the socket's holder puts what it hears.
pub(super) type Hear = mpsc::Sender<io::Result<Vec<u8>>>;

/// The program's ends, and the socket's.
pub(super) fn ends() -> (Ends, Hear, mpsc::Receiver<Vec<u8>>) {
    let (hear, heard) = mpsc::channel(WAITING);
    let (say, said) = mpsc::channel(WAITING);
    (Ends { heard, say }, hear, said)
}

fn closed(_: mpsc::SendError) -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the connection to the hub has closed")
}

impl Stream for Ends {
    type Item = io::Result<Vec<u8>>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.heard).poll_next(context)
    }
}

impl Sink<Vec<u8>> for Ends {
    type Error = io::Error;

    fn poll_ready(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.say).poll_ready(context).map_err(closed)
    }

    fn start_send(mut self: Pin<&mut Self>, message: Vec<u8>) -> io::Result<()> {
        Pin::new(&mut self.say).start_send(message).map_err(closed)
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Whatever holds the socket sends each as it comes.
        Poll::Ready(Ok(()))
    }

    fn poll_close(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.say).poll_close(context).map_err(closed)
    }
}
