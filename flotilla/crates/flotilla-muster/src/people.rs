//! The people one machine holds: a keeper over `muster.sqlite`, and which roster is its fleet's.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError, RwLock},
    time::{Duration, Instant},
};

use muster::{ChangeId, Device, Fingerprint, FleetId, Have, Keeper, Key, Outcome, PersonId, Record, ShortName, Signed, Who};
use muster_sqlite::{SqliteStore, FILE_NAME};
use tokio::sync::watch;
use tracing::{info, warn};

use crate::exchange::{Asker, Exchange, Exchanged, FleetHome, FleetSays, NotKept};

/// The records themselves, for what a machine drafts from them.
pub type Records = Keeper<SqliteStore>;

/// What the fleet's charter says of its people. Without a roster the charter lists them itself, and
/// Muster decides nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Charter {
    pub fleet: Option<String>,
    /// The fleet's homes, by their instances' fingerprints: which fleet of its name it is.
    pub homes: BTreeSet<String>,
    pub roster: Option<FleetId>,
    /// Whom the names in records from before the move meant.
    pub names_before: BTreeMap<String, PersonId>,
    /// Before the move, the people the charter lists, each with their instances' fingerprints.
    pub listed: BTreeMap<String, Vec<String>>,
}

/// Whom a Tender instance acts for, as the fleet's roster has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    Person(PersonId),
    /// Nobody in the fleet has this key.
    NotKnown,
    /// Two people list it, so it is taken for neither.
    Contested,
}

/// Someone in the fleet now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FleetPerson {
    pub id: PersonId,
    pub name: ShortName,
    /// Someone else in the fleet has the name too, so it finds nobody.
    pub name_shared: bool,
    pub devices: BTreeMap<Key, Device>,
}

/// The Tender keys a home should trust, and those it should no longer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustedKeys {
    /// By fingerprint, with what to call the instance.
    pub wanted: BTreeMap<String, (Key, String)>,
    /// Once listed by someone the fleet has named, and not now. A key never listed is in neither.
    pub gone: BTreeSet<String>,
}

/// The people this machine holds. Every read is of memory; a change is on disk before it counts.
#[derive(Debug)]
pub struct People {
    path: Option<PathBuf>,
    records: Mutex<Result<Records, Unopened>>,
    charter: RwLock<Charter>,
    /// The roster of a charter not yet taken, as this machine doesn't hold it: asked for too.
    awaited: RwLock<Option<FleetId>>,
    /// The fleet's homes whose keys this machine's Tender knows.
    homes: RwLock<Vec<FleetHome>>,
    changed: watch::Sender<u64>,
}

/// Why there are no records, a file that is damaged, busy or another build's, and when that was found.
#[derive(Debug)]
struct Unopened {
    reason: String,
    at: Instant,
}

/// How long a file that did not open is left before a read tries it again.
const REOPEN_AFTER: Duration = Duration::from_secs(5);

fn opened(path: Option<&Path>) -> Result<Records, String> {
    let store = path.map_or_else(SqliteStore::in_memory, SqliteStore::open);
    let named = || path.map_or_else(|| "the fleet's people".to_owned(), |path| path.display().to_string());
    let store = store.map_err(|error| format!("{}: {error}", named()))?;
    Keeper::open(store).map_err(|error| format!("{}: {error}", named()))
}

impl Unopened {
    fn now(reason: String) -> Self {
        Self { reason, at: Instant::now() }
    }
}

impl People {
    /// The people held in `state_dir`, whose file is made when there is none. One that does not open
    /// is left as it is, and until it does nobody is known: said here, and to whoever is refused.
    pub fn open(state_dir: &Path) -> Self {
        let path = state_dir.join(FILE_NAME);
        let records = opened(Some(&path));
        if let Err(reason) = &records {
            warn!(%reason, "the fleet's people could not be read");
        }
        Self::of(Some(path), records)
    }

