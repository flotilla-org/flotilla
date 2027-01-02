//! A part as a native library: a table of C functions each way, and nothing of Rust's between.
//!
//! Each side gives the other a [`Table`]. A call is a method number and bytes, and has one
//! completion; the bytes stay lent until then. The side that reads a stream asks for its next
//! bytes with a call of its own ([`READ`]), so a slow reader holds its writer back. A copy has its
//! own thread and Tokio runtime, since the library has its own copy of Tokio.
//!
//! A library is never unloaded: nothing can say that no thread is still in it, nor that nothing
//! points into it. A new version loads beside the old one.
use crate::{Gone, Reader};
use futures_util::future::{AbortHandle, Abortable};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::c_void,
    io::{self, Write},
    mem::MaybeUninit,
    path::Path,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard, Once, OnceLock, PoisonError, RwLock, Weak,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, ReadBuf},
    runtime::Handle,
    sync::{Notify, oneshot},
};

/// What begins the interface text of every native file, for the [`Table`] is part of it.
pub const TABLE: &str = "native table 1, ";
/// The next bytes of a stream; none is its end.
const READ: u32 = u32::MAX;
/// The stream's reader wants no more.
const DROP: u32 = u32::MAX - 1;
/// The most bytes one [`READ`] answers.
const CHUNK: usize = 64 << 10;

/// What one side offers the other. Any thread may call these, and none of them waits. Bytes given
/// to `call` stay lent until its completion, or until either side has gone; the others borrow
/// theirs for as long as they run. Nothing is called after `release`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Table {
    side: *const c_void,
    call: unsafe extern "C" fn(side: *const c_void, call: u64, method: u32, bytes: *const u8, length: usize),
    /// A request: the call still completes.
    cancel: unsafe extern "C" fn(side: *const c_void, call: u64),
    complete: unsafe extern "C" fn(side: *const c_void, call: u64, failed: bool, bytes: *const u8, length: usize),
    /// The caller of this has gone, for a reason in text.
    gone: unsafe extern "C" fn(side: *const c_void, reason: *const u8, length: usize),
    release: unsafe extern "C" fn(side: *const c_void),
}
// SAFETY: `side` is an Arc<Side>, which is Send and Sync, and the functions may be called from any thread.
unsafe impl Send for Table {}
// SAFETY: as above.
unsafe impl Sync for Table {}

/// What crosses in a call or its answer.
#[derive(Default)]
pub struct Message {
    pub bytes: Vec<u8>,
    pub streams: Vec<Reader>,
}
pub type Answer = Pin<Box<dyn Future<Output = Message> + Send>>;
/// Answers the calls of the other side.
pub trait Serve: Send + Sync + 'static {
    /// Dropped before it is ready, the call was cancelled.
    fn call(&self, method: u32, message: Message) -> Answer;
}

/// Failed for a reason in text: a stream's failure, or a call given up.
type Completion<T> = Result<T, String>;
const GIVEN_UP: &str = "the call was given up";
struct Waiting {
    /// Lent until the completion.
    _bytes: Vec<u8>,
    answer: oneshot::Sender<Completion<Received>>,
}
#[derive(Default)]
struct State {
    gone: Option<Gone>,
    serve: Option<Arc<dyn Serve>>,
    waiting: HashMap<u64, Waiting>,
    serving: HashMap<u64, AbortHandle>,
    sources: HashMap<u64, Arc<tokio::sync::Mutex<Reader>>>,
}
struct Side {
    /// The other side's, until either goes.
    far: RwLock<Option<Table>>,
    runtime: Handle,
    ids: AtomicU64,
    state: Mutex<State>,
    /// In a library, ends the copy's thread.
    ended: Option<Notify>,
}

/// The other side, to call it. For a program it is one copy of a part, which goes when the last
/// `Peer`, call and answered stream does.
#[derive(Clone)]
pub struct Peer {
    side: Arc<Side>,
    _held: Option<Arc<Held>>,
}
struct Held(Arc<Side>);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.go("nothing uses it any more", true);
    }
}

