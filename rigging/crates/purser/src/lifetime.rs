//! When an open connection must close: at its client's deadline (the lease's
//! end or the client's deletion, plus the grace) or the proxy's own.

use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep_until},
};

/// Held by every task serving a connection. The proxy waits for every
/// copy to be dropped before it finishes stopping.
#[derive(Clone)]
pub struct Lifetime {
    client: Option<watch::Receiver<Option<Instant>>>,
    shutdown: watch::Receiver<Option<Instant>>,
    _drain: mpsc::Sender<()>,
}

impl Lifetime {
    pub fn new(shutdown: watch::Receiver<Option<Instant>>, drain: mpsc::Sender<()>) -> Self {
        Self { client: None, shutdown, _drain: drain }
    }

    /// This lifetime, ending at the client's deadline too.
    pub fn for_client(&self, close: watch::Receiver<Option<Instant>>) -> Self {
        Self { client: Some(close), ..self.clone() }
    }

    /// Resolves as soon as the proxy begins to stop.
    pub async fn stopping(&self) {
        let _ = self.shutdown.clone().wait_for(Option::is_some).await;
    }

    /// Resolves when the connection must close.
    pub async fn ended(&self) {
        let (mut client, mut shutdown) = (self.client.clone(), self.shutdown.clone());
        tokio::select! {
            () = async {
                match client.as_mut() {
                    Some(client) => deadline(client).await,
                    None => std::future::pending().await,
                }
            } => {},
            () = async {
                let at = shutdown.wait_for(Option::is_some).await.map(|at| *at);
                // Without the proxy nothing is left to wait for.
                if let Ok(Some(at)) = at {
                    sleep_until(at).await;
                }
            } => {},
        }
    }
}

/// Follows a deadline that may move or be lifted (`None`), until it passes.
/// Once nobody can move it any more, the last one set holds.
async fn deadline(close: &mut watch::Receiver<Option<Instant>>) {
    loop {
        let at = *close.borrow_and_update();
        let passed = async {
            match at {
                Some(at) => sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = passed => return,
            changed = close.changed() => if changed.is_err() {
                match at {
                    Some(at) => return sleep_until(at).await,
                    None => std::future::pending().await,
                }
            },
        }
    }
}