    /// People gone when this is dropped, for a daemon that keeps no state.
    pub fn in_memory() -> Self {
        Self::of(None, opened(None))
    }

    fn of(path: Option<PathBuf>, records: Result<Records, String>) -> Self {
        Self {
            path,
            records: Mutex::new(records.map_err(Unopened::now)),
            charter: RwLock::default(),
            awaited: RwLock::default(),
            homes: RwLock::default(),
            changed: watch::Sender::new(0),
        }
    }

    /// The records. Those that could not be read are tried again here once in a while, as what was
    /// in the way may have gone.
    fn records(&self) -> MutexGuard<'_, Result<Records, Unopened>> {
        let mut held = self.records.lock().unwrap_or_else(PoisonError::into_inner);
        if matches!(&*held, Err(unopened) if unopened.at.elapsed() >= REOPEN_AFTER) {
            *held = opened(self.path.as_deref()).map_err(Unopened::now);
            if held.is_ok() {
                info!("the fleet's people can be read again");
                self.changed.send_modify(|count| *count += 1);
            }
        }
        held
    }

    /// Reads the records with `read`, or says why there are none.
    pub fn read<T>(&self, read: impl FnOnce(&Records) -> T) -> Result<T, String> {
        self.records().as_ref().map(read).map_err(|unopened| unopened.reason.clone())
    }

    /// Counts up at each change to the records or to what the charter says of them.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn charter(&self) -> Charter {
        self.charter.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Takes what the charter now says.
    pub fn chartered(&self, charter: Charter) {
        let mut held = self.charter.write().unwrap_or_else(PoisonError::into_inner);
        if *held != charter {
            *held = charter;
            drop(held);
            self.changed.send_modify(|count| *count += 1);
        }
    }

    /// Why this home does not take a charter that names the roster `named` yet. That roster is asked
    /// of the other homes from here on, and [`Self::changes`] counts when it comes.
    pub fn charter_refusal(&self, named: Option<&str>) -> Option<String> {
        let roster = named.and_then(|named| named.parse().ok().map(FleetId));
        let awaited = roster.filter(|roster| !self.holds(roster));
        let refusal = awaited.as_ref().map(|roster| {
            let unread = self.read(|_| ()).err().map(|reason| format!(" ({reason})")).unwrap_or_default();
            format!(
                "names the roster `{roster}` for its people, which this home does not hold yet{unread}: its charter stays as it was until \
                 another home, or `flotilla people sync` on a machine that has the roster, gives it"
            )
        });
        let mut held = self.awaited.write().unwrap_or_else(PoisonError::into_inner);
        if *held != awaited {
            *held = awaited;
            drop(held);
            self.changed.send_modify(|count| *count += 1);
        }
        refusal
    }

    /// Tells who the fleet's homes are, for a person's machine to trust.
    pub fn tell_homes(&self, homes: Vec<FleetHome>) {
        *self.homes.write().unwrap_or_else(PoisonError::into_inner) = homes;
    }

    fn says(&self, charter: &Charter) -> FleetSays {
        FleetSays {
            name: charter.fleet.clone(),
            home_instances: charter.homes.clone(),
            roster: charter.roster.clone(),
            names_before: charter.names_before.clone(),
            listed: charter.listed.clone(),
            homes: self.homes.read().unwrap_or_else(PoisonError::into_inner).clone(),
        }
    }

    /// The fleet's rosters here: what the charter names, and what it is about to.
    fn ours(&self) -> Ours {
        let awaited = self.awaited.read().unwrap_or_else(PoisonError::into_inner).clone();
        Ours { charter: self.charter(), awaited }
    }

    /// Whether this machine holds the roster `fleet`, and so can say who is in it.
    pub fn holds(&self, fleet: &FleetId) -> bool {
        self.read(|records| records.people(fleet).is_some()).unwrap_or(false)
    }

    /// The roster the charter names, while this machine doesn't hold it.
    pub fn lost(&self) -> Option<FleetId> {
        self.charter().roster.filter(|roster| !self.holds(roster))
    }

    // Who.

    /// Whom the Tender instance `fingerprint` acts for in the fleet, or why nobody can say.
    pub fn caller(&self, fingerprint: &str) -> Result<Caller, String> {
        let Some(roster) = self.charter().roster else { return Ok(Caller::NotKnown) };
        let Ok(fingerprint) = fingerprint.parse::<Fingerprint>() else { return Ok(Caller::NotKnown) };
        self.read(|records| caller(records, &roster, &fingerprint))
    }

    /// Everyone in the fleet now, by name; none before the move, or while the roster is not held.
    pub fn people(&self) -> Vec<FleetPerson> {
        let Some(roster) = self.charter().roster else { return Vec::new() };
        let people = self.read(|records| {
            let people = records.people(&roster).into_iter().flatten();
            let person = people.map(|(id, member)| FleetPerson {
                id: id.clone(),
                name: member.name.clone(),
                name_shared: member.name_shared,
                devices: member.devices.clone(),
            });
            person.collect::<Vec<_>>()
        });
        let mut people = people.unwrap_or_default();
        people.sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
        people
    }

    /// The Tender instances that get in as someone in the fleet.
    pub fn instances(&self) -> BTreeSet<String> {
        self.keys().wanted.into_keys().collect()
    }

    /// The Tender keys of the fleet's people, and those that were once.
    pub fn keys(&self) -> TrustedKeys {
        let Some(roster) = self.charter().roster else { return TrustedKeys::default() };
        let keys = self.read(|records| {
            let mut keys = TrustedKeys::default();
            // One this home can't see the end of is left alone: nothing says it is gone.
            let Some(people) = records.people(&roster) else { return keys };
            for (id, member) in people {
                for device in member.devices.values() {
                    for key in &device.seen_as {
                        let theirs = caller(records, &roster, &key.fingerprint()) == Caller::Person(id.clone());
                        if theirs {
                            let called = format!("{}-{}", member.name, device.label);
                            keys.wanted.insert(key.fingerprint().to_string(), (key.clone(), called));
                        }
                    }
                }
            }
            for person in records.ever_named(&roster) {
                for device in records.ever_listed(&person).into_values() {
                    for fingerprint in device.seen_as.iter().map(Key::fingerprint) {
                        if caller(records, &roster, &fingerprint) == Caller::NotKnown {
                            keys.gone.insert(fingerprint.to_string());
                        }
                    }
                }
            }
            keys
        });
        keys.unwrap_or_default()
    }

    // Names.

    /// The person someone means by typing `name`: their id once the fleet has moved, and the name
    /// itself before. A name nobody has, or two people have, is an error that says so.
    pub fn typed(&self, name: &str) -> Result<String, String> {
        let Some(roster) = self.charter().roster else { return Ok(name.to_owned()) };
        self.read(|records| {
            if let Ok(id) = name.parse().map(PersonId) {
                let known = records.last_name(&roster, &id).is_some();
                return if known { Ok(name.to_owned()) } else { Err(format!("nobody in this fleet has the id `{name}`")) };
            }
            let people = records.people(&roster).ok_or_else(|| "this home does not hold the fleet's roster yet".to_owned())?;
            let mut called = people.iter().filter(|(_, member)| member.name.as_str() == name).map(|(id, _)| id.to_string());
            match (called.next(), called.next()) {
                (Some(id), None) => Ok(id),
                (Some(one), Some(other)) => Err(format!("two people in this fleet are called `{name}`: say which by id, {one} or {other}")),
                _ => Err(format!("nobody in this fleet is called `{name}`")),
            }
        })?
    }

    /// The person a stored record means by `name`: a record from before the move has the name its
    /// charter gave them, and any other their id.
    pub fn recorded(&self, name: &str) -> String {
        let charter = self.charter.read().unwrap_or_else(PoisonError::into_inner);
        charter.names_before.get(name).filter(|_| charter.roster.is_some()).map_or_else(|| name.to_owned(), ToString::to_string)
    }

    /// What to call the person a record says as `name`: their short name, with the start of their
    /// id where two people have it. Someone not known is called what the record says.
    pub fn shown(&self, name: &str) -> String {
        let charter = self.charter();
        let Some(roster) = &charter.roster else { return name.to_owned() };
        let Ok(id) = self.recorded(name).parse().map(PersonId) else { return name.to_owned() };
        let known = self.read(|records| {
            let shared = records.member(roster, &id).is_some_and(|member| member.name_shared);
            records.last_name(roster, &id).map(|name| (name, shared))
        });
        match known.ok().flatten() {
            Some((name, true)) => format!("{name} ({}…)", &id.0.as_str()[..8]),
            Some((name, false)) => name.to_string(),
            None => {
                charter.names_before.iter().find(|(_, before)| **before == id).map_or_else(|| name.to_owned(), |(name, _)| name.clone())
            }
        }
    }

    /// `address` with the person it says by id said by name ([`Self::shown`]); any other as it is.
    pub fn shown_address(&self, address: &str) -> String {
        address.strip_prefix("person:").map_or_else(|| address.to_owned(), |person| format!("person:{}", self.shown(person)))
    }

    // Exchange.

    /// Takes what `asked` gives, as far as it may come `from` there, and answers with what the
    /// asker lacks.
    pub fn exchange(&self, from: Asker, asked: Exchange) -> Result<Exchanged, String> {
        let ours_are = self.ours();
        let fleet = self.says(&ours_are.charter);
        let Exchange { mut have, changes, everything } = asked;
        let not_kept = self.take(from, changes)?;
        if from == Asker::GivingBack {
            // Which roster it has lost, and nothing of who is in it.
            let lost = FleetSays { name: fleet.name, roster: fleet.roster, ..FleetSays::default() };
            return Ok(Exchanged { not_kept, fleet: lost, ..Exchanged::default() });
        }
        self.read(|records| {
            let all = from == Asker::Account && everything;
            let (rosters, people) = if all { everything_of(records) } else { ours_are.of(records) };
            let ours = have_of(records, &rosters, &people);
            if from != Asker::Account {
                have.rosters.retain(|roster, _| rosters.contains(roster));
                have.device_lists.retain(|person, _| people.contains(person));
            }
            for roster in rosters {
                have.rosters.entry(roster).or_default();
            }
            if all {
                for person in people {
                    have.device_lists.entry(person).or_default();
                }
            }
            Exchanged { changes: records.lacking(&have), have: ours, not_kept, fleet }
        })
    }

    /// What this machine has of its fleet, for another to say what it lacks.
    pub fn have(&self) -> Result<Have, String> {
        let ours = self.ours();
        self.read(|records| {
            let (rosters, people) = ours.of(records);
            have_of(records, &rosters, &people)
        })
    }

    /// The changes another machine that has `have` lacks, of its fleet's.
    pub fn lacked_by(&self, have: &Have) -> Result<Vec<Signed>, String> {
        let ours = self.ours();
        self.read(|records| ours.lacked_by(records, have))
    }

    /// The roster of the fleet that says `says` of itself: the one its charter names, or before the
    /// move the one started at one of its homes. Of several, started apart, everyone takes the same.
    pub fn roster_of(&self, says: &FleetSays) -> Result<Option<FleetId>, String> {
        let charter = Charter { homes: says.home_instances.clone(), roster: says.roster.clone(), ..Charter::default() };
        self.read(|records| Ours { charter, awaited: None }.of(records).0.into_iter().next())
    }

    /// The changes the fleet that says `says` of itself lacks of its own, when it has `have`: what a
    /// person's machine gives it. Nothing of the other fleets that machine knows is in them.
    pub fn owed_to(&self, says: &FleetSays, have: &Have) -> Result<Vec<Signed>, String> {
        let charter = Charter { homes: says.home_instances.clone(), roster: says.roster.clone(), ..Charter::default() };
        let fleet = Ours { charter, awaited: None };
        self.read(|records| fleet.lacked_by(records, have))
    }

    /// Keeps those of `changes` that are good and about this machine's fleet; from this machine's own
    /// account, any that is good. Returns the others, each with why.
    pub fn take(&self, from: Asker, changes: Vec<Signed>) -> Result<Vec<NotKept>, String> {
        if changes.is_empty() {
            return Ok(Vec::new());
        }
        let ours = self.ours();
        let mut held = self.records();
        let records = held.as_mut().map_err(|unopened| unopened.reason.clone())?;
        let (admitted, mut not_kept) = match from {
            Asker::Account => (changes, Vec::new()),
            Asker::Member | Asker::GivingBack => admit(records, &ours, changes),
        };
        let before = everything_held(records);
        let receipts = match records.receive(admitted) {
            Ok(receipts) => receipts,
            Err(error) => {
                // Whether the change was kept is not known: what the file holds says.
                let reason = error.to_string();
                *held = opened(self.path.as_deref()).map_err(Unopened::now);
                // Nothing is told while nothing was kept: whoever heard would only ask again at once.
                let changed = held.as_ref().map_or(true, |records| everything_held(records) != before);
                drop(held);
                if changed {
                    self.changed.send_modify(|count| *count += 1);
                }
                return Err(format!("the changes to the fleet's people were not all kept: {reason}"));
            }
        };
        drop(held);
        let kept = receipts.iter().filter(|receipt| receipt.outcome == Outcome::Kept).count();
        not_kept.extend(receipts.into_iter().filter_map(|receipt| {
            let why = match receipt.outcome {
                Outcome::Kept | Outcome::HadIt => return None,
                Outcome::Waiting(_) => "it follows a change that is not here yet".to_owned(),
                Outcome::Refused(refusal) => refusal.to_string(),
            };
            Some(NotKept { id: receipt.id, why })
        }));
        if kept > 0 {
            info!(kept, "kept changes to the fleet's people");
            self.changed.send_modify(|count| *count += 1);
        }
        Ok(not_kept)
    }
}

