//! This instance and a hub: its own connection there as a home of a fleet, and
//! the links it holds to members through one.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    pin::pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tender_client::hub::{Answer, Home, Hub, Tell, TokioPlatform, again};
use tender_types::{
    hub::{HubAddress, Members},
    reason::NoStream,
};
use tokio::{
    select, spawn,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep},
};

use super::{bindings::ROUTE_SETTLED, config::save};
use crate::{
    ByteStream, Dial, Fingerprint,
    api::{HubState, HubStatus, SetHub},
    links::Links,
    protection::Carried,
    ssh::Identity,
};

/// This instance's way to hubs. Its sockets are on a thread of their own, which is
/// there once something uses one.
#[derive(Clone)]
pub(super) struct Hubs {
    identity: Identity,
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
#[derive(Serialize, Deserialize, Clone)]
struct Kept {
    address: HubAddress,
    members: Members,
    /// The hub's store, as it was called when it was last told something.
    #[serde(default)]
    store: String,
    /// What it was last told: who is in, and whom this instance took out.
    #[serde(default)]
    told: Members,
    #[serde(default)]
    gone: Members,
}

fn remove(from: &mut Members, keys: &Members) {
    let keep = |key: &Fingerprint| !keys.contains(key);
    from.homes.retain(keep);
    from.devices.retain(keep);
}

fn add(to: &mut Members, keys: &Members) {
    remove(to, keys);
    to.homes.extend(keys.homes.iter().cloned());
    to.devices.extend(keys.devices.iter().cloned());
}

impl Kept {
    /// What to tell the store called `store`. Only what has changed in this
    /// instance's own list goes: it is how a list older than another home's
    /// undoes nothing. A store that is new is told everything.
    fn changes(&self, store: &str) -> Option<(Members, Members)> {
        let (mut into, mut out) = (self.members.clone(), self.told.clone());
        if self.store == store {
            into.homes.retain(|key| !self.told.homes.contains(key));
            into.devices.retain(|key| !self.told.devices.contains(key));
        } else {
            add(&mut out, &self.gone);
        }
        remove(&mut out, &self.members);
        (!(into.is_empty() && out.is_empty()) || self.store != store).then_some((into, out))
    }

    /// The store has kept these.
    fn now_told(&mut self, store: &str, into: &Members, out: &Members) {
        if self.store != store {
            store.clone_into(&mut self.store);
            self.told = Members::default();
            self.gone = Members::default();
        }
        remove(&mut self.told, out);
        add(&mut self.told, into);
        remove(&mut self.gone, into);
        add(&mut self.gone, out);
    }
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

/// This instance as a home that a hub is told of, while it is one.
pub(super) struct Attendance {
    hubs: Hubs,
    path: PathBuf,
    take: mpsc::UnboundedSender<ByteStream>,
    at: Mutex<Option<Attending>>,
}

struct Attending {
    shared: Arc<Shared>,
    asks: mpsc::Sender<Ask>,
    task: JoinHandle<()>,
}

impl Drop for Attending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// A key to let back, and who hears once the hub has.
type Ask = (Fingerprint, oneshot::Sender<Result<(), NoStream>>);

struct Shared {
    path: PathBuf,
    kept: watch::Sender<Kept>,
    heard: Mutex<Heard>,
}

/// What the hub said on the connection there is now.
struct Heard {
    state: HubState,
    store: String,
    out: BTreeSet<Fingerprint>,
}

#[derive(Debug)]
pub(crate) enum NotLetBack {
    NoHub,
    /// A key that this fleet doesn't list would only be refused by its homes.
    NotListed,
    Hub(NoStream),
}

impl Attendance {
    /// Goes on with what was set before this instance stopped. Each stream that
    /// someone wants here is given to `take`.
    pub fn start(state: &Path, hubs: Hubs, take: mpsc::UnboundedSender<ByteStream>) -> Self {
        let path = state.join("hub.json");
        let attendance = Self { hubs, path, take, at: Mutex::default() };
        if let Some(kept) = load(&attendance.path) {
            *attendance.attending() = Some(attendance.attend(kept));
        }
        attendance
    }

