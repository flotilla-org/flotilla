//! The terminal viewer: the client its facet's recipe names, opened on this host's Tender
//! Binding of the publication the facet's endpoint names. Drops reconnect to the same facet after
//! a backoff, the one clock here; the facet ending, seen through the tables' watches, stops it.

use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use async_trait::async_trait;
use flotilla_protocol::{commands::AttachMode, result_set::front_door_publication_name};
use tender_types::{
    api::{Event, EVENTS},
    paths::control_socket,
    BindingState,
};

use super::{
    http::{connect, get, Daemon},
    select::{ended, Facet, Refusal, Selection},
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
    /// Before the first selection, wait while the session has yet to appear or start, as after
    /// creating it; one that has ended still refuses.
    pub wait: bool,
}

/// Where the tables are read and the Bindings held.
#[derive(Clone, Debug)]
pub struct Reach {
    pub daemon: Daemon,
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
    Reconnecting(&'a Facet),
    Followed(&'a str),
}

/// The facet `reference` selects in `reach`'s tables now, or why none.
pub async fn select_once(reach: &Reach, reference: &str) -> Result<Result<Facet, Refusal>, String> {
    let tables = Tables::open(reach.daemon.clone()).await?;
    Ok(Selection::new(reference)?.select(&tables))
}

/// Views the facet `attach` selects, through the client of its recipe among `clients`, until it
/// ends.
pub async fn view(
    attach: &Attach,
    reach: &Reach,
    clients: &[&dyn TerminalClient],
    note: &mut dyn FnMut(Note<'_>),
) -> Result<Ended, String> {
    let tender = Tender { runtime: reach.tender.clone() };
    let mut selection = Selection::new(&attach.reference)?;
    let mut tables = Tables::open(reach.daemon.clone()).await?;
    let mut selected = false;
    'select: loop {
        let facet = loop {
            match selection.select(&tables) {
                Ok(facet) => break facet,
                Err(refusal) if (attach.follow && refusal.may_resolve()) || (attach.wait && !selected && refusal.is_starting()) => {
                    note(Note::Waiting(&refusal));
                    tables.changed().await?;
                }
                Err(refusal) => return Err(refusal.to_string()),
            }
        };
        let Some(client) = clients.iter().find(|client| client.recipe() == facet.recipe) else {
            return Err(format!("{} is a {} facet, which no viewer here opens", facet.address, facet.recipe));
        };
        selected = true;
        note(Note::Selected(&facet));
        let mut drops = 0;
        loop {
            let socket = tokio::select! {
                bound = tender.bound(&facet) => bound?,
                why = facet_end(&mut tables, &facet) => match follows(attach, why?, note) {
                    Some(ended) => return Ok(ended),
                    None => continue 'select,
                },
            };
            let opened = tokio::time::Instant::now();
            let mut seat = client.open(&socket, &facet, attach.mode).await?;
            let status = tokio::select! {
                status = seat.ended() => status?,
                why = facet_end(&mut tables, &facet) => {
                    seat.stop().await;
                    match follows(attach, why?, note) {
                        Some(ended) => return Ok(ended),
                        None => continue 'select,
                    }
                }
            };
            if status != Some(RECONNECT_STATUS) {
                return Ok(Ended::Exited(status));
            }
            if opened.elapsed() >= BACKOFF_CAP {
                drops = 0;
            }
            drops += 1;
            note(Note::Reconnecting(&facet));
            tokio::select! {
                () = tokio::time::sleep(backoff(drops)) => {}
                why = facet_end(&mut tables, &facet) => match follows(attach, why?, note) {
                    Some(ended) => return Ok(ended),
                    None => continue 'select,
                },
            }
        }
    }
}

/// What the facet's end `why` does: ends viewing, or with `follow`, selects again.
fn follows(attach: &Attach, why: String, note: &mut dyn FnMut(Note<'_>)) -> Option<Ended> {
    if !attach.follow {
        return Some(Ended::Facet(why));
    }
    note(Note::Followed(&why));
    None
}

/// The wait before reconnecting after the `drops`th drop in a row: doubling from a quarter
/// second, at most five. A seat that lasted the longest wait was healthy, and the count starts
/// again after it.
fn backoff(drops: u32) -> Duration {
    (Duration::from_millis(250) * (1 << drops.saturating_sub(1).min(5))).min(BACKOFF_CAP)
}

/// Resolves, saying why, once `facet` is no longer open in the tables; an error once they cannot
/// be watched.
async fn facet_end(tables: &mut Tables, facet: &Facet) -> Result<String, String> {
    loop {
        tables.changed().await?;
        if let Some(why) = ended(tables, facet) {
            return Ok(why);
        }
    }
}

/// This host's Tender, through its control API.
struct Tender {
    runtime: PathBuf,
}

impl Tender {
    /// The local endpoint of this host's Binding of the publication `facet`'s endpoint names, once
    /// it is available: its `name` under its `scope`, or with no scope, under the scope of the
    /// instance whose front door serves its `host`.
    async fn bound(&self, facet: &Facet) -> Result<PathBuf, String> {
        let name = facet.field("name").ok_or_else(|| format!("{} names no publication", facet.address))?;
        let front_door = facet.field("host").map(front_door_publication_name);
        let mut instance = None;
        let mut available = BTreeMap::new();
        let mut lines = get(connect(&control_socket(&self.runtime)).await?, "tender", EVENTS, "application/jsonl").await?;
        while let Some(line) = lines.next().await? {
            match serde_json::from_slice(&line).map_err(|error| format!("Tender's change feed: {error}"))? {
                Event::Binding { binding } => {
                    let publication = &binding.publication;
                    if Some(&publication.name) == front_door.as_ref() && publication.scope.owner().is_some() {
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
        Err(format!("Tender stopped before {name} of {} was available", facet.address))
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
