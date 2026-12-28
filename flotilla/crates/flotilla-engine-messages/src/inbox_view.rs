//! The `inbox` table: every message this home holds, read by who it is to or from, or by what it
//! is about, and whether it still waits on its receiver. Waiting is decided here alone.
//!
//! Its rows are kept up by change: each home's Messages and Convoys are followed by their
//! positions in the views, and the convoys' notes by their count, so a read or a wake looks only at
//! the messages something happened to. A home's messages are read whole once, when it is first
//! seen or its store was loaded again.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    ops::Bound,
    sync::{Arc, Mutex, PoisonError},
};

use async_trait::async_trait;
use flotilla_address::{Address, Kind as AddressKind};
use flotilla_engine_store::store::StoreError;
use flotilla_engine_store::{
    views::{Found, ViewRead, Views},
    watch::EngineWatch,
};
use flotilla_protocol::table::Row;
use flotilla_resources::{
    convoy::engine::{convoy_records, launch_address},
    convoy_records::ConvoyMemory,
    engine_records::UnloggedRead,
    lifecycle_reads::LifecycleReads,
};
use flotilla_schema::{CreatedAt, Describe, Described, Kind, KindCode, RowWriter, TableSet};
use flotilla_state_machines::{
    machines::{
        agent_session::{AgentSession, AgentSessionSpec},
        convoy::{Convoy, ConvoyId, ConvoySpec},
        message::{Expectation, Message, MessageBody, MessageRef, MessageSpec, MessageState, Relation},
    },
    Resource,
};
use flotilla_store::keyed_table::{KeyedChange, KeyedRead, KeyedRows, KeyedShape, KeyedTable, Selection};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::{
    attention::{answer_receiver, convoy_of, drifted_convoy},
    line::{self, Stop},
    moot,
    roles::{FleetRoles, TURN_RULES},
    session_address,
    sweep::{ended_convoy, replies_to},
    MessagePrimitives, PERSON,
};

pub const INBOX: &str = "inbox";

/// Changes a slow watcher may fall behind by before it reads again.
const CHANGES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
#[derive(Describe)]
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
    /// else the name of what it is about: as it was when the message last changed.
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
    let index = SHAPE.indexes.iter().position(|columns| *columns == [column]).expect("an index by the column");
    let selection = Selection { part: State::Waiting as usize, index, key: vec![value.to_owned()] };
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

/// A message's key: its home and its record name, which is its address.
type Id = (String, String);

/// A row's place in its part of an index: the newest first.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    at: Reverse<i64>,
    id: Id,
}

struct Entry {
    place: Arc<Place>,
    address: Address,
    message: Arc<Resource<Message>>,
    state: State,
    kind: &'static str,
    subject: Option<Address>,
    convoy: Option<Address>,
    title: String,
    /// Its `place` column.
    called: Option<String>,
    from: String,
    to: String,
    to_person: bool,
    answerable: bool,
    relaunches: Option<String>,
    evidence: Option<Value>,
    /// The records of the convoy whose stall it tells of.
    stalled: Vec<String>,
}

impl Entry {
    /// Whether it serves the row `other` does: a message's body never changes.
    fn serves(&self, other: &Entry) -> bool {
        (self.state, self.kind, self.to_person) == (other.state, other.kind, other.to_person)
            && (&self.title, &self.called) == (&other.title, &other.called)
            && (self.answerable, &self.relaunches) == (other.answerable, &other.relaunches)
            && (&self.from, &self.to, &self.evidence) == (&other.from, &other.to, &other.evidence)
    }

    /// Its value of an index's column.
    fn column(&self, name: &str) -> Option<String> {
        match name {
            "address" => Some(self.address.to_string()),
            "in_reply_to" => self.message.spec().in_reply_to.as_ref().map(|original| original.name.to_string()),
            "from" => Some(self.from.clone()),
            "to" => Some(self.to.clone()),
            "subject" => self.subject.as_ref().map(Address::to_string),
            "convoy" => self.convoy.as_ref().map(Address::to_string),
            _ => None,
        }
    }

