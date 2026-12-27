//! Publications as a program uses them: list them, watch them, and hold an
//! opener that gives one connection after another. How the bytes travel stays
//! behind [`Reach`]; nothing here names a socket.

use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    io,
    sync::Arc,
};

use async_trait::async_trait;
use rigging_stream::{ByteStream, Open};
use tender_types::{
    Label, PublicationId,
    api::{BindingEntry, Diagnostics, Event},
    protection::Protection,
    reason::{CannotOpen, Passing, Reason},
};

use crate::standing::Known;

/// What a program needs of its Tender, and all that differs with where it
/// runs: beside one it is Tender's sockets. A program with none beside it can
/// have another that speaks Tender's own protocol. What an answer means is
/// decided above this, the same for each.
#[async_trait]
pub trait Reach: Send + Sync {
    async fn diagnostics(&self) -> Result<Diagnostics, Unanswered>;
    async fn bindings(&self) -> Result<Vec<BindingEntry>, Unanswered>;
    /// Its events from now, the current state first.
    async fn events(&self) -> Result<Box<dyn Events>, Unanswered>;
    /// A fresh stream to `id`. An error means that nothing answered there.
    async fn open(&self, id: &PublicationId) -> io::Result<ByteStream>;
    /// Returns when it is worth asking a Tender that did not answer again.
    async fn pause(&self);
}

/// Dropping the future `next` returns loses no event.
#[async_trait]
pub trait Events: Send {
    /// `None` once Tender stops, or the feed is lost.
    async fn next(&mut self) -> Option<Event>;
}

/// Why Tender itself gave no answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Unanswered {
    /// No Tender runs for this account here.
    NoTender(String),
    /// One runs, and its answer did not come or did not read.
    Unknown(String),
}

impl Display for Unanswered {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTender(detail) => write!(f, "no Tender runs on this machine ({detail})"),
            Self::Unknown(detail) => write!(f, "this machine's Tender did not say: {detail}"),
        }
    }
}

impl Error for Unanswered {}

impl From<Unanswered> for Reason {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::NoTender(detail) => Self::NoTender { detail },
            Unanswered::Unknown(detail) => Self::Unknown { detail },
        }
    }
}

/// A publication this account may reach.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Published {
    pub publication: PublicationId,
    pub label: Label,
    pub display: String,
    /// How a connection opened now is protected, or why none can be.
    pub standing: Result<Protection, CannotOpen>,
}

/// This account's Tender, as a program that uses publications sees it.
#[derive(Clone)]
pub struct Tender(Arc<dyn Reach>);

impl Tender {
    pub fn over(reach: impl Reach + 'static) -> Self {
        Self(Arc::new(reach))
    }

    /// Every publication this account may reach, those that can't be opened
    /// now included.
    pub async fn list(&self) -> Result<Vec<Published>, Unanswered> {
        Ok(Known::ask(&*self.0).await?.published())
    }

    /// The list, and each change to it.
    pub fn watch(&self) -> Watch {
        Watch { reach: self.0.clone(), events: None, known: Known::default(), told: None }
    }

    /// An opener for `publication`, whether or not it is there yet. Nothing is
    /// opened until it is asked.
    pub fn publication(&self, publication: PublicationId) -> Opener {
        Opener { reach: self.0.clone(), publication }
    }
}

/// Opens connections to one publication: as many as a program wants, for as
/// long as it holds this. It is also a [`rigging_stream::Open`], which an HTTP
/// client takes; [`cannot_open`] reads the reason from that one's error.
#[derive(Clone)]
pub struct Opener {
    reach: Arc<dyn Reach>,
    publication: PublicationId,
}

/// One connection. Tender adds nothing to its bytes.
pub struct Connection {
    pub stream: ByteStream,
    /// As Tender gave it on both sides of opening this, and nothing known if
    /// the two differ.
    pub protection: Protection,
}

impl Opener {
    pub fn publication(&self) -> &PublicationId {
        &self.publication
    }

    /// Opens a connection, or says why there is none: then nothing was sent.
    ///
    /// A publisher's machine opens its service after this returns. Should that
    /// fail, the stream ends with no bytes and the next call has the reason.
    pub async fn connect(&self) -> Result<Connection, CannotOpen> {
        let before = self.standing().await?;
        let opened = self.reach.open(&self.publication).await;
        // What closed since is the reason, and what moved since is not what was read before.
        let after = self.standing().await?;
        match opened {
            Ok(stream) => Ok(Connection { stream, protection: if after == before { after } else { Protection::default() } }),
            Err(error) => Err(self.cannot(Reason::TryAgain { cause: Passing::NothingAnswered { detail: error.to_string() } })),
        }
    }

    /// How a connection opened now would be protected, or why none can be.
    pub async fn standing(&self) -> Result<Protection, CannotOpen> {
        let unanswered = |unanswered: Unanswered| self.cannot(unanswered.into());
        let bindings = self.reach.bindings().await.map_err(unanswered)?;
        if let Ok(protection) = Known::of(bindings).standing(&self.publication) {
            return Ok(protection);
        }
        Known::ask(&*self.reach).await.map_err(unanswered)?.standing(&self.publication)
    }

    fn cannot(&self, reason: Reason) -> CannotOpen {
        CannotOpen { publication: self.publication.clone(), reason, publisher: None, instance: None }
    }
}

impl fmt::Debug for Opener {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "Opener({})", self.publication)
    }
}

#[async_trait]
impl Open for Opener {
    async fn open(&self) -> io::Result<ByteStream> {
        self.connect().await.map(|connection| connection.stream).map_err(|error| {
            let kind = match error.reason {
                Reason::NoTender { .. } | Reason::NoRoute { .. } => io::ErrorKind::NotConnected,
                Reason::NotPublished => io::ErrorKind::NotFound,
                Reason::Refused { .. } => io::ErrorKind::PermissionDenied,
                Reason::Unavailable { .. } | Reason::TryAgain { .. } => io::ErrorKind::ConnectionRefused,
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, error)
        })
    }
}

/// Why an [`Opener`] opened nothing, from the error it gave as an
/// [`Open`]; `None` for any other error.
pub fn cannot_open(error: &io::Error) -> Option<&CannotOpen> {
    error.get_ref()?.downcast_ref()
}

/// The publications this account may reach, as they change. It outlives a
/// Tender that stops and starts.
pub struct Watch {
    reach: Arc<dyn Reach>,
    events: Option<Box<dyn Events>>,
    known: Known,
    /// What `next` last gave.
    told: Option<Result<Vec<Published>, Unanswered>>,
}

impl Watch {
    /// The whole list: at once the first time, then whenever it differs from
    /// the last. An error means that Tender does not answer now, and the list
    /// comes again once it does. Dropping the future loses nothing.
    pub async fn next(&mut self) -> Result<Vec<Published>, Unanswered> {
        loop {
            let now = match self.step().await {
                Ok(true) => Ok(self.known.published()),
                Ok(false) => continue,
                Err(unanswered) => {
                    if matches!(self.told, Some(Err(_))) {
                        self.reach.pause().await;
                        continue;
                    }
                    Err(unanswered)
                }
            };
            if self.told.as_ref() != Some(&now) {
                self.told = Some(now.clone());
                return now;
            }
        }
    }

    /// Takes one event; whether what is known is then whole.
    async fn step(&mut self) -> Result<bool, Unanswered> {
        let Some(events) = &mut self.events else {
            // Which instance this is comes with no event.
            let instance = self.reach.diagnostics().await?.instance.fingerprint;
            self.events = Some(self.reach.events().await?);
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
