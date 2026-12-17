//! A half's thread scope over its two link streams, and the one watcher that
//! turns a stop (from the half, its caller, or an interrupt) into woken
//! threads.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use jackstay::acquisition::arena::Cancellation;

use crate::link::Socket;

/// Set by [`catch_interrupts`]' handler; every running half stops on it.
pub static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Sets [`INTERRUPTED`] on SIGINT and SIGTERM, and ignores SIGPIPE, for a
/// process that runs halves. Signals can only store to an atomic, so this is
/// a flag the scope watcher polls rather than a wakeup.
pub fn catch_interrupts() {
    extern "C" fn on_signal(_: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

/// Owns a half's threads. One watcher waits for `stop` or [`INTERRUPTED`],
/// then sets `stop`, shuts the link streams so blocked reads return, and
/// fires `cancel` so a blocked arena wait returns. Dropping the scope does
/// the same and joins every thread.
pub(crate) struct Scope {
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Scope {
    pub(crate) fn new(stop: Arc<AtomicBool>, streams: [&Socket; 2], cancel: Option<Cancellation>) -> io::Result<Self> {
        let wake = [streams[0].try_clone()?, streams[1].try_clone()?];
        let flag = stop.clone();
        let watcher = thread::Builder::new().name("jackstay-net-stop".into()).spawn(move || {
            while !flag.load(Ordering::Acquire) && !INTERRUPTED.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(10));
            }
            flag.store(true, Ordering::Release);
            for stream in &wake {
                stream.shutdown();
            }
            if let Some(cancel) = cancel {
                let _ = cancel.cancel();
            }
        })?;
        Ok(Self {
            stop,
            threads: vec![watcher],
        })
    }

    pub(crate) fn spawn(&mut self, name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
        self.threads.push(thread::Builder::new().name(name.into()).spawn(run)?);
        Ok(())
    }

    pub(crate) fn finish(&mut self) {
        self.stop.store(true, Ordering::Release);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Read, os::unix::net::UnixStream, sync::mpsc};

    use super::*;

    #[test]
    fn dropping_the_scope_wakes_blocked_reads_and_waits_and_joins_them() {
        let (media, _media_peer) = UnixStream::pair().unwrap();
        let (control, _control_peer) = UnixStream::pair().unwrap();
        let (media, control) = (Socket::from(media), Socket::from(control));
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = Cancellation::new().unwrap();
        let mut scope = Scope::new(stop.clone(), [&media, &control], Some(cancel.clone())).unwrap();
        let (done, finished) = mpsc::channel();
        let mut reader = media.try_clone().unwrap();
        scope
            .spawn("blocked-reader", move || {
                let _ = reader.read(&mut [0]);
                done.send(()).unwrap();
            })
            .unwrap();
        drop(scope);
        assert!(stop.load(Ordering::Acquire));
        finished.try_recv().unwrap();
        assert!(cancel.is_cancelled());
    }
}
