//! drydockd's reports that room may have opened (#6089), heard for as long as the adapter lives.
//! A report only says to try again: one that is wrong costs one refused provision.
use super::*;
use futures::StreamExt;
use tokio::sync::{broadcast, watch};

pub(super) struct Reports {
    sender: broadcast::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Reports {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Reports {
    /// Hears them from `api`, asked again at each of the `connections` to it: the drydockd there
    /// may since be one that knows the question, or no longer be.
    pub fn start(api: Arc<dyn ProviderApi>, mut connections: watch::Receiver<u64>) -> Self {
        let (sender, _) = broadcast::channel(8);
        let reports = sender.clone();
        let task = tokio::spawn(async move {
            let mut asked_before = false;
            loop {
                // Before asking, so that a connection made meanwhile is asked too.
                connections.borrow_and_update();
                let answer = api.room().await;
                let unknown = matches!(&answer, Err(error) if error.is_not_found());
                // What opened since the last asking, answered or not, went unreported.
                if std::mem::replace(&mut asked_before, true) && (answer.is_ok() || unknown) {
                    let _ = reports.send(());
                }
                match answer {
                    Ok(mut records) => {
                        // A machine is shared by instances, so every instance's report counts.
                        while let Some(Ok(_)) = records.next().await {
                            let _ = reports.send(());
                        }
                    }
                    // Shim `drydock-room-untold`: an earlier drydockd reports no room.
                    Err(_) if unknown => match connections.changed().await {
                        Ok(()) => continue,
                        Err(_) => return,
                    },
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        Self { sender, task }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.sender.subscribe()
    }
}
