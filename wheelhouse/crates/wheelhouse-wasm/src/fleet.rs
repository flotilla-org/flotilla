//! A flotillad's tables for a page: the sidebar's facts, the inbox and the
//! rows of one table, all on one connection. The page carries the bytes and
//! gives the time; everything else about reading is here.
use std::time::Duration;

use binnacle_described::{address_kind, Event, HostRequest, Message, Scope, Verbs};
use binnacle_format::Timestamp;
use binnacle_wasm::{WebDescribed, WebGrid};
use serde::Serialize;
use tsify::Tsify;
use wasm_bindgen::JsValue;
use wheelhouse_core::Sidebar;
use wheelhouse_tables::{inbox, Ask, Came, Provider, Random, Slot, Standing as Admission, Subject, Ticket};

use crate::hub::{Hub, Reader};
use crate::inbox::{Inbox, InboxView};

/// The Content Provider the sidebar's facts come from.
pub const PROVIDER: &str = "flotilla";
/// The namespace every table is read in.
const NAMESPACE: &str = "flotilla";

const SIDEBAR: Reader = 0;
const INBOX: Reader = 1;
const ROWS: Reader = 2;
/// What asks why the surface won't open, in slot 0.
const WHY: Reader = 3;
/// The statuses by which flotillad says it doesn't know who asks.
const UNKNOWN: [u16; 2] = [401, 403];

/// The slots of the rows' reader, and the first of its verbs' runs.
const WATCH: Slot = 0;
const VERBS: [(Slot, &str); 2] = [(1, "verbs"), (2, "verbs_params")];
const FIRST_RUN: Slot = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Reading {
    /// Nothing has come yet.
    Connecting,
    Live,
    /// What the page shows is as it was when the connection was lost.
    Old,
    /// flotillad doesn't know the browser: it needs a login link.
    SignedOut,
}

/// How the page's reading stands, and what to say about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
pub struct Standing {
    pub reading: Reading,
    pub says: String,
}

/// What serves the rows of the table the page shows.
struct Rows {
    verbs: Verbs,
    /// The source has them.
    given: bool,
    next_run: Slot,
    /// Why flotillad won't serve them.
    failed: String,
}

pub struct Fleet {
    pub hub: Hub,
    provider: Provider,
    /// Once flotillad has said who is reading.
    inbox: Option<Inbox>,
    rows: Option<Rows>,
    utc_offset: i32,
    random: Random,
    /// Everything has come, once.
    read: bool,
    /// The try to open the surface that was last asked about, and whether
    /// flotillad then knew the browser.
    asked: u32,
    unknown: bool,
    /// What the page was last told, so that it is told only of changes.
    said: Option<Standing>,
    listed: Vec<String>,
}

impl Fleet {
    /// Dates are drawn `utc_offset` seconds east of UTC; `random` names the
    /// runs of verbs, and `seed` spreads the waits.
    pub fn new(utc_offset: i32, random: Random, seed: u64) -> Fleet {
        Fleet {
            hub: Hub::new(seed),
            provider: Provider::new(random),
            inbox: None,
            rows: None,
            utc_offset,
            random,
            read: false,
            asked: 0,
            unknown: false,
            said: None,
            listed: Vec::new(),
        }
    }

    /// Takes in what came and does what is due: `sidebar` gets the facts, and
    /// how the verbs run from it ended.
    pub fn pump(&mut self, sidebar: &mut Sidebar, now: Duration) -> Result<(), String> {
        self.hub.tick(now);
        self.ask_why(now);
        self.hub.give(SIDEBAR, &mut self.provider, now);
        let patches = self.provider.poll();
        self.hub.send(SIDEBAR, &mut self.provider, now);
        let ms = now.as_millis() as u64;
        if !patches.is_empty() {
            sidebar.apply(ms, PROVIDER, patches)?;
        }
        sidebar.tick(ms);
        let connected = self.provider.connected();
        self.read |= connected;
        sidebar.set_provider_stale(PROVIDER, !connected);
        for answer in self.provider.answers() {
            sidebar.complete(answer.ticket.request, answer.outcome.map(|_| None));
        }
        Ok(())
    }

    /// A browser doesn't say why a WebSocket was refused, so each refusal is
    /// asked about with a read, which does: a session ends with flotillad's
    /// process, or by itself.
    fn ask_why(&mut self, now: Duration) {
        let attempts = self.hub.surface.attempts();
        if self.hub.surface.is_open() {
            if self.asked > 0 {
                self.hub.ask(WHY, 0, Ask::Close, now);
            }
            (self.asked, self.unknown) = (0, false);
        } else if attempts > self.asked {
            self.asked = attempts;
            self.hub.ask(WHY, 0, Ask::Read("/".to_owned(), Duration::ZERO), now);
        }
        for (_, came) in self.hub.take(WHY) {
            self.unknown = matches!(came, Came::Refused(refused) if UNKNOWN.contains(&refused.status));
        }
    }

    /// The inbox at `now`, at `date`, where it reads otherwise than it did.
    pub fn inbox(&mut self, now: Duration, date: Timestamp) -> Option<InboxView> {
        if self.inbox.is_none() {
            let link = self.provider.link(&inbox::link(""))?;
            self.inbox = Some(Inbox::open(&link, self.utc_offset, self.random));
        }
        let inbox = self.inbox.as_mut()?;
        if self.hub.give(INBOX, &mut inbox.table, now) {
            inbox.touch();
        }
        let view = inbox.frame(now, date);
        self.hub.send(INBOX, &mut inbox.table, now);
        view
    }

    /// The inbox, for the user to act on; each act goes with the next frame.
    pub fn inbox_mut(&mut self) -> Option<&mut Inbox> {
        self.inbox.as_mut()
    }

