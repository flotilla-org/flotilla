//! Machines reached through a hub, by a program that can only dial out to them,
//! as they can only dial out too.
//!
//! [`Hub::machine`] is a [`Tender`] like any other, and [`Hub::watch`] says which
//! machines are connected. A [`Hub`] holds no connection: each watch and each
//! stream dials its own, on whatever runtime asks, and goes on only while it is
//! polled. So a program that was paused makes them again and has nothing to repair.
//!
//! The program lends its [`HubPlatform`]: `TokioPlatform` and `BrowserPlatform`,
//! each behind a feature, are ready-made ones.

#[cfg(all(feature = "browser", target_arch = "wasm32"))]
mod browser;
#[cfg(any(feature = "tokio-hub", all(feature = "browser", target_arch = "wasm32")))]
mod ends;
mod line;
#[cfg(feature = "tokio-hub")]
mod sockets;
mod stream;

use std::{collections::BTreeSet, future::Future, io, mem, pin::Pin, sync::Arc, time::Duration};

use async_trait::async_trait;
use futures_util::{Sink, Stream};
use rigging_stream::ByteStream;
pub use tender_hub::{Answer, Tell};
use tender_hub::{Ask, JOINED};
use tender_protocol::Key;
pub use tender_types::hub::{HubAddress, NotAHubAddress};
use tender_types::{
    Fingerprint,
    protection::{Carried, Readers},
    reason::NoStream,
};

#[cfg(all(feature = "browser", target_arch = "wasm32"))]
pub use self::browser::BrowserPlatform;
#[cfg(feature = "tokio-hub")]
pub use self::sockets::TokioPlatform;
use self::{
    line::{Line, OFTEN, SELDOM},
    stream::HubStream,
};
use crate::{Dialed, Dialer, Machine, Platform, Tender};

/// Before a watch first dials again, and the longest it waits.
const AGAIN_FIRST: Duration = Duration::from_secs(1);
const AGAIN_LONGEST: Duration = Duration::from_secs(60);

/// A [`Platform`] that has WebSockets.
#[async_trait]
pub trait HubPlatform: Platform {
    /// Opens one to `url`. Dropping the future gives it up.
    async fn web_socket(&self, url: &str) -> io::Result<Box<dyn WebSocket>>;
}

/// Whole binary messages, each way and in order. Dropping it closes it, once what
/// it took has been sent.
pub trait WebSocket: Stream<Item = io::Result<Vec<u8>>> + Sink<Vec<u8>, Error = io::Error> + Send + Unpin {}
impl<T: Stream<Item = io::Result<Vec<u8>>> + Sink<Vec<u8>, Error = io::Error> + Send + Unpin> WebSocket for T {}

/// A fleet's place on a hub, for one key. It is cheap to clone, and may be used
/// from several threads and several runtimes at once: it holds no connection.
#[derive(Clone)]
pub struct Hub(Arc<Inner>);

struct Inner {
    address: HubAddress,
    key: Key,
    platform: Arc<dyn HubPlatform>,
}

impl Hub {
    /// `key` is this program's own. Nothing is dialed yet.
    pub fn new(address: HubAddress, key: Key, platform: Arc<dyn HubPlatform>) -> Self {
        Self(Arc::new(Inner { address, key, platform }))
    }

    /// Which of `machines`, up to 128 of them, are connected and accept this key. It dials at once, whatever became of
    /// any watch before it.
    pub fn watch(&self, machines: impl IntoIterator<Item = Fingerprint>) -> Connected {
        Connected { hub: self.clone(), machines: machines.into_iter().collect(), lasts: false, at: At::Dialing(None), tries: 0, told: None }
    }

    /// One machine, whose own list and refusals are as they would be without a
    /// hub. That a stream to it can't be had is a [`NoStream`].
    pub fn machine(&self, machine: &Fingerprint) -> Tender {
        let dialer = HubDialer { hub: self.clone(), machine: machine.clone() };
        Tender::over(Machine::new(self.0.key.clone(), machine.clone(), dialer, Lent(self.0.platform.clone())))
    }

