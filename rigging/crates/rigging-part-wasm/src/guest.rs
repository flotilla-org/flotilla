//! The part's side: its calls and what they leave running, by number, and its streams.
use crate::CHUNK;
use futures_util::future::{AbortHandle, Abortable};
use rigging_part::{End, Reader, pipe};
use std::{
    collections::BTreeMap,
    pin::Pin,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use wit_bindgen::{FutureReader, FutureWriter, StreamReader, StreamResult, StreamWriter};

/// The tasks of each call. Not a `thread_local!`: each call of a component has its own.
static RUNNING: Mutex<BTreeMap<u64, BTreeMap<u64, AbortHandle>>> = Mutex::new(BTreeMap::new());
/// The call whose code runs now.
static CALL: AtomicU64 = AtomicU64::new(u64::MAX);

fn running() -> MutexGuard<'static, BTreeMap<u64, BTreeMap<u64, AbortHandle>>> {
    RUNNING.lock().unwrap_or_else(PoisonError::into_inner)
}
/// A future that is part of a call.
struct Within<F> {
    task: Pin<Box<F>>,
    call: u64,
    number: u64,
}
impl<F: Future> Future for Within<F> {
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let outer = CALL.swap(self.call, Relaxed);
        let polled = self.task.as_mut().poll(cx);
        CALL.store(outer, Relaxed);
        polled
    }
}
impl<F> Drop for Within<F> {
    fn drop(&mut self) {
        let mut running = running();
        if let Some(tasks) = running.get_mut(&self.call) {
            tasks.remove(&self.number);
            if tasks.is_empty() {
                running.remove(&self.call);
            }
        }
    }
}
fn within<F: Future>(call: u64, task: F) -> Abortable<Within<F>> {
    static TASKS: AtomicU64 = AtomicU64::new(0);
    let number = TASKS.fetch_add(1, Relaxed);
    let (abort, aborted) = AbortHandle::new_pair();
    running().entry(call).or_default().insert(number, abort);
    Abortable::new(Within { task: Box::pin(task), call, number }, aborted)
}

/// Runs the body of an exported call; none if it is cancelled.
pub async fn call<R>(number: u64, body: impl Future<Output = R>) -> Option<R> {
    within(number, body).await.ok()
}
/// Runs `task` beside the call that starts it, also after its answer, until the call is cancelled.
pub fn spawn(task: impl Future<Output = ()> + 'static) {
    let task = within(CALL.load(Relaxed), task);
    wit_bindgen::spawn_local(async {
        let _ = task.await;
    });
}
/// Ends what is left of a call: the part's exported `cancel`.
pub fn cancel(number: u64) {
    let tasks = running().remove(&number);
    tasks.into_iter().flatten().for_each(|(_, task)| task.abort());
}

/// Reads a stream the program gives.
pub fn lift((mut stream, end): (StreamReader<u8>, FutureReader<End>)) -> Reader {
    let (mut writer, reader) = pipe(CHUNK);
    spawn(async move {
        let mut bytes = Vec::with_capacity(CHUNK);
        loop {
            let (result, mut read) = stream.read(bytes).await;
            if writer.write_all(&read).await.is_err() {
                return;
            }
            if !matches!(result, StreamResult::Complete(_)) {
                break;
            }
            read.clear();
            bytes = read;
        }
        writer.end(end.await);
    });
    reader
}
/// Writes `reader` to a stream made for the program with the part's own `wit_stream` and
/// `wit_future`.
pub fn lower(mut reader: Reader, (mut stream, end): (StreamWriter<u8>, FutureWriter<End>)) {
    spawn(async move {
        let mut bytes = Vec::with_capacity(CHUNK);
        let ended = loop {
            match reader.read_buf(&mut bytes).await {
                Ok(0) => break Ok(()),
                Ok(_) => {}
                Err(error) => break Err(error.to_string()),
            }
            bytes = stream.write_all(bytes).await;
            if !bytes.is_empty() {
                return;
            }
        };
        // The program looks at the end once the bytes have ended.
        drop(stream);
        let _ = end.write(ended).await;
    });
}
