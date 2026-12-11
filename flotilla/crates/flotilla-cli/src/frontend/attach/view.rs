//! The terminal viewer: a client of the facet's Cleat daemon over this host's Tender Binding of
//! its publication. Drops reconnect to the same facet after a backoff, the one clock here; the
//! facet ending, seen through the terminal_session table's watch, stops it.

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use flotilla_protocol::commands::AttachMode;
use tender_types::{
    api::{Event, EVENTS},
    paths::control_socket,
    BindingState, PublicationId,
};

use super::{
    select::{choose, ended, Facet, Refusal, Tables},
    stream::{get, get_from, Lines},
};

/// A client's exit status for "the session moved or the path to it broke": reconnect.
pub const RECONNECT_STATUS: i32 = 75;
const BACKOFF_CAP_MS: u64 = 5_000;

/// A terminal viewer: opens a session of a Cleat daemon reached at a socket. Seat modes are its
/// options, and it enforces none of them itself.
#[async_trait(?Send)]
pub trait TerminalClient {
    /// Its name, as a refusal names it.
    fn name(&self) -> &str;
    /// Whether it can take `mode`'s seat.
    fn supports(&self, mode: AttachMode) -> bool;
    /// Opens `session` of the daemon at `socket` in `mode`'s seat.
    async fn open(&self, socket: &Path, session: &str, mode: AttachMode) -> Result<Box<dyn Seat>, String>;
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
}

/// Where this host's daemon and Tender are.
#[derive(Clone, Debug)]
pub struct Reach {
    /// The daemon's main socket.
    pub daemon: PathBuf,
    /// Tender's runtime directory.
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

/// The seat `mode` takes, as a person names it.
pub fn seat_name(mode: AttachMode) -> &'static str {
    match mode {
        AttachMode::Shared => "shared",
        AttachMode::Watch => "watch",
        AttachMode::Strict => "strict",
        AttachMode::Take => "take",
    }
}

/// Views the facet `attach` selects through `client` until it ends.
pub async fn view(attach: &Attach, reach: &Reach, client: &dyn TerminalClient, note: &mut dyn FnMut(Note<'_>)) -> Result<Ended, String> {
    if !client.supports(attach.mode) {
        return Err(format!("the {} viewer has no {} seat", client.name(), seat_name(attach.mode)));
    }
    let tender = Tender { runtime: reach.tender.clone() };
    let mut watch = TerminalWatch::open(&reach.daemon).await?;
    'select: loop {
        let facet = loop {
            match choose(&Tables::read(&reach.daemon).await?.candidates(), &attach.reference) {
                Ok(facet) => break facet,
                Err(refusal) if attach.follow && refusal.may_resolve() => {
                    note(Note::Waiting(&refusal));
                    watch.reopened(&reach.daemon).await?;
                    watch.changed().await;
                }
                Err(refusal) => return Err(refusal.to_string()),
            }
        };
        note(Note::Selected(&facet));
        let mut drops = 0;
        loop {
            let socket = tokio::select! {
                bound = tender.bound(&facet) => bound?,
                why = facet_end(&mut watch, &reach.daemon, &facet) => {
                    if !attach.follow {
                        return Ok(Ended::Facet(why?));
                    }
                    note(Note::Followed(&why?));
                    continue 'select;
                }
            };
            let mut seat = client.open(&socket, &facet.session, attach.mode).await?;
            tokio::select! {
                status = seat.ended() => match status? {
                    Some(RECONNECT_STATUS) => {
                        drops += 1;
                        note(Note::Reconnecting(&facet));
                        tokio::time::sleep(backoff(drops)).await;
                        let _ = watch.reopened(&reach.daemon).await;
                    }
                    other => return Ok(Ended::Exited(other)),
                },
                why = facet_end(&mut watch, &reach.daemon, &facet) => {
                    seat.stop().await;
                    if !attach.follow {
                        return Ok(Ended::Facet(why?));
                    }
                    note(Note::Followed(&why?));
                    continue 'select;
                }
            }
        }
    }
}

/// The wait before reconnecting after the `drops`th drop in a row: doubling from a quarter
/// second, at most five.
fn backoff(drops: u32) -> std::time::Duration {
    std::time::Duration::from_millis((250u64 << drops.saturating_sub(1).min(5)).min(BACKOFF_CAP_MS))
}

