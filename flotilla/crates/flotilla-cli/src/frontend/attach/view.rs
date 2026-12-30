//! The terminal viewer: the client its facet's recipe names, opened on this host's Tender
//! Binding of the publication the facet's endpoint names. Drops reconnect to the same facet after
//! a backoff, the one clock here, and a daemon or Tender that cannot be reached is reached again
//! after it; a Binding where nothing answers is looked at again after it too, or as soon as its
//! socket is bound afresh. The facet ending, seen through the tables' watches, stops it.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_client::DaemonEndpoint;
use flotilla_protocol::{commands::AttachMode, result_set::front_door};
use futures::{Stream, StreamExt, TryStreamExt};
use tender_types::{
    api::{BindingEntry, Event, EVENTS},
    paths::control_socket,
    Availability, BindingState, Publication, PublicationId, UnavailableReason,
};

use super::{
    http::{connect, get, Failure},
    select::{ended, unadopted, Facet, Refusal, Selection},
    socket_watch::SocketWatch,
    tables::Tables,
};

/// A client's exit status for "the session moved or the path to it broke": reconnect.
pub const RECONNECT_STATUS: i32 = 75;
const BACKOFF_CAP: Duration = Duration::from_secs(5);

/// A terminal viewer: opens the facets of one recipe, at the local endpoint Tender binds their
/// publication to.
#[async_trait(?Send)]
pub trait TerminalClient {
    /// The recipe whose facets it opens.
    fn recipe(&self) -> &str;
    /// Opens `facet` at `socket` in `mode`'s seat.
    async fn open(&self, socket: &std::path::Path, facet: &Facet, mode: AttachMode) -> Result<Box<dyn Seat>, String>;
}

/// One open client.
#[async_trait(?Send)]
pub trait Seat {
    /// How it ended: its exit status, none when a signal ended it or told this process to end.
    async fn ended(&mut self) -> Result<Option<i32>, String>;
    /// Ends it.
    async fn stop(&mut self);
}

/// What to view and how.
#[derive(Clone, Debug)]
pub struct Attach {
    pub reference: String,
    pub mode: AttachMode,
    /// When the facet ends, select again, waiting while nothing is selected.
    pub follow: bool,
    /// Wait while the session has yet to appear or start, as after creating it; one that has ended
    /// still refuses.
    pub wait: bool,
}

/// Where the tables are read and the Bindings held.
#[derive(Clone, Debug)]
pub struct Reach {
    pub daemon: DaemonEndpoint,
    /// This host's Tender's runtime directory.
    pub tender: PathBuf,
}

/// How viewing ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// The client ended on its own, with this status.
    Exited(Option<i32>),
    /// The facet ended, as this says.
    Facet(String),
}

