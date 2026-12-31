use crate::engine::{Engine, TICK, Ticker};
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use rigging_part::{Gone, Reader};
use std::{
    collections::VecDeque,
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::{SetOnce, mpsc, oneshot},
};
use wasmtime::{
    CallHook, Store, UpdateDeadline,
    component::{Accessor, Component, Instance, InstancePre, Linker, ResourceTable},
};
use wasmtime_wasi::{
    WasiCtx, WasiCtxView, WasiView,
    cli::{IsTerminal, StdoutStream},
};

/// What a copy's store holds: `data` is the program's own, for the calls it offers.
pub struct State<T> {
    pub data: T,
    /// For the streams of the calls that `data` answers.
    pub fate: Fate,
    wasi: WasiCtx,
    table: ResourceTable,
}
impl<T: Send> WasiView for State<T> {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}
/// Why a copy has gone, once it has.
#[derive(Clone, Default)]
pub struct Fate(Arc<SetOnce<Gone>>);
impl Fate {
    pub fn gone(&self) -> Option<Gone> {
        self.0.get().cloned()
    }
}

/// A copy's exports, which wasmtime's `bindgen!` gives the program.
pub trait Exports<T: 'static>: Sized + Send + Sync + 'static {
    fn bind(store: &mut Store<State<T>>, instance: &Instance) -> wasmtime::Result<Self>;
    /// Calls the part's own `cancel`.
    fn cancel(&self, accessor: &Accessor<State<T>>, call: u64) -> impl Future<Output = wasmtime::Result<()>> + Send;
}

/// A component with its imports resolved, ready to start copies of.
pub struct Part<T: 'static> {
    engine: Engine,
    instance: InstancePre<State<T>>,
}
impl<T: 'static> Clone for Part<T> {
    fn clone(&self) -> Self {
        Self { engine: self.engine.clone(), instance: self.instance.clone() }
    }
}
type Job<T, B> = Box<dyn for<'a> FnOnce(&'a Accessor<State<T>>, &'a B) -> BoxFuture<'a, wasmtime::Result<()>> + Send>;

/// One copy of a part: an instance and its memory, on a Tokio task of its own. It goes when the
/// last `Copy`, call and answered stream does.
pub struct Copy<T: 'static, B: 'static> {
    jobs: mpsc::UnboundedSender<Job<T, B>>,
    calls: Arc<AtomicU64>,
    fate: Fate,
}
impl<T, B> Clone for Copy<T, B> {
    fn clone(&self) -> Self {
        Self { jobs: self.jobs.clone(), calls: self.calls.clone(), fate: self.fate.clone() }
    }
}

impl<T: Send + 'static> Part<T> {
    /// `link` adds the program's own functions. A copy also has WASI's clocks, random numbers and
    /// standard error, and none of its files, environment or sockets.
    pub fn new(
        engine: &Engine,
        component: &Component,
        link: impl FnOnce(&mut Linker<State<T>>) -> wasmtime::Result<()>,
    ) -> Result<Self, String> {
        let linked = || {
            let mut linker = Linker::new(&engine.wasmtime);
            wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
            wasmtime_wasi::p3::add_to_linker(&mut linker)?;
            link(&mut linker)?;
            linker.instantiate_pre(component)
        };
        let instance = linked().map_err(|error| format!("linking the component: {error:#}"))?;
        Ok(Self { engine: engine.clone(), instance })
    }
    /// Starts a copy. `limit` is how long it may run each time the program enters it before it is
    /// stopped, and `log` takes each line it writes to standard error.
    pub async fn start<B: Exports<T>>(
        &self,
        data: T,
        limit: Duration,
        log: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Copy<T, B>, Gone> {
        let (fate, written) = (Fate::default(), Written::new(log));
        let wasi = WasiCtx::builder().stderr(written.clone()).build();
        let mut store = Store::new(&self.engine.wasmtime, State { data, fate: fate.clone(), wasi, table: ResourceTable::new() });
        limited(&mut store, limit, self.engine.ticker.clone());
        let (instance, (jobs, mut asked), (ready, started)) = (self.instance.clone(), mpsc::unbounded_channel(), oneshot::channel());
        let copy = Copy { jobs, calls: Arc::default(), fate: fate.clone() };
        tokio::spawn(async move {
            let run = async {
                let instance = instance.instantiate_async(&mut store).await?;
                let exports = B::bind(&mut store, &instance)?;
                let _ = ready.send(());
                store.run_concurrent(async |accessor| run(&mut asked, accessor, &exports).await).await?
            };
            let reason = match run.await {
                Ok(()) => "nothing uses it any more".into(),
                Err(error) => written.panic().unwrap_or_else(|| error.root_cause().to_string()),
            };
            // Before the store, whose streams look for it as they are dropped.
            let _ = fate.0.set(Gone(reason.into()));
            drop(store);
        });
        match started.await {
            Ok(()) => Ok(copy),
            Err(_) => Err(copy.fate.0.wait().await.clone()),
        }
    }
}
async fn run<T: Send + 'static, B>(
    asked: &mut mpsc::UnboundedReceiver<Job<T, B>>,
    accessor: &Accessor<State<T>>,
    exports: &B,
) -> wasmtime::Result<()> {
    let (mut running, mut open) = (FuturesUnordered::new(), true);
    while open || !running.is_empty() {
        tokio::select! {
            job = asked.recv(), if open => match job {
                Some(job) => running.push(job(accessor, exports)),
                None => open = false,
            },
            Some(ended) = running.next() => ended?,
        }
    }
    Ok(())
}
/// Interrupts the copy each [`TICK`], and stops it once it has run for `limit` since the program
/// last entered it.
fn limited<T: 'static>(store: &mut Store<T>, limit: Duration, ticker: Arc<Ticker>) {
    let started = Instant::now();
    let entered = Arc::new(AtomicU64::new(0));
    let (enters, enter_ticker) = (entered.clone(), ticker.clone());
    store.call_hook(move |_, hook| {
        if matches!(hook, CallHook::CallingWasm) {
            enters.store(started.elapsed().as_millis() as u64, Relaxed);
            enter_ticker.runs();
        }
        Ok(())
    });
    store.set_epoch_deadline(1);
    store.epoch_deadline_callback(move |_| {
        ticker.runs();
        let ran = started.elapsed().saturating_sub(Duration::from_millis(entered.load(Relaxed)));
        if ran > limit {
            return Err(wasmtime::format_err!("it ran for {limit:?} without returning, and was stopped"));
        }
        // An epoch that passed while the copy was idle says nothing of this run.
        Ok(if ran < TICK { UpdateDeadline::Continue(1) } else { UpdateDeadline::Yield(1) })
    });
}

