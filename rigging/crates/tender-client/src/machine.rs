//! One machine, asked in Tender's own protocol by a program with no Tender
//! beside it. It spawns nothing and keeps no time of its own: the program's
//! futures drive it, on any runtime or none.

use std::{
    future::{Future, poll_fn},
    io,
    pin::{Pin, pin},
    sync::Arc,
    task::Poll,
    time::Duration,
};

use async_trait::async_trait;
use rigging_stream::ByteStream;
use tender_protocol::{Error, Frames, Greeting, Key, NotAFrame, NotProven, OPEN_TIMEOUT, Request, Response, decode, encode};
use tender_types::{
    Availability, Fingerprint, Publication, PublicationId, UnavailableReason,
    protection::{Carried, Link, Protection, Readers, Source},
    reason::{CannotOpen, NoAnswer, Passing, Publisher, Reason},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[cfg(not(target_arch = "wasm32"))]
use crate::encrypted::Encrypted;
use crate::publications::{Changes, Connection, Published, Reach, Unanswered};

/// Gets a program's bytes to one machine, by a fresh stream each time. Something
/// that encrypts is a `Dialer` over another, and has the whole conversation in it:
/// see [`Machine::encrypted`].
#[async_trait]
pub trait Dialer: Send + Sync {
    /// Dropping the future gives the stream up. A [`crate::NoStream`] is most often why
    /// there is none; something that checks who answers can say that too.
    async fn dial(&self) -> Result<Dialed, Unanswered>;
}

/// A stream to a machine, and what its dialer knows of how this one is
/// protected. What it leaves out is told as not known.
pub struct Dialed {
    pub stream: ByteStream,
    /// What carries it, and how that is protected.
    pub carried: Option<Carried>,
    /// Whether the two ends encrypt it themselves.
    pub end_to_end: Option<bool>,
    /// Who between the two ends could read it.
    pub readers: Readers,
}

impl Dialed {
    /// `stream`, with nothing known of it.
    pub fn new(stream: ByteStream) -> Self {
        Self { stream, carried: None, end_to_end: None, readers: Readers::default() }
    }
}

/// The clock and the random numbers, which the program lends.
#[async_trait]
pub trait Platform: Send + Sync {
    async fn sleep(&self, time: Duration);
    /// From a source fit for keys: no two calls may give the same.
    fn random(&self) -> io::Result<[u8; 32]>;
}

/// One machine of a fleet, by its Tender's key. It lists what is published at
/// that machine, as far as it is offered to this program's key; what the machine
/// reaches on others is not in it, so a program makes one of these for each
/// machine it wants.
///
/// Each list, watch and connection has a stream of its own. What protects a
/// connection is known once it is open, so a list says nothing of it.
///
/// A watch ends with [`Unanswered::NotTrusted`] once the machine stops trusting
/// this key. A Tender from before that was told ends nothing: its list becomes
/// empty, which alone means no more than that, and the next thing asked is refused.
pub struct Machine(Arc<Inner>);

struct Inner {
    key: Key,
    machine: Fingerprint,
    dialer: Box<dyn Dialer>,
    platform: Arc<dyn Platform>,
}

impl Machine {
    /// `key` is this program's own, and `machine` the key that must answer.
    pub fn new(key: Key, machine: Fingerprint, dialer: impl Dialer + 'static, platform: impl Platform + 'static) -> Self {
        Self(Arc::new(Inner { key, machine, dialer: Box::new(dialer), platform: Arc::new(platform) }))
    }

    /// As [`Machine::new`], over a way that must not read what it carries, such
    /// as a hub: this program and the machine encrypt everything between them,
    /// with these same keys. There is no falling back to anything less.
    ///
    /// Every list, watch and connection shares one stream of `dialer`'s, which
    /// any of them keeps moving while it is read, written or flushed: flush what
    /// must go before waiting for something else. Losing it ends them
    /// all at once, and the next thing asked dials again. Its random numbers
    /// come from the operating system, besides those that `platform` lends.
    ///
    /// The streams may be used from several async runtimes, and one may stop
    /// while another goes on, if what `dialer` and `platform` give belongs to
    /// none of them. Tokio's sockets and timers belong to the runtime that made
    /// them: make them on one that outlives the rest, and hand out the near end
    /// of an in-memory pipe and the handle of a spawned sleep. A program that
    /// has no such runtime makes one of these for each that it has.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn encrypted(key: Key, machine: Fingerprint, dialer: impl Dialer + 'static, platform: impl Platform + 'static) -> Self {
        let platform: Arc<dyn Platform> = Arc::new(platform);
        let dialer = Box::new(Encrypted::new(key.clone(), machine.clone(), dialer, platform.clone()));
        Self(Arc::new(Inner { key, machine, dialer, platform }))
    }
}

