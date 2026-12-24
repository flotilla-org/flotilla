//! Flotilla's Content Provider: one connection to a flotillad, whose
//! tables hold the whole fleet, replicas included. It reads the listing
//! (`GET /tables`), watches each subject and facet table the listing marks,
//! and wakes the host whenever something comes; the host takes what came
//! with [`Provider::poll`], as the patches [`Subjects`] gives. The listing
//! is read again when a watch comes back after losing its connection, as a
//! daemon that restarted may list other tables.
//!
//! The flotillad is this machine's, at its socket, or another host's,
//! reached through the Tender Binding of its HTTP front door's publication
//! ([`Binding`]). Then the provider follows Tender's change feed for the
//! Binding's state, which its status says while it isn't following.
//!
//! A table flotillad refused is opened again when the listing changes,
//! when the Binding comes back, and when the host asks ([`Provider::retry`]).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use binnacle_described::{Listing, Message};
use binnacle_described_http::{Endpoint, Event, Options};
use tender_types::api::{self, Event as TenderEvent, PeerState, PeerStatus};
use tender_types::{paths, BindingState, Fingerprint, PublicationId, UnavailableReason};
use wheelhouse_core::MetadataPatch;

use crate::runs::{Answer, Runs, Ticket};
use crate::subjects::{Subject, Subjects, TableId};
use crate::watcher::{refusal, Came, Refused, Watcher};
use crate::{Link, Wake};

/// What a subscription to a daemon reached over ssh shows: Wheelhouse no
/// longer reads one.
pub const OVER_SSH: &str =
    "a daemon reached over ssh isn't read any more: subscribe to its host's Tender publication, tender/<fingerprint>:flotilla/http/<fleet>/<home>, instead";
/// What a subscription to Flotilla's own daemon shows where none runs.
pub const NO_LOCAL: &str =
    "no flotillad runs on this machine: subscribe to a host's Tender publication, tender/<fingerprint>:flotilla/http/<fleet>/<home>, instead";
/// What it shows when there is no home to find the local flotillad's socket in.
pub const NO_HOME: &str = "no home to find the local flotillad's socket in";

/// The slot the listing is read in, the one Tender's feed is followed in,
/// and each table's watch has its own after them.
const LISTING: u64 = 0;
const FEED: u64 = 1;
/// The one the server's root is read in, which says who is reading.
const ROOT: u64 = 2;

fn slot(table: TableId) -> u64 {
    table.0 + ROOT + 1
}

/// How often the listing is read again while flotillad refuses a table, to
/// open it again when the listing changes.
const RELIST: Duration = Duration::from_secs(60);

/// Where a subscription's flotillad is read from here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Flotilla's own on this machine, at its socket.
    Local(Endpoint),
    Binding(Binding),
}

/// The one place that decides where a subscription's tables are read: its
/// `publication` through Tender, whatever else it names; Flotilla's own
/// daemon with neither; and never a `daemon` (an ssh endpoint), which
/// saved subscriptions may still name. `env` finds the local socket;
/// `tender` gives Tender's runtime directory, asked only for a publication.
pub fn route(
    daemon: &str,
    publication: &str,
    env: impl Fn(&str) -> Option<OsString>,
    tender: impl FnOnce() -> Result<PathBuf, String>,
) -> Result<Route, String> {
    if !publication.is_empty() {
        let runtime = tender().map_err(|e| format!("failed: no Tender runtime directory here ({e})"))?;
        return Binding::new(publication, &runtime).map(Route::Binding);
    }
    if !daemon.is_empty() {
        return Err(OVER_SSH.to_owned());
    }
    if !cfg!(unix) {
        return Err(NO_LOCAL.to_owned());
    }
    local_daemon_socket(env).map(|socket| Route::Local(Endpoint::Unix(socket))).ok_or_else(|| NO_HOME.to_owned())
}

