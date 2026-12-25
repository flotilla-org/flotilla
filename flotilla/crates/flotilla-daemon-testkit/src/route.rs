//! The network between two hosts' Tenders: a relay each reaches the other's peer socket through,
//! which a test cuts and heals as a broken network does. It runs on a thread of its own, as the
//! network runs beside the hosts.

use std::{
    path::{Path, PathBuf},
    thread::JoinHandle,
};

use tokio::{net::UnixListener, sync::watch};

/// One way from a host to another's peer socket.
pub(crate) struct Route {
    /// Where the dialling Tender reaches it.
    pub(crate) socket: PathBuf,
    /// Whether the network carries it; the relay ends when this goes.
    up: Option<watch::Sender<bool>>,
    thread: Option<JoinHandle<()>>,
}

impl Route {
    /// A relay listening at `socket` for the peer socket `to`, up.
    pub(crate) fn open(socket: PathBuf, to: &Path) -> Self {
        let (up, carried) = watch::channel(true);
        let (at, to) = (socket.clone(), to.to_owned());
        let (listening, ready) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("the relay's runtime");
            runtime.block_on(async move {
                let listener = UnixListener::bind(&at).unwrap_or_else(|error| panic!("bind {}: {error}", at.display()));
                listening.send(()).expect("the test waits");
                relay(listener, to, carried).await;
            });
        });
        ready.recv().expect("the relay listens");
        Self { socket, up: Some(up), thread: Some(thread) }
    }

    /// Carry nothing: every connection on the route breaks, and each new one waits for the route to
    /// heal, as one does whose packets are lost, until its caller gives it up.
    pub(crate) fn cut(&self) {
        self.set(false);
    }

    pub(crate) fn heal(&self) {
        self.set(true);
    }

    fn set(&self, up: bool) {
        self.up.as_ref().expect("the relay runs").send_replace(up);
    }
}

impl Drop for Route {
    fn drop(&mut self) {
        drop(self.up.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Carries each connection to `to` while the route is up, until its sender goes.
async fn relay(listener: UnixListener, to: PathBuf, carried: watch::Receiver<bool>) {
    let ended = {
        let mut carried = carried.clone();
        async move { while carried.changed().await.is_ok() {} }
    };
    let serving = async {
        while let Ok((mut near, _)) = listener.accept().await {
            let (to, mut carried) = (to.clone(), carried.clone());
            tokio::spawn(async move {
                if carried.wait_for(|up| *up).await.is_err() {
                    return;
                }
                let Ok(mut far) = tokio::net::UnixStream::connect(&to).await else { return };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut near, &mut far) => {}
                    _ = carried.wait_for(|up| !up) => {}
                }
            });
        }
    };
    tokio::select! {
        () = serving => {}
        () = ended => {}
    }
}