fn caller(records: &Records, roster: &FleetId, fingerprint: &Fingerprint) -> Caller {
    match records.who(roster, fingerprint) {
        Who::Person { person, name: Some(_), .. } => Caller::Person(person),
        // Someone no longer in the fleet, such as who they were before they started again, claims
        // nothing in it: Muster counts every list it holds.
        Who::Contested => {
            let has = |device: &Device| device.keys().any(|key| key.fingerprint() == *fingerprint);
            let people = records.people(roster).into_iter().flatten();
            let mut claims = people.filter(|(_, member)| member.devices.values().any(has)).map(|(person, _)| person);
            let worker = records.workers(roster).any(|entry| entry.worker.keys.iter().any(|key| key.fingerprint() == *fingerprint));
            match (claims.next(), claims.next(), worker) {
                (Some(person), None, false) => Caller::Person(person.clone()),
                (None, _, _) => Caller::NotKnown,
                _ => Caller::Contested,
            }
        }
        // An agent or a service does not get in through the front door.
        Who::Person { name: None, .. } | Who::Worker { .. } | Who::NotKnown => Caller::NotKnown,
    }
}

/// What the roster started for the fleet `name` at the home `instance` is called. Two fleets may
/// share a name and a person, and no two share a home, so it says which home too.
pub fn roster_label(name: &str, instance: &str) -> String {
    let name: String = name.chars().take(40).collect();
    format!("{name}@{}", instance.get(..HOME_DIGITS).unwrap_or(instance))
}