/// The local flotillad's socket: `FLOTILLA_DAEMON_SOCKET`, else
/// `run/flotilla.sock` in its config directory (`$FLOTILLA_ROOT/config`,
/// else `$XDG_CONFIG_HOME/flotilla`, else `~/.config/flotilla`).
fn local_daemon_socket(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(socket) = env("FLOTILLA_DAEMON_SOCKET").filter(|s| !s.is_empty()) {
        return Some(socket.into());
    }
    let config = match (env("FLOTILLA_ROOT"), env("XDG_CONFIG_HOME"), env("HOME")) {
        (Some(root), _, _) => PathBuf::from(root).join("config"),
        (None, Some(config), _) => PathBuf::from(config).join("flotilla"),
        (None, None, Some(home)) => PathBuf::from(home).join(".config/flotilla"),
        (None, None, None) => return None,
    };
    Some(config.join("run/flotilla.sock"))
}

/// A flotillad's HTTP front door as a Tender publication, and where this
/// machine reaches it: its Binding's Local Endpoint, and Tender's control
/// API, whose change feed says how the Binding stands. Both are Unix
/// sockets, or named pipes on Windows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    pub publication: PublicationId,
    pub endpoint: Endpoint,
    pub control: Endpoint,
}

impl Binding {
    /// The Binding of `publication`, written `<scope>:<name>` as `tender
    /// bindings` prints it (`tender/<fingerprint>:flotilla/http/<fleet>/<home>`), under
    /// Tender's runtime directory `runtime`.
    pub fn new(publication: &str, runtime: &Path) -> Result<Binding, String> {
        let publication = publication.parse().map_err(|error| format!("failed: {error}"))?;
        let bound = tender_types::Binding::new(publication, runtime);
        Ok(Binding { publication: bound.publication, endpoint: local(bound.endpoint), control: control(runtime) })
    }
}

/// Tender's control API under its runtime directory `runtime`.
pub(crate) fn control(runtime: &Path) -> Endpoint {
    local(paths::control_socket(runtime))
}

/// A Local Endpoint: a Unix socket, or a named pipe on Windows.
fn local(path: PathBuf) -> Endpoint {
    match cfg!(windows) {
        true => Endpoint::Pipe(path),
        false => Endpoint::Unix(path),
    }
}

/// How a table's watch stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Watch {
    /// Asked for, and its rows haven't all come yet.
    Opening,
    /// Its rows came, up to the server's `synced`.
    Open,
    /// Ended, or failing to open, and being opened again.
    Retrying,
    /// Refused, and why; opened again only by a retry.
    Failed(String),
}

/// How a subscription stands, for a host that says what to do about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Nothing stands in the way; the tables may still be coming.
    Clear,
    /// Waiting for Tender here, or for the flotillad there.
    Waiting,
    /// This machine's Tender has no route to the publication's host.
    NoRoute,
    /// The host is reached, and doesn't let this machine in: its Tender or its
    /// flotillad says so, or it offers this machine no such publication, as a
    /// front door is offered only to the fleet's own homes and people.
    NotAdmitted,
}

/// The statuses flotillad and Tender refuse a caller with.
const NOT_ADMITTED: [u16; 2] = [401, 403];

/// How the provider's Binding stands, as Tender's change feed says.
struct Following {
    publication: PublicationId,
    /// Why the feed was lost, while it is.
    lost: Option<String>,
    /// The feed gave its current state.
    current: bool,
    /// The Binding, while this machine has one.
    state: Option<BindingState>,
    /// The instance whose own scope the publication is in, if it is in one,
    /// and how it stands as a member of this machine's Trusted Group.
    publisher: Option<Fingerprint>,
    peer: Option<PeerState>,
}

impl Following {
    fn new(publication: PublicationId) -> Following {
        let publisher = publication.scope.owner();
        Following { publication, lost: None, current: false, state: None, publisher, peer: None }
    }

    fn following(&self) -> bool {
        self.lost.is_none() && matches!(self.state, Some(BindingState::Available { .. }))
    }

