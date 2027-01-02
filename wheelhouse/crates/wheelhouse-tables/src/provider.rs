//! Flotilla's Content Provider: one connection to a flotillad, whose
//! tables hold the whole fleet, replicas included. It reads the listing
//! (`GET /tables`) and watches each subject and facet table the listing
//! marks; the host takes what came with [`Provider::poll`], as the patches [`Subjects`] gives. The listing
//! is read again when a watch comes back after losing its connection, as a
//! daemon that restarted may list other tables.
//!
//! The flotillad may be another host's, reached through the Tender Binding
//! of its HTTP front door's publication. Then the provider follows Tender's change feed for the
//! Binding's state, which its status says while it isn't following.
//!
//! A table flotillad refused is first opened without what its source read from
//! an earlier description, as a flotillad that was updated may have dropped a
//! column. One refused still is opened again when the listing changes,
//! when the Binding comes back, and when the host asks ([`Provider::retry`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use binnacle_described::{Event, Listing, Message, Scope, Verbs};
use fleet_doors::front_door;
use tender_types::api::{self, Event as TenderEvent, PeerState, PeerStatus};
use tender_types::{BindingState, Fingerprint, PublicationId, UnavailableReason, Unnamed};
use wheelhouse_core::card::Rows;
use wheelhouse_core::listed::Listed;
use wheelhouse_core::{EntityRef, MetadataPatch};

use crate::acts::{applicable, Act};
use crate::cards::Cards;
use crate::feed::ServerVerbs;
use crate::linked::{offers, Offer};
use crate::port::{refusal, Ask, Came, Port, Reads, Refused, Slot};
use crate::row_menu::{Asked, READING};
use crate::runs::{Answer, Runs, Ticket};
use crate::states::{Convoy, CrewRead, StateRead, States, LAUNCHES};
use crate::subjects::{Crew, Subject, Subjects, TableId, NAMESPACE, SOURCE};
use crate::{Link, Random};

/// The slot the listing is read in, the one Tender's feed is followed in
/// ([`ServerVerbs`] has those between), and each table's watch has its own
/// after them.
const LISTING: Slot = 0;
const FEED: Slot = 3;
/// The one the server's root is read in, which says who is reading.
const ROOT: Slot = 4;

fn slot(table: TableId) -> Slot {
    table.0 + ROOT + 1
}

/// How often the listing is read again while flotillad refuses a table, to
/// open it again when the listing changes, and while it can't be read.
const RELIST: Duration = Duration::from_secs(60);

/// How a table's watch stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Watch {
    /// Asked for, and its rows haven't all come yet.
    Opening,
    /// Its rows came, up to the server's `synced`.
    Open,
    /// Ended, or failing to open, and being opened again.
    Retrying,
    /// Refused; opened again only by a retry.
    Failed,
}

/// What stands in the way of a table's rows, until some come.
#[derive(Debug)]
struct Trouble {
    refused: bool,
    why: String,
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
    /// flotillad says so, or it offers this machine no front door, as one is
    /// offered only to the fleet's own homes and people.
    NotAdmitted,
    /// As [`Standing::NotAdmitted`], of a machine the fleet had let in: its host
    /// says so, now or to one it is known to have let in before.
    TakenOut,
    /// The host is reached, and offers this machine another front door than the
    /// publication: its name is likely wrong, or from before it changed.
    Misnamed,
    /// flotillad refuses a table, or lists them in a form this can't read:
    /// the fleet isn't followed until a retry, or another flotillad there,
    /// puts it right.
    Refused,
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
    /// Why its host's Tender refuses every connection to it, while it does.
    unnamed: Option<Unnamed>,
    /// Its host, while reached, stopped offering this machine what it had
    /// offered it, and hasn't again.
    shut: bool,
    /// The instance whose own scope the publication is in, if it is in one,
    /// and how it stands as a member of this machine's Trusted Group.
    publisher: Option<Fingerprint>,
    peer: Option<PeerState>,
    /// The other front doors that instance offers this machine.
    doors: BTreeSet<PublicationId>,
}