    /// Where it is indexed: each index whose every column it has.
    fn keys(&self) -> impl Iterator<Item = Selection> + '_ {
        SHAPE.indexes.iter().enumerate().filter_map(|(index, columns)| {
            let key = columns.iter().map(|column| self.column(column)).collect::<Option<Vec<_>>>()?;
            Some(Selection { part: self.state as usize, index, key })
        })
    }

    fn row(&self) -> Row {
        let spec = self.message.spec();
        let row = InboxRow {
            home: self.place.id.0.clone(),
            address: self.address.clone(),
            state: STATES[self.state as usize].to_owned(),
            kind: self.kind.to_owned(),
            title: self.title.clone(),
            place: self.called.clone(),
            subject: self.subject.clone(),
            convoy: self.convoy.clone(),
            sender: spec.sender.clone(),
            receiver: spec.inbox.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            to_person: self.to_person,
            answerable: self.answerable,
            relaunches: self.relaunches.clone(),
            waits_on: (self.state == State::Waiting).then(|| self.to.clone()),
            expects: match &spec.expectation {
                Expectation::Nothing => "nothing".to_owned(),
                Expectation::Reply => "a reply".to_owned(),
                Expectation::Outcome { condition } => format!("the outcome {condition}"),
            },
            at: CreatedAt(self.place.at.0).to_datetime(),
            in_reply_to: self.column("in_reply_to"),
            body: body(spec),
            evidence: self.evidence.clone(),
        };
        RowWriter::rows(INBOX, [&row]).remove(INBOX).and_then(|mut rows| rows.pop()).unwrap_or_default()
    }
}

