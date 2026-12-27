//! The Tender beside this program: its control socket, and its Bindings' Local
//! Endpoints. The one place outside Tender that knows either.

#[cfg(not(windows))]
use std::future::pending;
#[cfg(windows)]
use std::time::Duration;
use std::{
    io,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use rigging_http_client::StreamingBody;
use rigging_http_wire::{Encoding, Items};
use rigging_stream::{ByteStream, local};
use serde_json::{Value, from_value};
use tender_types::{
    PublicationId,
    api::{BindingEntry, Diagnostics, Event},
    paths::binding_path,
};
#[cfg(not(windows))]
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
#[cfg(windows)]
use tokio::time::sleep;
use tracing::warn;

#[cfg(not(windows))]
use crate::TenderWatch;
use crate::{ControlError, Events, Reach, Starts, Tender, TenderControl, Unanswered};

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
        Ok(Box::new(Feed { body: self.control.events().await?, items: Items::new(Encoding::Json) }))
    }

    async fn open(&self, id: &PublicationId) -> io::Result<ByteStream> {
        local::connect(&binding_path(&self.runtime, id)).await
    }

    fn starts(&self) -> Box<dyn Starts> {
        Box::new(Control::new(&self.runtime))
    }
}

#[cfg(not(windows))]
struct Control {
    watch: TenderWatch,
    woken: UnboundedReceiver<()>,
}

#[cfg(not(windows))]
impl Control {
    fn new(runtime: &Path) -> Self {
        let (wake, woken) = unbounded_channel();
        Self { watch: TenderWatch::new(runtime.to_owned(), wake), woken }
    }
}

#[cfg(not(windows))]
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

/// A named pipe is in no directory, so nothing tells that one appeared: it is
/// asked for again after a while.
#[cfg(windows)]
struct Control;

#[cfg(windows)]
impl Control {
    const RETRY: Duration = Duration::from_secs(2);

    fn new(_runtime: &Path) -> Self {
        Self
    }
}

#[cfg(windows)]
#[async_trait]
impl Starts for Control {
    fn arm(&mut self) {}

    async fn next(&mut self) {
        sleep(Self::RETRY).await;
    }
}

/// The event feed.
struct Feed {
    body: StreamingBody,
    items: Items,
}

#[async_trait]
impl Events for Feed {
    async fn next(&mut self) -> Option<Event> {
        loop {
            match self.items.take::<Value>() {
                Ok(Some(event)) => match from_value(event) {
                    Ok(event) => return Some(event),
                    // A newer Tender's: nothing here waits on what it says.
                    Err(error) => warn!(%error, "an event of Tender's does not read"),
                },
                Ok(None) => {
                    let chunk = self.body.chunk().await.inspect_err(|error| warn!(%error, "Tender's event feed broke off")).ok()??;
                    self.items.push(&chunk);
                }
                Err(error) => {
                    warn!(%error, "Tender's event feed does not read");
                    return None;
                }
            }
        }
    }
}