/// What the viewer tells its person as it goes.
#[derive(Debug)]
pub enum Note<'a> {
    Selected(&'a Facet),
    Waiting(&'a Refusal),
    /// The facet's environment runs but its daemon has not taken it back, as this says; the facet
    /// opens once it has.
    Unadopted(&'a str),
    /// This host's Tender has had no Binding to open the facet by for a while, or nothing has
    /// answered there, as this says; the facet opens once it can.
    Unbound(&'a Facet, &'a str),
    Reconnecting(&'a Facet),
    Followed(&'a str),
    /// The daemon or Tender could not be reached, as this says; it is reached again.
    Lost(&'a str),
}

/// The facet `reference` selects in `reach`'s tables now, or why none.
pub async fn select_once(reach: &Reach, reference: &str) -> Result<Result<Facet, Refusal>, String> {
    let tables = Tables::open(reach.daemon.clone()).await?;
    Ok(Selection::new(reference)?.select(&tables))
}

/// Views the facet `attach` selects, through the client of its recipe among `clients`, until it
/// ends. The daemon or Tender restarting does not end it: each is reached again after the backoff,
/// while an open client keeps its seat.
pub async fn view(
    attach: &Attach,
    reach: &Reach,
    clients: &[&dyn TerminalClient],
    note: &mut dyn FnMut(Note<'_>),
) -> Result<Ended, String> {
    let notes = Notes(RefCell::new(note));
    let tender = Tender { runtime: reach.tender.clone() };
    let mut selection = Selection::new(&attach.reference)?;
    let mut tables = opened(&reach.daemon, &notes).await?;
    'select: loop {
        let mut facet = loop {
            match selection.select(&tables) {
                Ok(facet) => break facet,
                Err(refusal) if (attach.follow && refusal.may_resolve()) || (attach.wait && refusal.is_starting()) => {
                    notes.say(Note::Waiting(&refusal));
                    changed(&mut tables, &notes).await?;
                }
                Err(refusal) => return Err(refusal.to_string()),
            }
        };
        let Some(client) = clients.iter().find(|client| client.recipe() == facet.recipe) else {
            return Err(format!("{} is a {} facet, which no viewer here opens", facet.address, facet.recipe));
        };
        notes.say(Note::Selected(&facet));
        let mut retry = Retry::default();
        loop {
            let binding = facet.clone();
            let socket = tokio::select! {
                bound = tender.bound(&binding, &notes) => bound?,
                why = unopened_end(&mut tables, &mut facet, &notes) => match follows(attach, why?, &notes) {
                    Some(ended) => return Ok(ended),
                    None => continue 'select,
                },
            };
            let opened = tokio::time::Instant::now();
            let mut seat = client.open(&socket, &facet, attach.mode).await?;
            let status = tokio::select! {
                status = seat.ended() => status?,
                why = facet_end(&mut tables, &mut facet, &notes) => {
                    seat.stop().await;
                    match follows(attach, why?, &notes) {
                        Some(ended) => return Ok(ended),
                        None => continue 'select,
                    }
                }
            };
            // Let go before the wait: while it is held, so is a signal that tells this process to end.
            drop(seat);
            if status != Some(RECONNECT_STATUS) {
                return Ok(Ended::Exited(status));
            }
            notes.say(Note::Reconnecting(&facet));
            tokio::select! {
                () = tokio::time::sleep(retry.after(opened)) => {}
                why = facet_end(&mut tables, &mut facet, &notes) => match follows(attach, why?, &notes) {
                    Some(ended) => return Ok(ended),
                    None => continue 'select,
                },
            }
        }
    }
}

/// The tables at `daemon`, saying so once it has kept its person waiting for [`UNBOUND_GRACE`].
async fn opened(daemon: &DaemonEndpoint, notes: &Notes<'_, '_>) -> Result<Tables, Failure> {
    let mut opening = std::pin::pin!(Tables::open(daemon.clone()));
    tokio::select! {
        tables = &mut opening => return tables,
        () = tokio::time::sleep(UNBOUND_GRACE) => notes.say(Note::Lost(&format!("{daemon} has not answered yet"))),
    }
    opening.await
}

/// The person's notes, said one at a time from whichever wait is running.
struct Notes<'a, 'b>(RefCell<&'a mut (dyn FnMut(Note<'_>) + 'b)>);

impl Notes<'_, '_> {
    fn say(&self, note: Note<'_>) {
        (self.0.borrow_mut())(note);
    }
}

/// What the facet's end `why` does: ends viewing, or with `follow`, selects again.
fn follows(attach: &Attach, why: String, notes: &Notes<'_, '_>) -> Option<Ended> {
    if !attach.follow {
        return Some(Ended::Facet(why));
    }
    notes.say(Note::Followed(&why));
    None
}

/// The drops in a row of one connection, and the wait before reaching it again.
#[derive(Default)]
struct Retry {
    drops: u32,
}

impl Retry {
    /// The wait after the connection opened at `opened` dropped. One that lasted the longest wait
    /// was healthy, and the count starts again after it.
    fn after(&mut self, opened: tokio::time::Instant) -> Duration {
        if opened.elapsed() >= BACKOFF_CAP {
            self.drops = 0;
        }
        self.drops += 1;
        backoff(self.drops)
    }
}

/// The wait before reconnecting after the `drops`th drop in a row: doubling from a quarter
/// second, at most five.
fn backoff(drops: u32) -> Duration {
    (Duration::from_millis(250) * (1 << drops.saturating_sub(1).min(5))).min(BACKOFF_CAP)
}

/// Resolves once the tables change. A daemon that cannot be reached is reached again after the
/// backoff, and its tables read afresh are the change.
async fn changed(tables: &mut Tables, notes: &Notes<'_, '_>) -> Result<(), String> {
    let mut retry = Retry::default();
    let mut opened = tokio::time::Instant::now();
    let mut lost = match tables.changed().await {
        Ok(()) => return Ok(()),
        Err(Failure::Refused(why)) => return Err(why),
        Err(Failure::Unreachable(why)) => why,
    };
    loop {
        notes.say(Note::Lost(&lost));
        tokio::time::sleep(retry.after(opened)).await;
        opened = tokio::time::Instant::now();
        match Tables::open(tables.daemon().clone()).await {
            Ok(reopened) => {
                *tables = reopened;
                return Ok(());
            }
            Err(Failure::Refused(why)) => return Err(why),
            Err(Failure::Unreachable(why)) => lost = why,
        }
    }
}

/// Resolves, saying why, once `facet` is no longer open in the tables; an error once they cannot
/// be read. `facet` keeps what [`ended`] learns of it, for whichever wait follows this one.
async fn facet_end(tables: &mut Tables, facet: &mut Facet, notes: &Notes<'_, '_>) -> Result<String, String> {
    loop {
        if let Some(why) = ended(tables, facet) {
            return Ok(why);
        }
        changed(tables, notes).await?;
    }
}

/// [`facet_end`] for a facet with no client open yet, saying meanwhile why its environment is not
/// taken back, each time that changes.
async fn unopened_end(tables: &mut Tables, facet: &mut Facet, notes: &Notes<'_, '_>) -> Result<String, String> {
    let mut said = None;
    loop {
        if let Some(why) = ended(tables, facet) {
            return Ok(why);
        }
        let why = unadopted(tables, facet);
        if let Some(why) = why.as_ref().filter(|_| why != said) {
            notes.say(Note::Unadopted(why));
        }
        said = why;
        changed(tables, notes).await?;
    }
}

/// This host's Tender, through its control API.
struct Tender {
    runtime: PathBuf,
}

impl Tender {
    /// The local endpoint of this host's Binding of the publication `facet`'s endpoint names, once
    /// it is available: its `name` under its `scope`, or with no scope, under the scope of the
    /// instance whose front door serves its `host`. A Tender that cannot be reached is reached
    /// again after the backoff; one that has no Binding, or one where nothing answers, for a while is
    /// waited for, saying why.
    async fn bound(&self, facet: &Facet, notes: &Notes<'_, '_>) -> Result<PathBuf, String> {
        let mut retry = Retry::default();
        loop {
            let opened = tokio::time::Instant::now();
            match self.watch(facet, notes).await {
                Ok(endpoint) => return Ok(endpoint),
                Err(Failure::Refused(why)) => return Err(why),
                Err(Failure::Unreachable(why)) => {
                    notes.say(Note::Lost(&why));
                    tokio::time::sleep(retry.after(opened)).await;
                }
            }
        }
    }

    /// [`Tender::bound`], through one connection to Tender's change feed.
    async fn watch(&self, facet: &Facet, notes: &Notes<'_, '_>) -> Result<PathBuf, Failure> {
        // Opened as it is first read, so that a Tender that takes the connection and tells nothing is
        // one of the waits a person is told of.
        let events = futures::stream::once(async {
            let lines = get(connect(&control_socket(&self.runtime)).await?, "tender", EVENTS, "application/jsonl").await?;
            Ok::<_, Failure>(futures::stream::try_unfold(lines, |mut lines| async move {
                let line = lines.next().await.map_err(|error| Failure::Unreachable(format!("Tender's change feed: {error}")))?;
                let read = |line: Vec<u8>| serde_json::from_slice::<Event>(&line);
                let event = line.map(read).transpose().map_err(|error| Failure::Refused(format!("Tender's change feed: {error}")))?;
                Ok(event.map(|event| (event, lines)))
            }))
        })
        .try_flatten();
        binding_of(facet, events, answers, notes).await
    }
}

/// Whether what serves the terminal answers at `endpoint`, with anything: every publication a facet
/// names speaks HTTP. A connection alone does not tell, as what forwards a vessel's sockets takes
/// connections, and drops them, before it reaches the vessel.
async fn answers(endpoint: PathBuf) -> Result<(), String> {
    match get(connect(&endpoint).await?, "terminal", "/", "*/*").await {
        Ok(_) | Err(Failure::Refused(_)) => Ok(()),
        Err(Failure::Unreachable(why)) => Err(why),
    }
}

/// The local endpoint of the Binding `facet`'s endpoint names, once Tender's `events` tell it is
/// available and it `answers`: it may lead straight to a socket flotillad forwards from a vessel,
/// which goes with flotillad unknown to Tender. Once the reason for none has been the same for
/// [`UNBOUND_GRACE`], it is said.
async fn binding_of(
    facet: &Facet,
    events: impl Stream<Item = Result<Event, Failure>>,
    answers: impl AsyncFn(PathBuf) -> Result<(), String>,
    notes: &Notes<'_, '_>,
) -> Result<PathBuf, Failure> {
    let name = facet.field("name").ok_or_else(|| Failure::Refused(format!("{} names no publication", facet.address)))?;
    let mut awaited = Awaited::new(name, facet.field("scope"), facet.field("host"));
    let mut events = std::pin::pin!(events);
    let (mut unbound, mut since, mut said) = (awaited.unbound(), tokio::time::Instant::now(), false);
    // Why the last look at the endpoint found nothing.
    let silence = RefCell::new(None);
    loop {
        let endpoint = awaited.endpoint();
        let mut answered = std::pin::pin!(answered(endpoint.as_ref(), &answers, &silence));
        // The look goes on through whatever leaves the endpoint as it is.
        while awaited.endpoint() == endpoint {
            let now = awaited.unbound();
            if now != unbound {
                (unbound, since, said) = (now, tokio::time::Instant::now(), false);
            }
            let event = tokio::select! {
                biased;
                endpoint = &mut answered => return Ok(endpoint),
                () = tokio::time::sleep_until(since + UNBOUND_GRACE), if !said => {
                    let mut why = unbound.clone();
                    if let Some(silence) = silence.borrow().as_ref().filter(|_| endpoint.is_some()) {
                        why = format!("{why} ({silence})");
                    }
                    notes.say(Note::Unbound(facet, &why));
                    said = true;
                    continue;
                }
                event = events.next() => event,
            };
            let Some(event) = event.transpose()? else {
                return Err(Failure::Unreachable(format!("Tender stopped before {name} of {} was available", facet.address)));
            };
            awaited.receive(event);
        }
    }
}

/// `endpoint` once it `answers`, looked at again once its socket is bound and after the backoff;
/// never without one. A look that is taken and never answered is given up after a [`LOOK`].
/// `silence` keeps why the last look found nothing.
async fn answered(
    endpoint: Option<&PathBuf>,
    answers: &impl AsyncFn(PathBuf) -> Result<(), String>,
    silence: &RefCell<Option<String>>,
) -> PathBuf {
    let Some(endpoint) = endpoint else { return std::future::pending().await };
    silence.take();
    let mut socket = SocketWatch::new();
    let mut looks = 0;
    loop {
        socket.arm(endpoint);
        let look = tokio::time::timeout(LOOK, answers(endpoint.clone())).await;
        let Err(why) = look.unwrap_or_else(|_| Err(format!("no answer within {LOOK:?}"))) else { return endpoint.clone() };
        silence.replace(Some(why));
        looks += 1;
        tokio::select! {
            () = socket.bound() => {}
            () = tokio::time::sleep(backoff(looks)) => {}
        }
    }
}

/// How long one look at an endpoint may take: long for the slowest route, as only a look that is
/// taken and never answered lasts it.
const LOOK: Duration = Duration::from_secs(30);

/// How long a terminal may be without a Binding before the viewer says so: what publishing it, or
/// Tender starting again, ordinarily takes is waited for in silence.
const UNBOUND_GRACE: Duration = BACKOFF_CAP;

/// One publication, as this host's Tender tells of it: its Binding here, and whether this same
/// Tender publishes it.
struct Awaited<'a> {
    name: &'a str,
    /// The scope the endpoint names, if it does.
    scope: Option<&'a str>,
    /// The node id of the home running the terminal, whose front door is under the scope of the
    /// instance that publishes for it, whatever its fleet.
    host: Option<&'a str>,
    /// That instance's scope, once its front door is seen.
    instance: Option<String>,
    /// The Bindings of the name, by scope.
    bindings: BTreeMap<String, BindingEntry>,
    /// The scopes this host's own Tender publishes the name under.
    published_here: BTreeSet<String>,
    /// Whether the feed has told all there is.
    current: bool,
}

impl<'a> Awaited<'a> {
    fn new(name: &'a str, scope: Option<&'a str>, host: Option<&'a str>) -> Self {
        Self { name, scope, host, instance: None, bindings: BTreeMap::new(), published_here: BTreeSet::new(), current: false }
    }

    fn receive(&mut self, event: Event) {
        match event {
            Event::Binding { binding } => {
                self.see_front_door(&binding.publication);
                if binding.publication.name == self.name {
                    self.bindings.insert(binding.publication.scope.0.clone(), binding);
                }
            }
            Event::BindingRemoved { publication } if publication.name == self.name => {
                self.bindings.remove(&publication.scope.0);
            }
            Event::Publication { entry } => {
                let Publication { id, availability, .. } = entry.publication;
                self.see_front_door(&id);
                if id.name == self.name {
                    match availability {
                        Availability::Available => self.published_here.insert(id.scope.0),
                        _ => self.published_here.remove(&id.scope.0),
                    };
                }
            }
            Event::PublicationRemoved { id } if id.name == self.name => {
                self.published_here.remove(&id.scope.0);
            }
            Event::Current => self.current = true,
            _ => {}
        }
    }

    fn see_front_door(&mut self, id: &PublicationId) {
        let of_host = self.host.is_some_and(|host| front_door(&id.name).is_some_and(|(_, home)| home == host));
        if of_host && id.scope.owner().is_some() {
            self.instance = Some(id.scope.0.clone());
        }
    }

    fn scope(&self) -> Option<&str> {
        self.scope.or(self.instance.as_deref())
    }

    /// The Binding's local endpoint, while it is available.
    fn endpoint(&self) -> Option<PathBuf> {
        let binding = self.bindings.get(self.scope()?)?;
        matches!(binding.state, BindingState::Available { .. }).then(|| binding.local_endpoint.clone())
    }

    /// Why the terminal cannot be opened yet, as far as this host's Tender tells. At an available
    /// Binding, that nothing has answered there.
    fn unbound(&self) -> String {
        if !self.current {
            return "this host's Tender has not told what Bindings it has".to_owned();
        }
        let name = self.name;
        let theirs = "`flotilla host list` shows whether the terminal's host reports why";
        let Some(scope) = self.scope() else {
            return format!(
                "this host's Tender has no Binding of the front door of the terminal's host, which tells whose `{name}` to open; {theirs}"
            );
        };
        let Some(binding) = self.bindings.get(scope) else {
            return if self.published_here.contains(scope) {
                format!(
                    "this host's Tender publishes `{name}` of `{scope}`, but has no Binding of it itself; \
                     `flotilla host list` shows whether this host reports why"
                )
            } else {
                format!("this host's Tender has no Binding of `{name}` of `{scope}`; {theirs}")
            };
        };
        let state = match &binding.state {
            BindingState::Available { .. } => "is available, but nothing answers there, as while the flotillad that serves it restarts",
            BindingState::Revoked => "is revoked: it no longer admits this machine",
            BindingState::Unavailable { reason: UnavailableReason::PublisherUnavailable, .. } => "is unavailable: its publisher went away",
            BindingState::Unavailable { reason: UnavailableReason::Withdrawn, .. } => "is unavailable: its publisher withdrew it",
            BindingState::Unavailable { reason: UnavailableReason::RouteUnavailable, .. } => {
                "is unavailable: no route reaches the Tender that publishes it"
            }
        };
        format!("this host's Binding of `{name}` of `{scope}` {state}; {theirs}")
    }
}

/// The cleat client, run as a child that holds the terminal: the viewer of `cleat-session`
/// facets.
pub struct Cleat {
    program: String,
}

impl Cleat {
    /// The client at `program`.
    pub fn at(program: impl Into<String>) -> Self {
        Self { program: program.into() }
    }
}

impl Default for Cleat {
    fn default() -> Self {
        Self::at("cleat")
    }
}

#[async_trait(?Send)]
impl TerminalClient for Cleat {
    fn recipe(&self) -> &str {
        "cleat-session"
    }

    async fn open(&self, socket: &std::path::Path, facet: &Facet, mode: AttachMode) -> Result<Box<dyn Seat>, String> {
        let session = facet.field("session").ok_or_else(|| format!("{} names no cleat session", facet.address))?;
        let verb = if mode == AttachMode::Watch { "watch" } else { "attach" };
        let mut args = vec![verb.to_owned(), "--socket".to_owned(), socket.display().to_string(), "--no-create".to_owned()];
        args.extend(match mode {
            AttachMode::Strict => Some("--strict".to_owned()),
            AttachMode::Take => Some("--take".to_owned()),
            AttachMode::Shared | AttachMode::Watch => None,
        });
        args.push(session.to_owned());
        Ok(Box::new(crate::terminal::ChildSeat::spawn(&self.program, &args)?))
    }
}

#[async_trait(?Send)]
impl Seat for crate::terminal::ChildSeat {
    async fn ended(&mut self) -> Result<Option<i32>, String> {
        self.wait().await
    }

    async fn stop(&mut self) {
        crate::terminal::ChildSeat::stop(self).await;
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use serde_json::json;
    use tender_types::{Fingerprint, Label, Route};

    use super::{
        super::tables::{AGENTS, CONVOYS, TERMINALS},
        *,
    };

    /// The tables of a home whose terminal `t` runs, with no agent session's row yet: the columns
    /// selection reads, related as the daemon's schemas relate them.
    fn tables() -> Tables {
        let columns = |names: &[&str]| names.iter().map(|name| json!({"name": name, "type": "string"})).collect::<Vec<_>>();
        let mut tables = Tables::fed();
        let terminals = json!({
            "fields": columns(&["resource.home", "resource.name", "agent_session", "role", "state", "openable", "session"]),
            "primaryKey": ["resource.home", "resource.name"],
            "foreignKeys": [{
                "fields": ["resource.home", "agent_session"],
                "reference": {"resource": AGENTS, "fields": ["resource.home", "resource.name"]},
                "relation": "facet-of",
            }],
            "facets": [{
                "recipe": "cleat-session",
                "endpoint": {"session": "session", "host": "resource.home"},
                "state": "openable",
                "reachable": ["Realised"],
                "reason": "openable",
            }],
        });
        let agents = json!({
            "fields": columns(&["resource.home", "resource.name", "address"]),
            "primaryKey": ["resource.home", "resource.name"],
            "subject": {"kind": "agent_session", "field": "address"},
        });
        let convoys = json!({"fields": columns(&["metadata.name"]), "primaryKey": ["metadata.name"]});
        for (table, schema) in [(TERMINALS, terminals), (AGENTS, agents), (CONVOYS, convoys)] {
            tables.receive(table, json!({"type": "table", "schema": schema}));
        }
        terminal(&mut tables, "Realised");
        tables
    }

    fn terminal(tables: &mut Tables, state: &str) {
        let row = json!({
            "resource.home": "kiwi", "resource.name": "t", "agent_session": "s", "role": "coder",
            "state": state, "openable": state, "session": "cleat-7",
        });
        tables.receive(TERMINALS, json!({"type": "rows", "rows": [row]}));
    }

    /// Waits for `facet`'s end until the wait would block, then drops it, as [`view`] does when
    /// something else it waits for comes first.
    async fn end_now(tables: &mut Tables, facet: &mut Facet) -> Option<String> {
        let mut note = |_: Note<'_>| {};
        let notes = Notes(RefCell::new(&mut note));
        tokio::select! {
            biased;
            why = facet_end(tables, facet, &notes) => Some(why.expect("readable tables")),
            () = std::future::ready(()) => None,
        }
    }

    // A terminal's row can land before its agent session's, on another watch. A facet selected
    // between the two ends under the session's address, not the terminal's it was selected by. It
    // keeps that address should the session's row go first, though one wait saw the row and a
    // later one sees the end (#5171).
    #[tokio::test]
    async fn a_facet_selected_before_its_agent_session_lands_ends_under_the_sessions_address() {
        let session = "host:kiwi/convoy:c/role:coder/session:s";
        let mut tables = tables();
        let mut facet = Selection::new("coder").expect("a reference").select(&tables).expect("one facet");
        assert_eq!(facet.address, "host:kiwi/terminal:t");
        assert_eq!(end_now(&mut tables, &mut facet).await, None);

        let row = json!({"resource.home": "kiwi", "resource.name": "s", "address": session});
        tables.receive(AGENTS, json!({"type": "rows", "rows": [row]}));
        assert_eq!(end_now(&mut tables, &mut facet).await, None);

        tables.receive(AGENTS, json!({"type": "delete", "key": ["kiwi", "s"]}));
        terminal(&mut tables, "Lost");
        assert_eq!(end_now(&mut tables, &mut facet).await, Some(format!("{session} ended: Lost")));
    }

    fn binding(state: BindingState) -> Event {
        let publication = PublicationId::new("vessel/v", "cleat/default");
        let label = Label("cleat".into());
        Event::Binding {
            binding: BindingEntry {
                publication,
                label,
                display: String::new(),
                local_endpoint: "/here".into(),
                protection: None,
                unnamed: None,
                state,
            },
        }
    }

    fn available() -> Event {
        binding(BindingState::Available { route: Route { instance: Fingerprint("a".repeat(64)), via: None } })
    }

    fn unavailable(reason: UnavailableReason) -> Event {
        binding(BindingState::Unavailable { reason, route: None })
    }

    /// Waits for the Binding of `cleat/default` of `vessel/v` while Tender tells `events`, each
    /// after so many seconds, and something answers there from second `answers_at`: what was said, and
    /// at which second.
    async fn said_while(events: Vec<(u64, Event)>, answers_at: u64) -> Vec<(u64, String)> {
        said_as_looks_go(events, answers_at, futures::future::ready(Err("refused".to_owned()))).await
    }

    /// [`said_while`], where each look before second `answers_at` goes as `early` does.
    async fn said_as_looks_go(
        events: Vec<(u64, Event)>,
        answers_at: u64,
        early: impl Future<Output = Result<(), String>> + Clone,
    ) -> Vec<(u64, String)> {
        let mut facet = Selection::new("coder").expect("a reference").select(&tables()).expect("one facet");
        facet.endpoint = [("name", "cleat/default"), ("scope", "vessel/v")].map(|(field, value)| (field.to_owned(), json!(value))).into();
        let started = tokio::time::Instant::now();
        let mut said = Vec::new();
        let mut note = |note: Note<'_>| {
            if let Note::Unbound(_, why) = note {
                said.push((started.elapsed().as_secs(), why.to_owned()));
            }
        };
        let events = futures::stream::iter(events).then(|(after, event)| async move {
            tokio::time::sleep(Duration::from_secs(after)).await;
            Ok(event)
        });
        // Tender's feed stays open.
        let events = events.chain(futures::stream::pending());
        let answers = async |_| if started.elapsed().as_secs() < answers_at { early.clone().await } else { Ok(()) };
        let notes = Notes(RefCell::new(&mut note));
        let bound = binding_of(&facet, events, answers, &notes);
        let bound = tokio::time::timeout(Duration::from_secs(3600), bound).await.expect("the wait ends once something answers");
        assert_eq!(bound, Ok("/here".into()));
        said
    }

    // The ordinary wait for a Binding, as while a vessel's daemon is first published or Tender
    // starts again, is silent, and so is each short step of it (#5546).
    #[tokio::test(start_paused = true)]
    async fn a_short_wait_for_a_binding_says_nothing() {
        let steps = vec![
            (0, Event::Current),
            (4, unavailable(UnavailableReason::PublisherUnavailable)),
            (4, unavailable(UnavailableReason::RouteUnavailable)),
            (4, available()),
        ];
        assert_eq!(said_while(steps, 0).await, []);
    }

    // A longer wait says why once it has lasted, as this host's Tender tells it, and again only when
    // that changes (#5546).
    #[tokio::test(start_paused = true)]
    async fn a_long_wait_for_a_binding_says_why_each_time_that_changes() {
        let steps = vec![
            (0, Event::Current),
            (60, unavailable(UnavailableReason::RouteUnavailable)),
            (60, unavailable(UnavailableReason::RouteUnavailable)),
            (60, binding(BindingState::Revoked)),
            (60, available()),
        ];
        let said = said_while(steps, 0).await;
        let expected = [(5, "has no Binding"), (65, "no route reaches"), (185, "is revoked")];
        assert_eq!(said.len(), expected.len(), "{said:?}");
        for ((at, why), (second, telling)) in said.iter().zip(expected) {
            assert!(*at == second && why.contains(telling) && why.contains("`flotilla host list`"), "{at}: {why}");
        }
    }

    // An available Binding where nothing answers is waited for too: why is said once, whatever else
    // Tender tells meanwhile, and it opens once something answers.
    #[tokio::test(start_paused = true)]
    async fn a_binding_where_nothing_answers_is_waited_for_and_said_once() {
        let said = said_while(vec![(0, available()), (0, Event::Current), (8, available())], 60).await;
        let [(5, why)] = &said[..] else { panic!("{said:?}") };
        assert!(why.contains("nothing answers") && why.contains("(refused)"), "{why}");
    }

    // A look that is taken and never answered, as at a session daemon that hangs, is said too, and is
    // given up for another, which is answered.
    #[tokio::test(start_paused = true)]
    async fn a_look_never_answered_is_said_and_followed_by_another() {
        let said = said_as_looks_go(vec![(0, available()), (0, Event::Current)], 12, futures::future::pending()).await;
        assert!(matches!(&said[..], [(5, why)] if why.contains("nothing answers")), "{said:?}");
    }

    // A flotillad that takes the connection and never answers is said as an attach starts.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_daemon_that_never_answers_is_said() {
        let dir = tempfile::tempdir_in("/tmp").expect("a directory");
        let socket = dir.path().join("s");
        let _listening = tokio::net::UnixListener::bind(&socket).expect("the daemon's socket");
        let mut said = Vec::new();
        let mut note = |note: Note<'_>| said.push(format!("{note:?}"));
        let notes = Notes(RefCell::new(&mut note));
        let daemon = DaemonEndpoint::Local(socket);
        let opening = tokio::time::timeout(Duration::from_secs(60), opened(&daemon, &notes)).await;
        assert!(opening.is_err(), "nothing answered");
        assert!(matches!(&said[..], [why] if why.contains("has not answered yet")), "{said:?}");
    }

    // A Tender that takes the connection and tells nothing is said as well.
    #[tokio::test(start_paused = true)]
    async fn a_tender_that_tells_nothing_is_said() {
        let said = said_while(vec![(8, available())], 0).await;
        assert!(matches!(&said[..], [(5, why)] if why.contains("has not told")), "{said:?}");
    }

    // What takes a connection and drops it, as a forward does before it reaches its vessel, does not
    // answer; what refuses the request does.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_connection_dropped_unanswered_is_no_answer() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = tempfile::tempdir_in("/tmp").expect("a directory");
        let endpoint = dir.path().join("s");
        let listener = tokio::net::UnixListener::bind(&endpoint).expect("the forward");
        let serving = async {
            drop(listener.accept().await.expect("the first look"));
            let (mut stream, _) = listener.accept().await.expect("the second look");
            let _ = stream.read(&mut [0; 1024]).await.expect("its request");
            stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n").await.expect("a refusal");
            stream
        };
        let looking = async { (answers(endpoint.clone()).await, answers(endpoint.clone()).await) };
        let ((first, second), _stream) = tokio::join!(looking, serving);
        assert!(first.is_err() && second.is_ok(), "{first:?} {second:?}");
    }
}
