//! drydockd's reports that room may have opened (#6089), heard for as long as the adapter lives.
//! A report only says to try again: one that is wrong costs one refused provision.
use super::*;
use futures::StreamExt;
use tokio::sync::broadcast;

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
    pub fn start(api: Arc<dyn ProviderApi>) -> Self {
        let (sender, _) = broadcast::channel(8);
        let reports = sender.clone();
        let task = tokio::spawn(async move {
            let mut heard_before = false;
            loop {
                match api.room().await {
                    Ok(mut records) => {
                        // What opened while the connection was down went unreported.
                        if std::mem::replace(&mut heard_before, true) {
                            let _ = reports.send(());
                        }
                        // A machine is shared by instances, so every instance's report counts.
                        while let Some(Ok(_)) = records.next().await {
                            let _ = reports.send(());
                        }
                    }
                    // An earlier drydockd reports no room.
                    Err(error) if error.is_not_found() => return,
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