impl Following {
    fn new(publication: PublicationId) -> Following {
        let publisher = publication.scope.owner();
        Following {
            publication,
            lost: None,
            current: false,
            state: None,
            unnamed: None,
            shut: false,
            publisher,
            peer: None,
            doors: BTreeSet::new(),
        }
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
                if let Some(cause) = self.unnamed {
                    return Some((Standing::Waiting, format!("failed: its host's Tender can't name its callers: {cause}")));
                }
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
            // Tender doesn't say whether a publication isn't there or isn't
            // for this machine, but another door there tells them apart.
            Some(PeerState::Following { .. }) => match self.other_door() {
                Some(door) => (
                    Standing::Misnamed,
                    format!("waiting: its host offers this machine no such publication, but does offer {door}: check the name"),
                ),
                None => (
                    Standing::NotAdmitted,
                    "waiting: its host is reached, and offers this machine no such publication: it isn't published there, or doesn't admit this machine"
                        .to_owned(),
                ),
            },
            _ => self.unrouted(),
        }
    }

    /// The front door its host offers this machine instead: its own home's, if
    /// there is one. A door's name ends with its home, as it did before it
    /// carried the fleet.
    fn other_door(&self) -> Option<&PublicationId> {
        let home = self.publication.name.rsplit('/').next();
        let same = |door: &&PublicationId| front_door(&door.name).map(|(_, home)| home) == home;
        self.doors.iter().find(same).or_else(|| self.doors.first())
    }

    /// Takes how another publication's Binding stands, if it is a front door
    /// of the same host.
    fn heard_other(&mut self, publication: PublicationId, state: Option<BindingState>) {
        if publication.scope != self.publication.scope || front_door(&publication.name).is_none() {
            return;
        }
        match state {
            None | Some(BindingState::Revoked | BindingState::Unavailable { reason: UnavailableReason::Withdrawn, .. }) => {
                self.doors.remove(&publication);
            }
            Some(_) => {
                self.doors.insert(publication);
            }
        }
    }

    fn unrouted(&self) -> (Standing, String) {
        match &self.peer {
            // Tender's own word for a member that doesn't trust this instance.
            Some(PeerState::Unreachable { .. }) if self.denied() => {
                (Standing::NotAdmitted, "waiting: its host's Tender doesn't trust this machine's".to_owned())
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
                self.doors.clear();
            }
            // Tender tries an unreachable member again every few seconds; why
            // it failed still stands until a try succeeds.
            TenderEvent::Peer { peer: PeerStatus { state: PeerState::Connecting, .. } }
                if matches!(self.peer, Some(PeerState::Unreachable { .. })) => {}
            TenderEvent::Peer { peer } if Some(&peer.fingerprint) == self.publisher.as_ref() => self.peer = Some(peer.state),
            TenderEvent::PeerRemoved { fingerprint } if Some(&fingerprint) == self.publisher.as_ref() => self.peer = None,
            TenderEvent::Binding { binding } if binding.publication == self.publication => {
                self.state = Some(binding.state);
                self.unnamed = binding.unnamed;
            }
            TenderEvent::Binding { binding } => self.heard_other(binding.publication, Some(binding.state)),
            TenderEvent::BindingRemoved { publication } if publication == self.publication => self.state = None,
            TenderEvent::BindingRemoved { publication } => self.heard_other(publication, None),
            TenderEvent::Current => self.current = true,
            _ => {}
        }
        match self.state {
            Some(BindingState::Revoked) if matches!(self.peer, Some(PeerState::Following { .. })) => self.shut = true,
            Some(BindingState::Available { .. } | BindingState::Unavailable { .. }) => self.shut = false,
            _ => {}
        }
    }

    /// Its host's Tender says it doesn't trust this machine's.
    fn denied(&self) -> bool {
        matches!(&self.peer, Some(PeerState::Unreachable { reason }) if reason == "Denied")
    }
}

