//! The relay as WASM: one instance a relay, its WebSocket an import.
use drydock_transport::websocket::{DialError as Refusal, TlsDialer, WebSocket, WebSocketDialer, tungstenite};
use futures::{SinkExt, StreamExt, stream::SplitSink, stream::SplitStream};
use relay::ByteStream;
use std::{
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, ReadHalf, WriteHalf};
use tokio::sync::oneshot;
use wasmtime::{
    Config, Engine, Store, StoreContextMut, UpdateDeadline,
    component::{Accessor, Component, Destination, HasSelf, Linker, ResourceTable, Source, StreamConsumer, StreamProducer, StreamReader, StreamResult, VecBuffer},
};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

wasmtime::component::bindgen!({ path: "../wit", world: "provider", imports: { default: async | store | trappable }, exports: { default: async | store } });
use drydock::relay_trial::websocket;

pub struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    dialer: Arc<TlsDialer>,
    entered: Arc<AtomicU64>,
}
impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

/// tungstenite's messages, into the guest.
struct Incoming(SplitStream<WebSocket>, bool);
impl<D> StreamProducer<D> for Incoming {
    type Item = websocket::Message;
    type Buffer = Option<websocket::Message>;
    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        mut to: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if self.1 {
            return Poll::Ready(Ok(StreamResult::Dropped));
        }
        if to.remaining(&mut store)? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        loop {
            let (message, end) = match self.0.poll_next_unpin(cx) {
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(tungstenite::Message::Binary(b)))) => (websocket::Message::Binary(b.into()), false),
                Poll::Ready(Some(Ok(tungstenite::Message::Text(t)))) => (websocket::Message::Text(t.to_string()), false),
                Poll::Ready(Some(Ok(tungstenite::Message::Close(_)))) => (websocket::Message::Close, true),
                Poll::Ready(Some(Ok(_))) => continue,
                Poll::Ready(Some(Err(e))) => (websocket::Message::Failed(e.to_string()), true),
                Poll::Ready(None) => return Poll::Ready(Ok(StreamResult::Dropped)),
            };
            self.1 = end;
            to.set_buffer(Some(message));
            return Poll::Ready(Ok(StreamResult::Completed));
        }
    }
}
/// The guest's messages, into tungstenite.
struct Outgoing {
    sink: SplitSink<WebSocket, tungstenite::Message>,
    flushing: bool,
}
impl<D: 'static> StreamConsumer<D> for Outgoing {
    type Item = websocket::Message;
    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<D>,
        mut from: Source<'_, Self::Item>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        if !self.flushing {
            match self.sink.poll_ready_unpin(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(_)) => return Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
            }
            if from.remaining(&mut store)? == 0 {
                return Poll::Ready(Ok(StreamResult::Completed));
            }
            let mut message = None;
            from.read(&mut store, &mut message)?;
            let message = match message.unwrap() {
                websocket::Message::Binary(b) => tungstenite::Message::binary(b),
                websocket::Message::Text(t) => tungstenite::Message::text(t),
                websocket::Message::Close | websocket::Message::Failed(_) => tungstenite::Message::Close(None),
            };
            if self.sink.start_send_unpin(message).is_err() {
                return Poll::Ready(Ok(StreamResult::Dropped));
            }
            self.flushing = true;
        }
        match self.sink.poll_flush_unpin(cx) {
            Poll::Pending if !finish => Poll::Pending,
            Poll::Ready(Err(_)) => Poll::Ready(Ok(StreamResult::Dropped)),
            // Taken already, and tungstenite sends the rest with the next.
            _ => {
                self.flushing = false;
                Poll::Ready(Ok(StreamResult::Completed))
            }
        }
    }
}
impl<T: Send + 'static> websocket::HostWithStore<T> for HasSelf<State> {
    async fn open(
        accessor: &Accessor<T, Self>,
        url: String,
        headers: Vec<(String, String)>,
        outgoing: StreamReader<websocket::Message>,
    ) -> wasmtime::Result<Result<StreamReader<websocket::Message>, websocket::DialError>> {
        let dialer = accessor.with(|mut s| s.get().dialer.clone());
        match dialer.dial(&url, crate::compiled::headers(headers)).await {
            Ok(socket) => {
                let (sink, stream) = socket.split();
                accessor.with(|mut store| {
                    outgoing.pipe(&mut store, Outgoing { sink, flushing: false })?;
                    Ok(Ok(StreamReader::new(&mut store, Incoming(stream, false))?))
                })
            }
            Err(Refusal::Refused { status, body }) => Ok(Err(websocket::DialError::Refused(websocket::Refusal { status, body }))),
            Err(Refusal::Io(e)) => Ok(Err(websocket::DialError::Io(e.to_string()))),
        }
    }
}
impl websocket::Host for State {}

