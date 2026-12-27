//! The Tender beside this program: its control socket, and its Bindings' Local
//! Endpoints. The one place outside Tender that knows either.

use std::{
    collections::VecDeque,
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use async_trait::async_trait;
use rigging_http_client::StreamingBody;
use rigging_stream::{ByteStream, local};
use tender_types::{
    PublicationId,
    api::{BindingEntry, Diagnostics, Event},
    paths::binding_path,
};
use tokio::{
    select,
    sync::{
        Mutex,
        mpsc::{UnboundedReceiver, unbounded_channel},
    },
    time::sleep,
};
use tracing::warn;

use crate::{ControlError, Events, Reach, Tender, TenderControl, TenderWatch, Unanswered};

/// How long to leave a Tender whose start goes unseen.
const RETRY: Duration = Duration::from_secs(5);
/// How long to leave one that was there and did not answer.
const SETTLE: Duration = Duration::from_millis(200);

impl Tender {
    /// The Tender whose runtime directory is `runtime`
    /// (`tender_types::paths::runtime_dir` finds this account's). It need not
    /// run yet.
    pub fn at(runtime: &Path) -> Result<Self, String> {
        let (wake, woken) = unbounded_channel();
        Ok(Self::over(Local {
            runtime: runtime.to_owned(),
            control: TenderControl::open(runtime)?,
            start: Mutex::new(Start { watch: TenderWatch::new(runtime.to_owned(), wake), woken }),
        }))
    }
}

struct Local {
    runtime: PathBuf,
    control: TenderControl,
    start: Mutex<Start>,
}

struct Start {
    watch: TenderWatch,
    woken: UnboundedReceiver<()>,
}

impl From<ControlError> for Unanswered {
    fn from(error: ControlError) -> Self {
        match error {
            ControlError::NotRunning(detail) => Self::NoTender(detail),
            error => Self::Unknown(error.to_string()),
        }
    }
}

#[async_trait]
impl Reach for Local {
    async fn diagnostics(&self) -> Result<Diagnostics, Unanswered> {
        Ok(self.control.diagnostics().await?)
    }

    async fn bindings(&self) -> Result<Vec<BindingEntry>, Unanswered> {
        Ok(self.control.bindings().await?)
    }

    async fn events(&self) -> Result<Box<dyn Events>, Unanswered> {
        Ok(Box::new(Lines { body: self.control.events().await?, partial: Vec::new(), events: VecDeque::new() }))
    }

    async fn open(&self, id: &PublicationId) -> io::Result<ByteStream> {
        local::connect(&binding_path(&self.runtime, id)).await
    }

    async fn pause(&self) {
        let mut start = self.start.lock().await;
        // It may have started since it was asked, before this watched for that.
        start.watch.arm();
        sleep(SETTLE).await;
        if local::connect(&tender_types::paths::control_socket(&self.runtime)).await.is_ok() {
            return;
        }
        select! {
            _ = start.woken.recv() => {}
            () = sleep(RETRY) => {}
        }
    }
}

/// The event feed: one JSON event a line.
struct Lines {
    body: StreamingBody,
    partial: Vec<u8>,
    events: VecDeque<Event>,
}

#[async_trait]
impl Events for Lines {
    async fn next(&mut self) -> Option<Event> {
        loop {
            if let Some(event) = self.events.pop_front() {
                return Some(event);
            }
            let chunk = self.body.chunk().await.inspect_err(|error| warn!(%error, "Tender's event feed broke off")).ok()??;
            self.partial.extend_from_slice(&chunk);
            while let Some(end) = self.partial.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = self.partial.drain(..=end).collect();
                match serde_json::from_slice(&line) {
                    Ok(event) => self.events.push_back(event),
                    // A newer Tender's: nothing here waits on what it says.
                    Err(error) => warn!(%error, "an event of Tender's does not read"),
                }
            }
        }
    }
}