impl Side {
    fn new(far: Option<Table>, runtime: Handle, ended: Option<Notify>) -> Arc<Self> {
        Arc::new(Self { far: RwLock::new(far), runtime, ids: AtomicU64::new(0), state: Mutex::default(), ended })
    }
    fn table(self: &Arc<Self>) -> Table {
        Table { side: Box::into_raw(Box::new(self.clone())).cast(), call, cancel, complete, gone, release }
    }
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Calls the other side unless one has gone. Not reentrant: what it calls only starts work.
    fn far(&self, with: impl FnOnce(&Table)) {
        if let Some(table) = &*self.far.read().unwrap_or_else(PoisonError::into_inner) {
            with(table);
        }
    }
    fn why_gone(&self) -> Gone {
        self.state().gone.clone().unwrap_or_else(|| Gone(GIVEN_UP.into()))
    }
    /// Ends every open call and stream, once. `reason` is what the first to say so gave.
    fn go(&self, reason: &str, tell: bool) {
        self.state().gone.get_or_insert_with(|| Gone(reason.into()));
        // Waits for calls into the other side that are under way.
        let far = self.far.write().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(table) = far {
            // SAFETY: the table came from the other side, whose `side` lives until this release.
            unsafe {
                if tell {
                    (table.gone)(table.side, reason.as_ptr(), reason.len());
                }
                (table.release)(table.side);
            }
        }
        let waiting = std::mem::take(&mut self.state().waiting);
        drop(waiting);
        match &self.ended {
            Some(ended) => ended.notify_one(),
            None => self.clear(),
        }
    }
    fn clear(&self) {
        let (serving, sources, serve) = {
            let mut state = self.state();
            (std::mem::take(&mut state.serving), std::mem::take(&mut state.sources), state.serve.take())
        };
        serving.into_values().for_each(|task| task.abort());
        drop((sources, serve));
    }
    /// The bytes as they cross: how many streams, their numbers, then the message's own.
    fn pack(&self, message: Message) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(4 + 8 * message.streams.len() + message.bytes.len());
        bytes.extend((message.streams.len() as u32).to_le_bytes());
        let mut state = self.state();
        for stream in message.streams {
            let id = self.ids.fetch_add(1, Relaxed);
            bytes.extend(id.to_le_bytes());
            if state.gone.is_none() {
                state.sources.insert(id, Arc::new(tokio::sync::Mutex::new(stream)));
            }
        }
        bytes.extend(message.bytes);
        bytes
    }
    /// Calls the other side; the answer is an error in the receiver when either has gone.
    fn send(&self, method: u32, bytes: Vec<u8>) -> (u64, oneshot::Receiver<Completion<Received>>) {
        let (answer, answered) = oneshot::channel();
        let id = self.ids.fetch_add(1, Relaxed);
        // A Vec's bytes stay where they are when it moves.
        let (at, length) = (bytes.as_ptr(), bytes.len());
        {
            let mut state = self.state();
            if state.gone.is_some() {
                return (id, answered);
            }
            state.waiting.insert(id, Waiting { _bytes: bytes, answer });
        }
        // SAFETY: the bytes are in `waiting` until the completion or until this side has gone,
        // which takes the table first and so waits for this call.
        self.far(|table| unsafe { (table.call)(table.side, id, method, at, length) });
        (id, answered)
    }
    async fn serve(&self, method: u32, received: Received) -> Completion<Vec<u8>> {
        match method {
            DROP => {
                let stream = received.number().and_then(|stream| self.state().sources.remove(&stream));
                drop(stream);
                Ok(Vec::new())
            }
            READ => {
                let source = received.number().and_then(|stream| self.state().sources.get(&stream).cloned());
                read(source).await.map_err(|error| error.to_string())
            }
            _ => {
                let serve = self.state().serve.clone().ok_or(GIVEN_UP)?;
                let program = Peer { side: received.side.clone(), _held: None };
                let message = received.message(&program);
                Ok(self.pack(serve.call(method, message).await))
            }
        }
    }
}
/// Completes a call of the other side, also when the task that serves it is dropped.
struct Serving {
    side: Arc<Side>,
    call: u64,
    answer: Completion<Vec<u8>>,
}
impl Serving {
    fn set(&mut self, answer: Completion<Vec<u8>>) {
        self.answer = answer;
    }
}
impl Drop for Serving {
    fn drop(&mut self) {
        self.side.state().serving.remove(&self.call);
        let (failed, bytes) = match &self.answer {
            Ok(bytes) => (false, bytes.as_slice()),
            Err(reason) => (true, reason.as_bytes()),
        };
        // SAFETY: the table is the other side's until this side releases it.
        self.side.far(|table| unsafe { (table.complete)(table.side, self.call, failed, bytes.as_ptr(), bytes.len()) });
    }
}
async fn read(source: Option<Arc<tokio::sync::Mutex<Reader>>>) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(CHUNK);
    if let Some(source) = source {
        source.lock().await.read_buf(&mut bytes).await?;
    }
    Ok(bytes)
}