    /// While the Binding isn't following, how it stands and what the
    /// subscription shows.
    fn status(&self) -> Option<(Standing, String)> {
        if let Some(why) = &self.lost {
            return Some((Standing::Waiting, format!("waiting: Tender isn't answering here ({why})")));
        }
        let (standing, says) = match &self.state {
            Some(BindingState::Available { .. }) => return None,
            None if !self.current => (Standing::Waiting, "waiting: reading Tender's Bindings"),
            None => return Some(self.unbound()),
            Some(BindingState::Unavailable { reason: UnavailableReason::RouteUnavailable, .. }) => return Some(self.unrouted()),
            Some(BindingState::Unavailable { reason: UnavailableReason::PublisherUnavailable, .. }) => {
                (Standing::Waiting, "waiting: its flotillad isn't answering Tender")
            }
            Some(BindingState::Unavailable { reason: UnavailableReason::Withdrawn, .. }) => {
                (Standing::Waiting, "failed: its flotillad withdrew the publication")
            }
            Some(BindingState::Revoked) => (Standing::NotAdmitted, "failed: the publication no longer admits this machine"),
        };
        Some((standing, says.to_owned()))
    }

    /// Tender has no Binding of the publication: the member that would
    /// publish it says why.
    fn unbound(&self) -> (Standing, String) {
        match &self.peer {
            // Another host may carry a publication that no instance's scope names.
            None if self.publisher.is_none() => (Standing::Waiting, "waiting: Tender has no Binding of it yet".to_owned()),
            None => (Standing::NoRoute, "waiting: no route to its host: this machine's Tender isn't paired with it".to_owned()),
            Some(PeerState::Following { .. }) => {
                (Standing::NotAdmitted, "waiting: its host is reached, and hasn't let this machine in to it".to_owned())
            }
            _ => self.unrouted(),
        }
    }

    fn unrouted(&self) -> (Standing, String) {
        match &self.peer {
            // Tender's own word for a member that doesn't trust this instance.
            Some(PeerState::Unreachable { reason }) if reason == "Denied" => {
                (Standing::NotAdmitted, "waiting: its host's Tender doesn't trust this machine's yet".to_owned())
            }
            Some(PeerState::Unreachable { reason }) => (Standing::NoRoute, format!("waiting: no route to its host ({reason})")),
            _ => (Standing::NoRoute, "waiting: no route to its host".to_owned()),
        }
    }

    /// Takes one event of the feed.
    fn heard(&mut self, event: TenderEvent) {
        self.lost = None;
        match event {
            // A Tender that started again gives its state again, from scratch.
            TenderEvent::Epoch { .. } => {
                self.current = false;
                self.state = None;
                self.peer = None;
            }
            // Tender tries an unreachable member again every few seconds; why
            // it failed still stands until a try succeeds.
            TenderEvent::Peer { peer: PeerStatus { state: PeerState::Connecting, .. } }
                if matches!(self.peer, Some(PeerState::Unreachable { .. })) => {}
            TenderEvent::Peer { peer } if Some(&peer.fingerprint) == self.publisher.as_ref() => self.peer = Some(peer.state),
            TenderEvent::PeerRemoved { fingerprint } if Some(&fingerprint) == self.publisher.as_ref() => self.peer = None,
            TenderEvent::Binding { binding } if binding.publication == self.publication => self.state = Some(binding.state),
            TenderEvent::BindingRemoved { publication } if publication == self.publication => self.state = None,
            TenderEvent::Current => self.current = true,
            _ => {}
        }
    }
}

pub struct Provider {
    endpoint: Endpoint,
    /// Who flotillad says is reading, once it has.
    reader: Option<String>,
    watcher: Watcher,
    subjects: Subjects,
    /// The listing last read.
    listing: Option<Listing>,
    watches: BTreeMap<TableId, Watch>,
    /// A watch lost its connection since the listing was last read.
    lost: bool,
    /// The listing is to be read again, while a table is refused. `retry()`
    /// reads it now instead, which replaces the read waiting in its slot.
    relisting: bool,
    binding: Option<Following>,
    /// flotillad refused its listing, until it serves it.
    unlisted: Option<Refused>,
    /// A line of Tender's feed couldn't be read, and was said so once.
    unread: bool,
    runs: Runs,
}