    fn attending(&self) -> MutexGuard<'_, Option<Attending>> {
        self.at.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn attend(&self, kept: Kept) -> Attending {
        let heard = Heard { state: HubState::Connecting, store: String::new(), out: BTreeSet::new() };
        let shared = Arc::new(Shared { path: self.path.clone(), kept: watch::channel(kept).0, heard: Mutex::new(heard) });
        let (asks, asked) = mpsc::channel(1);
        let task = spawn(attend(shared.clone(), self.hubs.clone(), self.take.clone(), asked));
        Attending { shared, asks, task }
    }

    pub fn set(&self, SetHub { address, members }: SetHub) -> io::Result<()> {
        let mut at = self.attending();
        let Some(attending) = at.as_ref().filter(|attending| attending.shared.kept.borrow().address == address) else {
            let none = Members::default;
            let kept = Kept { address, members, store: String::new(), told: none(), gone: none() };
            save_kept(&self.path, &kept)?;
            *at = Some(self.attend(kept));
            return Ok(());
        };
        attending.shared.change(|kept| kept.members = members)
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
        let shared = &at.as_ref()?.shared;
        let (kept, heard) = (shared.kept.borrow(), shared.heard());
        Some(HubStatus {
            address: kept.address.clone(),
            state: heard.state.clone(),
            told: heard.state == HubState::Connected && kept.changes(&heard.store).is_none(),
            kept_out: heard.out.iter().filter(|key| kept.members.contains(key)).cloned().collect(),
        })
    }