/// How much of a home's fingerprint a roster's label has, of the 64 characters a label may have.
const HOME_DIGITS: usize = 16;

/// Whether a roster called `label` was started for the fleet whose homes are `homes`.
fn started_at(label: &str, homes: &BTreeSet<String>) -> bool {
    let at = label.rsplit_once('@').map(|(_, at)| at).filter(|at| at.len() == HOME_DIGITS);
    at.is_some_and(|at| homes.iter().any(|home| home.starts_with(at)))
}

/// The rosters that are the fleet's, and everyone they ever named. The charter says which roster it
/// is. Before the move none does, so it is any started at one of the fleet's homes: nobody gets in by
/// one until the charter names it.
struct Ours {
    charter: Charter,
    awaited: Option<FleetId>,
}

impl Ours {
    fn of(&self, records: &Records) -> (BTreeSet<FleetId>, BTreeSet<PersonId>) {
        let started = |homes| records.fleets().filter(|(_, label)| started_at(label, homes)).map(|(fleet, _)| fleet.clone()).collect();
        let mut rosters: BTreeSet<FleetId> =
            self.charter.roster.clone().map_or_else(|| started(&self.charter.homes), |roster| [roster].into());
        rosters.extend(self.awaited.clone());
        let people = rosters.iter().flat_map(|roster| records.ever_named(roster)).collect();
        (rosters, people)
    }

