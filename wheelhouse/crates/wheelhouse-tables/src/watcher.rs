//! binnacle's transport on a thread of its own, for a described table and
//! for the Content Provider. It serves watches and reads, each in a slot
//! of its own, and wakes the host once for all that comes before it next
//! looks. A request to a slot replaces what the slot served before, and
//! what that brought still queued is dropped, so a slot's taker never sees
//! two streams.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use binnacle_described::HostRequest;
use binnacle_described_http::{Endpoint, Event, Options, Transport};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::task::{spawn_local, JoinHandle, LocalSet};

use crate::Wake;

/// How long a read waits before asking again, doubling to the most.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const MOST_WAIT: Duration = Duration::from_secs(30);
/// How long one read may take, from connecting to its body's end.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// What came for a slot.
pub(crate) enum Came {
    Event(Event),
    /// A read's body, once it was served.
    Read(Vec<u8>),
}

enum Ask {
    Watch(HostRequest),
    Read(String),
    Close,
}

pub(crate) struct Watcher {
    asks: Option<UnboundedSender<(u64, u64, Ask)>>,
    came: mpsc::Receiver<(u64, u64, Came)>,
    /// The latest request's number in each slot, whose events alone count.
    opened: RefCell<HashMap<u64, u64>>,
    /// A wake is on its way and the host has not looked since: a snapshot's
    /// thousands of rows wake it once, not once each.
    woken: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Watcher {
    pub(crate) fn start(options: Options, wake: Wake) -> std::io::Result<Watcher> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (asks, mut asked) = unbounded_channel::<(u64, u64, Ask)>();
        let (came, taken) = mpsc::channel();
        let woken = Arc::new(AtomicBool::new(false));
        let pending = woken.clone();
        let send = move |slot: u64, number: u64, what: Came| {
            if came.send((slot, number, what)).is_ok() && !pending.swap(true, Ordering::AcqRel) {
                wake();
            }
        };
        let endpoint = options.endpoint.clone();
        let transport = Transport::new(options);
        let thread = thread::Builder::new().name("wheelhouse-tables".into()).spawn(move || {
            LocalSet::new().block_on(&runtime, async move {
                let send = Rc::new(send);
                let mut serving: HashMap<u64, JoinHandle<()>> = HashMap::new();
                while let Some((slot, number, ask)) = asked.recv().await {
                    if let Some(old) = serving.remove(&slot) {
                        old.abort();
                    }
                    let (transport, endpoint, send) = (transport.clone(), endpoint.clone(), send.clone());
                    let task = match ask {
                        Ask::Watch(request) => spawn_local(async move {
                            transport.watch(&request, |event| send(slot, number, Came::Event(event))).await;
                        }),
                        Ask::Read(path) => spawn_local(async move {
                            let body = read_until_served(&endpoint, &path).await;
                            send(slot, number, Came::Read(body));
                        }),
                        Ask::Close => continue,
                    };
                    serving.insert(slot, task);
                }
            });
            // Not a plain drop, which waits out a name lookup still running
            // on a blocking thread while the host, closing, waits on this one.
            runtime.shutdown_background();
        })?;
        Ok(Watcher { asks: Some(asks), came: taken, opened: RefCell::new(HashMap::new()), woken, thread: Some(thread) })
    }

    /// What came since the host last looked, each with its slot, of each
    /// slot's latest request; anything that comes after wakes it again.
    pub(crate) fn take(&self) -> Vec<(u64, Came)> {
        self.woken.store(false, Ordering::Release);
        let opened = self.opened.borrow();
        let latest = |slot: u64, number: u64| opened.get(&slot) == Some(&number);
        self.came.try_iter().filter(|(slot, number, _)| latest(*slot, *number)).map(|(slot, _, came)| (slot, came)).collect()
    }

    /// Serves `request` in `slot`.
    pub(crate) fn watch(&self, slot: u64, request: HostRequest) {
        self.ask(slot, Ask::Watch(request));
    }

    /// Reads `path` in `slot` until the server serves it, waiting 1s and
    /// doubling to 30s after each failure.
    pub(crate) fn read(&self, slot: u64, path: &str) {
        self.ask(slot, Ask::Read(path.to_owned()));
    }

    /// Stops what `slot` serves.
    pub(crate) fn close(&self, slot: u64) {
        self.ask(slot, Ask::Close);
    }

    fn ask(&self, slot: u64, ask: Ask) {
        let Some(asks) = &self.asks else { return };
        let mut opened = self.opened.borrow_mut();
        let number = opened.get(&slot).map_or(1, |n| n + 1);
        opened.insert(slot, number);
        let _ = asks.send((slot, number, ask));
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // Closing the channel ends the thread's loop; what it still serves
        // is dropped with its runtime.
        self.asks.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

async fn read_until_served(endpoint: &Endpoint, path: &str) -> Vec<u8> {
    let mut wait = FIRST_WAIT;
    loop {
        if let Ok(Ok(body)) = tokio::time::timeout(READ_TIMEOUT, read(endpoint, path)).await {
            return body;
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(MOST_WAIT);
    }
}

/// `GET path`'s body, if the server answers 2xx. binnacle's transport asks
/// only for watches.
#[cfg(unix)]
async fn read(endpoint: &Endpoint, path: &str) -> Result<Vec<u8>, String> {
    use http_body_util::{BodyExt, Empty};
    use hyper::body::Bytes;
    use hyper::client::conn::http1;
    use hyper::{header, Request};
    use hyper_util::rt::TokioIo;
    use tokio::net::UnixStream;

    let Endpoint::Unix(socket) = endpoint else {
        return Err("reads only over a Unix socket".into());
    };
    let stream = UnixStream::connect(socket).await.map_err(|e| e.to_string())?;
    let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await.map_err(|e| e.to_string())?;
    let connection = spawn_local(connection);
    let request = Request::get(path)
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "application/json")
        .body(Empty::<Bytes>::new())
        .map_err(|e| e.to_string())?;
    let response = sender.send_request(request).await.map_err(|e| e.to_string())?;
    let status = response.status();
    let body = response.into_body().collect().await.map_err(|e| e.to_string())?.to_bytes();
    connection.abort();
    match status.is_success() {
        true => Ok(body.to_vec()),
        false => Err(format!("HTTP {status}")),
    }
}

#[cfg(not(unix))]
async fn read(_: &Endpoint, _: &str) -> Result<Vec<u8>, String> {
    Err("reads only over a Unix socket".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_asked_again_gives_nothing_of_its_earlier_request() {
        let (came, taken) = mpsc::channel();
        let watcher = Watcher {
            asks: None,
            came: taken,
            opened: RefCell::new(HashMap::from([(0, 2), (1, 1)])),
            woken: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        came.send((0, 1, Came::Event(Event::Ended))).unwrap();
        came.send((0, 2, Came::Event(Event::Ended))).unwrap();
        came.send((1, 1, Came::Event(Event::Ended))).unwrap();
        let slots: Vec<u64> = watcher.take().into_iter().map(|(slot, _)| slot).collect();
        assert_eq!(slots, [0, 1], "slot 0's latest end and slot 1's");
    }
}
