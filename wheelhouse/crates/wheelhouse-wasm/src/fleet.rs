//! A flotillad's tables for a page: the sidebar's facts, the inbox, the rows
//! of one table and the crew of one conversation, all on one connection. The
//! page carries the bytes and gives the time; everything else about reading
//! is here.
use std::collections::BTreeMap;
use std::time::Duration;

use binnacle_core::Grid;
use binnacle_described::{address_kind, DescribedSource, Message};
use binnacle_format::Timestamp;
use binnacle_layout::{JsonId, Layout};
use serde::Serialize;
use tsify::Tsify;
use wheelhouse_core::sidebar::Workspace;
use wheelhouse_core::state::KEY_DISPLAY_LABEL;
use wheelhouse_core::{EntityRef, MetadataPatch, MetadataTarget, MetadataValue, MetadataValueUpdate, Sidebar, WorkspaceId};
use wheelhouse_tables::{inbox, row_at, Ask, Came, Fed, Feed, Provider, Random, Replies, Standing as Admission, Subject, Ticket};

use crate::conversation::{Conversation, ConversationView, Follow, Unread};
use crate::hub::{Hub, Reader};
use crate::inbox::{Inbox, InboxView};
use crate::message::{self, MessageView};

/// The Content Provider the sidebar's facts come from.
pub const PROVIDER: &str = "flotilla";
/// The page shows one thing at a time, so it is one workspace.
const WORKSPACE: WorkspaceId = WorkspaceId::from_bytes([1; 16]);
/// The namespace every table is read in.
pub const NAMESPACE: &str = "flotilla";

const SIDEBAR: Reader = 0;
const INBOX: Reader = 1;
const ROWS: Reader = 2;
/// What asks why the surface won't open, in slot 0.
const WHY: Reader = 3;
const REPLIES: Reader = 4;
/// The first of the messages opened, each of which reads for itself.
const MESSAGES: Reader = 5;
/// The statuses by which flotillad says it doesn't know who asks.
const UNKNOWN: [u16; 2] = [401, 403];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Reading {
    /// Nothing has come yet.
    Connecting,
    Live,
    /// The page follows the fleet, but not all of the table it shows.
    Behind,
    /// What the page shows is as it was when the fleet was last followed.
    Old,
    /// flotillad doesn't know the browser: it needs a login link.
    SignedOut,
}

/// How the page's reading stands, and what to say about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Tsify)]
pub struct Standing {
    pub reading: Reading,
    pub says: String,
    /// Only a retry ([`Fleet::retry`]) gets further.
    pub retry: bool,
}

/// The rows of the table the page shows.
#[derive(Default)]
struct Rows {
    /// What feeds their source, once the page has given it.
    feed: Option<Feed>,
    /// Their columns came, and what they offer is yet to be said.
    described: bool,
    laid_out: bool,
    /// They may be older than flotillad's.
    behind: bool,
    /// What to say about them, if anything.
    says: Option<String>,
}

/// What a cell's text leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Tsify)]
#[serde(rename_all = "kebab-case")]
pub enum Leads {
    Page,
    /// To a subject some table lists.
    Subject,
}