struct Input(ReadHalf<DuplexStream>);
impl<D: 'static> StreamProducer<D> for Input {
    type Item = u8;
    type Buffer = VecBuffer<u8>;
    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        _store: StoreContextMut<'a, D>,
        mut to: Destination<'a, u8, Self::Buffer>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut bytes = vec![0; 64 << 10];
        let mut buffer = ReadBuf::new(&mut bytes);
        match Pin::new(&mut self.0).poll_read(cx, &mut buffer) {
            Poll::Ready(Ok(())) if buffer.filled().is_empty() => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Ready(Ok(())) => {
                let n = buffer.filled().len();
                bytes.truncate(n);
                to.set_buffer(bytes.into());
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(Err(_)) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}
/// Dropped when the guest closes its output.
struct Output(WriteHalf<DuplexStream>, Option<oneshot::Sender<()>>);
impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.1.take().unwrap().send(());
    }
}
impl<D: 'static> StreamConsumer<D> for Output {
    type Item = u8;
    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        from: Source<'_, u8>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut from = from.as_direct(store);
        let bytes = from.remaining()?;
        if bytes.is_empty() {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        match Pin::new(&mut self.0).poll_write(cx, bytes) {
            Poll::Ready(Ok(n)) if n > 0 => {
                from.mark_read(n);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(_) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// The caller's end; its drop tells the instance's task.
struct Near(DuplexStream, Option<oneshot::Sender<()>>);
impl Drop for Near {
    fn drop(&mut self) {
        let _ = self.1.take().unwrap().send(());
    }
}
impl AsyncRead for Near {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, b)
    }
}
impl AsyncWrite for Near {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, b)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

pub struct Wasm {
    engine: Engine,
    pre: ProviderPre<State>,
    dialer: Arc<TlsDialer>,
    started: Instant,
    /// Instances alive.
    pub live: Arc<AtomicU64>,
    /// How each instance's last cancel left it: relays its guest still ran.
    pub left: Arc<AtomicU64>,
    /// How long a dropped relay may take to finish by itself.
    pub grace: Duration,
}
struct Live(Arc<AtomicU64>);
impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl Wasm {
    pub fn new(file: &Path) -> wasmtime::Result<Self> {
        let mut config = Config::new();
        config.wasm_component_model_async(true).epoch_interruption(true);
        let engine = Engine::new(&config)?;
        let at = Instant::now();
        let component = Component::from_file(&engine, file)?;
        eprintln!("compiled the component in {:?}", at.elapsed());
        let mut linker = Linker::<State>::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
        wasmtime_wasi::p3::add_to_linker(&mut linker)?;
        Provider::add_to_linker::<_, HasSelf<State>>(&mut linker, |s| s)?;
        let pre = ProviderPre::new(linker.instantiate_pre(&component)?)?;
        let ticks = engine.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(10));
                ticks.increment_epoch();
            }
        });
        let dialer = Arc::new(TlsDialer::new()?);
        Ok(Self { engine, pre, dialer, started: Instant::now(), live: Arc::default(), left: Arc::default(), grace: Duration::from_millis(500) })
    }
    pub async fn open(&self, url: &str) -> Result<ByteStream, String> {
        let entered = Arc::new(AtomicU64::new(0));
        let state = State {
            wasi: WasiCtx::builder().inherit_stderr().build(),
            table: ResourceTable::new(),
            dialer: self.dialer.clone(),
            entered: entered.clone(),
        };
        let mut store = Store::new(&self.engine, state);
        // Trial only: yields each tick, so the relay pays for the check.
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|_| Ok(UpdateDeadline::Yield(1)));
        let started = self.started;
        store.data().entered.store(started.elapsed().as_millis() as u64, SeqCst);
        let provider = self.pre.instantiate_async(&mut store).await.map_err(|e| format!("{e:#}"))?;
        self.live.fetch_add(1, SeqCst);
        let live = Live(self.live.clone());
        let (near, far) = tokio::io::duplex(64 << 10);
        let (read, write) = tokio::io::split(far);
        let (answer, answered) = oneshot::channel();
        let (output_ended, mut ended) = oneshot::channel();
        let (gone, mut dropped) = oneshot::channel::<()>();
        let (url, left, grace) = (url.to_owned(), self.left.clone(), self.grace);
        tokio::spawn(async move {
            let _live = live;
            let run = store
                .run_concurrent(async |accessor| -> wasmtime::Result<()> {
                    let input = accessor.with(|s| StreamReader::new(s, Input(read)))?;
                    let call = provider.call_relay(accessor, 1, url, "key-1".into(), input);
                    let cancel = async || -> wasmtime::Result<()> {
                        provider.call_cancel(accessor, 1).await?;
                        left.store(provider.call_running(accessor).await? as u64, SeqCst);
                        Ok(())
                    };
                    let output = tokio::select! {
                        output = call => output?,
                        // Cancelled while it dials.
                        _ = &mut dropped => return cancel().await,
                    };
                    match output {
                        Err(error) => drop(answer.send(Err(error))),
                        Ok(output) => {
                            accessor.with(|s| output.pipe(s, Output(write, Some(output_ended))))?;
                            drop(answer.send(Ok(())));
                            tokio::select! {
                                _ = &mut ended => {}
                                _ = &mut dropped => {
                                    // The caller's bytes and its end still go out.
                                    let _ = tokio::time::timeout(grace, &mut ended).await;
                                    cancel().await?;
                                }
                            }
                        }
                    }
                    Ok(())
                })
                .await;
            if let Err(e) | Ok(Err(e)) = run {
                eprintln!("relay instance: {e:#}");
            }
        });
        let near = Near(near, Some(gone));
        answered.await.map_err(|_| "this copy has gone".to_string())??;
        Ok(Box::new(near))
    }
}
