use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    io,
    pin::{Pin, pin},
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};

use futures_util::{Sink, Stream};
use tender_hub::{Answer, Ask, HEARD, Hello, STILL_THERE};
use tender_protocol::OPEN_TIMEOUT;
use tender_types::reason::NoStream;

use super::{HubPlatform, Inner, WebSocket};
use crate::Platform;

/// How soon a silent hub is noticed. Time is counted in ticks, so that a busy
/// connection sets no timer for each message.
#[derive(Clone, Copy)]
pub(super) struct Pace {
    tick: Duration,
    /// Quiet ticks before the hub is asked whether it is still there.
    ask: u32,
    /// Quiet ticks before it is given up.
    lost: u32,
}

/// For a watch or a stream: asked after 15 quiet seconds, given up after 25.
pub(super) const OFTEN: Pace = Pace { tick: Duration::from_secs(5), ask: 3, lost: 5 };
/// For a home's own connection, which is there all day: 60 and 80.
pub(super) const SELDOM: Pace = Pace { tick: Duration::from_secs(20), ask: 3, lost: 4 };

type Sleep = Pin<Box<dyn Future<Output = ()> + Send>>;

/// A connection to the hub that notices when nobody is there.
pub(super) struct Line {
    socket: Box<dyn WebSocket>,
    platform: Arc<dyn HubPlatform>,
    pace: Pace,
    tick: Sleep,
    quiet: u32,
    ticks: u32,
    /// Messages the socket hasn't taken yet.
    saying: VecDeque<Vec<u8>>,
}

fn sleep(platform: &Arc<dyn HubPlatform>, time: Duration) -> Sleep {
    let platform = platform.clone();
    Box::pin(async move { platform.sleep(time).await })
}

/// Gives `work` the protocol's limit, by the program's clock.
pub(super) async fn limited<T>(
    platform: &(impl Platform + ?Sized),
    work: impl Future<Output = Result<T, NoStream>>,
) -> Result<T, NoStream> {
    let (mut work, mut limit) = (pin!(work), platform.sleep(OPEN_TIMEOUT));
    poll_fn(|context| match work.as_mut().poll(context) {
        Poll::Ready(result) => Poll::Ready(result),
        Poll::Pending => limit.as_mut().poll(context).map(|()| Err(unreachable("the hub didn't answer in time"))),
    })
    .await
}

pub(super) fn unreachable(detail: impl ToString) -> NoStream {
    NoStream::Unreachable { detail: detail.to_string() }
}

pub(super) fn read(message: &[u8]) -> Result<Answer, NoStream> {
    Answer::read(message).map_err(|_| unreachable("the hub said what this version doesn't read"))
}

impl Line {
    /// Dials the hub, proves both keys and says what the connection is for.
    pub async fn ask(hub: &Inner, ask: &Ask, pace: Pace) -> Result<Self, NoStream> {
        let socket = hub.platform.web_socket(&hub.address.web_socket()).await.map_err(unreachable)?;
        let (platform, tick) = (hub.platform.clone(), sleep(&hub.platform, pace.tick));
        let mut line = Self { socket, platform, pace, tick, quiet: 0, ticks: 0, saying: VecDeque::new() };
        let nonce = hub.platform.random().map_err(|error| unreachable(format!("no random numbers: {error}")))?;
        let (hello, greeting) = Hello::new(nonce);
        line.say(hello);
        let answer = line.next().await?;
        let proven = greeting.ask(&hub.key, hub.address.place(), &answer, ask);
        line.saying.extend(proven.map_err(|error| unreachable(format!("what answered is not the hub: {error}")))?);
        Ok(line)
    }

    /// Sends it with the next poll.
    pub fn say(&mut self, message: Vec<u8>) {
        self.saying.push_back(message);
    }

    /// Whether the connection has lasted.
    pub fn settled(&self) -> bool {
        self.ticks >= self.pace.ask
    }

    pub async fn next(&mut self) -> Result<Vec<u8>, NoStream> {
        poll_fn(|context| self.poll_next(context)).await.map_err(unreachable)
    }

    /// The hub's next answer, which it is told was read. Dropping the future loses nothing.
    pub async fn answer(&mut self) -> Result<Answer, NoStream> {
        let answer = read(&self.next().await?)?;
        if !matches!(answer, Answer::Refused(_)) {
            self.say(HEARD.to_vec());
            // As far as it goes at once: the program may not ask for the next for a while.
            poll_fn(|context| {
                let _ = self.poll_said(context);
                Poll::Ready(())
            })
            .await;
        }
        Ok(answer)
    }

    /// Ready once the socket has taken and sent all that was said.
    pub fn poll_said(&mut self, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        while !self.saying.is_empty() {
            ready!(Pin::new(&mut self.socket).poll_ready(context))?;
            if let Some(message) = self.saying.pop_front() {
                Pin::new(&mut self.socket).start_send(message)?;
            }
        }
        Pin::new(&mut self.socket).poll_flush(context)
    }

    /// The next message that isn't about whether the hub is there.
    pub fn poll_next(&mut self, context: &mut Context<'_>) -> Poll<io::Result<Vec<u8>>> {
        loop {
            // A hub that closed may have said why before that, so what comes counts first.
            let said = self.poll_said(context);
            match Pin::new(&mut self.socket).poll_next(context) {
                Poll::Ready(Some(Ok(message))) => {
                    self.quiet = 0;
                    if message != STILL_THERE {
                        return Poll::Ready(Ok(message));
                    }
                    continue;
                }
                Poll::Ready(Some(Err(error))) => return Poll::Ready(Err(error)),
                Poll::Ready(None) => {
                    return Poll::Ready(Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the hub closed the connection")));
                }
                Poll::Pending => {}
            }
            if let Poll::Ready(Err(error)) = said {
                return Poll::Ready(Err(error));
            }
            ready!(self.tick.as_mut().poll(context));
            self.tick = sleep(&self.platform, self.pace.tick);
            self.ticks = self.ticks.saturating_add(1);
            self.quiet += 1;
            if self.quiet >= self.pace.lost {
                return Poll::Ready(Err(io::Error::new(io::ErrorKind::TimedOut, "the hub has gone silent")));
            }
            if self.quiet == self.pace.ask {
                self.say(STILL_THERE.to_vec());
            }
        }
    }
}