/// Bytes of the other side, whose streams are dropped there unless a message takes them.
struct Received {
    side: Arc<Side>,
    streams: Vec<u64>,
    bytes: Vec<u8>,
}
impl Received {
    /// A [`READ`]'s or [`DROP`]'s one number.
    fn number(&self) -> Option<u64> {
        Some(u64::from_le_bytes(self.bytes.as_slice().try_into().ok()?))
    }
    /// Splits what [`Side::pack`] made.
    fn unpack(mut self) -> Self {
        if let Some((count, rest)) = self.bytes.split_first_chunk::<4>() {
            let count = u32::from_le_bytes(*count) as usize;
            let (ids, rest) = rest.split_at_checked(count * 8).unwrap_or_default();
            self.streams = ids.as_chunks::<8>().0.iter().map(|id| u64::from_le_bytes(*id)).collect();
            self.bytes = rest.to_vec();
        }
        self
    }
    fn message(mut self, peer: &Peer) -> Message {
        let streams = std::mem::take(&mut self.streams);
        let reader = |id| Box::pin(Far { peer: peer.clone(), id, state: Reading::Idle }) as Reader;
        Message { bytes: std::mem::take(&mut self.bytes), streams: streams.into_iter().map(reader).collect() }
    }
}
impl Drop for Received {
    fn drop(&mut self) {
        for id in &self.streams {
            self.side.send(DROP, id.to_le_bytes().to_vec());
        }
    }
}

/// A stream whose bytes the other side has.
struct Far {
    peer: Peer,
    id: u64,
    state: Reading,
}
enum Reading {
    Idle,
    Asked(u64, oneshot::Receiver<Completion<Received>>),
    Have(io::Cursor<Vec<u8>>),
    Ended,
}
impl AsyncRead for Far {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        loop {
            match &mut self.state {
                Reading::Idle => {
                    let (id, answered) = self.peer.side.send(READ, self.id.to_le_bytes().to_vec());
                    self.state = Reading::Asked(id, answered);
                }
                Reading::Asked(_, answered) => {
                    let answer = ready!(Pin::new(answered).poll(cx));
                    self.state = Reading::Ended;
                    match answer {
                        Ok(Ok(mut received)) if !received.bytes.is_empty() => {
                            self.state = Reading::Have(io::Cursor::new(std::mem::take(&mut received.bytes)));
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err(reason)) => return Poll::Ready(Err(io::Error::other(reason))),
                        Err(_) => return Poll::Ready(Err(self.peer.side.why_gone().into())),
                    }
                }
                Reading::Have(bytes) => {
                    let result = Pin::new(&mut *bytes).poll_read(cx, buffer);
                    if bytes.position() as usize == bytes.get_ref().len() {
                        self.state = Reading::Idle;
                    }
                    return result;
                }
                Reading::Ended => return Poll::Ready(Ok(())),
            }
        }
    }
}
impl Drop for Far {
    fn drop(&mut self) {
        if let Reading::Asked(id, _) = self.state {
            // SAFETY: as in `Serving`.
            self.peer.side.far(|table| unsafe { (table.cancel)(table.side, id) });
        }
        self.peer.side.send(DROP, self.id.to_le_bytes().to_vec());
    }
}

impl Peer {
    /// Calls `method`. Dropping the call asks the other side to cancel it.
    pub async fn call(&self, method: u32, message: Message) -> Result<Message, Gone> {
        struct Cancel<'a>(&'a Side, Option<u64>);
        impl Drop for Cancel<'_> {
            fn drop(&mut self) {
                if let Some(id) = self.1 {
                    // SAFETY: as in `Serving`.
                    self.0.far(|table| unsafe { (table.cancel)(table.side, id) });
                }
            }
        }
        let (id, answered) = self.side.send(method, self.side.pack(message));
        let mut cancel = Cancel(&self.side, Some(id));
        let answer = answered.await;
        cancel.1 = None;
        match answer {
            Ok(Ok(received)) => Ok(received.unpack().message(self)),
            Ok(Err(reason)) => Err(Gone(reason.into())),
            Err(_) => Err(self.side.why_gone()),
        }
    }
    /// Why it takes no more calls.
    pub fn gone(&self) -> Option<Gone> {
        self.side.state().gone.clone()
    }
}

