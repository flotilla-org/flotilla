//! The terminal viewer: the client its facet's recipe names, opened on this host's Tender
//! Binding of the publication the facet's endpoint names. Drops reconnect to the same facet after
//! a backoff, the one clock here, and a daemon or Tender that cannot be reached is reached again
//! after it; the facet ending, seen through the tables' watches, stops it.

use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, time::Duration};

use async_trait::async_trait;
use flotilla_client::DaemonEndpoint;
use flotilla_protocol::{commands::AttachMode, result_set::front_door};
use tender_types::{
    api::{Event, EVENTS},
    paths::control_socket,
    BindingState,
};

use super::{
    http::{connect, get, Failure},
    select::{ended, unadopted, Facet, Refusal, Selection},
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
    /// How it ended: its exit status, none when a termination request ended it.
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
    let mut tables = Tables::open(reach.daemon.clone()).await?;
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
    /// again after the backoff.
    async fn bound(&self, facet: &Facet, notes: &Notes<'_, '_>) -> Result<PathBuf, String> {
        let mut retry = Retry::default();
        loop {
            let opened = tokio::time::Instant::now();
            match self.watch(facet).await {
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
    async fn watch(&self, facet: &Facet) -> Result<PathBuf, Failure> {
        let refused = |why: String| Failure::Refused(why);
        let name = facet.field("name").ok_or_else(|| refused(format!("{} names no publication", facet.address)))?;
        // The host's front door, of whichever fleet: a home's node id names one machine's daemon.
        let host = facet.field("host");
        let mut instance = None;
        let mut available = BTreeMap::new();
        let mut lines = get(connect(&control_socket(&self.runtime)).await?, "tender", EVENTS, "application/jsonl").await?;
        while let Some(line) = lines.next().await.map_err(|error| Failure::Unreachable(format!("Tender's change feed: {error}")))? {
            match serde_json::from_slice(&line).map_err(|error| refused(format!("Tender's change feed: {error}")))? {
                Event::Binding { binding } => {
                    let publication = &binding.publication;
                    if host.is_some_and(|host| front_door(&publication.name).is_some_and(|(_, home)| home == host))
                        && publication.scope.owner().is_some()
                    {
                        instance = Some(publication.scope.0.clone());
                    }
                    if publication.name == name {
                        match binding.state {
                            BindingState::Available { .. } => available.insert(publication.scope.0.clone(), binding.local_endpoint.clone()),
                            _ => available.remove(&publication.scope.0),
                        };
                    }
                }
                Event::BindingRemoved { publication } if publication.name == name => {
                    available.remove(&publication.scope.0);
                }
                _ => {}
            }
            let scope = facet.field("scope").map(str::to_owned).or_else(|| instance.clone());
            if let Some(endpoint) = scope.and_then(|scope| available.get(&scope)) {
                return Ok(endpoint.clone());
            }
        }
        Err(Failure::Unreachable(format!("Tender stopped before {name} of {} was available", facet.address)))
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
        self.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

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
}
