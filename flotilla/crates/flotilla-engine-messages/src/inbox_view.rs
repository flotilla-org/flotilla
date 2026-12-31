//! The `inbox` table: every message this home holds, read by who it is to or from, or by what it
//! is about, and whether it still waits on its receiver. Waiting is decided here alone.
//!
//! Its order is kept up by change: each home's Messages and Convoys are followed by their
//! positions in the views, and the convoys' notes by their count, so a read or a wake looks only at
//! the messages something happened to. A home's messages are read whole once, when it is first
//! seen or its store was loaded again.
//!
//! No message is copied. The table holds each one's number in the store, its state and a digest of
//! its row, files the numbers in order under hashed keys, and keeps the moment of the views it was
//! brought up to. A row is read from its record as of that moment, and what a changed message was
//! filed under and served before is read from it too.

use std::{
    cmp::Reverse,
    collections::{hash_map::DefaultHasher, BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    sync::{Arc, Mutex, PoisonError},
};

use async_trait::async_trait;
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::store::{MemoryHeld, StoreError};
use flotilla_engine_store::{
    views::{Found, ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_protocol::table::Row;
use flotilla_resources::{
    convoy::engine::{convoy_records, launch_address},
    convoy_records::{called, crew_called, ConvoyMemory},
    engine_records::UnloggedRead,
    lifecycle_reads::LifecycleReads,
};
use flotilla_schema::{
    read::{EngineRead, HeldRecord, Record, RefIn},
    CreatedAt, DecodeError, Describe, Described, Kind, KindCode, ReadError, RecordName, RowWriter, TableSet,
};
use flotilla_state_machines::{
    machines::{
        agent_session::AgentSessionSpec,
        convoy::{Convoy, ConvoySpec, SubjectLink},
        message::{DropReason, Expectation, Message, MessageBody, MessageSpec, MessageState, Relation},
    },
    Resource,
};
use flotilla_store::keyed_table::{KeyedChange, KeyedRead, KeyedRows, KeyedShape, KeyedTable, Selection};
use rigging_alloc::held::{self, Claim, Figure, HeapBytes, Tree, TreeSet};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::{
    address_in,
    attention::{answer_receiver, convoy_of, drifted_convoy},
    attentions::replied_to,
    line::{self, Stop},
    moot,
    roles::{FleetRoles, TURN_RULES},
    session_address,
    sweep::{ended_convoy, replies_to},
    MessagePrimitives, PEOPLE,
};

pub const INBOX: &str = "inbox";

/// Changes a slow watcher may fall behind by before it reads the table again: one pass tells of every
/// message its writes changed at once, and few passes change as many as this.
const CHANGES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
enum State {
    /// Open: one expecting a reply until it is answered, whoever has received it.
    Waiting,
    /// A person acknowledged it and what it is about still holds.
    SetAside,
    /// Withdrawn, answered, superseded or expired; or acknowledged, and its cause ended or cannot
    /// be read.
    Over,
}

/// The states' names, in [`State`]'s order, which descending text order is too.
const STATES: [&str; 3] = ["waiting", "set aside", "over"];

const SHAPE: KeyedShape = KeyedShape {
    indexes: &[&["address"], &["in_reply_to"], &["from", "to"], &["subject"], &["convoy"], &["to"], &["from"], &[]],
    part: ("state", &STATES),
    order: "-state,-at,home,address",
};

/// One message as the table serves it.
#[derive(Describe, Hash)]
struct InboxRow {
    /// The home whose record the message is.
    #[shape(key)]
    home: String,
    #[shape(key)]
    address: Address,
    state: String,
    kind: String,
    /// What it asks or why its crew stopped, in a line.
    title: String,
    /// What people call the convoy it is about, with the crew's role in a convoy of several, or
    /// else the name of what it is about.
    place: Option<String>,
    /// What it is about, such as the crew that stopped.
    subject: Option<Address>,
    convoy: Option<Address>,
    sender: Address,
    receiver: Address,
    /// Who it is from and to: a person by their name, any other by its role's address.
    from: String,
    to: String,
    /// Whether it is in a person's inbox, so that a person can take it.
    to_person: bool,
    /// Whether someone reads an answer to it: its sender, or the crew whose stop it tells of. A
    /// fleet role reads none.
    answerable: bool,
    /// The standing role acting on it relaunches, such as `the porthole governor`, for a message
    /// that the role runs with old settings.
    relaunches: Option<String>,
    /// Whom it waits on, while it waits.
    waits_on: Option<String>,
    /// Why it waits no more: `answered`, `acknowledged`, `received`, `replaced`, `withdrawn` or
    /// `undelivered`.
    ended: Option<String>,
    /// What settles it: `nothing` but a receipt, `a reply`, or an outcome.
    expects: String,
    at: chrono::DateTime<chrono::Utc>,
    /// The message it answers.
    in_reply_to: Option<String>,
    /// Markdown.
    body: String,
    /// For a crew that stopped, what to look at: each an `address` and what it is to the crew.
    evidence: Option<Value>,
}

/// The rows of `inbox`, an [`InboxView`], waiting on `party`, the newest first.
pub async fn waiting_on(inbox: &dyn KeyedTable, party: &str) -> Result<Vec<Row>, String> {
    waiting(inbox, "to", party).await
}

/// The row of `inbox`, an [`InboxView`], of the message at `address`, while it waits on `party`.
pub async fn waiting_at(inbox: &dyn KeyedTable, address: &str, party: &str) -> Result<Option<Row>, String> {
    Ok(waiting(inbox, "address", address).await?.into_iter().find(|row| waits_on(row, party)))
}

async fn waiting(inbox: &dyn KeyedTable, column: &str, value: &str) -> Result<Vec<Row>, String> {
    let selection = Selection { part: State::Waiting as usize, index: index_of(&[column]), key: vec![value.to_owned()] };
    let read = KeyedRead { selections: vec![selection], after: None, take: usize::MAX };
    Ok(inbox.read(&[read]).await?.0.pop().unwrap_or_default().rows)
}

/// Whether the message of `row` waits on `party`.
pub fn waits_on(row: &Row, party: &str) -> bool {
    row.get("waits_on").and_then(Value::as_str) == Some(party)
}

/// Whose message a person reads `row` as: its sender's, or, for one a fleet role sends about a
/// convoy, that of the seat, vessel or convoy it is about.
pub fn spoken_for(row: &Row) -> Option<Address> {
    let address = |column: &str| row.get(column).and_then(Value::as_str).and_then(|address| address.parse::<Address>().ok());
    let sender = address("sender")?;
    if convoy_of(&sender).is_some() {
        return Some(sender);
    }
    Some(address("subject").filter(|subject| convoy_of(subject).is_some()).unwrap_or(sender))
}

impl InboxRow {
    fn written(&self) -> Row {
        RowWriter::rows(INBOX, [self]).remove(INBOX).and_then(|mut rows| rows.pop()).unwrap_or_default()
    }
}

/// `value` as a number of its own. Two that differ share one too rarely to allow for.
fn hashed(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Whether the store finds the messages of the index over `columns` itself, so none is filed.
fn in_store(columns: &[&str]) -> bool {
    matches!(columns, ["address"] | ["in_reply_to"])
}

fn index_of(columns: &[&str]) -> usize {
    SHAPE.indexes.iter().position(|index| *index == columns).expect("an index by the columns")
}

fn key_of(selection: &Selection) -> u64 {
    hashed(&(selection.part, selection.index, &selection.key))
}

/// The key of the messages telling of a stall in the convoy of record `convoy`, or in any.
fn stalled_in(convoy: Option<&str>) -> u64 {
    hashed(&("stalled", convoy))
}

/// A row's place in the table's order: its part, when it was created, its home and its record name,
/// which is its address.
type Place<'a> = (usize, Reverse<i64>, &'a str, &'a str);

/// A message's place under one key, the newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, HeapBytes)]
struct Filed {
    key: u64,
    at: Reverse<i64>,
    /// Its number in the store.
    id: i64,
}

/// What the table keeps of a message, beside where it is filed.
#[derive(HeapBytes)]
struct Held {
    state: State,
    /// Of its row as last decided, to tell whether it changed.
    digest: u64,
}

/// `body` as Markdown: a typed request as the JSON of its fields.
fn markdown(body: &MessageBody) -> String {
    match body {
        MessageBody::Text(text) => text.clone(),
        MessageBody::Request(request) => {
            format!("A request to act on\n\n```json\n{}\n```", serde_json::to_string_pretty(request).unwrap_or_default())
        }
    }
}

/// What a message is about, a stall it tells of first, and the convoy that is in.
fn about(spec: &MessageSpec, stall: Option<&Address>) -> (Option<Address>, Option<Address>) {
    let subject = stall.or_else(|| spec.subject().map(|reference| &reference.address)).cloned();
    let convoy = subject
        .iter()
        .chain(spec.references.iter().map(|reference| &reference.address))
        .chain([&spec.sender, &spec.inbox])
        .find_map(convoy_of);
    (subject, convoy)
}

/// The standing role a message is about, as a person names it.
fn standing_role(spec: &MessageSpec) -> Option<String> {
    let role = &spec.subject()?.address;
    Some(format!("the {} {}", role.get(AddressKind::Project)?, role.name()))
}

/// The name `convoy` was given, before its title, which may be the first words of its brief.
fn started_as(convoy: &Address, launch: Option<&Launch>) -> String {
    launch.and_then(|launch| launch.role.as_ref().or(launch.title.as_ref())).map_or_else(|| convoy.name().to_owned(), String::clone)
}

/// What is told of the convoy a message is about.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    name: String,
    home: String,
    project: Address,
    title: Option<String>,
    role: Option<String>,
    seats: usize,
    /// What it works on, linked still.
    subjects: Vec<Address>,
}

impl Launch {
    /// What people call it ([`called`]).
    fn called(&self) -> Option<&str> {
        called(self.title.as_deref(), self.role.as_deref())
    }

    /// What a sentence to a person calls its crew member `role`.
    pub(crate) fn crew_called(&self, role: &str) -> Option<String> {
        self.called().map(|convoy| crew_called(convoy, role, self.seats))
    }
}

/// The newest launch of `convoy` any home holds, of those that read.
pub fn newest_launch(read: &impl EngineRead, convoy: &Address) -> Result<Option<Launch>, ReadError> {
    let mut newest: Option<(Option<CreatedAt>, Launch)> = None;
    for name in convoy_records(convoy) {
        for launch in read.named::<ConvoySpec>(&name)? {
            let launch = launch?;
            let created = launch.created()?;
            if newest.as_ref().is_some_and(|(at, _)| *at > created) {
                continue;
            }
            match launched(&launch) {
                Ok(launch) => newest = Some((created, launch)),
                Err(ReadError::Unreadable { .. }) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(newest.map(|(_, launch)| launch))
}

fn launched(launch: &Record<ConvoySpec, impl HeldRecord>) -> Result<Launch, ReadError> {
    let mut subjects = Vec::new();
    for subject in launch.rows(ConvoySpec::SUBJECTS)? {
        if !subject.get(SubjectLink::UNLINKED)? {
            subjects.push(address_in(subject.get(SubjectLink::SUBJECT)?.as_str(), launch, "subjects")?);
        }
    }
    Ok(Launch {
        name: launch.name().to_owned(),
        home: launch.home().to_owned(),
        project: address_in(launch.get(ConvoySpec::PROJECT)?.as_str(), launch, "project")?,
        title: launch.get(ConvoySpec::TITLE)?.map(str::to_owned),
        role: launch.get(ConvoySpec::ROLE)?.map(str::to_owned),
        seats: launch.rows(ConvoySpec::SEATS)?.count(),
        subjects,
    })
}

/// The newest session of `role`'s crew in `launch` that reads.
pub fn last_session(read: &impl EngineRead, launch: &Launch, role: &str) -> Result<Option<String>, ReadError> {
    let mut newest: Option<(Option<CreatedAt>, String)> = None;
    for session in read.walk(AgentSessionSpec::by_convoy(RefIn::new(&launch.name, &launch.home)))? {
        let session = session?;
        let created = session.created()?;
        if session.get(AgentSessionSpec::ROLE).is_ok_and(|of| of == Some(role)) && newest.as_ref().is_none_or(|(at, _)| created >= *at) {
            newest = Some((created, session.name().to_owned()));
        }
    }
    Ok(newest.map(|(_, session)| session))
}

/// `name`, a convoy's, with the role of `crew` where the convoy launched as `launch` has several.
fn with_crew(name: &str, crew: Option<&Address>, launch: Option<&Launch>) -> String {
    let crew = crew.filter(|crew| crew.kind() == AddressKind::Role && launch.is_some_and(|launch| launch.seats > 1));
    crew.map_or_else(|| name.to_owned(), |crew| format!("{name}, {}", crew.name()))
}

/// The notes this home holds of its own convoys, and its name.
type Notes<'a> = Option<(&'a ConvoyMemory, &'a str)>;

/// A message as read, and what it is about.
struct Letter {
    found: Found<Resource<Message>>,
    address: Address,
    tells: Option<moot::Tells>,
    subject: Option<Address>,
    convoy: Option<Address>,
}

impl Letter {
    fn spec(&self) -> &MessageSpec {
        self.found.value.spec()
    }

    fn stall(&self) -> Option<&Address> {
        self.tells.as_ref()?.stall.as_ref()
    }
}

/// Reads messages as of one moment, to and from the parties of that moment.
struct Reader<'a> {
    read: &'a ViewRead,
    roles: &'a FleetRoles,
    people: &'a BTreeSet<Address>,
}

impl<'a> Reader<'a> {
    fn new(read: &'a ViewRead, Judged { parties: (roles, people), .. }: &'a Judged) -> Self {
        Self { read, roles, people }
    }

    /// Message `name` of `home`: none where it is not held, does not read, or was expunged since the
    /// moment read, its body with it.
    fn letter(&self, name: &str, home: &str) -> Result<Option<Letter>, String> {
        let found = match self.read.found::<Resource<Message>>(name, home) {
            Ok(Some(found)) => found,
            Ok(None) | Err(StoreError::Unreadable { .. } | StoreError::Decode(DecodeError::MissingObject { .. })) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let Some(address) = found.name.parse::<Address>().ok().filter(|address| address.kind() == AddressKind::Message) else {
            tracing::debug!(message_name = %found.name, "a message whose name is no address is in no inbox");
            return Ok(None);
        };
        let tells = moot::Tells::of(self.roles, &found.name, found.value.spec());
        let (subject, convoy) = about(found.value.spec(), tells.as_ref().and_then(|tells| tells.stall.as_ref()));
        Ok(Some(Letter { found, address, tells, subject, convoy }))
    }

    /// `address` as the table names a party.
    fn called(&self, address: &Address) -> String {
        if self.people.contains(address) {
            PEOPLE.to_owned()
        } else {
            address.to_string()
        }
    }

    /// Where `letter` is filed in `state`: under each index whose every column it has, and by the
    /// convoy whose stall it tells of.
    fn filed(&self, letter: &Letter, state: State) -> Vec<Filed> {
        let column = |name: &&str| match *name {
            "from" => Some(self.called(&letter.spec().sender)),
            "to" => Some(self.called(&letter.spec().inbox)),
            "subject" => letter.subject.as_ref().map(Address::to_string),
            "convoy" => letter.convoy.as_ref().map(Address::to_string),
            other => unreachable!("no index is filed by {other}"),
        };
        let indexes = SHAPE.indexes.iter().enumerate().filter(|(_, columns)| !in_store(columns));
        let mut keys: Vec<u64> = indexes
            .filter_map(|(index, columns)| {
                let key = columns.iter().map(column).collect::<Option<Vec<_>>>()?;
                Some(key_of(&Selection { part: state as usize, index, key }))
            })
            .collect();
        if let Some(stall) = letter.stall() {
            keys.push(stalled_in(None));
            keys.extend(convoy_records(stall).iter().map(|convoy| stalled_in(Some(convoy))));
        }
        let (at, id) = (Reverse(letter.found.created_at.nanos()), letter.found.arrival);
        keys.into_iter().map(|key| Filed { key, at, id }).collect()
    }

    /// The row of `letter` in `state`.
    fn row(&self, letter: &Letter, state: State) -> Result<InboxRow, String> {
        let Letter { found, address, subject, convoy, .. } = letter;
        let (spec, stall) = (letter.spec(), letter.stall());
        let launch = convoy.as_ref().and_then(|convoy| self.launch(convoy));
        let withdrawn = matches!(found.value.state(), MessageState::Dropped { .. });
        let to = self.called(&spec.inbox);
        Ok(InboxRow {
            home: found.home.to_string(),
            address: address.clone(),
            state: STATES[state as usize].to_owned(),
            kind: self.kind(&found.name, spec, stall.is_some()).to_owned(),
            title: self.title(&found.name, spec, stall, convoy.as_ref(), launch.as_ref()),
            place: place(subject.as_ref(), convoy.as_ref(), launch.as_ref()),
            subject: subject.clone(),
            convoy: convoy.clone(),
            sender: spec.sender.clone(),
            receiver: spec.inbox.clone(),
            from: self.called(&spec.sender),
            to_person: self.people.contains(&spec.inbox),
            answerable: !withdrawn && answer_receiver(self.roles, spec).is_ok(),
            relaunches: drifted_convoy(self.roles, spec).filter(|_| !withdrawn).and_then(|_| standing_role(spec)),
            waits_on: (state == State::Waiting).then(|| to.clone()),
            ended: if state == State::Waiting { None } else { Some(self.ended(letter)?.to_owned()) },
            to,
            expects: match &spec.expectation {
                Expectation::Nothing => "nothing".to_owned(),
                Expectation::Reply => "a reply".to_owned(),
                Expectation::Outcome { condition } => format!("the outcome {condition}"),
            },
            at: found.created_at.to_datetime(),
            in_reply_to: spec.in_reply_to.as_ref().map(|original| original.name.to_string()),
            body: markdown(spec.body.value()),
            evidence: stall.map(|stall| self.evidence(stall, launch)).transpose()?,
        })
    }

    fn state(&self, letter: &Letter, notes: Notes<'_>) -> Result<State, String> {
        let (message, home) = (&letter.found.value, &letter.found.home);
        let answerable = !matches!(message.spec().expectation, Expectation::Outcome { .. });
        let replied = || replied_to(&self.read.in_place(), message.name(), home).map_err(|error| error.to_string());
        if matches!(message.state(), MessageState::Dropped { .. }) || (answerable && replied()?) {
            return Ok(State::Over);
        }
        if !matches!(message.state(), MessageState::Settled { .. }) {
            return Ok(State::Waiting);
        }
        let holds = message.spec().expectation == Expectation::Nothing
            && moot::acknowledged(message).zip(letter.tells.as_ref()).is_some_and(|(at, tells)| {
                let running = tells.while_running.as_ref().filter(|convoy| !ended_convoy(&self.read.in_place(), convoy).unwrap_or(false));
                running.zip(notes).is_some_and(|(convoy, (notes, here))| {
                    convoy_records(convoy)
                        .iter()
                        .filter(|name| self.read.version(Resource::<Convoy>::CODE, name, here).is_some())
                        .any(|name| tells.still_holds(&notes.get(name).stalls, at))
                })
            });
        Ok(if holds { State::SetAside } else { State::Over })
    }

    /// Why `letter` waits no more.
    fn ended(&self, letter: &Letter) -> Result<&'static str, String> {
        let (message, home) = (&letter.found.value, &letter.found.home);
        if replied_to(&self.read.in_place(), message.name(), home).map_err(|error| error.to_string())? {
            return Ok("answered");
        }
        Ok(match message.state() {
            MessageState::Dropped { reason: DropReason::Superseded { .. }, .. } => "replaced",
            MessageState::Dropped { reason: DropReason::Withdrawn { .. }, .. } => "withdrawn",
            MessageState::Dropped { .. } => "undelivered",
            _ if moot::acknowledged(message).is_some() => "acknowledged",
            _ => "received",
        })
    }

    fn kind(&self, name: &str, spec: &MessageSpec, stalled: bool) -> &'static str {
        let role = self.roles.role_of(&spec.sender);
        let to_person = self.people.contains(&spec.inbox);
        let undelivered = flotilla_inbox::undelivered_to(name, spec).is_some();
        match &spec.expectation {
            _ if stalled => "stopped",
            Expectation::Reply => "question",
            _ if !to_person => "message",
            _ if undelivered => "fault",
            Expectation::Outcome { .. } => "approval",
            _ if spec.subject().is_some_and(|subject| matches!(subject.address.kind(), AddressKind::Session | AddressKind::Message)) => {
                "fault"
            }
            // The turn rules tell a person of nothing else but turns held until they rule on them.
            Expectation::Nothing if role == Some(TURN_RULES.name) => "approval",
            Expectation::Nothing if role.is_some() => "fault",
            Expectation::Nothing => "message",
        }
    }

    /// The newest launch of `convoy` any home holds, of those that read.
    fn launch(&self, convoy: &Address) -> Option<Launch> {
        newest_launch(&self.read.in_place(), convoy).unwrap_or_else(|error| {
            tracing::debug!(%convoy, %error, "the convoy a message is about could not be read");
            None
        })
    }

    /// What the message asks, or why the crew it is about stopped, in a line.
    fn title(&self, name: &str, spec: &MessageSpec, stall: Option<&Address>, convoy: Option<&Address>, launch: Option<&Launch>) -> String {
        let said = markdown(spec.body.value());
        let line = if let Some(receiver) = flotilla_inbox::undelivered_to(name, spec) {
            let whom = convoy_of(&receiver).map_or_else(
                || receiver.name().to_owned(),
                |convoy| format!("{} in {}", receiver.name(), started_as(&convoy, self.launch(&convoy).as_ref())),
            );
            let undelivered = format!("Not delivered to {whom}");
            let original = spec.subject().and_then(|original| {
                let name = original.address.as_str();
                let original = self.read.named::<Resource<Message>>(name).ok()?.found.into_iter().next()?.value;
                let stall = moot::Tells::of(self.roles, name, original.spec()).and_then(|tells| tells.stall);
                let (_, convoy) = about(original.spec(), stall.as_ref());
                let launch = convoy.as_ref().and_then(|convoy| self.launch(convoy));
                Some(self.title(name, original.spec(), stall.as_ref(), convoy.as_ref(), launch.as_ref()))
            });
            match original.as_deref().or_else(|| flotilla_inbox::quoted_beginning(&said)) {
                Some(original) => format!("{undelivered}: {original}"),
                None => undelivered,
            }
        } else if stall.is_some() || (spec.relation == Relation::Supervisor && line::escalates(&said)) {
            let work = || work(stall.unwrap_or(&spec.sender), convoy, launch);
            match line::stop(&said) {
                Stop::Said(reason) => reason.to_owned(),
                Stop::Idle => format!("Stopped without finishing {}", work()),
                Stop::NeedsInput(None) => format!("Waiting for input in {}", work()),
                Stop::NeedsInput(Some(asked)) => format!("Waiting for input in {}: {asked}", work()),
                Stop::SessionEnded(why) => format!("Session ended in {}: {why}", work()),
            }
        } else {
            line::first(&said).to_owned()
        };
        line::cut(&line)
    }

    /// What to look at of the crew stopped at `stall`: its session, its convoy and what that works
    /// on, each read by its key.
    fn evidence(&self, stall: &Address, launch: Option<Launch>) -> Result<Value, String> {
        let mut links = Vec::new();
        let mut link = |rel: &str, address: Address| links.push(json!({"rel": rel, "address": address.to_string()}));
        let Some(launch) = launch.filter(|_| convoy_of(stall).is_some()) else { return Ok(json!([])) };
        if stall.kind() == AddressKind::Role {
            let session = last_session(&self.read.in_place(), &launch, stall.name()).map_err(|error| error.to_string())?;
            let address = session.and_then(|session| session_address(&launch.home, &launch.name, stall.name(), &session));
            address.into_iter().for_each(|address| link("session", address));
        }
        launch_address(&launch.project, &launch.name).into_iter().for_each(|address| link("convoy", address));
        launch.subjects.into_iter().for_each(|subject| link("subject", subject));
        Ok(Value::Array(links))
    }
}

/// What `convoy`, launched as `launch`, was started as, with the name of `crew` in a convoy of several.
fn work(crew: &Address, convoy: Option<&Address>, launch: Option<&Launch>) -> String {
    convoy.map_or_else(|| "its work".to_owned(), |convoy| with_crew(&started_as(convoy, launch), Some(crew), launch))
}

/// The `place` of a message about `subject` in `convoy`, launched as `launch`.
fn place(subject: Option<&Address>, convoy: Option<&Address>, launch: Option<&Launch>) -> Option<String> {
    let Some(convoy) = convoy else { return subject.map(|subject| subject.name().to_owned()) };
    Some(with_crew(launch.and_then(Launch::called).unwrap_or_else(|| convoy.name()), subject, launch))
}

/// The convoy of launch record `name`, where `now` names it otherwise than `before` did.
fn renamed(before: &ViewRead, now: &ViewRead, name: &str) -> Option<Address> {
    let project = |read: &ViewRead| {
        let reading = read.in_place();
        let launch = reading.named::<ConvoySpec>(name).ok()?.find_map(Result::ok)?;
        launch.get(ConvoySpec::PROJECT).ok()?.as_str().parse::<Address>().ok()
    };
    let convoy = launch_address(&project(now).or_else(|| project(before))?, name).ok()?;
    let naming = |read: &ViewRead| {
        let launch = newest_launch(&read.in_place(), &convoy).ok().flatten();
        launch.map(|launch| (launch.title, launch.role, launch.seats > 1))
    };
    (naming(before) != naming(now)).then_some(convoy)
}

/// Who the messages are read as from and to.
type Parties = (FleetRoles, BTreeSet<Address>);

/// The parties the rows were judged by, and where the views stood as they were read.
#[derive(Clone, HeapBytes)]
struct Judged {
    parties: Parties,
    through: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Index {
    /// Each message by its number in the store.
    held: Tree<i64, Held>,
    filed: TreeSet<Filed>,
    /// How many are filed under each key.
    counts: Tree<u64, u64>,
    /// The views as the last pass read them: every message held is in them, filed as they say.
    read: Option<ViewRead>,
    notes: Option<UnloggedRead>,
    judged_by: Option<Judged>,
    sequence: u64,
}

impl Index {
    /// Takes out message `name` of `home`, held as `reader` reads it.
    fn remove(&mut self, reader: &Reader<'_>, name: &str, home: &str) -> Result<Option<(Letter, Held)>, String> {
        let id = reader.read.arrival(Resource::<Message>::CODE, name, home);
        let Some(held) = id.and_then(|id| self.held.remove(&id)) else { return Ok(None) };
        let letter = reader.letter(name, home)?.ok_or_else(|| format!("message {name} no longer reads as it was filed"))?;
        for filed in reader.filed(&letter, held.state) {
            self.filed.remove(&filed);
            let left = self.counts.change(&filed.key, |count| {
                *count -= 1;
                *count
            });
            if left == Some(0) {
                self.counts.remove(&filed.key);
            }
        }
        Ok(Some((letter, held)))
    }

    /// Holds the messages of a home just loaded, `filed` where they are.
    fn load(&mut self, messages: Vec<(i64, Held)>, filed: Vec<Filed>) {
        self.count(&filed);
        // Built whole rather than one at a time, which leaves the sets a third empty.
        self.held.load(messages);
        self.filed.load(filed);
    }

    /// Holds message `id`, `filed` where it is.
    fn insert(&mut self, id: i64, held: Held, filed: Vec<Filed>) {
        self.count(&filed);
        self.held.insert(id, held);
        for filed in filed {
            self.filed.insert(filed);
        }
    }

    fn count(&mut self, filed: &[Filed]) {
        for Filed { key, .. } in filed {
            self.counts.change_or_new(*key, |count| *count += 1);
        }
    }

    /// The numbers filed under `key`, the newest first.
    fn under(&self, key: u64, from: Reverse<i64>) -> impl Iterator<Item = &Filed> {
        self.filed.range(Filed { key, at: from, id: i64::MIN }..).take_while(move |filed| filed.key == key)
    }

    /// The names and homes, in `read`, of what is filed under `key`.
    fn named(&self, read: &ViewRead, key: u64) -> Vec<(String, String)> {
        let reading = read.in_place();
        let named = self.under(key, Reverse(i64::MAX)).filter_map(|filed| reading.by_id(filed.id)).map(|held| held.named());
        named.map(|record| (record.home.to_owned(), record.name.to_owned())).collect()
    }

    /// How many messages `selection` holds, and the places of the first `take` of them after `after`,
    /// with every other created at the same time as the last.
    fn places<'r>(
        &self,
        read: &'r ViewRead,
        selection: &Selection,
        after: Option<&Place<'_>>,
        take: usize,
    ) -> Result<(u64, Vec<Place<'r>>), String> {
        let (part, reading) = (selection.part, read.in_place());
        let columns = SHAPE.indexes[selection.index];
        let follows = |place: &Place<'_>| after.is_none_or(|after| place > after);
        if in_store(columns) {
            let text = selection.key.first().map_or("", String::as_str);
            let mut places = Vec::new();
            for home in reading.homes() {
                let found: Vec<MemoryHeld<'r>> = if columns == ["address"] {
                    reading.lookup(RecordName { kind: Resource::<Message>::CODE, name: text, home }).into_iter().collect()
                } else {
                    let answers = reading.walk(MessageSpec::by_reply(RefIn::new(text, home))).map_err(|error| error.to_string())?;
                    let ids = answers.map(|answer| {
                        let answer = answer.map_err(|error| error.to_string())?;
                        Ok(read.arrival(Resource::<Message>::CODE, answer.name(), answer.home()))
                    });
                    ids.collect::<Result<Vec<_>, String>>()?.into_iter().flatten().filter_map(|id| reading.by_id(id)).collect()
                };
                for held in found.into_iter().filter(|held| self.held.get(&held.id()).is_some_and(|message| message.state as usize == part))
                {
                    let at = held.created().map_err(|error| error.to_string())?.unwrap_or(CreatedAt(0));
                    places.push((part, Reverse(at.nanos()), held.named().home, held.named().name));
                }
            }
            let count = places.len() as u64;
            places.retain(|place| follows(place));
            return Ok((count, places));
        }
        let key = key_of(selection);
        let count = self.counts.get(&key).copied().unwrap_or(0);
        let from = match after {
            Some((after, ..)) if part < *after => return Ok((count, Vec::new())),
            Some((after, at, ..)) if part == *after => *at,
            _ => Reverse(i64::MAX),
        };
        let mut places: Vec<Place<'r>> = Vec::new();
        for filed in self.under(key, from) {
            if places.len() >= take && places.last().is_none_or(|(_, at, ..)| *at != filed.at) {
                break;
            }
            let named = reading.by_id(filed.id).map(|held| held.named());
            places.extend(named.map(|record| (part, filed.at, record.home, record.name)).filter(|place| follows(place)));
        }
        Ok((count, places))
    }

    fn read(&self, KeyedRead { selections, after, take }: &KeyedRead) -> Result<KeyedRows, String> {
        let (read, judged) = self.read.as_ref().zip(self.judged_by.as_ref()).ok_or("the inbox was loaded again as it was read")?;
        let after = after.as_ref().map(|values| placed(values).ok_or("the cursor names no place in the inbox")).transpose()?;
        let mut count = 0;
        let mut places: Vec<Place<'_>> = Vec::new();
        for selection in selections {
            let (held, first) = self.places(read, selection, after.as_ref(), *take)?;
            count += held;
            places.extend(first);
        }
        places.sort();
        places.dedup();
        places.truncate(*take);
        let reader = Reader::new(read, judged);
        let mut rows = Vec::with_capacity(places.len());
        for (_, _, home, name) in places {
            let Some(letter) = reader.letter(name, home)? else { continue };
            let Some(held) = self.held.get(&letter.found.arrival) else { continue };
            rows.push(reader.row(&letter, held.state)?.written());
        }
        Ok(KeyedRows { rows, count })
    }

    /// The addresses `parties` reads as another party than the last did.
    fn judged_anew(&self, (roles, people): &Parties) -> BTreeSet<Address> {
        let Some(Judged { parties: (held, inboxes), .. }) = &self.judged_by else { return BTreeSet::new() };
        let mut anew: BTreeSet<Address> = inboxes.symmetric_difference(people).cloned().collect();
        if held != roles {
            anew.extend([held, roles].into_iter().flat_map(|roles| roles.roles().filter_map(|(role, _)| roles.address(role))));
        }
        anew
    }
}

/// The `inbox` table of one home, over the messages of one namespace's fleet.
pub struct InboxView {
    primitives: Arc<MessagePrimitives>,
    namespace: String,
    /// The kinds that say who is a person and what each fleet role is.
    party_kinds: Vec<KindCode>,
    index: Mutex<Index>,
    /// What `index` holds.
    figure: Arc<Figure>,
    changes_held: Claim,
    changes: broadcast::Sender<Arc<KeyedChange>>,
}

impl InboxView {
    pub fn new(primitives: Arc<MessagePrimitives>, namespace: String, party_kinds: Vec<KindCode>) -> Arc<Self> {
        let (changes, changes_held) = held::made("inbox changes being told", || broadcast::channel(CHANGES).0);
        let figure = Figure::new("inbox");
        Arc::new(Self { primitives, namespace, party_kinds, index: Mutex::default(), figure, changes, changes_held })
    }

    /// Keeps the table up while it runs: woken by a Message, a Convoy, one of the kinds that say who
    /// is a person, and a change of a convoy's notes.
    pub async fn follow(self: Arc<Self>) {
        let kinds = [Resource::<Message>::CODE, Resource::<Convoy>::CODE].into_iter().chain(self.party_kinds.iter().copied());
        let mut watch = match EngineWatch::start(Arc::clone(self.primitives.service()), kinds) {
            Ok(watch) => watch,
            Err(error) => {
                tracing::warn!(%error, "the inbox table is not followed; it is brought up to date as it is read");
                return;
            }
        };
        let mut notes = self.reads().and_then(|reads| Some(reads.convoys().ok()?.memory().subscribe()));
        loop {
            watch.take();
            if let Err(error) = self.catch_up().await {
                tracing::debug!(%error, "the inbox table is not up to date; the next change or read tries again");
            }
            tokio::select! {
                () = watch.woken() => {}
                () = noted(&mut notes) => {}
            }
        }
    }

    /// The bytes it says it holds.
    pub fn held_bytes(&self) -> i64 {
        self.figure.bytes() + self.changes_held.bytes()
    }

    /// None before the composition root installs them: no convoy's notes are read until then.
    fn reads(&self) -> Option<Arc<dyn LifecycleReads>> {
        self.primitives.keyed_reads().lifecycle().ok()
    }

    /// Brings the table up to what the views and the notes hold now.
    async fn catch_up(&self) -> Result<(), String> {
        let parties = match self.parties_changed()? {
            Some(through) => {
                let roles = self.primitives.roles(&self.namespace).await?;
                Some(Judged { parties: (roles, self.primitives.person_inboxes(&self.namespace).await?), through })
            }
            None => None,
        };
        let reads = self.reads();
        let memory = reads.as_ref().and_then(|reads| Some(reads.convoys().ok()?.memory()));
        let mut index = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        let caught_up = self.pass(&mut index, parties, memory);
        if caught_up.is_err() {
            // Its positions may be past changes it did not take: every home is loaded again.
            *index = Index { sequence: index.sequence, ..Index::default() };
        }
        let trees = index.held.heap_bytes() + index.filed.heap_bytes() + index.counts.heap_bytes();
        self.figure.set(trees + index.judged_by.heap_bytes(), index.held.len());
        caught_up
    }

    fn views(&self) -> Result<ViewRead, String> {
        Views::of(&self.primitives.service().store()).and_then(|views| views.read()).map_err(|error| error.to_string())
    }

    /// Where the views stand, once what says who the parties are may have changed since they were
    /// last read.
    fn parties_changed(&self) -> Result<Option<BTreeMap<String, u64>>, String> {
        let read = self.views()?;
        let through = read.watermarks();
        let index = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        let unchanged = |held: &Judged| {
            let same = |home: &String| {
                held.through
                    .get(home)
                    .is_some_and(|at| read.changed_at(&self.party_kinds, home, *at).is_ok_and(|changed| changed.is_empty()))
            };
            through.keys().all(same)
        };
        Ok((!index.judged_by.as_ref().is_some_and(unchanged)).then_some(through))
    }

    fn pass(&self, index: &mut Index, parties: Option<Judged>, memory: Option<&ConvoyMemory>) -> Result<(), String> {
        const MESSAGE: KindCode = Resource::<Message>::CODE;
        let read = self.views()?;
        let anew = parties.as_ref().map(|judged| index.judged_anew(&judged.parties)).unwrap_or_default();
        let before = index.read.take().zip(index.judged_by.clone());
        let judged = parties.or_else(|| index.judged_by.take()).ok_or("the inbox was loaded again as its parties were read")?;
        let was = before.as_ref().map(|(read, judged)| Reader::new(read, judged));
        let is = Reader::new(&read, &judged);

        let mut due: BTreeSet<(String, String)> = BTreeSet::new();
        let mut launches = BTreeSet::new();
        let mut loaded = BTreeSet::new();
        for home in read.homes() {
            let since = was.as_ref().and_then(|was| was.read.watermark(home));
            match since.map(|since| read.changed_at(&[MESSAGE, Resource::<Convoy>::CODE], home, since)) {
                Some(Ok(changed)) => {
                    for identity in changed {
                        if identity.kind == MESSAGE {
                            let answered = replies_to(&read.in_place(), &identity.name, home);
                            due.extend(answered.map(|original| (original.home, original.name)));
                            due.insert((home.to_owned(), identity.name));
                        } else {
                            launches.insert(identity.name);
                        }
                    }
                }
                Some(Err(_)) | None => drop(loaded.insert(home.to_owned())),
            }
        }
        let mut every_stall = false;
        let mut noted = BTreeSet::new();
        if let Some(memory) = memory {
            // Read before the names: a change between the two is named again, never missed.
            let notes = memory.notes_read();
            match memory.noted_since(index.notes.as_ref()) {
                Ok(names) => noted = names,
                Err(_) => every_stall = true,
            }
            index.notes = Some(notes);
        }
        if let Some(was) = &was {
            let mut keys = Vec::new();
            let under = |columns: &[&str], key: String| {
                let index = index_of(columns);
                (0..STATES.len()).map(move |part| key_of(&Selection { part, index, key: vec![key.clone()] }))
            };
            keys.extend(every_stall.then(|| stalled_in(None)));
            keys.extend(noted.iter().chain(&launches).map(|launch| stalled_in(Some(launch))));
            for convoy in launches.iter().filter_map(|launch| renamed(was.read, &read, launch)) {
                keys.extend(under(&["convoy"], convoy.to_string()));
            }
            for party in anew.iter().map(|address| was.called(address)).collect::<BTreeSet<_>>() {
                keys.extend(under(&["from"], party.clone()).chain(under(&["to"], party)));
            }
            due.extend(keys.into_iter().flat_map(|key| index.named(was.read, key)));
        }
        // A loaded home's are each decided as it is loaded.
        due.retain(|(home, _)| !loaded.contains(home));

        let notes = memory.map(|memory| (memory, self.primitives.home()));
        let decided = |name: &str, home: &str| -> Result<Option<Decided>, String> {
            let Some(letter) = is.letter(name, home)? else { return Ok(None) };
            let state = is.state(&letter, notes)?;
            let row = is.row(&letter, state)?;
            let held = Held { state, digest: hashed(&row) };
            Ok(Some(Decided { id: letter.found.arrival, filed: is.filed(&letter, state), held, row }))
        };
        let (mut messages, mut filed) = (Vec::new(), Vec::new());
        for home in &loaded {
            if let Some(was) = &was {
                for name in was.read.names(MESSAGE, "", home) {
                    index.remove(was, name, home)?;
                }
            }
            // One that cannot be read is in no inbox, as the listing leaves it out.
            for name in read.names(MESSAGE, "", home) {
                if let Some(message) = decided(name, home)? {
                    messages.push((message.id, message.held));
                    filed.extend(message.filed);
                }
            }
        }
        if !loaded.is_empty() {
            index.load(messages, filed);
        }
        for (home, name) in due {
            let before = was.as_ref().map(|was| index.remove(was, &name, &home)).transpose()?.flatten();
            let after = decided(&name, &home)?;
            let changed = before.as_ref().map(|(_, held)| held.digest) != after.as_ref().map(|after| after.held.digest);
            if changed {
                index.sequence += 1;
                if loaded.is_empty() && self.changes.receiver_count() > 0 {
                    let row = |was: &Reader<'_>, (letter, held): &(Letter, Held)| Ok::<_, String>(was.row(letter, held.state)?.written());
                    let before = was.as_ref().zip(before.as_ref()).map(|(was, before)| row(was, before)).transpose()?;
                    let after = after.as_ref().map(|after| after.row.written());
                    drop(self.changes.send(Arc::new(KeyedChange::Row { sequence: index.sequence, before, after })));
                }
            }
            if let Some(Decided { id, held, filed, .. }) = after {
                index.insert(id, held, filed);
            }
        }
        (index.read, index.judged_by) = (Some(read), Some(judged));
        if !loaded.is_empty() {
            index.sequence += 1;
            drop(self.changes.send(Arc::new(KeyedChange::Reset { sequence: index.sequence })));
        }
        Ok(())
    }
}

/// A message decided: what the table holds of it, where it is filed, and its row.
struct Decided {
    id: i64,
    held: Held,
    filed: Vec<Filed>,
    row: InboxRow,
}

/// Resolves at a change of any convoy's notes, taking those already behind it.
async fn noted(notes: &mut Option<broadcast::Receiver<String>>) {
    use broadcast::error::{RecvError, TryRecvError};
    let Some(receiver) = notes else { return std::future::pending().await };
    if receiver.recv().await == Err(RecvError::Closed) {
        *notes = None;
        return;
    }
    while !matches!(receiver.try_recv(), Err(TryRecvError::Empty | TryRecvError::Closed)) {}
}

/// The place of the row whose values of the table's order are `values`.
fn placed(values: &[Value]) -> Option<Place<'_>> {
    let [state, at, home, address] = values else { return None };
    let part = STATES.iter().position(|name| state.as_str() == Some(name))?;
    let at = at.as_str()?.parse::<chrono::DateTime<chrono::Utc>>().ok()?;
    Some((part, Reverse(CreatedAt::from_datetime(&at).nanos()), home.as_str()?, address.as_str()?))
}

/// The inbox table: messages, each row's subject the message itself.
pub(crate) fn description() -> TableSet {
    let mut set = <InboxRow as Describe>::table_set();
    let table = &mut set.tables[0];
    table.name = INBOX.to_owned();
    table.declare_subject(Some(AddressKind::Message.token()), "address");
    table.described.extend([
        Described::Titled {
            title: "Inbox",
            holds: "The messages to and from people and crews: what waits for an answer, and what is done.",
        },
        Described::Link { table: "inbox", fields: &[("in_reply_to", "address")] },
        Described::Role { column: "title", role: "caption" },
        Described::Role { column: "place", role: "place" },
        Described::Role { column: "body", role: "body" },
        Described::Role { column: "at", role: "past" },
        Described::Role { column: "evidence", role: "links" },
        Described::Role { column: "state", role: "badge" },
        Described::Role { column: "kind", role: "badge" },
        Described::About {
            column: "convoy",
            kind: AddressKind::Convoy.token(),
            fills: const { &[("role", "subject", AddressKind::Role.token())] },
        },
    ]);
    set
}

#[async_trait]
impl KeyedTable for InboxView {
    fn description(&self) -> TableSet {
        description()
    }

    fn shape(&self) -> KeyedShape {
        SHAPE
    }

    async fn read(&self, reads: &[KeyedRead]) -> Result<(Vec<KeyedRows>, u64), String> {
        self.catch_up().await?;
        let index = self.index.lock().unwrap_or_else(PoisonError::into_inner);
        Ok((reads.iter().map(|read| index.read(read)).collect::<Result<_, _>>()?, index.sequence))
    }

    fn changes(&self) -> broadcast::Receiver<Arc<KeyedChange>> {
        self.changes.subscribe()
    }
}