/// Resolves, saying why, once `facet` is no longer open in the tables.
async fn facet_end(watch: &mut TerminalWatch, daemon: &Path, facet: &Facet) -> Result<String, String> {
    loop {
        if !watch.changed().await {
            return std::future::pending().await;
        }
        if let Some(why) = ended(&Tables::read(daemon).await?.candidates(), facet) {
            return Ok(why);
        }
    }
}

/// The terminal_session table's watch, a wake signal for each change to it. While the daemon is
/// away it signals nothing; a reconnect opens it again.
struct TerminalWatch {
    lines: Option<Lines>,
    synced: bool,
}

impl TerminalWatch {
    async fn open(daemon: &Path) -> Result<Self, String> {
        let mut watch = Self { lines: None, synced: false };
        watch.reopened(daemon).await?;
        Ok(watch)
    }

    /// Opens the watch again if it ended.
    async fn reopened(&mut self, daemon: &Path) -> Result<(), String> {
        if self.lines.is_none() {
            let response = get(daemon, "/tables/terminal_session/rows?limit=10000&watch=true").await?;
            self.lines = Some(Lines::new(response));
            self.synced = false;
        }
        Ok(())
    }

    /// Resolves true at the next change after the watch's first rows, false once it has ended.
    async fn changed(&mut self) -> bool {
        while let Some(lines) = self.lines.as_mut() {
            match lines.next().await {
                Ok(Some(line)) => {
                    if self.synced {
                        return true;
                    }
                    self.synced = is_synced(&line);
                }
                Ok(None) | Err(_) => self.lines = None,
            }
        }
        false
    }
}

fn is_synced(line: &[u8]) -> bool {
    matches!(binnacle_described::decode_json_line(line), Ok(binnacle_described::Message::Synced { .. }))
}

/// This host's Tender, through its control API.
struct Tender {
    runtime: PathBuf,
}

impl Tender {
    /// The local endpoint of this host's Binding of `facet`'s publication, once it is available.
    async fn bound(&self, facet: &Facet) -> Result<PathBuf, String> {
        let response = get_from(&control_socket(&self.runtime), "tender", EVENTS, "application/jsonl").await?;
        let mut lines = Lines::new(response);
        while let Some(line) = lines.next().await? {
            let event: Event = serde_json::from_slice(&line).map_err(|error| format!("Tender's change feed: {error}"))?;
            if let Event::Binding { binding } = event {
                if publishes(facet, &binding.publication) && matches!(binding.state, BindingState::Available { .. }) {
                    return Ok(binding.local_endpoint);
                }
            }
        }
        Err(format!("Tender stopped before {} of {} was available", facet.publication, facet.address))
    }
}

/// Whether `publication` is `facet`'s Cleat daemon's: the vessel's scope and name, or for a
/// session in no vessel, its name under some instance's own scope.
fn publishes(facet: &Facet, publication: &PublicationId) -> bool {
    publication.name == facet.publication
        && match &facet.scope {
            Some(scope) => publication.scope.0 == *scope,
            None => publication.scope.owner().is_some(),
        }
}

/// The cleat client, run as a child that holds the terminal.
pub struct Cleat;

#[async_trait(?Send)]
impl TerminalClient for Cleat {
    fn name(&self) -> &str {
        "cleat"
    }

    fn supports(&self, _mode: AttachMode) -> bool {
        true
    }

    async fn open(&self, socket: &Path, session: &str, mode: AttachMode) -> Result<Box<dyn Seat>, String> {
        let verb = if mode == AttachMode::Watch { "watch" } else { "attach" };
        let mut args = vec![verb.to_owned(), "--socket".to_owned(), socket.display().to_string(), "--no-create".to_owned()];
        args.extend(match mode {
            AttachMode::Strict => Some("--strict".to_owned()),
            AttachMode::Take => Some("--take".to_owned()),
            AttachMode::Shared | AttachMode::Watch => None,
        });
        args.push(session.to_owned());
        Ok(Box::new(crate::terminal::ChildSeat::spawn("cleat", &args)?))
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