    /// The page shows another table: nothing more of the last one's comes.
    pub fn open_rows(&mut self, now: Duration) {
        if let Some(rows) = self.rows.take() {
            for slot in [WATCH].into_iter().chain(VERBS.map(|(slot, _)| slot)).chain(FIRST_RUN..rows.next_run) {
                self.hub.ask(ROWS, slot, Ask::Close, now);
            }
        }
        let verbs = Verbs::new(Scope::new(NAMESPACE));
        self.rows = Some(Rows { verbs, given: false, next_run: FIRST_RUN, failed: String::new() });
    }

    /// Sends what the rows' source asks for and gives it, and the `grid`
    /// drawing it, what came: what [`WebDescribed::take`] did, or `undefined` where
    /// nothing has.
    pub fn exchange(&mut self, table: &mut WebDescribed, grid: &mut WebGrid, now: Duration) -> JsValue {
        let Some(rows) = &mut self.rows else { return JsValue::UNDEFINED };
        if !rows.given {
            table.source_mut().set_verbs(rows.verbs.clone());
            rows.given = true;
        }
        rows.send(&mut self.hub, table, now);
        let mut messages = Vec::new();
        let mut verbs_came = false;
        let came = self.hub.take(ROWS);
        if came.is_empty() {
            return JsValue::UNDEFINED;
        }
        for (slot, came) in came {
            let Came::Event(event) = came else { continue };
            let source = table.source_mut();
            match (slot, event) {
                (WATCH, Event::Message(message)) => {
                    rows.failed.clear();
                    messages.push(message);
                }
                (WATCH, Event::Failed { body, .. }) => rows.failed = String::from_utf8_lossy(&body).into_owned(),
                (WATCH, Event::Unserved(why)) => rows.failed = why.to_string(),
                (_, Event::Answered { invocation, status, body }) => source.verb_answered(grid.grid_mut(), &invocation, status, &body),
                (_, Event::Lost { invocation, .. }) => source.verb_lost(grid.grid_mut(), &invocation),
                (slot, Event::Message(message)) => {
                    if let Some((_, name)) = VERBS.iter().find(|(of, _)| *of == slot) {
                        rows.verbs.receive(name, message);
                        verbs_came = true;
                    }
                }
                _ => {}
            }
        }
        let described = messages.iter().any(|message| matches!(message, Message::Table(_)));
        let took = table.take(messages);
        if (described || verbs_came) && table.source_mut().status().described {
            table.source_mut().declare_actions(grid.grid_mut());
        }
        rows.send(&mut self.hub, table, now);
        took
    }

    /// Runs the fleet's `verb` on the subject the sidebar's `request` is for.
    pub fn run(&mut self, request: u64, verb: &str, subject: Subject, reason: &str) {
        self.provider.run(Ticket { window: 0, request }, verb, subject, reason);
    }

    /// The tables flotillad lists, where they are not those last given.
    pub fn tables(&mut self) -> Option<&[String]> {
        let listing = self.provider.listing()?;
        if listing.tables().eq(self.listed.iter().map(String::as_str)) {
            return None;
        }
        self.listed.clear();
        self.listed.extend(listing.tables().map(String::from));
        Some(&self.listed)
    }

    /// The table that holds the subject at `address`.
    pub fn table_of(&self, address: &str) -> Option<String> {
        let kind = address_kind(address)?;
        let listed = self.provider.listing()?.kinds.iter().find(|listed| listed.kind.eq_ignore_ascii_case(kind))?;
        listed.root.clone()
    }

    /// How the reading stands, where that is not as last given.
    pub fn restanding(&mut self) -> Option<&Standing> {
        let standing = self.standing();
        if self.said.as_ref() == Some(&standing) {
            return None;
        }
        self.said = Some(standing);
        self.said.as_ref()
    }

    pub fn standing(&self) -> Standing {
        let (admission, says) = self.provider.standing();
        let failed = self.rows.as_ref().map(|rows| &rows.failed).filter(|failed| !failed.is_empty());
        let (reading, says) = match (admission, self.hub.surface.attempts()) {
            _ if self.unknown => (Reading::SignedOut, String::new()),
            (Admission::NotAdmitted, _) => (Reading::SignedOut, says.unwrap_or_default()),
            (_, attempts) if attempts > 0 && !self.hub.surface.is_open() => {
                let reading = if self.read { Reading::Old } else { Reading::Connecting };
                (reading, format!("Reconnecting to flotillad (attempt {attempts})"))
            }
            _ if !self.provider.connected() && says.is_none() => {
                let (reading, says) = if self.read { (Reading::Old, "Catching up") } else { (Reading::Connecting, "Connecting") };
                (reading, says.to_owned())
            }
            _ => (Reading::Live, failed.cloned().or(says).unwrap_or_default()),
        };
        Standing { reading, says }
    }
}

impl Rows {
    fn send(&mut self, hub: &mut Hub, table: &mut WebDescribed, now: Duration) {
        while let Some(request) = table.source_mut().poll_request() {
            match request {
                HostRequest::OpenWatch(_) => hub.ask(ROWS, WATCH, Ask::Watch(request), now),
                _ => {
                    hub.ask(ROWS, self.next_run, Ask::Invoke(request), now);
                    self.next_run += 1;
                }
            }
        }
        while let Some(request) = self.verbs.poll_request() {
            let HostRequest::OpenWatch(watch) = &request else { continue };
            if let Some(&(slot, _)) = VERBS.iter().find(|(_, table)| *table == watch.table) {
                hub.ask(ROWS, slot, Ask::Watch(request), now);
            }
        }
    }
}
