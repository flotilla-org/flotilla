//! Tender's setup on a thread of its own: unpacking and `tenderctl` take
//! seconds.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

use crate::tender::{TenderSetup, TenderState};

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
                if last == TenderState::Ready || asked.recv().is_err() {
                    return;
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