impl Provider {
    /// Reads the flotillad at `endpoint`; `wake` is called from another
    /// thread whenever something comes.
    pub fn start(endpoint: Endpoint, wake: Wake) -> std::io::Result<Provider> {
        let watcher = Watcher::start(Options::new(endpoint.clone()), wake)?;
        watcher.read(LISTING, "/tables");
        watcher.read(ROOT, "/");
        let subjects = Subjects::new(&Listing::default());
        Ok(Provider {
            endpoint,
            reader: None,
            watcher,
            subjects,
            listing: None,
            watches: BTreeMap::new(),
            lost: false,
            relisting: false,
            binding: None,
            unlisted: None,
            unread: false,
            runs: Runs::default(),
        })
    }

    /// Reads the flotillad behind `binding`'s Local Endpoint, following
    /// Tender's change feed for how the Binding stands.
    pub fn through(binding: Binding, wake: Wake) -> std::io::Result<Provider> {
        let mut provider = Provider::start(binding.endpoint, wake)?;
        provider.subjects = provider.subjects.read_from(vec!["--daemon".to_owned(), binding.publication.to_string()]);
        provider.watcher.follow(FEED, binding.control, api::EVENTS);
        provider.binding = Some(Following::new(binding.publication));
        Ok(provider)
    }

    /// The table a `flotilla:` link names, read here: `None` for any other
    /// link, and until flotillad has said who is reading.
    pub fn link(&self, link: &str) -> Option<Link> {
        Link::subscribed(link, &self.endpoint, self.reader.as_deref()?)
    }

    /// Reads the flotillad `route` names.
    pub fn on(route: Route, wake: Wake) -> std::io::Result<Provider> {
        match route {
            Route::Local(endpoint) => {
                let socket = match &endpoint {
                    Endpoint::Unix(socket) => socket.to_str().map(str::to_owned),
                    _ => None,
                };
                let mut provider = Provider::start(endpoint, wake)?;
                if let Some(socket) = socket {
                    provider.subjects = provider.subjects.read_from(vec!["--socket".to_owned(), socket]);
                }
                Ok(provider)
            }
            Route::Binding(binding) => Provider::through(binding, wake),
        }
    }