    pub async fn let_back(&self, key: Fingerprint) -> Result<(), NotLetBack> {
        let (tell, told) = oneshot::channel();
        let asks = {
            let at = self.attending();
            let attending = at.as_ref().ok_or(NotLetBack::NoHub)?;
            if !attending.shared.kept.borrow().members.contains(&key) {
                return Err(NotLetBack::NotListed);
            }
            attending.asks.clone()
        };
        asks.send((key, tell)).await.map_err(|_| NotLetBack::NoHub)?;
        told.await.map_err(|_| NotLetBack::NoHub)?.map_err(NotLetBack::Hub)
    }
}

fn save_kept(path: &Path, kept: &Kept) -> io::Result<()> {
    save(path, &serde_json::to_string_pretty(kept)?)
}

impl Shared {
    fn heard(&self) -> MutexGuard<'_, Heard> {
        self.heard.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes what is kept, on disk first.
    fn change(&self, change: impl FnOnce(&mut Kept)) -> io::Result<()> {
        let mut kept = self.kept.borrow().clone();
        change(&mut kept);
        save_kept(&self.path, &kept)?;
        self.kept.send_replace(kept);
        Ok(())
    }
}

/// What the hub was last told and hasn't yet said it keeps.
enum Telling {
    Changes(Members, Members),
    LetBack(oneshot::Sender<Result<(), NoStream>>),
}

async fn attend(shared: Arc<Shared>, hubs: Hubs, take: mpsc::UnboundedSender<ByteStream>, mut asked: mpsc::Receiver<Ask>) {
    let mut tries = 0;
    loop {
        let address = shared.kept.borrow().address.clone();
        let cause = match hubs.hub(&address) {
            Ok(hub) => match hub.home().await {
                Ok(mut home) => {
                    let cause = present(&shared, &hub, &mut home, &take, &mut asked).await;
                    if home.settled() {
                        tries = 0;
                    }
                    cause
                }
                Err(cause) => cause,
            },
            Err(error) => NoStream::Unreachable { detail: error.to_string() },
        };
        tracing::info!(%cause, "not connected to the hub; trying again");
        shared.heard().state = HubState::Unconnected { cause: cause.clone() };
        let mut rest = pin!(hubs.rest(tries));
        loop {
            select! {
                () = &mut rest => break,
                Some((_, tell)) = asked.recv() => drop(tell.send(Err(cause.clone()))),
            }
        }
        tries = tries.saturating_add(1);
    }
}

/// Until the connection ends, and why it did.
async fn present(
    shared: &Shared,
    hub: &Hub,
    home: &mut Home,
    take: &mpsc::UnboundedSender<ByteStream>,
    asked: &mut mpsc::Receiver<Ask>,
) -> NoStream {
    let store = home.store().to_owned();
    *shared.heard() = Heard { state: HubState::Connected, store: store.clone(), out: BTreeSet::new() };
    tracing::info!("connected to the hub");
    let mut changed = shared.kept.subscribe();
    let (mut telling, mut taking) = (None, JoinSet::new());
    loop {
        if telling.is_none()
            && let Some((into, out)) = changed.borrow_and_update().changes(&store)
        {
            home.tell(&Tell::Changes { into: into.clone(), out: out.clone() });
            telling = Some(Telling::Changes(into, out));
        }
        select! {
            answer = home.next() => match answer {
                Ok(Answer::Out(out)) => shared.heard().out = out,
                Ok(Answer::Told) => match telling.take() {
                    Some(Telling::Changes(into, out)) => {
                        // Told again after a restart, which changes nothing there.
                        if let Err(error) = shared.change(|kept| kept.now_told(&store, &into, &out)) {
                            return NoStream::Unreachable { detail: format!("what the hub was told can't be kept: {error}") };
                        }
                    }
                    Some(Telling::LetBack(tell)) => drop(tell.send(Ok(()))),
                    None => {}
                },
                Ok(Answer::Wanted { ticket }) => {
                    let (hub, take) = (hub.clone(), take.clone());
                    taking.spawn(async move {
                        match hub.take(ticket).await {
                            Ok(stream) => drop(take.send(stream)),
                            Err(cause) => tracing::debug!(%cause, "a stream that was wanted here couldn't be taken"),
                        }
                    });
                }
                Ok(_) => {}
                Err(cause) => return cause,
            },
            Some((key, tell)) = asked.recv(), if telling.is_none() => {
                home.tell(&Tell::LetBack([key].into()));
                telling = Some(Telling::LetBack(tell));
            }
            Ok(()) = changed.changed(), if telling.is_none() => {}
            Some(_) = taking.join_next() => {}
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
        Err(error) => return drop(tell(Seen::Failed(error.to_string()))),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn print(name: &str) -> Fingerprint {
        Fingerprint(name.repeat(64))
    }

    fn members<const H: usize, const D: usize>(homes: [&str; H], devices: [&str; D]) -> Members {
        Members { homes: homes.map(print).into(), devices: devices.map(print).into() }
    }

    fn kept(members: Members) -> Kept {
        let address = HubAddress::new("https://hub.example", &print("5")).expect("an address");
        Kept { address, members, store: String::new(), told: Members::default(), gone: Members::default() }
    }

    #[test]
    fn only_what_changed_in_its_own_list_is_told() {
        let mut kept = kept(members(["a"], ["b", "c"]));
        let first = kept.changes("one").expect("all of it");
        assert_eq!(first, (members(["a"], ["b", "c"]), Members::default()));
        kept.now_told("one", &first.0, &first.1);
        assert_eq!(kept.changes("one"), None);

        kept.members = members(["a", "c"], ["d"]);
        let next = kept.changes("one").expect("what changed");
        assert_eq!(next, (members(["c"], ["d"]), members([], ["b"])));
        kept.now_told("one", &next.0, &next.1);
        assert_eq!(kept.changes("one"), None);

        // Another home may have let it back since, which telling again would undo.
        let (into, out) = kept.changes("two").expect("a store that forgot is told all");
        assert_eq!((into, out.clone()), (members(["a", "c"], ["d"]), members([], ["b"])));
        kept.now_told("two", &kept.members.clone(), &out);
        kept.members.devices.insert(print("b"));
        assert_eq!(kept.changes("two"), Some((members([], ["b"]), Members::default())));
    }
}
