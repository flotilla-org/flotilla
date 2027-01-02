//! This instance and a hub: its own connection there as a home of a fleet, and
//! the links it holds to members through one.

use std::{
    collections::{BTreeSet, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    pin::pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tender_client::hub::{Answer, Home, Hub, Tell, TokioPlatform, again};
use tender_types::{hub::HubAddress, reason::NoStream};
use tokio::{
    select, spawn,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep},
};

use super::{bindings::ROUTE_SETTLED, config::save};
use crate::{
    ByteStream, Dial, Fingerprint,
    api::{HubState, HubStatus},
    links::Links,
    protection::Carried,
    ssh::Identity,
};

/// This instance's way to hubs. Its sockets are on a thread of their own, which is
/// there once something uses one.
#[derive(Clone)]
pub(super) struct Hubs {
    pub identity: Identity,
    platform: Arc<OnceLock<TokioPlatform>>,
}

impl Hubs {
    pub fn new(identity: Identity) -> Self {
        Self { identity, platform: Arc::default() }
    }

    fn platform(&self) -> io::Result<TokioPlatform> {
        if let Some(platform) = self.platform.get() {
            return Ok(platform.clone());
        }
        let made = TokioPlatform::new()?;
        Ok(self.platform.get_or_init(|| made).clone())
    }

    pub fn hub(&self, address: &HubAddress) -> io::Result<Hub> {
        Ok(Hub::new(address.clone(), self.identity.key(), Arc::new(self.platform()?)))
    }

    fn again(&self, tries: u32) -> Duration {
        // No random numbers only means that nothing is taken off the wait.
        self.platform().map_or(Duration::from_secs(60), |platform| again(tries, &platform))
    }

    pub async fn rest(&self, tries: u32) {
        sleep(self.again(tries)).await;
    }
}

/// Opens streams to a member through a hub.
pub(super) struct HubDial {
    pub hub: Hub,
    /// Why the last one couldn't be opened.
    pub failed: Mutex<Option<NoStream>>,
}

#[async_trait]
impl Dial for HubDial {
    async fn dial(&self, instance: &Fingerprint) -> io::Result<ByteStream> {
        let opened = self.hub.reach(instance).await;
        *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = opened.as_ref().err().cloned();
        opened.map_err(io::Error::other)
    }

    fn carried(&self) -> Option<Carried> {
        Some(Carried::hub())
    }
}

/// What this instance keeps of its place on a hub, in `hub.json`.
#[derive(Serialize, Deserialize)]
struct Kept {
    address: HubAddress,
}

/// A file that can't be read is worth no start: the fleet sets its hub again.
fn load(path: &Path) -> Option<Kept> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(%error, "the hub's file can't be read");
            return None;
        }
    };
    serde_json::from_str(&text).inspect_err(|error| tracing::warn!(%error, "the hub's file isn't understood")).ok()
}

/// This instance as one of a fleet's homes on a hub, while it is one.
pub(super) struct Attendance {
    hubs: Hubs,
    path: PathBuf,
    take: mpsc::UnboundedSender<ByteStream>,
    /// Whom this instance trusts now: what it tells the hub that it accepts.
    accepts: watch::Receiver<BTreeSet<Fingerprint>>,
    at: Mutex<Option<Attending>>,
}

struct Attending {
    address: HubAddress,
    state: Arc<Mutex<HubState>>,
    asks: mpsc::Sender<Ask>,
    task: JoinHandle<()>,
}

impl Drop for Attending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A home to add, and who hears once the hub has.
type Ask = (Fingerprint, oneshot::Sender<Result<(), NoStream>>);

#[derive(Debug)]
pub(crate) enum NotAdded {
    NoHub,
    Hub(NoStream),
}

impl Attendance {
    /// Goes on with what was set before this instance stopped. Each stream that
    /// someone wants here is given to `take`.
    pub fn start(
        state: &Path,
        hubs: Hubs,
        accepts: watch::Receiver<BTreeSet<Fingerprint>>,
        take: mpsc::UnboundedSender<ByteStream>,
    ) -> Self {
        let attendance = Self { hubs, path: state.join("hub.json"), take, accepts, at: Mutex::default() };
        if let Some(Kept { address }) = load(&attendance.path) {
            *attendance.attending() = Some(attendance.attend(address));
        }
        attendance
    }