    /// Takes what came since the host last looked, opens the watches the
    /// sources ask for, and returns the patches that bring the core up to
    /// date.
    pub fn poll(&mut self) -> Vec<MetadataPatch> {
        for (slot, came) in self.watcher.take() {
            if Runs::holds(slot) {
                self.runs.came(slot, came, &self.watcher);
                continue;
            }
            match (slot, came) {
                (LISTING, Came::Read(body)) => {
                    // Even a listing that doesn't parse ends this read, so a
                    // refused table still has it read again later.
                    self.relisting = false;
                    self.unlisted = None;
                    match Listing::from_json_bytes(&body) {
                        Ok(listing) => self.relist(listing),
                        Err(error) => eprintln!("flotillad's listing isn't one ({error}); its tables aren't read"),
                    }
                }
                (ROOT, Came::Read(body)) => {
                    let root: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                    self.reader = root.get("person").and_then(|person| person.as_str()).map(String::from);
                }
                (LISTING, Came::Refused(refused)) => self.unlisted = Some(refused),
                (FEED, Came::Line(line)) => self.heard(&line),
                (FEED, Came::Lost(why)) => {
                    // Each connection to the feed gives Tender's whole state
                    // again, up to `Current`, so none of it is kept between.
                    if let Some(binding) = &mut self.binding {
                        binding.lost = Some(why);
                        binding.current = false;
                        binding.state = None;
                        binding.peer = None;
                    }
                }
                (slot, Came::Event(event)) => {
                    let Some((&table, watch)) = self.watches.iter_mut().find(|(&table, _)| self::slot(table) == slot) else { continue };
                    match event {
                        Event::Message(message) => {
                            // Its description comes before its rows.
                            if matches!(message, Message::Synced { .. }) {
                                *watch = Watch::Open;
                            } else if *watch != Watch::Open {
                                *watch = Watch::Opening;
                            }
                            if std::mem::take(&mut self.lost) {
                                self.watcher.read(LISTING, "/tables");
                            }
                            self.subjects.receive(table, message);
                        }
                        Event::Ended => {
                            *watch = Watch::Retrying;
                            self.lost = true;
                            self.subjects.ended(table);
                        }
                        Event::Retrying { .. } => {
                            *watch = Watch::Retrying;
                            self.lost = true;
                        }
                        Event::Failed { status, body } => *watch = Watch::Failed(refusal(status, &body)),
                        Event::Unserved(why) => *watch = Watch::Failed(why.to_string()),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for (table, request) in self.subjects.requests() {
            self.watcher.watch(slot(table), request);
            self.watches.insert(table, Watch::Opening);
        }
        if !self.relisting && self.watches.values().any(|w| matches!(w, Watch::Failed(_))) {
            self.relisting = true;
            self.watcher.read_after(LISTING, "/tables", RELIST);
        }
        let changes = self.subjects.changes();
        self.runs.settle(&self.subjects);
        changes
    }

    /// Runs the fleet's `verb` on `subject`, `reason` its one parameter,
    /// over the connection its tables are read on. What came of it is one of
    /// [`Provider::answers`], under `ticket`. While the Binding isn't
    /// following, nothing is sent and the answer says so at once.
    pub fn run(&mut self, ticket: Ticket, verb: &str, subject: Subject, reason: &str) {
        match self.binding.as_ref().and_then(Following::status) {
            Some(status) => self.runs.refuse(ticket, format!("the fleet can't be reached ({status})")),
            None => self.runs.start(ticket, verb, subject, reason, &self.subjects, &self.watcher),
        }
    }

    /// The runs that have ended since the last call.
    pub fn answers(&mut self) -> Vec<Answer> {
        self.runs.answers()
    }

    /// Ends every run still waiting, as the provider is about to stop: what
    /// came of each isn't known.
    pub fn end_runs(&mut self) {
        self.runs.end();
    }

    fn heard(&mut self, line: &[u8]) {
        let Some(binding) = &mut self.binding else { return };
        if line.iter().all(u8::is_ascii_whitespace) {
            return;
        }
        let event = match serde_json::from_slice::<TenderEvent>(line) {
            Ok(event) => event,
            // One Tender added since, or a line gone wrong; the rest of the
            // feed still counts.
            Err(error) => {
                if !std::mem::replace(&mut self.unread, true) {
                    eprintln!("Tender's feed sent an event this Wheelhouse doesn't read ({error}); it is skipped, as others will be");
                }
                return;
            }
        };
        let was = binding.following();
        binding.heard(event);
        if !was && binding.following() {
            self.retry();
        }
    }

    fn relist(&mut self, listing: Listing) {
        let changed = self.listing.as_ref().is_some_and(|before| *before != listing);
        for table in self.subjects.relist(&listing) {
            self.watcher.close(slot(table));
            self.watches.remove(&table);
        }
        self.listing = Some(listing);
        if changed {
            self.reopen(|watch| matches!(watch, Watch::Failed(_)));
        }
    }

    /// Opens again every table flotillad refused, and any waiting out its
    /// backoff, and reads the listing again: the palette's Retry, and what
    /// the Binding coming back does.
    pub fn retry(&mut self) {
        self.relisting = false;
        self.watcher.read(LISTING, "/tables");
        self.reopen(|watch| matches!(watch, Watch::Failed(_) | Watch::Retrying));
    }

    fn reopen(&mut self, which: impl Fn(&Watch) -> bool) {
        for (&table, watch) in &mut self.watches {
            if which(watch) {
                *watch = Watch::Retrying;
                self.subjects.ended(table);
            }
        }
    }

    /// Every fact given so far, as patches, for a core that has none.
    pub fn snapshot(&self) -> Vec<MetadataPatch> {
        self.subjects.snapshot()
    }

    /// The listing came, every listed table's rows have come, and the
    /// Binding, if read through one, is following. Until then what the
    /// provider gives isn't the whole fleet: a table not yet read, or one
    /// the server refused, is missing, and a Binding not following has
    /// nothing new to give.
    pub fn connected(&self) -> bool {
        self.binding.as_ref().is_none_or(Following::following)
            && self.listing.is_some()
            && self.watches.len() == self.subjects.tables().count()
            && self.watches.values().all(|w| *w == Watch::Open)
    }

    /// What the subscription shows, if anything needs saying: how its
    /// Binding stands while it isn't following (waiting, or failed, and
    /// why), else the first table flotillad refused.
    pub fn status(&self) -> Option<String> {
        self.standing().1
    }

    /// [`Provider::status`], with how the subscription stands.
    pub fn standing(&self) -> (Standing, Option<String>) {
        if let Some((standing, says)) = self.binding.as_ref().and_then(Following::status) {
            return (standing, Some(says));
        }
        if let Some(refused) = &self.unlisted {
            let standing = if NOT_ADMITTED.contains(&refused.status) { Standing::NotAdmitted } else { Standing::Waiting };
            return (standing, Some(format!("flotillad refused this machine its tables ({})", refused.why)));
        }
        let refused = self.subjects.tables().find_map(|(table, name)| match self.watches.get(&table) {
            Some(Watch::Failed(why)) => Some(format!("flotillad refused its {name} table ({why})")),
            _ => None,
        });
        (Standing::Clear, refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |name: &str| pairs.iter().find(|(n, _)| *n == name).map(|(_, v)| OsString::from(v))
    }

    #[test]
    fn the_local_daemon_socket_is_found_as_flotilla_finds_it() {
        const ALL: [(&str, &str); 4] =
            [("FLOTILLA_DAEMON_SOCKET", "/s.sock"), ("FLOTILLA_ROOT", "/r"), ("XDG_CONFIG_HOME", "/x"), ("HOME", "/h")];
        assert_eq!(local_daemon_socket(env(&ALL)), Some("/s.sock".into()));
        assert_eq!(local_daemon_socket(env(&ALL[1..])), Some("/r/config/run/flotilla.sock".into()));
        assert_eq!(local_daemon_socket(env(&ALL[2..])), Some("/x/flotilla/run/flotilla.sock".into()));
        assert_eq!(local_daemon_socket(env(&ALL[3..])), Some("/h/.config/flotilla/run/flotilla.sock".into()));
        assert_eq!(local_daemon_socket(env(&[])), None);
    }

    fn runtime() -> Result<PathBuf, String> {
        Ok(PathBuf::from("/run/user/1000/tender"))
    }

    fn unused() -> Result<PathBuf, String> {
        unreachable!("only a publication asks for Tender's runtime directory")
    }

    /// A publication is read through its Binding; Flotilla's own daemon at
    /// its socket on Unix, and nowhere else; a daemon over ssh never.
    #[test]
    fn a_subscription_routes_to_its_binding_its_own_daemon_or_nowhere() {
        let home = [("HOME", "/h")];
        let id = PublicationId::new("tender/ab12", "flotilla/http");
        let route = route("", "tender/ab12:flotilla/http", env(&home), runtime).unwrap();
        let Route::Binding(binding) = route else { panic!("{route:?}") };
        assert_eq!(binding.publication, id);
        assert_eq!(binding.endpoint, local(paths::binding_path(Path::new("/run/user/1000/tender"), &id)));
        assert_eq!(binding.control, local("/run/user/1000/tender/control".into()));
        assert_eq!(super::route("ssh://feta", "", env(&home), unused), Err(OVER_SSH.to_owned()));
        let both = super::route("ssh://feta", "tender/ab12:flotilla/http", env(&home), runtime);
        assert!(matches!(both, Ok(Route::Binding(ref b)) if b.publication == id), "a publication wins: {both:?}");
        let own = super::route("", "", env(&home), unused);
        match cfg!(unix) {
            true => {
                assert_eq!(own, Ok(Route::Local(Endpoint::Unix("/h/.config/flotilla/run/flotilla.sock".into()))));
                assert_eq!(super::route("", "", env(&[]), unused), Err(NO_HOME.to_owned()));
            }
            false => assert_eq!(own, Err(NO_LOCAL.to_owned())),
        }
        let none = || Err("no runtime".to_owned());
        assert_eq!(
            super::route("", "tender/ab12:flotilla/http", env(&home), none),
            Err("failed: no Tender runtime directory here (no runtime)".to_owned())
        );
        for bad in ["tender/ab12", ":flotilla/http", "tender/ab12:"] {
            assert!(super::route("", bad, env(&home), runtime).unwrap_err().starts_with("failed: "), "{bad}");
        }
    }

    fn says((_, says): (Standing, String)) -> String {
        says
    }

    fn following(state: Option<BindingState>) -> Following {
        Following { current: true, state, ..Following::new(PublicationId::new("tender/ab12", "flotilla/http")) }
    }

    /// The feed's events for this Binding, and for no other, set its state;
    /// a new epoch starts it over.
    #[test]
    fn the_feed_sets_the_bindings_state() {
        let available =
            BindingState::Available { route: tender_types::Route { instance: tender_types::Fingerprint("ab12".into()), via: None } };
        let entry = |scope: &str, state: BindingState| api::BindingEntry {
            publication: PublicationId::new(scope, "flotilla/http"),
            label: tender_types::Label("http".into()),
            display: String::new(),
            local_endpoint: PathBuf::new(),
            state,
        };
        let mut binding = following(None);
        binding.current = false;
        assert_eq!(binding.status().map(says).as_deref(), Some("waiting: reading Tender's Bindings"));
        binding.heard(TenderEvent::Current);
        assert_eq!(
            binding.status().map(says).as_deref(),
            Some("waiting: no route to its host: this machine's Tender isn't paired with it")
        );
        binding.heard(TenderEvent::Binding { binding: entry("tender/other", available.clone()) });
        assert!(!binding.following());
        binding.heard(TenderEvent::Binding { binding: entry("tender/ab12", available) });
        assert!(binding.following() && binding.status().is_none());
        binding.heard(TenderEvent::BindingRemoved { publication: PublicationId::new("tender/ab12", "flotilla/http") });
        assert!(!binding.following());
        binding.heard(TenderEvent::Epoch { epoch: "2".into() });
        assert!(!binding.current && binding.state.is_none());
    }

    #[test]
    fn a_binding_not_following_says_how_it_stands() {
        let unavailable = |reason| Some(BindingState::Unavailable { reason, route: None });
        let status = |state| following(state).status().map(says);
        assert_eq!(status(unavailable(UnavailableReason::RouteUnavailable)).as_deref(), Some("waiting: no route to its host"));
        assert_eq!(
            status(unavailable(UnavailableReason::PublisherUnavailable)).as_deref(),
            Some("waiting: its flotillad isn't answering Tender")
        );
        assert_eq!(status(unavailable(UnavailableReason::Withdrawn)).as_deref(), Some("failed: its flotillad withdrew the publication"));
        assert_eq!(status(Some(BindingState::Revoked)).as_deref(), Some("failed: the publication no longer admits this machine"));
        let mut lost = following(None);
        lost.lost = Some("connection refused".into());
        assert_eq!(lost.status().map(says).as_deref(), Some("waiting: Tender isn't answering here (connection refused)"));
    }
}
