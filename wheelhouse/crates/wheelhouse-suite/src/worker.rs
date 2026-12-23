//! Tender's setup on a thread of its own: unpacking and `tenderctl` take
//! seconds, and approval as long as the person does.

use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use crate::tender::{TenderSetup, TenderState};

/// How often Login Items is looked at while the person has yet to approve:
/// macOS tells an app nothing when they do.
const APPROVAL_POLL: Duration = Duration::from_secs(2);

pub struct Worker {
    retry: Sender<()>,
    said: Receiver<TenderState>,
    state: TenderState,
}

impl Worker {
    /// `wake` is called from the worker's thread whenever the state changes.
    pub fn start(mut setup: TenderSetup, wake: impl Fn() + Send + 'static) -> std::io::Result<Worker> {
        let (retry, asked) = channel::<()>();
        let (say, said) = channel();
        // Not joined: a tenderctl waiting on launchd must not hold up quitting.
        thread::Builder::new().name("wheelhouse-suite".into()).spawn(move || {
            let mut last = TenderState::Preparing;
            loop {
                let state = setup.step().clone();
                if state != last {
                    last = state.clone();
                    if say.send(state).is_err() {
                        return;
                    }
                    wake();
                }
                let again = match last {
                    TenderState::Ready => return,
                    TenderState::AwaitingApproval => asked.recv_timeout(APPROVAL_POLL),
                    TenderState::Preparing | TenderState::Failed(_) => asked.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match again {
                    Ok(()) => setup.again(),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                if matches!(last, TenderState::Failed(_)) {
                    last = TenderState::Preparing;
                    let _ = say.send(TenderState::Preparing);
                    wake();
                }
            }
        })?;
        Ok(Worker { retry, said, state: TenderState::Preparing })
    }

    /// Where Tender stands now. Allocates nothing while that hasn't changed.
    pub fn state(&mut self) -> &TenderState {
        if let Some(state) = self.said.try_iter().last() {
            self.state = state;
        }
        &self.state
    }

    /// Tries again after a failure, or shows the person Login Items again.
    pub fn retry(&self) {
        let _ = self.retry.send(());
    }
}