/// What a message says, as Markdown: a typed request as the JSON of its fields.
fn body(spec: &MessageSpec) -> String {
    match spec.body.value() {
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
fn started_as(convoy: &Address, launch: Option<&ConvoySpec>) -> String {
    launch.and_then(|spec| spec.role.as_ref().or(spec.title.as_ref())).map_or_else(|| convoy.name().to_owned(), |name| name.to_string())
}

/// `name`, a convoy's, with the role of `crew` where the convoy launched as `launch` has several.
fn with_crew(name: &str, crew: Option<&Address>, launch: Option<&ConvoySpec>) -> String {
    let crew = crew.filter(|crew| crew.kind() == AddressKind::Role && launch.is_some_and(|launch| launch.seats.iter().count() > 1));
    crew.map_or_else(|| name.to_owned(), |crew| format!("{name}, {}", crew.name()))
}

/// What deciding a message reads beside its record.
struct Judge<'a> {
    read: &'a ViewRead,
    roles: &'a FleetRoles,
    people: &'a BTreeSet<Address>,
    /// The notes this home holds of its own convoys, and its name.
    notes: Option<(&'a ConvoyMemory, &'a str)>,
}

impl Judge<'_> {
    fn entry(&self, found: Found<Resource<Message>>) -> Result<Option<Entry>, String> {
        let message = found.value;
        let spec = message.spec();
        let Some(address) = found.name.parse::<Address>().ok().filter(|address| address.kind() == AddressKind::Message) else {
            tracing::debug!(message_name = %found.name, "a message whose name is no address is in no inbox");
            return Ok(None);
        };
        let tells = moot::Tells::of(self.roles, &found.name, spec);
        let stall = tells.as_ref().and_then(|tells| tells.stall.clone());
        let (subject, convoy) = about(spec, stall.as_ref());
        let to_whom = |address: &Address| if self.people.contains(address) { PERSON.to_owned() } else { address.to_string() };
        let stalled = stall.as_ref().map(convoy_records).unwrap_or_default();
        let title = self.title(&found.name, spec, stall.as_ref());
        let withdrawn = matches!(message.state(), MessageState::Dropped { .. });
        Ok(Some(Entry {
            state: self.state(&message, &found.home, tells.as_ref())?,
            kind: self.kind(&found.name, spec, stall.is_some()),
            evidence: stall.as_ref().map(|stall| self.evidence(stall)).transpose()?,
            place: Arc::new(Place { at: Reverse(found.created_at.nanos()), id: (found.home.to_string(), found.name) }),
            address,
            title,
            called: self.called(subject.as_ref(), convoy.as_ref()),
            subject,
            convoy,
            from: to_whom(&spec.sender),
            to: to_whom(&spec.inbox),
            to_person: self.people.contains(&spec.inbox),
            answerable: !withdrawn && answer_receiver(self.roles, spec).is_ok(),
            relaunches: drifted_convoy(self.roles, spec).filter(|_| !withdrawn).and_then(|_| standing_role(spec)),
            stalled,
            message,
        }))
    }

    fn state(&self, message: &Resource<Message>, home: &str, tells: Option<&moot::Tells>) -> Result<State, String> {
        let answerable = !matches!(message.spec().expectation, Expectation::Outcome { .. });
        let original = MessageRef::new(message.name(), home);
        // A reply that cannot be read is still the reply.
        let replies = || self.read.select::<_, Resource<Message>>(&MessageSpec::by_reply(&original)).map_err(|error| error.to_string());
        if matches!(message.state(), MessageState::Dropped { .. }) || (answerable && !replies()?.is_empty()) {
            return Ok(State::Over);
        }
        if !matches!(message.state(), MessageState::Settled { .. }) {
            return Ok(State::Waiting);
        }
        let holds = message.spec().expectation == Expectation::Nothing
            && moot::acknowledged(message).zip(tells).is_some_and(|(at, tells)| {
                let running = tells.while_running.as_ref().filter(|convoy| !ended_convoy(self.read, convoy));
                running.zip(self.notes).is_some_and(|(convoy, (notes, here))| {
                    convoy_records(convoy)
                        .iter()
                        .filter(|name| self.read.version(Resource::<Convoy>::CODE, name, here).is_some())
                        .any(|name| tells.still_holds(&notes.get(name).stalls, at))
                })
            });
        Ok(if holds { State::SetAside } else { State::Over })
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
            _ if spec.subject().is_some_and(|subject| subject.address.kind() == AddressKind::Session) => "fault",
            // The turn rules tell a person of nothing else but turns held until they rule on them.
            Expectation::Nothing if role == Some(TURN_RULES.name) => "approval",
            Expectation::Nothing if role.is_some() => "fault",
            Expectation::Nothing => "message",
        }
    }

    /// The newest launch of `convoy` any home holds, of those that read.
    fn launch(&self, convoy: &Address) -> Option<Found<Resource<Convoy>>> {
        let names = convoy_records(convoy);
        names.iter().flat_map(|name| self.read.named::<Resource<Convoy>>(name).found).max_by_key(|launch| launch.created_at)
    }

    /// What the message asks, or why the crew it is about stopped, in a line.
    fn title(&self, name: &str, spec: &MessageSpec, stall: Option<&Address>) -> String {
        let said = body(spec);
        let line = if let Some(receiver) = flotilla_inbox::undelivered_to(name, spec) {
            let whom = convoy_of(&receiver).map_or_else(
                || receiver.name().to_owned(),
                |convoy| {
                    format!(
                        "{} in {}",
                        receiver.name(),
                        started_as(&convoy, self.launch(&convoy).as_ref().map(|launch| launch.value.spec()))
                    )
                },
            );
            let undelivered = format!("Not delivered to {whom}");
            let original = spec.subject().and_then(|original| {
                let name = original.address.as_str();
                let original = self.read.named::<Resource<Message>>(name).found.into_iter().next()?.value;
                let stall = moot::Tells::of(self.roles, name, original.spec()).and_then(|tells| tells.stall);
                Some(self.title(name, original.spec(), stall.as_ref()))
            });
            match original.as_deref().or_else(|| flotilla_inbox::quoted_beginning(&said)) {
                Some(original) => format!("{undelivered}: {original}"),
                None => undelivered,
            }
        } else if stall.is_some() || (spec.relation == Relation::Supervisor && line::escalates(&said)) {
            let (_, convoy) = about(spec, stall);
            let work = || self.work(stall.unwrap_or(&spec.sender), convoy.as_ref());
            match line::stop(&said) {
                Stop::Said(reason) => reason.to_owned(),
                Stop::Idle => format!("Stopped without finishing {}", work()),
                Stop::NeedsInput => format!("Waiting for input in {}", work()),
                Stop::SessionEnded(why) => format!("Session ended in {}: {why}", work()),
            }
        } else {
            line::first(&said).to_owned()
        };
        line::cut(&line)
    }

    /// What the convoy was started as, with the name of `crew` in a convoy of several.
    fn work(&self, crew: &Address, convoy: Option<&Address>) -> String {
        let Some(convoy) = convoy else { return "its work".to_owned() };
        let launch = self.launch(convoy);
        let spec = launch.as_ref().map(|launch| launch.value.spec());
        with_crew(&started_as(convoy, spec), Some(crew), spec)
    }

    fn called(&self, subject: Option<&Address>, convoy: Option<&Address>) -> Option<String> {
        let Some(convoy) = convoy else { return subject.map(|subject| subject.name().to_owned()) };
        let launch = self.launch(convoy);
        let spec = launch.as_ref().map(|launch| launch.value.spec());
        let name = spec
            .and_then(|spec| spec.title.as_ref().or(spec.role.as_ref()))
            .map_or_else(|| convoy.name().to_owned(), |name| name.to_string());
        Some(with_crew(&name, subject, spec))
    }

    /// What to look at of the crew stopped at `stall`: its session, its convoy and what that works
    /// on, each read by its key.
    fn evidence(&self, stall: &Address) -> Result<Value, String> {
        let mut links = Vec::new();
        let mut link = |rel: &str, address: Address| links.push(json!({"rel": rel, "address": address.to_string()}));
        let Some(launch) = convoy_of(stall).and_then(|convoy| self.launch(&convoy)) else { return Ok(json!([])) };
        if stall.kind() == AddressKind::Role {
            let convoy = ConvoyId::new(launch.name.as_str(), launch.home.as_ref());
            let sessions =
                self.read.select::<_, Resource<AgentSession>>(&AgentSessionSpec::by_convoy(&convoy)).map_err(|error| error.to_string())?;
            let session = sessions
                .found
                .into_iter()
                .filter(|session| session.value.spec().role.as_deref() == Some(stall.name()))
                .max_by_key(|session| session.created_at);
            let address = session.and_then(|session| session_address(&launch.home, &launch.name, stall.name(), &session.name));
            address.into_iter().for_each(|address| link("session", address));
        }
        let spec = launch.value.spec();
        launch_address(&spec.project, &launch.name).into_iter().for_each(|address| link("convoy", address));
        let subjects = spec.subjects.iter().map(|row| &row.record).filter(|subject| !subject.unlinked);
        subjects.for_each(|subject| link("subject", subject.subject.clone()));
        Ok(Value::Array(links))
    }
}

