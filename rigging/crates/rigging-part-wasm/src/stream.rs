//! `rigging-part`'s streams as a component's.
use crate::{CHUNK, copy::Fate};
use rigging_part::{End, Reader, ended_by};
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncWrite, DuplexStream, ReadBuf},
    sync::oneshot,
};
use wasmtime::{
    AsContextMut, Result, StoreContextMut,
    component::{Destination, FutureConsumer, FutureReader, Source, StreamConsumer, StreamProducer, StreamReader, StreamResult, VecBuffer},
};

/// In WIT, `tuple<stream<u8>, future<result<_, string>>>`: the bytes, and then how they ended.
pub type Body = (StreamReader<u8>, FutureReader<End>);

/// Gives a copy a stream to read.
pub fn lower(mut store: impl AsContextMut, bytes: Reader) -> Result<Body> {
    let (ended, end) = oneshot::channel();
    let bytes = Into { bytes, buffer: vec![0; CHUNK], ended: Some(ended) };
    let stream = StreamReader::new(&mut store, bytes)?;
    // Dropped unsaid: the copy stopped reading, and hardly asks.
    let end = async { Ok::<_, wasmtime::Error>(end.await.unwrap_or(Ok(()))) };
    Ok((stream, FutureReader::new(&mut store, end)?))
}
struct Into {
    bytes: Reader,
    buffer: Vec<u8>,
    ended: Option<oneshot::Sender<End>>,
}
impl<D> StreamProducer<D> for Into {
    type Item = u8;
    type Buffer = VecBuffer<u8>;
    fn poll_produce<'a>(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        _: StoreContextMut<'a, D>,
        mut to: Destination<'a, u8, Self::Buffer>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        let this = self.get_mut();
        let mut buffer = ReadBuf::new(&mut this.buffer);
        let end = match this.bytes.as_mut().poll_read(cx, &mut buffer) {
            Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(())) if !buffer.filled().is_empty() => {
                to.set_buffer(buffer.filled().to_vec().into());
                return Poll::Ready(Ok(StreamResult::Completed));
            }
            Poll::Ready(Ok(())) => Ok(()),
            Poll::Ready(Err(error)) => Err(error.to_string()),
        };
        if let Some(ended) = this.ended.take() {
            let _ = ended.send(end);
        }
        Poll::Ready(Ok(StreamResult::Dropped))
    }
}

/// Reads a copy's stream. If the copy goes first, the reader fails with why.
pub fn lift(mut store: impl AsContextMut, (stream, end): Body, fate: &Fate) -> Result<Reader> {
    let (near, far) = tokio::io::duplex(CHUNK);
    let (ended, wait) = oneshot::channel();
    stream.pipe(&mut store, OutOf(near))?;
    end.pipe(&mut store, Stated { fate: fate.clone(), ended: Some(ended) })?;
    Ok(ended_by(far, wait))
}
struct OutOf(DuplexStream);
impl<D: 'static> StreamConsumer<D> for OutOf {
    type Item = u8;
    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        from: Source<'_, u8>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        let mut from = from.as_direct(store);
        let bytes = from.remaining()?;
        if bytes.is_empty() {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        match Pin::new(&mut self.0).poll_write(cx, bytes) {
            Poll::Ready(Ok(written)) if written > 0 => {
                from.mark_read(written);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(_) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}
struct Stated {
    fate: Fate,
    ended: Option<oneshot::Sender<End>>,
}
impl Stated {
    fn end(&mut self, end: End) {
        if let Some(ended) = self.ended.take() {
            let _ = ended.send(end);
        }
    }
}
impl<D: 'static> FutureConsumer<D> for Stated {
    type Item = End;
    fn poll_consume(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        store: StoreContextMut<D>,
        mut from: Source<'_, End>,
        _: bool,
    ) -> Poll<Result<()>> {
        let mut end = None;
        from.read(store, &mut end)?;
        self.end(end.unwrap_or(Ok(())));
        Poll::Ready(Ok(()))
    }
}
impl Drop for Stated {
    fn drop(&mut self) {
        let gone = self.fate.gone().map(|gone| gone.to_string());
        self.end(Err(gone.unwrap_or_else(|| "the copy dropped the stream".into())));
    }
}