    fn attending(&self) -> MutexGuard<'_, Option<Attending>> {
        self.at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn attend(&self, address: HubAddress) -> Attending {
        let state = Arc::new(Mutex::new(HubState::Connecting));
        let (asks, asked) = mpsc::channel(1);
        let home = AtHub { hubs: self.hubs.clone(), address: address.clone(), state: state.clone(), take: self.take.clone() };
        Attending { address, state, asks, task: spawn(home.attend(self.accepts.clone(), asked)) }
    }

    pub fn set(&self, address: HubAddress) -> io::Result<()> {
        let mut at = self.attending();
        if at.as_ref().is_some_and(|attending| attending.address == address) {
            return Ok(());
        }
        let kept = Kept { address };
        save(&self.path, &serde_json::to_string_pretty(&kept)?)?;
        *at = Some(self.attend(kept.address));
        Ok(())
    }

    pub fn leave(&self) -> io::Result<()> {
        let mut at = self.attending();
        *at = None;
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    pub fn status(&self) -> Option<HubStatus> {
        let at = self.attending();
        let Attending { address, state, .. } = at.as_ref()?;
        Some(HubStatus { address: address.clone(), state: state.lock().unwrap_or_else(PoisonError::into_inner).clone() })
    }

    pub async fn add_home(&self, home: Fingerprint) -> Result<(), NotAdded> {
        let asks = self.attending().as_ref().ok_or(NotAdded::NoHub)?.asks.clone();
        let (tell, told) = oneshot::channel();
        asks.send((home, tell)).await.map_err(|_| NotAdded::NoHub)?;
        let told: Result<(), NoStream> = told.await.map_err(|_| NotAdded::NoHub)?;
        told.map_err(NotAdded::Hub)
    }
}

/// One home's own connection to the hub, made again whenever it ends.
struct AtHub {
    hubs: Hubs,
    address: HubAddress,
    state: Arc<Mutex<HubState>>,
    take: mpsc::UnboundedSender<ByteStream>,
}

impl AtHub {
    fn is(&self, state: HubState) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    async fn attend(self, mut accepts: watch::Receiver<BTreeSet<Fingerprint>>, mut asked: mpsc::Receiver<Ask>) {
        let mut tries = 0;
        loop {
            let mut settled = false;
            let cause = match self.hubs.hub(&self.address) {
                Ok(hub) => {
                    let now = accepts.borrow_and_update().clone();
                    match hub.home(now).await {
                        Ok(mut home) => {
                            let cause = self.present(&hub, &mut home, &mut accepts, &mut asked).await;
                            settled = home.settled();
                            cause
                        }
                        Err(cause) => cause,
                    }
                }
                Err(error) => NoStream::Unreachable { detail: error.to_string() },
            };
            tracing::info!(%cause, "not connected to the hub; trying again");
            self.is(HubState::Unconnected { cause: cause.clone() });
            tries = if settled { 0 } else { tries + 1 };
            let mut rest = pin!(self.hubs.rest(tries));
            loop {
                select! {
                    () = &mut rest => break,
                    Some((_, tell)) = asked.recv() => drop(tell.send(Err(cause.clone()))),
                }
            }
        }
    }