    /// The fleet's own changes that someone who has `have` lacks. What `have` names besides, such as
    /// another fleet's roster, is not told of.
    fn lacked_by(&self, records: &Records, have: &Have) -> Vec<Signed> {
        let (rosters, people) = self.of(records);
        let newest = |has: Option<&BTreeSet<ChangeId>>| has.cloned().unwrap_or_default();
        records.lacking(&Have {
            rosters: rosters.into_iter().map(|roster| (roster.clone(), newest(have.rosters.get(&roster)))).collect(),
            device_lists: people.into_iter().map(|person| (person.clone(), newest(have.device_lists.get(&person)))).collect(),
        })
    }
}

fn everything_held(records: &Records) -> Have {
    let (rosters, people) = everything_of(records);
    have_of(records, &rosters, &people)
}

fn everything_of(records: &Records) -> (BTreeSet<FleetId>, BTreeSet<PersonId>) {
    (records.fleets().map(|(fleet, _)| fleet.clone()).collect(), records.known().cloned().collect())
}

fn have_of(records: &Records, rosters: &BTreeSet<FleetId>, people: &BTreeSet<PersonId>) -> Have {
    let mut have = Have::default();
    for roster in rosters {
        have.rosters.extend(records.have(roster).rosters);
    }
    for person in people {
        have.device_lists.extend(records.have_person(person).device_lists);
    }
    have
}