/// # Safety
/// `side` is from [`Side::table`], and not yet released.
unsafe fn borrow(side: *const c_void) -> Arc<Side> {
    // SAFETY: as the caller promises.
    unsafe { &*side.cast::<Arc<Side>>() }.clone()
}
/// # Safety
/// `bytes` has `length` bytes for as long as this runs.
unsafe fn copy(bytes: *const u8, length: usize) -> Vec<u8> {
    // SAFETY: as the caller promises.
    unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec()
}
unsafe extern "C" fn call(side: *const c_void, call: u64, method: u32, bytes: *const u8, length: usize) {
    // SAFETY: the other side calls as `Table` says; so for the functions below.
    let (side, bytes) = unsafe { (borrow(side), copy(bytes, length)) };
    let received = Received { side: side.clone(), streams: Vec::new(), bytes };
    let received = if method >= DROP { received } else { received.unpack() };
    let (abort, aborted) = AbortHandle::new_pair();
    let mut serving = Serving { side: side.clone(), call, answer: Err(GIVEN_UP.into()) };
    {
        let mut state = side.state();
        if state.gone.is_some() {
            drop(state);
            return;
        }
        state.serving.insert(call, abort);
    }
    side.runtime.spawn(Abortable::new(
        async move {
            let answer = serving.side.serve(method, received).await;
            serving.set(answer);
        },
        aborted,
    ));
}
unsafe extern "C" fn cancel(side: *const c_void, call: u64) {
    // SAFETY: as in `call`.
    let side = unsafe { borrow(side) };
    let task = side.state().serving.get(&call).cloned();
    if let Some(task) = task {
        task.abort();
    }
}
unsafe extern "C" fn complete(side: *const c_void, call: u64, failed: bool, bytes: *const u8, length: usize) {
    // SAFETY: as in `call`.
    let (side, bytes) = unsafe { (borrow(side), copy(bytes, length)) };
    let waiting = side.state().waiting.remove(&call);
    if let Some(waiting) = waiting {
        let _ = waiting.answer.send(match failed {
            false => Ok(Received { side, streams: Vec::new(), bytes }),
            true => Err(String::from_utf8_lossy(&bytes).into_owned()),
        });
    }
}
unsafe extern "C" fn gone(side: *const c_void, reason: *const u8, length: usize) {
    // SAFETY: as in `call`.
    let (side, reason) = unsafe { (borrow(side), copy(reason, length)) };
    side.go(&String::from_utf8_lossy(&reason), false);
}
unsafe extern "C" fn release(side: *const c_void) {
    // SAFETY: `side` is from `Side::table`, and nothing uses it after this.
    drop(unsafe { Box::from_raw(side.cast_mut().cast::<Arc<Side>>()) });
}

/// The function a library exports, by [`native_part!`](crate::native_part): starts a copy, writes
/// its table to `ours` and returns true; or returns false, having kept nothing.
pub type Start = unsafe extern "C" fn(program: Table, ours: *mut MaybeUninit<Table>) -> bool;
const START: &str = "rigging_part_start";