    /// Until the connection ends, and why it did.
    async fn present(
        &self,
        hub: &Hub,
        home: &mut Home,
        accepts: &mut watch::Receiver<BTreeSet<Fingerprint>>,
        asked: &mut mpsc::Receiver<Ask>,
    ) -> NoStream {
        tracing::info!("connected to the hub");
        self.is(HubState::Connected);
        // Who hears of each thing that the hub was told and hasn't answered, in order.
        let mut telling: VecDeque<Option<oneshot::Sender<Result<(), NoStream>>>> = VecDeque::new();
        let mut taking = JoinSet::new();
        loop {
            select! {
                answer = home.next() => match answer {
                    Ok(Answer::Told) => {
                        if let Some(tell) = telling.pop_front().flatten() {
                            let _ = tell.send(Ok(()));
                        }
                    }
                    Ok(Answer::Wanted { ticket }) => {
                        let (hub, take) = (hub.clone(), self.take.clone());
                        taking.spawn(async move {
                            match hub.take(ticket).await {
                                Ok(stream) => drop(take.send(stream)),
                                Err(cause) => tracing::debug!(%cause, "a stream that was wanted here couldn't be taken"),
                            }
                        });
                    }
                    Ok(_) => {}
                    Err(cause) => {
                        for tell in telling.into_iter().flatten() {
                            let _ = tell.send(Err(cause.clone()));
                        }
                        return cause;
                    }
                },
                Ok(()) = accepts.changed() => {
                    home.tell(&Tell::Accepts(accepts.borrow_and_update().clone()));
                    telling.push_back(None);
                }
                Some((key, tell)) = asked.recv() => {
                    home.tell(&Tell::AddHome(key));
                    telling.push_back(Some(tell));
                }
                Some(_) = taking.join_next() => {}
            }
        }
    }
}

/// How a link through a hub stands.
pub(super) enum Seen {
    Dialing,
    Up,
    Failed(String),
}

/// What a watch says of `member`. One that has ended did so for the last reason here.
fn there(now: Option<Result<BTreeSet<Fingerprint>, NoStream>>, member: &Fingerprint) -> Result<bool, NoStream> {
    now.unwrap_or(Err(NoStream::NotApproved)).map(|connected| connected.contains(member))
}

/// Holds a link to `member` whenever the hub says that it is connected, until
/// `tell` says that nobody listens.
pub(super) async fn link(hubs: Hubs, address: HubAddress, member: Fingerprint, links: Links, tell: impl Fn(Seen) -> bool) {
    let hub = match hubs.hub(&address) {
        Ok(hub) => hub,
        Err(error) => {
            tell(Seen::Failed(error.to_string()));
            return;
        }
    };
    let dial = Arc::new(HubDial { hub: hub.clone(), failed: Mutex::default() });
    let mut refused = 0;
    while tell(Seen::Dialing) {
        let mut watch = hub.watch([member.clone()]);
        // The cause is for a watch that goes on by itself, or ended with `NotApproved`.
        let (mut now, mut tries) = (there(watch.next().await, &member), 0);
        loop {
            match &now {
                Ok(true) => {}
                Ok(false) | Err(_) => {
                    let cause = now.as_ref().err().unwrap_or(&NoStream::NotConnected);
                    if !tell(Seen::Failed(cause.to_string())) {
                        return;
                    }
                    if *cause == NoStream::NotApproved {
                        break;
                    }
                    (now, tries) = (there(watch.next().await, &member), 0);
                    continue;
                }
            }
            refused = 0;
            if !tell(Seen::Dialing) {
                return;
            }
            let failed = match links.connect(dial.clone(), &member).await {
                Ok(mut link) => {
                    if !tell(Seen::Up) {
                        return;
                    }
                    let since = Instant::now();
                    // A link that stays up knows better than the hub's list.
                    loop {
                        select! {
                            () = link.closed() => break,
                            next = watch.next(), if now != Err(NoStream::NotApproved) => now = there(next, &member),
                        }
                    }
                    if since.elapsed() >= ROUTE_SETTLED {
                        tries = 0;
                    }
                    "the link closed".to_owned()
                }
                Err(error) => {
                    let cause = dial.failed.lock().unwrap_or_else(PoisonError::into_inner).take();
                    cause.map_or_else(|| format!("{error:?}"), |cause| cause.to_string())
                }
            };
            if !tell(Seen::Failed(failed)) {
                return;
            }
            if now == Ok(true) {
                select! {
                    () = hubs.rest(tries) => {}
                    next = watch.next() => now = there(next, &member),
                }
                tries += 1;
            }
        }
        // Someone may let this key in, and nobody would say so here.
        hubs.rest(refused).await;
        refused = refused.saturating_add(1);
    }
}