    /// Connects as a home of the fleet that accepts the keys `accepts`, up to 500 of
    /// them, to hear who wants it. One that the fleet doesn't have yet [waits](Home::is_added).
    pub async fn home(&self, accepts: BTreeSet<Fingerprint>) -> Result<Home, NoStream> {
        self.limited(async {
            let mut line = Line::ask(&self.0, &Ask::Home(accepts), SELDOM).await?;
            match line.answer().await? {
                Answer::Told => Ok(Home { line, added: Added::Yes }),
                Answer::NotApproved => Ok(Home { line, added: Added::No }),
                answer => Err(unexpected(answer)),
            }
        })
        .await
    }

    /// The stream that an [`Answer::Wanted`] was about.
    pub async fn take(&self, ticket: u64) -> Result<ByteStream, NoStream> {
        self.stream(&Ask::Take(ticket)).await
    }

    /// A stream to `machine`, for a caller that speaks to it itself.
    pub async fn reach(&self, machine: &Fingerprint) -> Result<ByteStream, NoStream> {
        self.stream(&Ask::Reach(machine.clone())).await
    }

    async fn stream(&self, ask: &Ask) -> Result<ByteStream, NoStream> {
        self.limited(async {
            let mut line = Line::ask(&self.0, ask, OFTEN).await?;
            let message = line.next().await?;
            if message != JOINED {
                return Err(unexpected(line::read(&message)?));
            }
            Ok(Box::new(HubStream::new(line)) as ByteStream)
        })
        .await
    }

    async fn watching(self, machines: BTreeSet<Fingerprint>) -> Result<(Line, Now), NoStream> {
        self.limited(async {
            let mut line = Line::ask(&self.0, &Ask::Watch(machines), OFTEN).await?;
            let connected = connected(&mut line).await?;
            Ok((line, connected))
        })
        .await
    }

    async fn limited<T>(&self, work: impl Future<Output = Result<T, NoStream>>) -> Result<T, NoStream> {
        line::limited(&*self.0.platform, work).await
    }
}

fn unexpected(answer: Answer) -> NoStream {
    match answer {
        Answer::Refused(refused) => refused.into(),
        _ => NoStream::Unreachable { detail: "the hub answered something else".into() },
    }
}

/// What the hub says of a watch's machines, which is [`NoStream::NotApproved`] if
/// all are on and none accepts the key.
type Now = Result<BTreeSet<Fingerprint>, NoStream>;

async fn connected(line: &mut Line) -> Result<Now, NoStream> {
    match line.answer().await? {
        Answer::Connected(connected) => Ok(Ok(connected)),
        Answer::NotApproved => Ok(Err(NoStream::NotApproved)),
        answer => Err(unexpected(answer)),
    }
}

/// The clock and random numbers of a [`HubPlatform`], for a [`Machine`].
struct Lent(Arc<dyn HubPlatform>);

#[async_trait]
impl Platform for Lent {
    async fn sleep(&self, time: Duration) {
        self.0.sleep(time).await;
    }

    fn random(&self) -> io::Result<[u8; 32]> {
        self.0.random()
    }
}

/// Gets streams to one machine through the hub. Until the two ends encrypt them
/// (flotilla-org/rigging#124), which a [`Dialer`] over this one would do, the hub can read them.
struct HubDialer {
    hub: Hub,
    machine: Fingerprint,
}

#[async_trait]
impl Dialer for HubDialer {
    async fn dial(&self) -> Result<Dialed, NoStream> {
        let stream = self.hub.reach(&self.machine).await?;
        let readers = Readers { known: Vec::new(), others: Some(true) };
        Ok(Dialed { stream, carried: Some(Carried::hub()), end_to_end: Some(false), readers })
    }
}

/// A watch of which machines are connected and accept this key.
pub struct Connected {
    hub: Hub,
    machines: BTreeSet<Fingerprint>,
    /// Whether it goes on when none of them accepts the key.
    lasts: bool,
    at: At,
    /// How many dials have failed since the hub was last there for a while.
    tries: u32,
    /// The failure last given, until a list comes.
    told: Option<NoStream>,
}

type Dialing = Pin<Box<dyn Future<Output = Result<(Line, Now), NoStream>> + Send>>;

/// Kept between calls, so that a dropped `next` loses nothing.
enum At {
    Dialing(Option<Dialing>),
    Open(Line),
    Waiting(Pin<Box<dyn Future<Output = ()> + Send>>),
    Ended,
}