impl From<NotAFrame> for Unanswered {
    fn from(error: NotAFrame) -> Self {
        Self::Unknown(error.to_string())
    }
}

fn ended(error: impl ToString) -> Unanswered {
    Unanswered::NoAnswer(NoAnswer::Ended { detail: error.to_string() })
}

/// The next frame's body. What of it has come stays in `frames`, so dropping
/// the future loses nothing.
async fn read(stream: &mut ByteStream, frames: &mut Frames) -> Result<Vec<u8>, Unanswered> {
    loop {
        let mut bytes = vec![0; frames.wants()];
        match stream.read(&mut bytes).await {
            Ok(0) => return Err(ended("the stream closed")),
            Ok(count) => {
                if let Some(body) = frames.take(&bytes[..count])? {
                    return Ok(body);
                }
            }
            Err(error) => return Err(ended(error)),
        }
    }
}

async fn write(stream: &mut ByteStream, bytes: &[u8]) -> Result<(), Unanswered> {
    stream.write_all(bytes).await.map_err(ended)?;
    stream.flush().await.map_err(ended)
}

/// What a refusal of a list or a watch means; of an open it may mean more.
fn refused(error: Error) -> Unanswered {
    match error {
        Error::Denied => Unanswered::NotTrusted,
        error => Unanswered::Unknown(format!("it refused: {error}")),
    }
}

impl Inner {
    /// Gives `work` the protocol's limit, by the program's clock.
    async fn limited<T>(&self, work: impl Future<Output = Result<T, Unanswered>>) -> Result<T, Unanswered> {
        let (mut work, mut limit) = (pin!(work), self.platform.sleep(OPEN_TIMEOUT));
        poll_fn(|context| match work.as_mut().poll(context) {
            Poll::Ready(result) => Poll::Ready(result),
            Poll::Pending => limit.as_mut().poll(context).map(|()| Err(Unanswered::NoAnswer(NoAnswer::TooLate))),
        })
        .await
    }

    /// A fresh stream on which both keys are proven and `request` is made, and
    /// its first answer.
    async fn ask(&self, request: Request) -> Result<(Dialed, Response), Unanswered> {
        let mut dialed = self
            .limited(async {
                let mut dialed = self.dialer.dial().await?;
                let nonce = self.platform.random().map_err(|error| Unanswered::Unknown(format!("no random numbers: {error}")))?;
                let (hello, greeting) = Greeting::new(nonce);
                write(&mut dialed.stream, &hello).await?;
                let challenge = read(&mut dialed.stream, &mut Frames::default()).await?;
                let proof = greeting.prove(&self.key, &self.machine, &challenge).map_err(|error| match error {
                    NotProven::WrongKey { answered } => Unanswered::WrongMachine { answered: Some(answered) },
                    NotProven::NotSigned => Unanswered::WrongMachine { answered: None },
                    NotProven::Unreadable(error) => error.into(),
                })?;
                write(&mut dialed.stream, &[proof, encode(&request)?].concat()).await?;
                Ok(dialed)
            })
            .await?;
        let answer = self.limited(read(&mut dialed.stream, &mut Frames::default())).await?;
        Ok((dialed, decode(&answer)?))
    }

    /// The list, for a request that gives one, and the stream it came on.
    async fn publications(&self, request: Request) -> Result<(ByteStream, Vec<Published>), Unanswered> {
        let (dialed, answer) = self.ask(request).await?;
        Ok((dialed.stream, self.listed(answer)?))
    }

    fn listed(&self, answer: Response) -> Result<Vec<Published>, Unanswered> {
        match answer {
            Response::Publications(publications) => Ok(publications.into_iter().map(|publication| self.published(publication)).collect()),
            Response::Error(error) => Err(refused(error)),
            _ => Err(Unanswered::Unknown("it answered something else".into())),
        }
    }