impl<T: Send + 'static, B: Exports<T>> Copy<T, B> {
    /// Why it takes no more calls.
    pub fn gone(&self) -> Option<Gone> {
        self.fate.gone()
    }
    /// Runs `call` in the copy with the call's number. Dropped before its answer, it is cancelled;
    /// after that [`Open`] does so.
    pub async fn call<R: Send + 'static>(
        &self,
        call: impl for<'a> FnOnce(&'a Accessor<State<T>>, &'a B, u64) -> BoxFuture<'a, wasmtime::Result<R>> + Send + 'static,
    ) -> Result<(R, Open), Gone> {
        let number = self.calls.fetch_add(1, Relaxed);
        let (answer, answered) = oneshot::channel();
        self.ask(move |accessor, exports| {
            Box::pin(async move {
                let _ = answer.send(call(accessor, exports, number).await?);
                Ok(())
            })
        });
        let copy = self.clone();
        let open = Open(Some(Box::new(move || {
            copy.ask(move |accessor, exports| Box::pin(exports.cancel(accessor, number)));
        })));
        match answered.await {
            Ok(answer) => Ok((answer, open)),
            Err(_) => Err(self.fate.0.wait().await.clone()),
        }
    }
    fn ask(&self, job: impl for<'a> FnOnce(&'a Accessor<State<T>>, &'a B) -> BoxFuture<'a, wasmtime::Result<()>> + Send + 'static) {
        let _ = self.jobs.send(Box::new(job));
    }
}

/// An answered call whose streams may still be open. Dropping it cancels what is left of the call.
pub struct Open(Option<Box<dyn FnOnce() + Send>>);
impl Open {
    /// The call has no streams.
    pub fn done(mut self) {
        self.0 = None;
    }
    /// Keeps the call open for as long as `reader` is held.
    pub fn hold(self, reader: Reader) -> Reader {
        struct Held(Reader, #[expect(dead_code, reason = "held to be dropped")] Open);
        impl AsyncRead for Held {
            fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
                self.0.as_mut().poll_read(cx, buffer)
            }
        }
        Box::pin(Held(reader, self))
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        if let Some(cancel) = self.0.take() {
            cancel();
        }
    }
}

/// A copy's standard error: each line to the program, and the last of it to say why it panicked.
#[derive(Clone)]
struct Written {
    log: Arc<dyn Fn(&str) + Send + Sync>,
    lines: Arc<Mutex<Lines>>,
}
#[derive(Default)]
struct Lines {
    unfinished: Vec<u8>,
    last: VecDeque<String>,
}
impl Written {
    fn new(log: impl Fn(&str) + Send + Sync + 'static) -> Self {
        Self { log: Arc::new(log), lines: Arc::default() }
    }
    /// What Rust says of a panic: "thread .. panicked at PLACE:", then its message.
    fn panic(&self) -> Option<String> {
        let lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        let said = lines.last.iter().rposition(|line| line.contains("panicked at "))?;
        let (_, at) = lines.last[said].split_once("panicked at ")?;
        let message = lines.last.iter().skip(said + 1).take_while(|line| !line.starts_with("note: ")).map(String::as_str);
        Some([&format!("panicked at {at}")].into_iter().map(String::as_str).chain(message).collect::<Vec<_>>().join(" "))
    }
}
impl IsTerminal for Written {
    fn is_terminal(&self) -> bool {
        false
    }
}
impl StdoutStream for Written {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(self.clone())
    }
}
impl AsyncWrite for Written {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, bytes: &[u8]) -> Poll<std::io::Result<usize>> {
        const LAST: usize = 32;
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        lines.unfinished.extend(bytes);
        while let Some(end) = lines.unfinished.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = lines.unfinished.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line[..end]).into_owned();
            (self.log)(&line);
            lines.last.push_back(line);
            if lines.last.len() > LAST {
                lines.last.pop_front();
            }
        }
        Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