impl Connected {
    /// Goes on after [`NoStream::NotApproved`] too, to give the next list once one of
    /// the machines accepts the key. So it never ends. For a program that nobody
    /// is there to tell to try again.
    pub fn lasting(self) -> Self {
        Self { lasts: true, ..self }
    }

    /// The machines now connected that accept this key: at once, then at each
    /// change. A failure is given once, and the watch goes on dialing, waiting longer
    /// each time; the next list is always given, so what came before is right again
    /// from then.
    ///
    /// A machine that isn't in the list is off, or is on and doesn't accept the key:
    /// opening a stream to it says which. [`NoStream::NotApproved`] says that all of
    /// them are on and none accepts it. It is the last thing given, unless the watch is
    /// [`lasting`](Self::lasting).
    pub async fn next(&mut self) -> Option<Result<BTreeSet<Fingerprint>, NoStream>> {
        loop {
            let now = match &mut self.at {
                At::Dialing(dialing) => {
                    let dialing = dialing.get_or_insert_with(|| Box::pin(self.hub.clone().watching(self.machines.clone())));
                    match dialing.await {
                        Ok((line, now)) => {
                            self.at = At::Open(line);
                            Ok(now)
                        }
                        Err(cause) => Err(cause),
                    }
                }
                At::Open(line) => {
                    let now = connected(line).await;
                    if line.settled() {
                        self.tries = 0;
                    }
                    now
                }
                At::Waiting(waiting) => {
                    waiting.await;
                    self.at = At::Dialing(None);
                    continue;
                }
                At::Ended => return None,
            };
            let cause = match now {
                Ok(now) => {
                    self.told = None;
                    if now.is_err() && !self.lasts {
                        self.at = At::Ended;
                    }
                    return Some(now);
                }
                Err(cause) => cause,
            };
            let (platform, time) = (self.hub.0.platform.clone(), again(self.tries, &*self.hub.0.platform));
            self.at = At::Waiting(Box::pin(async move { platform.sleep(time).await }));
            self.tries = self.tries.saturating_add(1);
            if self.told.as_ref() != Some(&cause) {
                self.told = Some(cause.clone());
                return Some(Err(cause));
            }
        }
    }
}

/// How long to wait before dialing again after `tries` failures: twice as long
/// each time, up to a minute, less up to half of it at random, so that all whose
/// hub went away don't come back at once.
pub fn again(tries: u32, platform: &(impl Platform + ?Sized)) -> Duration {
    let longest = AGAIN_FIRST.saturating_mul(1 << tries.min(6)).min(AGAIN_LONGEST);
    let part = platform.random().map_or(0, |bytes| u32::from(bytes[0]));
    longest - longest * part / 512
}

/// A home's own connection to the hub, which ends with the first error.
pub struct Home {
    line: Line,
    added: Added,
}

enum Added {
    No,
    /// It is a home, and has yet to say what it accepts.
    Now,
    Yes,
}

impl Home {
    /// The next thing the hub says: that the last [`Tell`] counts, or that someone
    /// wants a stream.
    pub async fn next(&mut self) -> Result<Answer, NoStream> {
        match (self.line.answer().await?, &self.added) {
            (Answer::Told, Added::No) => {
                self.added = Added::Now;
                Ok(Answer::Told)
            }
            (answer @ (Answer::Told | Answer::Wanted { .. }), Added::Yes) => Ok(answer),
            (answer, _) => Err(unexpected(answer)),
        }
    }

    /// Whether the fleet has this machine as a home. Until it has, this may say
    /// nothing. [`Home::next`] gives [`Answer::Told`] once one of the homes added it,
    /// and then it has to [`accept`](Self::accept).
    pub fn is_added(&self) -> bool {
        !matches!(self.added, Added::No)
    }

    /// Accepts these keys from here on, in place of those before. [`Answer::Told`] answers it.
    pub fn accept(&mut self, keys: BTreeSet<Fingerprint>) {
        self.line.say(match mem::replace(&mut self.added, Added::Yes) {
            Added::Yes => Tell::Accepts(keys).write(),
            _ => Ask::Home(keys).write(),
        });
    }

    /// Says it with the next [`Home::next`]. [`Answer::Told`] answers it.
    pub fn tell(&mut self, tell: &Tell) {
        self.line.say(tell.write());
    }

    /// Whether it has been up for long enough to dial again soon after it ends.
    pub fn settled(&self) -> bool {
        self.line.settled()
    }
}
