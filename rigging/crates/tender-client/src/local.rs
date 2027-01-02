//! The Tender beside this program: its control socket, and its Bindings' Local
//! Endpoints. The one place outside Tender that knows either.

use std::{
    collections::VecDeque,
    future::pending,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use rigging_http_client::StreamingBody;
use rigging_stream::local;
use serde_json::from_slice;
use tender_types::{
    PublicationId,
    api::Event,
    paths::binding_path,
    protection::Protection,
    reason::{CannotOpen, Passing, Reason},
};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tracing::warn;

use crate::{Changes, Connection, ControlError, Published, Reach, Tender, TenderControl, TenderWatch, Unanswered, standing::Known};

impl Tender {
    /// The Tender whose runtime directory is `runtime`
    /// (`tender_types::paths::runtime_dir` finds this account's). It need not
    /// run yet.
    pub fn at(runtime: &Path) -> Result<Self, String> {
        Ok(Self::over(Arc::new(Local { runtime: runtime.to_owned(), control: TenderControl::open(runtime)? })))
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

impl Local {
    /// The Bindings last: a member already followed by then has its own.
    async fn known(&self) -> Result<Known, Unanswered> {
        let diagnostics = self.control.diagnostics().await?;
        Ok(Known::whole(diagnostics, self.control.bindings().await?))
    }
}

fn cannot(id: &PublicationId, reason: Reason) -> CannotOpen {
    CannotOpen { publication: id.clone(), reason, publisher: None, instance: None }
}

#[async_trait]
impl Reach for Arc<Local> {
    async fn list(&self) -> Result<Vec<Published>, Unanswered> {
        Ok(self.known().await?.published())
    }

    async fn standing(&self, id: &PublicationId) -> Result<Protection, CannotOpen> {
        let bindings = self.control.bindings().await.map_err(|error| cannot(id, Unanswered::from(error).into()))?;
        if let Ok(protection) = Known::of(bindings).standing(id) {
            return Ok(protection);
        }
        self.known().await.map_err(|unanswered| cannot(id, unanswered.into()))?.standing(id)
    }

    async fn open(&self, id: &PublicationId) -> Result<Connection, CannotOpen> {
        let before = self.standing(id).await?;
        let opened = local::connect(&binding_path(&self.runtime, id)).await;
        // What closed since is the reason, and what moved since is not what was read before.
        let after = self.standing(id).await?;
        match opened {
            Ok(stream) => Ok(Connection { stream, protection: if after == before { after } else { Protection::default() } }),
            Err(error) => Err(cannot(id, Reason::TryAgain { cause: Passing::NothingAnswered { detail: error.to_string() } })),
        }
    }

    fn watch(&self) -> Box<dyn Changes> {
        let starts = Starts::new(&self.runtime);
        Box::new(Followed { tender: self.clone(), starts, events: None, known: Known::default(), lost: false })
    }
}

/// The list as Tender's event feed changes it, across its stops and starts.
struct Followed {
    tender: Arc<Local>,
    starts: Starts,
    events: Option<Lines>,
    known: Known,
    /// Whether it did not answer, and that was told.
    lost: bool,
}

#[async_trait]
impl Changes for Followed {
    async fn next(&mut self) -> Option<Result<Vec<Published>, Unanswered>> {
        loop {
            match self.step().await {
                Ok(true) => {
                    self.lost = false;
                    return Some(Ok(self.known.published()));
                }
                Ok(false) => {}
                Err(_) if self.lost => self.starts.next().await,
                Err(unanswered) => {
                    self.lost = true;
                    return Some(Err(unanswered));
                }
            }
        }
    }
}

impl Followed {
    /// Takes one event; whether what is known is then whole.
    async fn step(&mut self) -> Result<bool, Unanswered> {
        let Some(events) = &mut self.events else {
            self.starts.arm();
            // Which instance this is comes with no event.
            let instance = self.tender.control.diagnostics().await?.instance.fingerprint;
            let body = self.tender.control.events().await?;
            self.events = Some(Lines { body, line: Vec::new(), events: VecDeque::new() });
            self.known = Known::by(instance);
            return Ok(false);
        };
        match events.next().await {
            Some(event) => Ok(self.known.apply(event)),
            None => {
                self.events = None;
                Err(Unanswered::NoTender("it stopped".into()))
            }
        }
    }
}

/// Tells when a Tender that did not answer may answer again.
struct Starts {
    watch: TenderWatch,
    woken: UnboundedReceiver<()>,
}

impl Starts {
    fn new(runtime: &Path) -> Self {
        let (wake, woken) = unbounded_channel();
        Self { watch: TenderWatch::new(runtime.to_owned(), wake), woken }
    }

    /// Called before each time Tender is asked, so that no start after that is missed.
    fn arm(&mut self) {
        self.watch.arm();
    }

    /// Returns once Tender may have started since `arm`. Dropping the future loses nothing.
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

impl Lines {
    /// `None` once Tender stops, or the feed is lost. Dropping the future loses no event.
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