/// Sorts `changes` into those about the fleet, and the others with why: its roster's, and those to
/// the device list of anyone that roster names, here or in these same changes.
fn admit(records: &Records, ours: &Ours, changes: Vec<Signed>) -> (Vec<Signed>, Vec<NotKept>) {
    let (mut rosters, mut people) = ours.of(records);
    let mut not_kept = Vec::new();
    let mut read = Vec::new();
    for change in changes {
        match change.about() {
            Ok(about) => read.push((change, about)),
            Err(refusal) => not_kept.push(NotKept { id: change.id(), why: refusal.to_string() }),
        }
    }
    if ours.charter.roster.is_none() {
        let begun = read.iter().filter_map(|(_, about)| match &about.record {
            Record::Roster(fleet) if about.label.as_deref().is_some_and(|label| started_at(label, &ours.charter.homes)) => {
                Some(fleet.clone())
            }
            _ => None,
        });
        rosters.extend(begun);
    }
    let named = read.iter().filter(|(_, about)| matches!(&about.record, Record::Roster(fleet) if rosters.contains(fleet)));
    people.extend(named.filter_map(|(_, about)| about.person.clone()));
    let mut admitted = Vec::new();
    for (change, about) in read {
        let ours = match &about.record {
            Record::Roster(fleet) => rosters.contains(fleet),
            Record::DeviceList(person) => people.contains(person),
        };
        if ours {
            admitted.push(change);
        } else {
            not_kept.push(NotKept { id: about.id, why: "it is about nobody in this fleet".to_owned() });
        }
    }
    (admitted, not_kept)
}