pub struct Provider {
    /// Who flotillad says is reading, once it has.
    reader: Option<String>,
    /// The fleet is known to have let this machine in.
    let_in: bool,
    port: Port,
    subjects: Subjects,
    /// The listing last read.
    listing: Option<Arc<Listing>>,
    /// Moves whenever what it lists does.
    listings: u64,
    watches: BTreeMap<TableId, Watch>,
    /// Kept while a watch is opened again, so that why stands until it helps.
    troubles: BTreeMap<TableId, Trouble>,
    /// A watch lost its connection since the listing was last read.
    lost: bool,
    /// The listing is being read again, after a wait while a table is refused
    /// or the listing can't be read. Reading it now replaces the read waiting
    /// in its slot.
    relisting: bool,
    binding: Option<Following>,
    /// flotillad refused its listing, until it serves it.
    unlisted: Option<Refused>,
    /// Why the listing last served couldn't be read.
    unread: Option<String>,
    /// Why the first line of Tender's feed that couldn't be read was skipped.
    skipped: Option<String>,
    /// What can be done to its subjects, once a menu has asked.
    verbs: Option<ServerVerbs>,
    runs: Runs,
    states: States,
    cards: Cards,
    /// What it last said it lists whole.
    listed: Option<Listed>,
    /// Whether anything has come since that could change `listed`: a poll in
    /// which nothing came works nothing out, and so allocates nothing.
    moved: bool,
}

impl Provider {
    /// Reads a flotillad's tables; `random` names each run of a verb.
    pub fn new(random: Random) -> Provider {
        let mut port = Port::default();
        port.read(LISTING, "/tables");
        port.read(ROOT, "/");
        Provider {
            reader: None,
            let_in: false,
            port,
            subjects: Subjects::new(&Listing::default()),
            listing: None,
            listings: 0,
            watches: BTreeMap::new(),
            troubles: BTreeMap::new(),
            lost: false,
            relisting: false,
            binding: None,
            unlisted: None,
            unread: None,
            skipped: None,
            verbs: None,
            runs: Runs::new(random),
            states: States::default(),
            cards: Cards::default(),
            listed: None,
            moved: true,
        }
    }

    /// Names the flotillad read as flotilla's commands do, in the commands
    /// that open its entities.
    pub fn read_from(mut self, arguments: Vec<String>) -> Provider {
        self.subjects = self.subjects.read_from(arguments);
        self
    }

    /// Reads it behind the Binding of `publication`, following Tender's
    /// change feed for how that stands.
    pub fn through(mut self, publication: PublicationId) -> Provider {
        self.port.follow(FEED, api::EVENTS);
        self.binding = Some(Following::new(publication));
        self
    }

    /// The fleet let this machine in before, as the host knows from elsewhere.
    pub fn was_let_in(&mut self) {
        self.let_in = true;
    }

    /// The table a `flotilla:` link names, read here: `None` for any other
    /// link, and until flotillad has said who is reading and what it lists.
    pub fn link(&self, link: &str) -> Option<Link> {
        let reader = self.reader.as_deref()?;
        let listing = self.listing.clone().or_else(|| (self.unlisted.is_some() || self.unread.is_some()).then(Arc::default))?;
        Some(Link { listing, ..Link::subscribed(link, reader)? })
    }

    /// Every table it lists, for a person to choose from: those linked to
    /// one of the `open` links first. `source` is what links name this
    /// provider by.
    pub fn offers(&self, source: &str, open: &[&str]) -> Vec<Offer> {
        self.listing().map_or_else(Vec::new, |listing| offers(listing, source, open))
    }

    /// Moves whenever [`Provider::offers`] may say something else.
    pub fn listings(&self) -> u64 {
        self.listings
    }

    /// The title of the table `link` names, if its server gives one. Asked
    /// each frame, so it allocates nothing.
    pub fn title(&self, link: &str) -> Option<&str> {
        let name = link.split_once("/tables/")?.1.split('?').next()?;
        self.listing.as_ref()?.table(name)?.title.as_deref()
    }

    /// The tables flotillad last listed.
    pub fn listing(&self) -> Option<&Listing> {
        self.listing.as_deref()
    }

    /// The crew of the convoy or session at `address`, once its row has come.
    pub fn crew(&self, address: &str) -> Option<Crew> {
        self.subjects.crew(address)
    }