/// Who the messages are read as from and to.
type Parties = (FleetRoles, BTreeSet<Address>);

/// The parties the rows were judged by, and where the views stood as they were read.
#[derive(Clone)]
struct Judged {
    parties: Parties,
    through: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Index {
    entries: BTreeMap<Id, Entry>,
    /// Each index's rows, under each key, in each part.
    rows: BTreeMap<Selection, BTreeSet<Arc<Place>>>,
    /// The messages telling of a stall, by the records of the convoy it is in.
    stalled: BTreeMap<String, BTreeSet<Id>>,
    /// The messages sent from and to each address.
    parties: BTreeMap<Address, BTreeSet<Id>>,
    /// The position each home is read through.
    through: BTreeMap<String, u64>,
    notes: Option<UnloggedRead>,
    judged_by: Option<Judged>,
    sequence: u64,
}

impl Index {
    fn remove(&mut self, id: &Id) -> Option<Entry> {
        let entry = self.entries.remove(id)?;
        for key in entry.keys() {
            take(&mut self.rows, &key, &entry.place);
        }
        for convoy in &entry.stalled {
            take(&mut self.stalled, convoy, id);
        }
        for party in [&entry.message.spec().sender, &entry.message.spec().inbox] {
            take(&mut self.parties, party, id);
        }
        Some(entry)
    }