    fn published(&self, publication: Publication) -> Published {
        let Publication { id, label, display, availability, unnamed, .. } = publication;
        let standing = match (availability, unnamed) {
            (Availability::Available, _) => Ok(Protection::default()),
            (Availability::Unavailable, Some(cause)) => Err(Reason::Unnamed { cause }),
            (Availability::Unavailable, None) => Err(Reason::Unavailable { cause: UnavailableReason::PublisherUnavailable }),
            (Availability::Withdrawn, _) => Err(Reason::Unavailable { cause: UnavailableReason::Withdrawn }),
        };
        Published { standing: standing.map_err(|reason| self.cannot(&id, reason)), publication: id, label, display }
    }

    /// The far end proved its key, so this link to it was seen; its dialer says the rest.
    fn protection(&self, carried: Option<Carried>, end_to_end: Option<bool>, readers: Readers) -> Protection {
        let (carrier, protection) = carried.map(|carried| (carried.carrier, carried.protection)).unzip();
        let (from, to) = (self.key.fingerprint(), self.machine.clone());
        let link = Link { from, to, source: Source::Observed, carrier, protection };
        Protection { path: Some(vec![link]), end_to_end, readers }
    }

    fn cannot(&self, id: &PublicationId, reason: Reason) -> CannotOpen {
        let publisher = Publisher { fingerprint: self.machine.clone(), name: String::new() };
        CannotOpen { publication: id.clone(), reason, publisher: Some(Box::new(publisher)), instance: Some(self.key.fingerprint()) }
    }
}

#[async_trait]
impl Reach for Machine {
    async fn list(&self) -> Result<Vec<Published>, Unanswered> {
        Ok(self.0.publications(Request::Browse).await?.1)
    }

    async fn standing(&self, id: &PublicationId) -> Result<Protection, CannotOpen> {
        let published = self.list().await.map_err(|unanswered| self.0.cannot(id, unanswered.into()))?;
        match published.into_iter().find(|published| &published.publication == id) {
            Some(published) => published.standing,
            None => Err(self.0.cannot(id, Reason::NotPublished)),
        }
    }

    async fn open(&self, id: &PublicationId) -> Result<Connection, CannotOpen> {
        let reason = match self.0.ask(Request::Connect(id.clone())).await {
            Ok((Dialed { stream, carried, end_to_end, readers }, Response::Open)) => {
                return Ok(Connection { stream, protection: self.0.protection(carried, end_to_end, readers) });
            }
            // One word refuses this key and this publication alike: the list tells which.
            Ok((_, Response::Error(error))) => {
                self.standing(id).await?;
                Reason::TryAgain { cause: Passing::NothingAnswered { detail: error.to_string() } }
            }
            Ok(_) => Reason::Unknown { detail: "it answered something else".into() },
            Err(unanswered) => unanswered.into(),
        };
        Err(self.0.cannot(id, reason))
    }

    fn watch(&self) -> Box<dyn Changes> {
        let machine = self.0.clone();
        Box::new(Watched::Asking(Box::pin(async move {
            let (stream, first) = machine.publications(Request::Watch).await?;
            Ok((Listening { machine, stream, frames: Frames::default() }, first))
        })))
    }
}

type Asking = Pin<Box<dyn Future<Output = Result<(Listening, Vec<Published>), Unanswered>> + Send>>;

/// A watch, which ends with its stream.
enum Watched {
    /// Kept here, so that a dropped `next` does not start it again.
    Asking(Asking),
    Open(Listening),
    Ended,
}

struct Listening {
    machine: Arc<Inner>,
    stream: ByteStream,
    frames: Frames,
}

impl Listening {
    async fn next(&mut self) -> Result<Vec<Published>, Unanswered> {
        let body = read(&mut self.stream, &mut self.frames).await?;
        self.machine.listed(decode(&body)?)
    }
}

#[async_trait]
impl Changes for Watched {
    async fn next(&mut self) -> Option<Result<Vec<Published>, Unanswered>> {
        let now = match self {
            Self::Asking(asking) => match asking.await {
                Ok((listening, first)) => {
                    *self = Self::Open(listening);
                    Ok(first)
                }
                Err(unanswered) => Err(unanswered),
            },
            Self::Open(listening) => listening.next().await,
            Self::Ended => return None,
        };
        if now.is_err() {
            *self = Self::Ended;
        }
        Some(now)
    }
}
