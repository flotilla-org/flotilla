//! The account's Tender daemon, running beside a test daemon as it runs beside `flotillad`: on a
//! thread and runtime of its own, as a process of its own would be.

use std::{path::PathBuf, thread::JoinHandle};

use flotilla_provider_runtime::{ChannelLabel, HttpClient, ReqwestHttpClient};
use tender::daemon::{Daemon, Paths};
use tender_types::api::{PublicationEntry, PublicationList, PUBLICATIONS};
use tokio::sync::oneshot;

pub struct TestTender {
    pub runtime: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl TestTender {
    /// Starts Tender with its directories under `root`, once its control socket answers.
    pub fn start(root: &std::path::Path) -> Self {
        let paths = Paths { config: root.join("config"), state: root.join("state"), runtime: root.join("run") };
        let runtime = paths.runtime.clone();
        let (stop, stopped) = oneshot::channel();
        let (started, ready) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("Tender's runtime");
            runtime.block_on(async move {
                let daemon = Daemon::start(paths).await.expect("Tender starts");
                started.send(()).expect("the test waits");
                let _ = stopped.await;
                daemon.shutdown().await;
            });
        });
        ready.recv().expect("Tender started");
        Self { runtime, stop: Some(stop), thread: Some(thread) }
    }

    /// Its live publications, as its control API lists them.
    pub async fn publications(&self) -> Vec<PublicationEntry> {
        let http = ReqwestHttpClient::local(&tender_types::paths::control_socket(&self.runtime)).expect("control client");
        let request = reqwest::Request::new(reqwest::Method::GET, format!("http://tender{PUBLICATIONS}").parse().expect("url"));
        // Tender is another process's work: the runtime waits on it as its own.
        let _busy = rigging_process::busy::busy();
        let response = HttpClient::execute(&http, request, &ChannelLabel::Default).await.expect("Tender answers");
        let listing: PublicationList = serde_json::from_slice(response.body()).expect("a control API answer");
        listing.publications
    }
}

impl Drop for TestTender {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
