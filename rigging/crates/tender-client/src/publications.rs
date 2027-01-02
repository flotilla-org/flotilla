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
    Fingerprint, Label, PublicationId,
    protection::Protection,
    reason::{CannotOpen, NoAnswer, NoStream, Reason, Refusal},
};

/// Wherever a program reaches publications: through the Tender beside it, or
/// at one machine ([`crate::Machine`]) where there is none. Each answers from
/// what it knows, and says nothing of what it does not.
#[async_trait]
pub trait Reach: Send + Sync {
    /// Every publication offered here, those that can't be opened now included.
    async fn list(&self) -> Result<Vec<Published>, Unanswered>;
    /// How a connection opened now would be protected, or why none can be.
    async fn standing(&self, id: &PublicationId) -> Result<Protection, CannotOpen>;
    async fn open(&self, id: &PublicationId) -> Result<Connection, CannotOpen>;
    fn watch(&self) -> Box<dyn Changes>;
}

/// The list as it changes: see [`Watch::next`], which also leaves out a list
/// that is the same as the last.
#[async_trait]
pub trait Changes: Send {
    async fn next(&mut self) -> Option<Result<Vec<Published>, Unanswered>>;
}

/// Why nothing was listed.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Unanswered {
    /// No Tender runs for this account here.
    NoTender(String),
    /// One was asked, and its answer did not come or did not read.
    Unknown(String),
    /// As [`Reason::NoStream`].
    NoStream(NoStream),
    /// As [`Reason::WrongMachine`].
    WrongMachine { answered: Option<Fingerprint> },
    /// The machine does not trust this program's key, or no longer does.
    NotTrusted,
    /// As [`Reason::NoAnswer`].
    NoAnswer(NoAnswer),
}

impl Display for Unanswered {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTender(detail) => write!(f, "no Tender runs on this machine ({detail})"),
            Self::Unknown(detail) => write!(f, "Tender did not say: {detail}"),
            Self::NoStream(cause) => write!(f, "can't reach the machine: {cause}"),
            Self::WrongMachine { answered: Some(answered) } => write!(f, "another machine answered: its key is {}", answered.0),
            Self::WrongMachine { answered: None } => f.write_str("what answered did not prove that it is the machine asked for"),
            Self::NotTrusted => f.write_str("the machine does not trust this program's key"),
            Self::NoAnswer(cause) => write!(f, "the machine was reached, and {cause}"),
        }
    }
}

impl Error for Unanswered {}

impl From<NoStream> for Unanswered {
    fn from(cause: NoStream) -> Self {
        Self::NoStream(cause)
    }
}

impl From<Unanswered> for Reason {
    fn from(unanswered: Unanswered) -> Self {
        match unanswered {
            Unanswered::NoTender(detail) => Self::NoTender { detail },
            Unanswered::Unknown(detail) => Self::Unknown { detail },
            Unanswered::NoStream(cause) => Self::NoStream { cause },
            Unanswered::WrongMachine { answered } => Self::WrongMachine { answered },
            Unanswered::NotTrusted => Self::Refused { by: Refusal::Publisher },
            Unanswered::NoAnswer(cause) => Self::NoAnswer { cause },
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

/// Tender, as a program that uses publications sees it.
#[derive(Clone)]
pub struct Tender(Arc<dyn Reach>);

impl Tender {
    pub fn over(reach: impl Reach + 'static) -> Self {
        Self(Arc::new(reach))
    }

    /// Every publication this account may reach, those that can't be opened
    /// now included.
    pub async fn list(&self) -> Result<Vec<Published>, Unanswered> {
        self.0.list().await
    }

    /// The list, and each change to it.
    pub fn watch(&self) -> Watch {
        Watch { changes: self.0.watch(), told: None }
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
    /// What is known of this stream. Beside a Tender it is what that gave on
    /// both sides of opening this, and nothing if the two differ.
    pub protection: Protection,
}

impl Opener {
    /// Opens a connection, or says why there is none: then nothing was sent.
    ///
    /// A publisher's machine opens its service after this returns. Should that
    /// fail, the stream ends with no bytes and the next call has the reason.
    pub async fn connect(&self) -> Result<Connection, CannotOpen> {
        self.reach.open(&self.publication).await
    }

    /// How a connection opened now would be protected, or why none can be.
    pub async fn standing(&self) -> Result<Protection, CannotOpen> {
        self.reach.standing(&self.publication).await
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
        self.connect().await.map(|connection| connection.stream).map_err(io::Error::other)
    }
}

/// Why an [`Opener`] opened nothing, from the error it gave as an
/// [`Open`]; `None` for any other error.
pub fn cannot_open(error: &io::Error) -> Option<&CannotOpen> {
    error.get_ref()?.downcast_ref()
}

/// The publications this account may reach, as they change. Dropping it ends
/// what it holds open.
pub struct Watch {
    changes: Box<dyn Changes>,
    /// What `next` last gave.
    told: Option<Result<Vec<Published>, Unanswered>>,
}

impl Watch {
    /// The whole list: at once the first time, then whenever it differs from
    /// the last. Dropping the future loses nothing.
    ///
    /// Beside a Tender an error passes: it does not answer now, the list comes
    /// again once it does, and there is never a `None`. On Windows its start
    /// goes unseen (flotilla-org/rigging#114). From a [`crate::Machine`] an error
    /// is the last, and `None` follows: to go on, watch again.
    pub async fn next(&mut self) -> Option<Result<Vec<Published>, Unanswered>> {
        loop {
            let now = self.changes.next().await?;
            if self.told.as_ref() != Some(&now) {
                self.told = Some(now.clone());
                return Some(now);
            }
        }
    }
}