pub struct Fleet {
    pub hub: Hub,
    provider: Provider,
    /// Once flotillad has said who is reading.
    inbox: Option<Inbox>,
    rows: Option<Rows>,
    /// The subject the page shows, and the one the sidebar has as open.
    shown: Option<EntityRef>,
    marked: Option<EntityRef>,
    /// The message the page shows, last, and those it left with an act on its
    /// way.
    messages: Vec<message::Message>,
    /// The page shows the last of them.
    reading: bool,
    conversation: Option<Conversation>,
    /// The view of it last given.
    conversed: Option<ConversationView>,
    /// What `conversation` reads may have changed.
    stale: bool,
    /// The provider was, at the last pump.
    settled: bool,
    /// The conversation streams asked for in all.
    streams: u64,
    /// The reads of crews nothing lists, in all.
    reads: u64,
    replies: Replies,
    seed: u64,
    utc_offset: i32,
    random: Random,
    /// Everything has come, once.
    read: bool,
    /// The try to open the surface that was last asked about, and whether
    /// flotillad then knew the browser.
    asked: u32,
    unknown: bool,
    open: bool,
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
            shown: None,
            marked: None,
            messages: Vec::new(),
            reading: false,
            conversation: None,
            conversed: None,
            stale: false,
            settled: false,
            streams: 0,
            reads: 0,
            replies: Replies::new(NAMESPACE, random),
            seed,
            utc_offset,
            random,
            read: false,
            asked: 0,
            unknown: false,
            open: false,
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
        let settled = self.provider.settled();
        self.stale |= !patches.is_empty() || std::mem::replace(&mut self.settled, settled) != settled;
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
        self.mark(sidebar, ms)
    }

    /// The page shows the subject at `address`, or none.
    pub fn show(&mut self, address: Option<&str>) {
        self.shown = address.and_then(|address| Some(EntityRef::new(PROVIDER, address_kind(address)?, address)));
    }

    /// Has the sidebar show what the page shows as open, by its own rules for
    /// an open workspace. One no table has listed yet waits, or it would have
    /// a row of its own at the top until its parents came.
    fn mark(&mut self, sidebar: &mut Sidebar, ms: u64) -> Result<(), String> {
        if self.marked == self.shown {
            return Ok(());
        }
        let named = self.shown.as_ref().and_then(|shown| Some((shown, sidebar.subject_text(shown, KEY_DISPLAY_LABEL)?)));
        let Some((shown, name)) = named else {
            if self.marked.take().is_some() {
                sidebar.observe(Vec::new(), Vec::new());
            }
            return Ok(());
        };
        let set = [("entity.kind", &shown.kind), ("entity.id", &shown.id)];
        let text =
            |value: &str| MetadataValueUpdate { value: MetadataValue::Text(value.into()), ttl_ms: None, precedence: None, ordinal: None };
        let set: BTreeMap<_, _> = set.into_iter().map(|(key, value)| (key.to_owned(), text(value))).collect();
        let subject = MetadataPatch { target: MetadataTarget::Tab(WORKSPACE), source_id: "page".to_owned(), set, unset: Vec::new() };
        // The last subject's workspace closes first, and takes its row.
        sidebar.observe(Vec::new(), Vec::new());
        sidebar.observe(vec![Workspace { id: WORKSPACE, position: 0, name, selected: true }], Vec::new());
        // From the tables' provider, whose entity it names.
        sidebar.apply(ms, PROVIDER, [subject])?;
        self.marked.clone_from(&self.shown);
        Ok(())
    }

    /// A browser doesn't say why a WebSocket was refused, so each refusal is
    /// asked about with a read, which does: a session ends with flotillad's
    /// process, or by itself.
    fn ask_why(&mut self, now: Duration) {
        let attempts = self.hub.surface.attempts();
        let open = self.hub.surface.is_open();
        if open && !std::mem::replace(&mut self.open, open) {
            self.hub.calls.hasten(now);
            if let Some(conversation) = &mut self.conversation {
                conversation.retry(now);
            }
        }
        self.open = open;
        if open {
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

    /// The inbox, for the user to act on.
    pub fn inbox_mut(&mut self) -> Option<&mut Inbox> {
        self.inbox.as_mut()
    }

    /// The page shows the message at `address`, and with it the conversation it
    /// belongs to once its row says whose that is.
    pub fn read(&mut self, address: &str, now: Duration) {
        self.converse(None, now);
        let message = match self.messages.iter().position(|message| message.address == address) {
            Some(at) => {
                let mut message = self.messages.remove(at);
                message.forget();
                message
            }
            None => {
                let free = (MESSAGES..Reader::MAX).find(|reader| self.messages.iter().all(|message| message.reader != *reader));
                message::Message::new(address, free.unwrap_or(Reader::MAX))
            }
        };
        self.messages.push(message);
        self.reading = true;
    }

    /// The message shown at `now`, at `date`, where it reads otherwise than it
    /// did.
    pub fn message(&mut self, now: Duration, date: Timestamp) -> Option<MessageView> {
        let last = self.messages.len().wrapping_sub(1);
        let mut shown = None;
        for (at, message) in self.messages.iter_mut().enumerate() {
            if message.table().is_none() {
                if let Some(link) = self.provider.link(&inbox::message_link(&message.address)) {
                    message.open(&link, self.utc_offset, self.random);
                }
            }
            let reader = message.reader;
            if message.table().is_some_and(|table| self.hub.give(reader, table, now)) {
                message.touch();
            }
            let open = self.reading && at == last;
            let view = message.frame(now, date, open);
            if let Some(table) = message.table() {
                self.hub.send(reader, table, now);
            }
            if open {
                shown = view;
            }
        }
        self.drop_messages(now);
        if self.reading && self.conversation.is_none() {
            if let Some((address, role)) = self.messages.last().and_then(message::Message::asker) {
                self.show(Some(&address));
                self.conversation = Some(Conversation::open(&address, self.streams, self.seed).of(role));
                (self.conversed, self.stale) = (None, true);
            }
        }
        shown
    }

    /// Lets go of the messages the page has left, but for those with an act on
    /// its way, or that failed unseen.
    fn drop_messages(&mut self, now: Duration) {
        let kept = usize::from(self.reading);
        let mut at = 0;
        while at + kept < self.messages.len() {
            if self.messages[at].busy() {
                at += 1;
                continue;
            }
            let mut message = self.messages.remove(at);
            for slot in message.table().map(|table| table.slots()).unwrap_or_default() {
                self.hub.ask(message.reader, slot, Ask::Close, now);
            }
        }
    }

    /// Runs act `act` of the message shown, with a text for each of its fields.
    pub fn act(&mut self, act: usize, given: &[String]) -> Result<(), String> {
        self.messages.last_mut().filter(|_| self.reading).ok_or("no message is open")?.run(act, given)
    }

    /// The page shows the conversation of the convoy or session at `address`,
    /// or none, and no message.
    pub fn converse(&mut self, address: Option<&str>, now: Duration) {
        self.reading = false;
        self.drop_messages(now);
        self.conversed = None;
        self.stale = true;
        let last = self.conversation.take();
        self.conversation = address.map(|address| Conversation::open(address, self.streams, self.seed).after(last));
    }

    /// The conversation shown, where it reads otherwise than it did.
    pub fn conversation(&mut self, now: Duration) -> Option<ConversationView> {
        if self.hub.give(REPLIES, &mut self.replies, now) {
            self.stale |= self.replies.pump();
        }
        let mut view = None;
        if let Some(conversation) = self.conversation.as_mut().filter(|_| self.stale) {
            conversation.staffed(self.provider.crew(conversation.address()), self.settled, now);
        }
        self.look_up(now);
        if let Some(conversation) = &mut self.conversation {
            if std::mem::take(&mut self.stale) {
                // A message's own box is the only one beside it.
                let inbox = conversation.inbox().filter(|_| !self.reading);
                inbox.into_iter().for_each(|inbox| self.replies.open(inbox));
                let reply = inbox.and_then(|inbox| self.replies.reply(inbox));
                view = Some(conversation.view(reply)).filter(|view| self.conversed.as_ref() != Some(view));
            }
        }
        self.hub.send(REPLIES, &mut self.replies, now);
        if view.is_some() {
            self.conversed.clone_from(&view);
        }
        view
    }

    /// Reads what is left of the crew shown once nothing lists it, and takes
    /// in what came of that.
    fn look_up(&mut self, now: Duration) {
        let Some(conversation) = &mut self.conversation else { return };
        loop {
            for read in self.provider.states() {
                conversation.outcome(read);
                self.stale = true;
            }
            for read in self.provider.crews() {
                conversation.worked(read, now);
                self.stale = true;
            }
            let ticket = Ticket { window: 0, request: self.reads };
            let Some(unread) = conversation.unread(ticket) else { break };
            self.reads += 1;
            match unread {
                Unread::Outcome(address) => self.provider.read_state(ticket, &Subject { kind: "convoy".to_owned(), address }),
                Unread::Crew(convoy) => self.provider.read_crew(ticket, &convoy),
            }
        }
        self.hub.send(SIDEBAR, &mut self.provider, now);
    }

    /// The conversation shown, to say how its stream goes.
    pub fn conversation_mut(&mut self) -> Option<&mut Conversation> {
        self.stale = true;
        self.conversation.as_mut()
    }

    pub fn poll_stream(&mut self, now: Duration) -> Option<Follow> {
        let follow = self.conversation.as_mut()?.poll(now)?;
        self.streams = follow.stream;
        Some(follow)
    }

    /// Sends the one whose conversation is shown `text`.
    pub fn reply(&mut self, text: &str) -> Result<(), String> {
        self.stale = true;
        let inbox = self.conversation.as_ref().and_then(Conversation::inbox).ok_or("nobody is here to send it to")?;
        self.replies.send(inbox, text)
    }

    /// When to pump again, if nothing comes.
    pub fn due(&self) -> Option<Duration> {
        let conversation = self.conversation.as_ref().and_then(Conversation::due);
        self.hub.due().into_iter().chain(conversation).min()
    }

    /// The page shows another table: nothing more of the last one's comes.
    /// Gives the clauses it is read within: with an `address`, those that keep
    /// that subject's row alone.
    pub fn open_rows(&mut self, address: Option<&str>, now: Duration) -> Vec<String> {
        if let Some(feed) = self.rows.take().and_then(|rows| rows.feed) {
            for slot in feed.slots() {
                self.hub.ask(ROWS, slot, Ask::Close, now);
            }
        }
        self.rows = Some(Rows::default());
        address.map(row_at).into_iter().collect()
    }

    /// Sends what the rows' `source` asks for and takes in what came, but for
    /// the messages it gives, which the source is yet to: [`Fleet::brought`]
    /// follows. `None` where nothing came.
    pub fn bring(&mut self, source: &mut DescribedSource, grid: &mut Grid, now: Duration) -> Option<Vec<Message>> {
        let rows = self.rows.as_mut()?;
        let feed = rows.feed.get_or_insert_with(|| Feed::of(source, NAMESPACE));
        feed.serve(source);
        if !self.hub.give(ROWS, feed, now) {
            return None;
        }
        let mut messages = Vec::new();
        while let Some(fed) = feed.next(source, grid) {
            match fed {
                Fed::Message(message) => messages.push(message),
                Fed::Ended => drop(source.ended()),
            }
        }
        rows.described |= messages.iter().any(|message| matches!(message, Message::Table(_)));
        Some(messages)
    }

    /// The `source` has what [`Fleet::bring`] gave: says what its rows offer,
    /// asks for what it asks since, and gives the Layout its columns start in,
    /// once.
    pub fn brought(&mut self, source: &mut DescribedSource, grid: &mut Grid, now: Duration) -> Option<Layout<JsonId, JsonId>> {
        let rows = self.rows.as_mut()?;
        let feed = rows.feed.as_mut()?;
        let described = std::mem::take(&mut rows.described);
        let stands = source.status().described;
        if (feed.learned() || described) && stands {
            source.declare_actions(grid);
        }
        feed.serve(source);
        self.hub.send(ROWS, feed, now);
        rows.behind = feed.behind() || feed.unread().is_some();
        rows.says = feed.status(source).or_else(|| Some(format!("Part of the table couldn't be read: {}", feed.unread()?)));
        (stands && !std::mem::replace(&mut rows.laid_out, stands)).then(|| source.default_layout())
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

    /// What the `text` of a cell leads to, where it is a link.
    pub fn leads(&self, text: &str) -> Option<Leads> {
        if text.starts_with("https://") || text.starts_with("http://") {
            return Some(Leads::Page);
        }
        self.table_of(text).map(|_| Leads::Subject)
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
        let retry = admission == Admission::Refused;
        let away = if self.read || retry { Reading::Old } else { Reading::Connecting };
        let (reading, says) = match (admission, self.hub.surface.attempts()) {
            _ if self.unknown => (Reading::SignedOut, String::new()),
            (Admission::NotAdmitted, _) => (Reading::SignedOut, says.unwrap_or_default()),
            (_, attempts) if attempts > 0 && !self.hub.surface.is_open() => {
                (away, format!("Reconnecting to flotillad (attempt {attempts})"))
            }
            _ if !self.provider.connected() => {
                (away, says.unwrap_or_else(|| if self.read { "Catching up" } else { "Connecting" }.to_owned()))
            }
            _ => {
                let rows = self.rows.as_ref();
                let reading = if rows.is_some_and(|rows| rows.behind) { Reading::Behind } else { Reading::Live };
                (reading, rows.and_then(|rows| rows.says.clone()).unwrap_or_default())
            }
        };
        Standing { reading, says, retry }
    }

    /// Asks again for what flotillad refused.
    pub fn retry(&mut self) {
        self.provider.retry();
    }
}