    /// What the subject that the one at `address` is under is called, and its
    /// change requests by their numbers.
    pub fn about(&self, kind: &str, address: &str) -> (Option<String>, Vec<String>) {
        let subject = Subject { kind: kind.to_owned(), address: address.to_owned() };
        (self.subjects.parent_label(&subject), self.subjects.change_requests(&subject))
    }

    /// Takes what came since the host last looked, opens the watches the
    /// sources ask for, and returns the patches that bring the core up to
    /// date.
    pub fn poll(&mut self) -> Vec<MetadataPatch> {
        while let Some((slot, came)) = self.port.take() {
            if ServerVerbs::holds(slot) {
                if let (Some(verbs), Came::Event(event)) = (&mut self.verbs, came) {
                    verbs.came(slot, event);
                }
                continue;
            }
            if Cards::holds(slot) {
                self.cards.came(slot, came);
                continue;
            }
            self.moved = true;
            if States::holds(slot) {
                self.states.came(slot, came, &mut self.port);
                continue;
            }
            if Runs::holds(slot) {
                self.runs.came(slot, came, &mut self.port);
                continue;
            }
            match (slot, came) {
                (LISTING, Came::Read(body)) => {
                    // Even a listing that doesn't parse ends this read, so a
                    // refused table still has it read again later.
                    self.relisting = false;
                    self.unlisted = None;
                    self.let_in = true;
                    let listing = Listing::from_json_bytes(&body);
                    self.unread = listing.as_ref().err().map(ToString::to_string);
                    if let Ok(listing) = listing {
                        self.relist(listing);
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
                            self.troubles.remove(&table);
                            // Its description comes before its rows.
                            if matches!(message, Message::Synced { .. }) {
                                *watch = Watch::Open;
                            } else if *watch != Watch::Open {
                                *watch = Watch::Opening;
                            }
                            if std::mem::take(&mut self.lost) {
                                self.read_listing();
                            }
                            self.subjects.receive(table, message);
                        }
                        Event::Ended => {
                            *watch = Watch::Retrying;
                            self.lost = true;
                            self.subjects.ended(table);
                        }
                        Event::Retrying { status, body, .. } => {
                            *watch = Watch::Retrying;
                            self.lost = true;
                            self.troubles.insert(table, Trouble { refused: false, why: refusal(status, &body) });
                        }
                        Event::Failed { status, .. } if self.subjects.refused(table, status) => *watch = Watch::Retrying,
                        Event::Failed { status, body } => {
                            *watch = Watch::Failed;
                            self.troubles.insert(table, Trouble { refused: true, why: refusal(status, &body) });
                        }
                        Event::Unserved(why) => {
                            *watch = Watch::Failed;
                            self.troubles.insert(table, Trouble { refused: true, why: why.to_string() });
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if let Some(verbs) = &mut self.verbs {
            verbs.serve(&mut self.port);
        }
        for (table, request) in self.subjects.requests() {
            self.port.watch(slot(table), request);
            self.watches.insert(table, Watch::Opening);
        }
        if !self.relisting && (self.unread.is_some() || self.watches.values().any(|w| *w == Watch::Failed)) {
            self.relisting = true;
            self.port.read_after(LISTING, "/tables", RELIST);
        }
        let mut patches = self.subjects.changes();
        self.cards.read(&self.subjects, self.listing.as_deref(), &mut self.port);
        if !std::mem::take(&mut self.moved) {
            return patches;
        }
        let listed = if self.connected() { self.subjects.listed() } else { Listed::nothing() };
        // One that has given nothing yet has nothing to say it of.
        if self.listed.is_none() && patches.is_empty() && listed == Listed::nothing() {
            return patches;
        }
        // Less is said before the rows that go with it, more after those
        // that come.
        let less = self.listed.as_ref().map_or_else(Listed::nothing, |before| before.and(&listed));
        if self.listed.as_ref() != Some(&less) {
            patches.insert(0, less.patch(SOURCE));
        }
        if less != listed {
            patches.push(listed.patch(SOURCE));
        }
        self.listed = Some(listed);
        patches
    }

    /// Names the cards `window` has on screen, in place of those it had: the
    /// next [`Provider::poll`] reads what is linked to them, and stops reading
    /// what was linked only to those gone. The same cards again allocate
    /// nothing, so a host may say so each frame.
    pub fn show_cards<'e>(&mut self, window: u64, cards: impl Iterator<Item = &'e EntityRef> + Clone) {
        self.cards.show(window, cards);
    }

    /// What the cards on screen are made from, for those where it changed
    /// since the last call and those newly on screen.
    pub fn cards(&mut self) -> Vec<(EntityRef, Rows)> {
        self.cards.take()
    }

    /// Reads what the fleet's verbs are, if nothing has asked before or it
    /// refused to say: a menu is about to open. They are kept up from then on.
    pub fn read_verbs(&mut self) {
        if self.verbs.as_ref().is_none_or(|verbs| verbs.refused) {
            let mut verbs = ServerVerbs::new(Verbs::new(Scope::new(NAMESPACE)));
            verbs.serve(&mut self.port);
            self.verbs = Some(verbs);
        }
    }

    fn verbs_read(&self) -> bool {
        self.verbs.as_ref().is_some_and(ServerVerbs::read)
    }

    /// Why [`Provider::acts`] can't say yet what there is to do, where it can't.
    pub fn acts_wait(&self) -> Option<String> {
        if self.verbs_read() {
            return None;
        }
        Some(self.unreached().unwrap_or_else(|| READING.to_owned()))
    }

    fn unreached(&self) -> Option<String> {
        let (_, says) = self.binding.as_ref().and_then(Following::status)?;
        Some(format!("the fleet can't be reached ({says})"))
    }

    /// Moves whenever [`Provider::acts`] may say something else.
    pub fn acts_revision(&self) -> (u64, u64) {
        (self.verbs.as_ref().map_or(0, |verbs| verbs.catalogue), self.subjects.revision())
    }

    /// What a person can do now with `subject`, by its own rows and its
    /// server's verbs: nothing before those have come.
    pub fn acts(&self, subject: &Subject) -> Vec<Act> {
        let (Some(served), Some(fields)) = (&self.verbs, self.subjects.fields(subject)) else { return Vec::new() };
        served.verbs.catalogue(|catalogue| applicable(catalogue, &subject.kind, &fields)).unwrap_or_default()
    }

    /// Sends `asked` over the connection the fleet's tables are read on. What
    /// came of it is one of [`Provider::answers`], under `window` and its
    /// request. While the Binding isn't following, nothing is sent and the
    /// answer says so at once.
    pub fn run(&mut self, window: u64, asked: Asked) {
        let ticket = Ticket { window, request: asked.request };
        match self.unreached() {
            Some(why) => self.runs.refuse(ticket, why),
            None => self.runs.start(ticket, asked, &mut self.port),
        }
    }

    /// The runs that have ended since the last call.
    pub fn answers(&mut self) -> Vec<Answer> {
        self.runs.answers()
    }

    /// Reads the state of `subject` from its own row, by its address, which
    /// finds one that has retired. What it says is one of
    /// [`Provider::states`], under `ticket`.
    pub fn read_state(&mut self, ticket: Ticket, subject: &Subject) {
        self.states.start(ticket, self.subjects.stating(&subject.kind), &subject.address, &mut self.port);
    }

    /// Ends every read of a state still out, as the provider is about to stop.
    pub fn end_states(&mut self) {
        self.states.end();
    }

    /// The states read since the last call.
    pub fn states(&mut self) -> Vec<StateRead> {
        self.states.take()
    }

    /// Reads who worked in `convoy`, which is no longer listed, from the
    /// launches of its sessions: those stay in their table. What it finds is
    /// one of [`Provider::crews`], under `ticket`.
    pub fn read_crew(&mut self, ticket: Ticket, convoy: &Convoy) {
        let served = self.subjects.tables().any(|(_, table)| table == LAUNCHES);
        self.states.start_crew(ticket, convoy, served, &mut self.port);
    }

    /// The crews read since the last call.
    pub fn crews(&mut self) -> Vec<CrewRead> {
        self.states.take_crews()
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
                self.skipped.get_or_insert_with(|| error.to_string());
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
        let changed = self.listing.as_ref().is_some_and(|before| **before != listing);
        for table in self.subjects.relist(&listing) {
            self.port.close(slot(table));
            self.watches.remove(&table);
            self.troubles.remove(&table);
        }
        if changed || self.listing.is_none() {
            self.listing = Some(Arc::new(listing));
            self.listings += 1;
            self.cards.relisted();
        }
        if changed {
            self.reopen(|watch| *watch == Watch::Failed);
        }
    }

    /// Opens again every table flotillad refused, and any waiting out its
    /// backoff, and reads the listing again: the palette's Retry, and what
    /// the Binding coming back does.
    pub fn retry(&mut self) {
        self.read_listing();
        self.reopen(|watch| matches!(watch, Watch::Failed | Watch::Retrying));
        self.cards.retry();
    }

    /// Reads the listing now, which no read after a wait takes the place of.
    fn read_listing(&mut self) {
        self.relisting = true;
        self.port.read(LISTING, "/tables");
    }

    fn reopen(&mut self, which: impl Fn(&Watch) -> bool) {
        self.moved = true;
        for (&table, watch) in &mut self.watches {
            if which(watch) {
                *watch = Watch::Retrying;
                self.subjects.ended(table);
            }
        }
    }

    /// Every fact given so far, as patches, for a core that has none.
    pub fn snapshot(&self) -> Vec<MetadataPatch> {
        self.subjects.snapshot().into_iter().chain(self.listed.as_ref().map(|listed| listed.patch(SOURCE))).collect()
    }

    /// The listing came and can still be read, every listed table's rows have
    /// come, and the Binding, if read through one, is following. Until then
    /// what the provider gives isn't the whole fleet: a table not yet read, or
    /// one the server refused or may have listed since, is missing, and a
    /// Binding not following has nothing new to give.
    pub fn connected(&self) -> bool {
        self.binding.as_ref().is_none_or(Following::following)
            && self.listing.is_some()
            && self.unlisted.is_none()
            && self.unread.is_none()
            && self.watches.len() == self.subjects.tables().count()
            && self.watches.values().all(|w| *w == Watch::Open)
    }

    /// Every listed table's rows have come, but for those the server refused.
    pub fn settled(&self) -> bool {
        self.listing.is_some()
            && self.watches.len() == self.subjects.tables().count()
            && self.watches.values().all(|w| matches!(w, Watch::Open | Watch::Failed))
    }

    /// Why the first event of Tender's feed that couldn't be read wasn't: it
    /// was skipped, as a Tender newer than this may send others.
    pub fn skipped(&self) -> Option<&str> {
        self.skipped.as_deref()
    }

    /// What the subscription shows, if anything needs saying: how its
    /// Binding stands while it isn't following (waiting, or failed, and
    /// why), else what is wrong with the listing, else the first table
    /// flotillad refused, else the first that can't be read for now.
    pub fn status(&self) -> Option<String> {
        self.standing().1
    }

    /// The machine it is read through, by its front door's name, while there is no route to it.
    pub fn unrouted_host(&self) -> Option<&str> {
        let binding = self.binding.as_ref()?;
        matches!(binding.status(), Some((Standing::NoRoute, _))).then(|| front_door(&binding.publication.name))?.map(|(_, home)| home)
    }

    /// [`Provider::status`], with how the subscription stands.
    pub fn standing(&self) -> (Standing, Option<String>) {
        let refused = |let_in: bool| if let_in { Standing::TakenOut } else { Standing::NotAdmitted };
        if let Some(binding) = &self.binding {
            if let Some((standing, says)) = binding.status() {
                // Where the host only doesn't offer it, that may be for another reason.
                let taken_out = binding.shut || (binding.denied() && self.let_in);
                return (if standing == Standing::NotAdmitted { refused(taken_out) } else { standing }, Some(says));
            }
        }
        if let Some(why) = &self.unlisted {
            let standing = if NOT_ADMITTED.contains(&why.status) { refused(self.let_in) } else { Standing::Waiting };
            return (standing, Some(format!("flotillad refused this machine its tables ({})", why.why)));
        }
        if let Some(why) = &self.unread {
            return (Standing::Refused, Some(format!("flotillad's list of tables couldn't be read ({why})")));
        }
        let trouble = |refused: bool| {
            let mut tables = self.subjects.tables();
            tables.find_map(|(table, name)| Some((name, &self.troubles.get(&table).filter(|t| t.refused == refused)?.why)))
        };
        if let Some((name, why)) = trouble(true) {
            return (Standing::Refused, Some(format!("flotillad refused its {name} table ({why})")));
        }
        match trouble(false) {
            Some((name, why)) => (Standing::Waiting, Some(format!("waiting: flotillad's {name} table can't be read ({why})"))),
            None => (Standing::Clear, None),
        }
    }
}

impl Reads for Provider {
    fn poll_ask(&mut self) -> Option<(Slot, Ask)> {
        self.port.poll_ask()
    }

    fn receive(&mut self, slot: Slot, came: Came) {
        self.port.receive(slot, came);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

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
            protection: None,
            unnamed: None,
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
        let unavailable = BindingState::Unavailable { reason: UnavailableReason::PublisherUnavailable, route: None };
        let refused = api::BindingEntry { unnamed: Some(Unnamed::NoRoom), ..entry("tender/ab12", unavailable) };
        binding.heard(TenderEvent::Binding { binding: refused });
        let said = binding.status().map(says).expect("not following");
        assert!(
            said.starts_with("failed: its host's Tender can't name its callers: the path of its runtime directory is too long"),
            "{said}"
        );
        binding.heard(TenderEvent::Epoch { epoch: "2".into() });
        assert!(!binding.current && binding.state.is_none());
    }

    /// A host that offers another front door was misnamed, not closed to this
    /// machine; the door of the same home is the one meant.
    #[test]
    fn a_publication_its_host_doesnt_offer_names_the_door_it_does() {
        let mut binding = Following { current: true, ..Following::new(PublicationId::new("tender/ab12", "flotilla/http/home-2")) };
        binding.peer = Some(PeerState::Following { publications: 1 });
        let heard = |binding: &mut Following, scope: &str, name: &str, state: BindingState| {
            let binding_entry = api::BindingEntry {
                publication: PublicationId::new(scope, name),
                label: tender_types::Label("http".into()),
                display: String::new(),
                local_endpoint: PathBuf::new(),
                protection: None,
                unnamed: None,
                state,
            };
            binding.heard(TenderEvent::Binding { binding: binding_entry });
        };
        let unavailable = |reason| BindingState::Unavailable { reason, route: None };
        let up = || BindingState::Available { route: tender_types::Route { instance: Fingerprint("ab12".into()), via: None } };
        let standing = |binding: &Following| binding.status().expect("not following");

        // Another host's door, what isn't a door, and doors closed to this machine are no help.
        heard(&mut binding, "tender/other", "flotilla/http/lab/home-2", up());
        heard(&mut binding, "tender/ab12", "cleat/default", up());
        heard(&mut binding, "tender/ab12", "flotilla/http/lab/home-3", BindingState::Revoked);
        heard(&mut binding, "tender/ab12", "flotilla/http/lab/home-4", unavailable(UnavailableReason::Withdrawn));
        let (stands, said) = standing(&binding);
        assert!(stands == Standing::NotAdmitted && said.contains("isn't published there, or doesn't admit this machine"), "{said}");

        heard(&mut binding, "tender/ab12", "flotilla/http/lab/home-1", up());
        let (stands, said) = standing(&binding);
        assert!(stands == Standing::Misnamed && said.contains("does offer tender/ab12:flotilla/http/lab/home-1:"), "{said}");
        // Its flotillad being down makes it no less the door meant.
        heard(&mut binding, "tender/ab12", "flotilla/http/lab/home-2", unavailable(UnavailableReason::PublisherUnavailable));
        assert!(standing(&binding).1.contains("does offer tender/ab12:flotilla/http/lab/home-2:"));

        binding.heard(TenderEvent::BindingRemoved { publication: PublicationId::new("tender/ab12", "flotilla/http/lab/home-2") });
        assert!(standing(&binding).1.contains("home-1:"));
        binding.heard(TenderEvent::Epoch { epoch: "2".into() });
        assert!(binding.doors.is_empty());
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
