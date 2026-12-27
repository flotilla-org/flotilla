//! The Tender beside this program: its control socket, and its Bindings' Local
//! Endpoints. The one place outside Tender that knows either.

use std::{
    collections::VecDeque,
    future::pending,
    io,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use rigging_http_client::StreamingBody;
use rigging_stream::{ByteStream, local};
use serde_json::from_slice;
use tender_types::{
    PublicationId,
    api::{BindingEntry, Diagnostics, Event},
    paths::binding_path,
};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tracing::warn;

use crate::{ControlError, Events, Reach, Starts, Tender, TenderControl, TenderWatch, Unanswered};

impl Tender {
    /// The Tender whose runtime directory is `runtime`
    /// (`tender_types::paths::runtime_dir` finds this account's). It need not
    /// run yet.
    pub fn at(runtime: &Path) -> Result<Self, String> {
        Ok(Self::over(Local { runtime: runtime.to_owned(), control: TenderControl::open(runtime)? }))
    }
}

struct Local {
    runtime: PathBuf,
    control: TenderControl,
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
        Ok(Box::new(Lines { body: self.control.events().await?, line: Vec::new(), events: VecDeque::new() }))
    }

    async fn open(&self, id: &PublicationId) -> io::Result<ByteStream> {
        local::connect(&binding_path(&self.runtime, id)).await
    }

    fn starts(&self) -> Box<dyn Starts> {
        Box::new(Control::new(&self.runtime))
    }
}

struct Control {
    watch: TenderWatch,
    woken: UnboundedReceiver<()>,
}

impl Control {
    fn new(runtime: &Path) -> Self {
        let (wake, woken) = unbounded_channel();
        Self { watch: TenderWatch::new(runtime.to_owned(), wake), woken }
    }
}

#[async_trait]
impl Starts for Control {
    fn arm(&mut self) {
        self.watch.arm();
    }

    async fn next(&mut self) {
        if self.woken.recv().await.is_none() {
            // Nothing watches, which was said when that failed: no start will be seen.
            pending::<()>().await;
        }
        while self.woken.try_recv().is_ok() {}
    }
}

/// The event feed, one JSON event a line. `rigging-http-wire` splits such a
/// body too, but brings a web server into every client.
struct Lines {
    body: StreamingBody,
    /// What of a line has come.
    line: Vec<u8>,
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
            for piece in chunk.split_inclusive(|&byte| byte == b'\n') {
                self.line.extend_from_slice(piece);
                if !piece.ends_with(b"\n") {
                    break;
                }
                match from_slice(&self.line) {
                    Ok(event) => self.events.push_back(event),
                    // A newer Tender's: nothing here waits on what it says.
                    Err(error) => warn!(%error, "an event of Tender's does not read"),
                }
                self.line.clear();
            }
        }
    }
}