/// A library that is loaded. Loading the same bytes again gives the same one.
#[derive(Clone, Copy)]
pub struct Library(Start);
impl Library {
    /// Loads `file`'s bytes if they are built for `interface`. The library runs from a copy under
    /// its content's hash in `folder`, which is this account's alone, so what replaces the
    /// operator's file changes nothing that is loaded.
    pub fn load(file: &[u8], interface: &str, folder: &Path) -> Result<Self, String> {
        crate::check(file, interface)?;
        let name = format!("{:x}{}", Sha256::digest(file), std::env::consts::DLL_SUFFIX);
        let path = folder.join(name);
        let failed = |error: io::Error| format!("placing the library in {}: {error}", folder.display());
        if !path.exists() {
            let mut placed = tempfile::NamedTempFile::new_in(folder).map_err(failed)?;
            placed.write_all(file).map_err(failed)?;
            // Closed first: Windows loads no file that is open for writing.
            if let Err(error) = placed.into_temp_path().persist(&path)
                && !path.exists()
            {
                return Err(failed(error.error));
            }
        }
        // SAFETY: the operator chose the file, and it says it is a part with this table.
        let library = unsafe { libloading::Library::new(&path) }.map_err(|error| format!("loading the library: {error}"))?;
        // SAFETY: a file that says so exports this function, by `native_part!`.
        let start = unsafe { library.get::<Start>(START.as_bytes()) }.map(|start| *start);
        let start = start.map_err(|error| format!("loading the library: {error}"))?;
        std::mem::forget(library);
        Ok(Self(start))
    }
    /// Starts a copy, whose calls `serve` answers on this Tokio runtime.
    pub fn start(self, serve: Arc<dyn Serve>) -> Result<Peer, String> {
        let side = Side::new(None, Handle::current(), None);
        side.state().serve = Some(serve);
        let table = side.table();
        let mut theirs = MaybeUninit::<Table>::uninit();
        // Held until the copy's table is in place, so an answer to its first call waits for that.
        let mut far = side.far.write().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: `Start`'s contract.
        if !unsafe { (self.0)(table, (&raw mut theirs).cast()) } {
            // SAFETY: the copy kept nothing.
            unsafe { release(table.side) };
            return Err("the library could not start a thread".into());
        }
        // SAFETY: the copy wrote it, having returned true.
        *far = Some(unsafe { theirs.assume_init() });
        drop(far);
        Ok(Peer { _held: Some(Arc::new(Held(side.clone()))), side })
    }
}

/// Makes this `cdylib` crate a part: `$interface` is what it is built for, and `$serve` is
/// `fn(Peer) -> Arc<dyn Serve>`, called once for each copy on its own runtime.
#[macro_export]
macro_rules! native_part {
    ($interface:expr, $serve:expr) => {
        $crate::interface!($interface);
        /// # Safety
        /// [`Start`]($crate::native::Start)'s contract.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn rigging_part_start(
            program: $crate::native::Table,
            ours: *mut ::std::mem::MaybeUninit<$crate::native::Table>,
        ) -> bool {
            // SAFETY: the program passes a place for a table.
            unsafe { $crate::native::start(program, ours, $serve) }
        }
    };
}

thread_local! {
    /// The copy this thread of the library works for.
    static COPY: RefCell<Option<Arc<OnceLock<Weak<Side>>>>> = const { RefCell::new(None) };
}
/// A copy that panics has gone, wherever in its threads it was: what it held may be half changed.
fn watch_panics() {
    static WATCH: Once = Once::new();
    WATCH.call_once(|| {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            print(panic);
            let copy = COPY.try_with(|copy| copy.borrow().as_ref().and_then(|copy| copy.get()?.upgrade()));
            if let Ok(Some(copy)) = copy {
                copy.go(&panic.to_string().replacen('\n', " ", 1), true);
            }
        }));
    });
}
/// What [`native_part!`](crate::native_part) exports.
///
/// # Safety
/// [`Start`]'s contract.
#[doc(hidden)]
pub unsafe fn start(program: Table, ours: *mut MaybeUninit<Table>, serve: fn(Peer) -> Arc<dyn Serve>) -> bool {
    watch_panics();
    let copy = Arc::new(OnceLock::new());
    let threads = copy.clone();
    let runtime =
        tokio::runtime::Builder::new_current_thread().enable_all().on_thread_start(move || COPY.set(Some(threads.clone()))).build();
    let Ok(runtime) = runtime else { return false };
    let side = Side::new(Some(program), runtime.handle().clone(), Some(Notify::new()));
    let _ = copy.set(Arc::downgrade(&side));
    let table = side.table();
    let thread = std::thread::Builder::new().name("part".into()).spawn(move || {
        COPY.set(Some(copy));
        runtime.block_on(async {
            let served = serve(Peer { side: side.clone(), _held: None });
            side.state().serve = Some(served);
            side.ended.as_ref().expect("a library's side").notified().await;
        });
        // Threads that still block are left to end by themselves.
        runtime.shutdown_background();
        side.clear();
    });
    if thread.is_err() {
        // SAFETY: nothing else has this table.
        unsafe { release(table.side) };
        return false;
    }
    // SAFETY: the caller's place for it.
    unsafe { ours.write(MaybeUninit::new(table)) };
    true
}
