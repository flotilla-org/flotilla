//! Work on a thread of its own, for what may hold one for long. An async runtime's blocking threads
//! are few and shared: work that keeps one keeps it from everything else.

use std::{io, thread};

use tokio::sync::oneshot;

use crate::busy::busy;

/// Runs `work` on a new thread called `name` and answers with what it returns. A caller that gives
/// up leaves it running. A paused clock counts it as the runtime's own work, as [`busy`] says.
pub async fn run<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static) -> io::Result<T> {
    let (answer, answered) = oneshot::channel();
    let busy = busy();
    thread::Builder::new().name(name.to_owned()).spawn(move || {
        let _busy = busy;
        let _ = answer.send(work());
    })?;
    answered.await.map_err(|_| io::Error::other(format!("the thread of {name} panicked")))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    // Behaviour: a runtime whose only blocking thread is taken still gets its answer.
    #[test]
    fn it_needs_no_blocking_thread() {
        let runtime =
            tokio::runtime::Builder::new_multi_thread().worker_threads(1).max_blocking_threads(1).enable_time().build().expect("runtime");
        let (release, held) = std::sync::mpsc::channel::<()>();
        runtime.block_on(async {
            let holding = tokio::task::spawn_blocking(move || held.recv());
            let answer =
                tokio::time::timeout(Duration::from_secs(10), super::run("own", || std::thread::current().name().map(str::to_owned)));
            assert_eq!(answer.await.expect("an answer").expect("ran").as_deref(), Some("own"));
            release.send(()).expect("still held");
            holding.await.expect("join").expect("released");
        });
    }

    // Behaviour: work that panics is an error to its caller.
    #[tokio::test]
    async fn a_panic_is_an_error() {
        assert!(super::run("own", || -> u8 { panic!("as the test asks") }).await.is_err());
    }
}