    fn insert(&mut self, entry: Entry) {
        let id = entry.place.id.clone();
        for key in entry.keys() {
            self.rows.entry(key).or_default().insert(Arc::clone(&entry.place));
        }
        for convoy in &entry.stalled {
            self.stalled.entry(convoy.clone()).or_default().insert(id.clone());
        }
        for party in [&entry.message.spec().sender, &entry.message.spec().inbox] {
            self.parties.entry(party.clone()).or_default().insert(id.clone());
        }
        self.entries.insert(id, entry);
    }

    fn read(&self, KeyedRead { selections, after, take }: &KeyedRead) -> Result<KeyedRows, String> {
        let after = after.as_ref().map(|values| placed(values).ok_or("the cursor names no place in the inbox")).transpose()?;
        let mut count = 0;
        let mut places: Vec<(usize, &Arc<Place>)> = Vec::new();
        for selection in selections {
            let Some(rows) = self.rows.get(selection) else { continue };
            count += rows.len() as u64;
            let from = match &after {
                Some((part, _)) if selection.part < *part => continue,
                Some((part, place)) if selection.part == *part => Bound::Excluded(place),
                _ => Bound::Unbounded,
            };
            places.extend(rows.range::<Place, _>((from, Bound::Unbounded)).take(*take).map(|place| (selection.part, place)));
        }
        places.sort();
        places.dedup();
        places.truncate(*take);
        Ok(KeyedRows { rows: places.iter().filter_map(|(_, place)| self.entries.get(&place.id)).map(Entry::row).collect(), count })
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

/// Takes `value` from the set under `key`, and the set once it is empty.
fn take<K: Ord, V: Ord>(sets: &mut BTreeMap<K, BTreeSet<V>>, key: &K, value: &V) {
    if let Some(set) = sets.get_mut(key) {
        set.remove(value);
        if set.is_empty() {
            sets.remove(key);
        }
    }
}

/// The `inbox` table of one home, over the messages of one namespace's fleet.
pub struct InboxView {
    primitives: Arc<MessagePrimitives>,
    namespace: String,
    /// The kinds that say who is a person and what each fleet role is.
    party_kinds: Vec<KindCode>,
    index: Mutex<Index>,
    changes: broadcast::Sender<Arc<KeyedChange>>,
}

impl InboxView {
    pub fn new(primitives: Arc<MessagePrimitives>, namespace: String, party_kinds: Vec<KindCode>) -> Arc<Self> {
        Arc::new(Self { primitives, namespace, party_kinds, index: Mutex::default(), changes: broadcast::channel(CHANGES).0 })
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
        let read = self.views()?;

        let anew = parties.as_ref().map(|judged| index.judged_anew(&judged.parties)).unwrap_or_default();
        let mut due: BTreeSet<Id> = anew.iter().filter_map(|address| index.parties.get(address)).flatten().cloned().collect();
        let mut launches = BTreeSet::new();
        let mut loaded = Vec::new();
        for (home, through) in read.watermarks() {
            let changed = index
                .through
                .get(&home)
                .map(|since| read.changed_at(&[Resource::<Message>::CODE, Resource::<Convoy>::CODE], &home, *since));
            match changed {
                Some(Ok(changed)) => {
                    for identity in changed {
                        if identity.kind == Resource::<Message>::CODE {
                            let answered = replies_to(&read, &identity.name, &home);
                            due.extend(answered.map(|original| (original.home, original.name)));
                            due.insert((home.clone(), identity.name));
                        } else {
                            launches.insert(identity.name);
                        }
                    }
                }
                Some(Err(_)) | None => loaded.push(home.clone()),
            }
            index.through.insert(home, through);
        }
        if let Some(memory) = memory {
            // Read before the names: a change between the two is named again, never missed.
            let notes = memory.notes_read();
            match memory.noted_since(index.notes.as_ref()) {
                Ok(noted) => launches.extend(noted),
                Err(_) => launches.extend(index.stalled.keys().cloned()),
            }
            index.notes = Some(notes);
        }
        due.extend(launches.iter().filter_map(|launch| index.stalled.get(launch)).flatten().cloned());

        if parties.is_some() {
            index.judged_by = parties;
        }
        let Some(Judged { parties: (roles, people), .. }) = index.judged_by.clone() else {
            return Err("the inbox was loaded again as its parties were read".into());
        };
        let judge = Judge { read: &read, roles: &roles, people: &people, notes: memory.map(|memory| (memory, self.primitives.home())) };
        for home in &loaded {
            let gone: Vec<Id> =
                index.entries.range((home.clone(), String::new())..).map(|(id, _)| id).take_while(|id| id.0 == *home).cloned().collect();
            gone.iter().for_each(|id| drop(index.remove(id)));
            // One that cannot be read is in no inbox, as the listing leaves it out.
            for found in read.every::<Resource<Message>>(home).found {
                if let Some(entry) = judge.entry(found)? {
                    index.insert(entry);
                }
            }
        }
        for id in due {
            let next = match read.found::<Resource<Message>>(&id.1, &id.0) {
                Ok(Some(found)) => judge.entry(found)?,
                Ok(None) | Err(StoreError::Unreadable { .. }) => None,
                Err(error) => return Err(error.to_string()),
            };
            let before = index.remove(&id);
            let same = match (&before, &next) {
                (Some(before), Some(next)) => before.serves(next),
                (None, None) => true,
                _ => false,
            };
            let rows = (!same && loaded.is_empty() && self.changes.receiver_count() > 0)
                .then(|| (before.as_ref().map(Entry::row), next.as_ref().map(Entry::row)));
            if let Some(next) = next {
                index.insert(next);
            }
            if !same {
                index.sequence += 1;
            }
            if let Some((before, after)) = rows {
                drop(self.changes.send(Arc::new(KeyedChange::Row { sequence: index.sequence, before, after })));
            }
        }
        if !loaded.is_empty() {
            index.sequence += 1;
            drop(self.changes.send(Arc::new(KeyedChange::Reset { sequence: index.sequence })));
        }
        Ok(())
    }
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

/// The part and place of the row whose values of the table's order are `values`.
fn placed(values: &[Value]) -> Option<(usize, Place)> {
    let [state, at, home, address] = values else { return None };
    let part = STATES.iter().position(|name| state.as_str() == Some(name))?;
    let at = at.as_str()?.parse::<chrono::DateTime<chrono::Utc>>().ok()?;
    let id = (home.as_str()?.to_owned(), address.as_str()?.to_owned());
    Some((part, Place { at: Reverse(CreatedAt::from_datetime(&at).nanos()), id }))
}

/// The inbox table: messages, each row's subject the message itself.
pub(crate) fn description() -> TableSet {
    let mut set = <InboxRow as Describe>::table_set();
    let table = &mut set.tables[0];
    table.name = INBOX.to_owned();
    table.declare_subject(Some(AddressKind::Message.token()), "address");
    table.described.extend([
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
