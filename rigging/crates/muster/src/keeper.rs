use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

use flotilla_cbor::Bytes;
use rigging_address::Address;
use serde::{Deserialize, Serialize};

use crate::{
    Author, ChangeId, Device, DeviceAction, DeviceChange, Fingerprint, FleetId, Held, Key, Membership, PersonId, Record, Refusal,
    RosterAction, RosterChange, ShortName, Signed, Standing, Store, Unsettled, Unsigned, WorkerEntry, WorkerKind,
    devices::DeviceList,
    graph::{Graph, Node, Places},
    open::{
        Body, DEVICE_CHANGE, Opened, ROSTER_CHANGE, RosterOffer, device_change_signers, open, open_offer_of_roster_change,
        open_offers_of_device_change, roster_change_signers,
    },
    roster::{Choices, Member, Roster, RosterNode, Settling},
};

/// Holds device lists and rosters, checks every change to them, and answers from them.
#[derive(Debug)]
pub struct Keeper<S> {
    store: S,
    lists: BTreeMap<PersonId, DeviceList>,
    rosters: BTreeMap<FleetId, Roster>,
    /// Each person's devices with no fleet's settlements.
    devices: BTreeMap<PersonId, BTreeMap<Key, Device>>,
    /// Good in themselves, but following something this keeper hasn't got. Kept in memory only: a
    /// peer that has them sends them again.
    waiting: BTreeMap<ChangeId, Opened>,
    last_arrival: u64,
}

/// What became of one change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub id: ChangeId,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Kept. Whether it counts is for the record to say.
    Kept,
    /// This keeper had it already.
    HadIt,
    /// It is held in memory until what it needs arrives.
    Waiting(WaitingFor),
    Refused(Refusal),
}

impl Outcome {
    pub fn is_held(&self) -> bool {
        matches!(self, Self::Kept | Self::HadIt)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitingFor {
    /// Changes of the same record that it follows, or of a device list that it settles on.
    Changes(BTreeSet<ChangeId>),
    /// The person's device list, or the change to it that lists this device.
    Device(PersonId, Key),
}

/// Which newest changes a keeper has, record by record. A record with none is one it wants.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Have {
    pub device_lists: BTreeMap<PersonId, BTreeSet<ChangeId>>,
    pub rosters: BTreeMap<FleetId, BTreeSet<ChangeId>>,
}

/// Whom a key belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Who {
    /// Without a name, the person is known but not in this fleet.
    Person {
        person: PersonId,
        device: Key,
        name: Option<ShortName>,
    },
    Worker {
        worker: ChangeId,
        kind: WorkerKind,
        works_for: Address,
    },
    NotKnown,
    /// Two people or workers list this key.
    Contested,
}

/// Why a keeper can't open its store.
#[derive(Debug, thiserror::Error)]
pub enum OpenError<E> {
    #[error("reading the store")]
    Store(#[source] E),
    /// The store holds something no keeper put there. Nothing in it is trusted.
    #[error("change {id} in the store is not one a keeper kept: {why}")]
    Damaged { id: ChangeId, why: String },
}

enum Placing {
    Placed,
    HadIt,
    Wait(WaitingFor),
    Refuse(Refusal),
}

impl<S: Store> Keeper<S> {
    /// Opens what `store` holds. Every signature is checked again.
    pub fn open(store: S) -> Result<Self, OpenError<S::Error>> {
        let mut deliveries: BTreeMap<u64, Vec<(Record, Held)>> = BTreeMap::new();
        for record in store.records().map_err(OpenError::Store)? {
            for held in store.read(&record).map_err(OpenError::Store)? {
                deliveries.entry(held.arrival).or_default().push((record.clone(), held));
            }
        }
        let mut keeper = Self {
            store,
            lists: BTreeMap::new(),
            rosters: BTreeMap::new(),
            devices: BTreeMap::new(),
            waiting: BTreeMap::new(),
            last_arrival: 0,
        };
        let mut touched = BTreeSet::new();
        for (arrival, held) in deliveries {
            let mut opened = Vec::new();
            for (record, held) in held {
                let damaged = |why: String| OpenError::Damaged { id: held.id.clone(), why };
                let change = open(held.change).map_err(|refusal| damaged(refusal.to_string()))?;
                if change.id != held.id || change.record != record {
                    return Err(damaged("it is filed under another id or record".into()));
                }
                opened.push(change);
            }
            // What matters of the past is which changes were seen while the devices that signed them
            // were listed. Until something can unlist one, there is no need to look.
            if !opened.iter().all(|change| change.body.only_adds()) {
                keeper.work_out(&mem::take(&mut touched));
            }
            let mut unplaced = Vec::new();
            keeper.place_all(
                arrival,
                opened,
                &mut touched,
                |_, _| Ok(()),
                |id, placing| {
                    if !matches!(placing, Placing::Placed) {
                        unplaced.push((id, placing));
                    }
                },
            )?;
            if let Some((id, placing)) = unplaced.into_iter().next() {
                let why = match placing {
                    Placing::Refuse(refusal) => refusal.to_string(),
                    Placing::Placed | Placing::HadIt => "it is there twice".into(),
                    Placing::Wait(_) => "a change it follows is missing".into(),
                };
                return Err(OpenError::Damaged { id, why });
            }
            keeper.last_arrival = arrival;
        }
        keeper.work_out(&touched);
        Ok(keeper)
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn into_store(self) -> S {
        self.store
    }

    /// Takes changes delivered together, in any order, from anyone. There is one receipt for each,
    /// and for each earlier one that was waiting and is now decided.
    ///
    /// After an error from the store, open a new keeper on it: this one can't tell whether the
    /// change it was adding was kept. What had no receipt can be sent again.
    pub fn receive(&mut self, changes: Vec<Signed>) -> Result<Vec<Receipt>, S::Error> {
        let mut receipts = Vec::new();
        let mut opened: Vec<_> = mem::take(&mut self.waiting).into_values().collect();
        let mut given: BTreeSet<_> = opened.iter().map(|change| change.id.clone()).collect();
        // Waiting since before, and not sent again now: there is news of it only once it is decided.
        let mut waited = given.clone();
        for change in changes {
            let id = change.id();
            waited.remove(&id);
            match open(change) {
                Err(refusal) => receipts.push(Receipt { id, outcome: Outcome::Refused(refusal) }),
                Ok(change) if given.insert(id) => opened.push(change),
                Ok(_) => {}
            }
        }
        let arrival = self.last_arrival + 1;
        let mut touched = BTreeSet::new();
        let mut still = BTreeMap::new();
        let by_id: BTreeMap<_, _> = opened.iter().map(|change| (change.id.clone(), change.clone())).collect();
        let done = self.place_all(
            arrival,
            opened,
            &mut touched,
            |store, (record, held)| store.add(record, held),
            |id, placing| {
                let outcome = match placing {
                    Placing::Placed => Outcome::Kept,
                    Placing::HadIt => Outcome::HadIt,
                    Placing::Refuse(refusal) => Outcome::Refused(refusal),
                    Placing::Wait(what) => {
                        still.insert(id.clone(), by_id[&id].clone());
                        if waited.contains(&id) {
                            return;
                        }
                        Outcome::Waiting(what)
                    }
                };
                receipts.push(Receipt { id, outcome });
            },
        );
        self.waiting = still;
        self.last_arrival = arrival;
        self.work_out(&touched);
        done.map(|()| receipts)
    }

    /// Places every change it can, going round until no more go in, and tells `tell` of each.
    fn place_all<E>(
        &mut self,
        arrival: u64,
        mut changes: Vec<Opened>,
        touched: &mut BTreeSet<Record>,
        keep: impl Fn(&mut S, (&Record, &Held)) -> Result<(), E>,
        mut tell: impl FnMut(ChangeId, Placing),
    ) -> Result<(), E> {
        loop {
            let before = changes.len();
            let mut left = Vec::new();
            for change in changes {
                match self.place(change.clone(), arrival, &keep)? {
                    Placing::Placed => {
                        touched.insert(change.record);
                        tell(change.id, Placing::Placed);
                    }
                    Placing::Wait(what) => left.push((change, what)),
                    other => tell(change.id, other),
                }
            }
            if left.len() == before || left.is_empty() {
                left.into_iter().for_each(|(change, what)| tell(change.id, Placing::Wait(what)));
                return Ok(());
            }
            changes = left.into_iter().map(|(change, _)| change).collect();
        }
    }

    fn place<E>(&mut self, change: Opened, arrival: u64, keep: &impl Fn(&mut S, (&Record, &Held)) -> Result<(), E>) -> Result<Placing, E> {
        let Opened { id, record, signed, body } = change;
        if self.holds(&record, &id) {
            return Ok(Placing::HadIt);
        }
        let held = Held { id: id.clone(), arrival, change: signed.clone() };
        macro_rules! ready {
            ($checked:expr) => {
                match $checked {
                    Ok(ready) => ready,
                    Err(placing) => return Ok(placing),
                }
            };
        }
        match body {
            Body::Device(change, offers) => {
                let person = change.list.clone().unwrap_or_else(|| PersonId(id.clone()));
                let empty = DeviceList::new(person.clone());
                let list = self.lists.get(&person).unwrap_or(&empty);
                let past = ready!(up_to(&list.graph, &change.after));
                let what = ready!(list.check(change, offers, &past).map_err(Placing::Refuse));
                keep(&mut self.store, (&record, &held))?;
                self.lists.entry(person).or_insert(empty).graph.add(Node { id, arrival, signed, past, what });
            }
            Body::Roster(change, offer) => {
                let fleet = change.roster.clone().unwrap_or_else(|| FleetId(id.clone()));
                let empty = Roster::new(fleet.clone());
                let roster = self.rosters.get(&fleet).unwrap_or(&empty);
                let past = ready!(up_to(&roster.graph, &change.after));
                let what = ready!(self.check_roster(roster, change, offer, &past));
                keep(&mut self.store, (&record, &held))?;
                self.rosters.entry(fleet).or_insert(empty).graph.add(Node { id, arrival, signed, past, what });
            }
        }
        Ok(Placing::Placed)
    }

    fn check_roster(
        &self,
        roster: &Roster,
        change: RosterChange,
        offer: Option<RosterOffer>,
        past: &Places,
    ) -> Result<RosterNode, Placing> {
        let vouched = |person: &PersonId, key: &Key| {
            let listed = self.lists.get(person).is_some_and(|list| list.ever_listed(key));
            if listed { Ok(()) } else { Err(Placing::Wait(WaitingFor::Device(person.clone(), key.clone()))) }
        };
        vouched(&change.by.person, &change.by.device)?;
        if let Some(RosterOffer::Person(offer, by)) = &offer {
            vouched(&offer.offer.person, by)?;
        }
        let settled = match &change.action {
            RosterAction::Settle { person, heads } => {
                let list = self.lists.get(person);
                let missing = heads.iter().filter(|head| list.is_none_or(|list| list.graph.place(head).is_none()));
                let missing: BTreeSet<_> = missing.cloned().collect();
                if !missing.is_empty() {
                    return Err(Placing::Wait(WaitingFor::Changes(missing)));
                }
                list.and_then(|list| list.as_of(heads))
            }
            _ => None,
        };
        roster.check(change, offer, past, settled.as_ref()).map_err(Placing::Refuse)
    }

    fn holds(&self, record: &Record, id: &ChangeId) -> bool {
        match record {
            Record::DeviceList(person) => self.lists.get(person).is_some_and(|list| list.graph.place(id).is_some()),
            Record::Roster(fleet) => self.rosters.get(fleet).is_some_and(|roster| roster.graph.place(id).is_some()),
        }
    }

    fn work_out(&mut self, touched: &BTreeSet<Record>) {
        for record in touched {
            if let Record::DeviceList(person) = record {
                let list = &self.lists[person];
                let start = list.unsettled_path().and_then(|path| path.last().map(|start| start.place));
                let devices = start.map(|start| list.devices(start, None).present).unwrap_or_default();
                self.devices.insert(person.clone(), devices);
            }
        }
        for (fleet, roster) in &mut self.rosters {
            let stale = touched.iter().any(|record| match record {
                Record::Roster(changed) => changed == fleet,
                Record::DeviceList(person) => roster.everyone().contains(person),
            });
            if stale {
                roster.work_out(&self.lists);
            }
        }
    }

    // Answers.

    /// Whom `key` belongs to, as `fleet` has it.
    pub fn who(&self, fleet: &FleetId, key: &Fingerprint) -> Who {
        let roster = self.rosters.get(fleet);
        let judged = roster.map(Roster::everyone).unwrap_or_default();
        let people = self.devices.iter().filter_map(|(person, unsettled)| {
            // A fleet's settlements decide for everyone it knows of.
            let devices = if judged.contains(person) { &roster?.view.starts.get(person)?.1 } else { unsettled };
            let device = devices.values().find(|device| device.keys().any(|has| has.fingerprint() == *key))?;
            let name = self.member(fleet, person).map(|member| member.name.clone());
            Some(Who::Person { person: person.clone(), device: device.key.clone(), name })
        });
        let workers = self
            .workers(fleet)
            .filter(|entry| entry.worker.keys.iter().any(|has| has.fingerprint() == *key))
            .map(|entry| Who::Worker { worker: entry.id.clone(), kind: entry.worker.kind, works_for: entry.worker.works_for.clone() });
        let mut found = people.chain(workers);
        match (found.next(), found.next()) {
            (None, _) => Who::NotKnown,
            (Some(who), None) => who,
            (Some(_), Some(_)) => Who::Contested,
        }
    }

    /// A person's devices by key, with no fleet's settlements: at a dispute, as this keeper had
    /// it first. None if it holds no such list.
    pub fn devices(&self, person: &PersonId) -> Option<&BTreeMap<Key, Device>> {
        self.devices.get(person)
    }

    /// Every device that person's list ever had, and may have no longer, by key.
    pub fn ever_listed(&self, person: &PersonId) -> BTreeMap<Key, Device> {
        let nodes = self.lists.get(person).into_iter().flat_map(|list| &list.graph.nodes);
        nodes.flat_map(|node| node.what.devices()).map(|device| (device.key.clone(), device.clone())).collect()
    }

    /// Every fleet whose roster this keeper has, with the label its first change gave it.
    pub fn fleets(&self) -> impl Iterator<Item = (&FleetId, &str)> {
        self.rosters.iter().filter_map(|(fleet, roster)| match &roster.graph.nodes.first()?.what.change.action {
            RosterAction::Begin { label, .. } => Some((fleet, label.as_str())),
            _ => None,
        })
    }

    /// Every person whose device list this keeper has, in a fleet or not.
    pub fn known(&self) -> impl Iterator<Item = &PersonId> {
        self.lists.keys()
    }

    /// Everyone a fleet's roster ever brought in or settled on.
    pub fn ever_named(&self, fleet: &FleetId) -> BTreeSet<PersonId> {
        self.rosters.get(fleet).map(|roster| roster.everyone().into_iter().cloned().collect()).unwrap_or_default()
    }

    /// What a person was last called in a fleet, whether or not they are still in it: for showing
    /// what they did before they left.
    pub fn last_name(&self, fleet: &FleetId, person: &PersonId) -> Option<ShortName> {
        if let Some(member) = self.member(fleet, person) {
            return Some(member.name.clone());
        }
        let nodes = &self.rosters.get(fleet)?.graph.nodes;
        nodes.iter().rev().find_map(|node| node.what.names(person)).cloned()
    }

    /// The people in a fleet. None if this keeper holds no such roster.
    pub fn people(&self, fleet: &FleetId) -> Option<&BTreeMap<PersonId, Member>> {
        self.rosters.get(fleet).map(|roster| &roster.view.people)
    }

    pub fn member(&self, fleet: &FleetId, person: &PersonId) -> Option<&Member> {
        self.people(fleet)?.get(person)
    }

    /// Who has this name in the fleet. Nobody does while two people share it.
    pub fn named(&self, fleet: &FleetId, name: &ShortName) -> Option<&PersonId> {
        self.people(fleet)?.iter().find(|(_, member)| member.name == *name && !member.name_shared).map(|(person, _)| person)
    }

    /// The agents and services in a fleet.
    pub fn workers(&self, fleet: &FleetId) -> impl Iterator<Item = &WorkerEntry> {
        self.rosters.get(fleet).into_iter().flat_map(|roster| roster.view.workers.values())
    }

    /// What someone in the fleet should settle.
    pub fn unsettled(&self, fleet: &FleetId) -> impl Iterator<Item = &Unsettled> {
        self.rosters.get(fleet).into_iter().flat_map(|roster| &roster.view.unsettled)
    }

    /// Whose recovery code this is the key of, if it is unused. This is how a person who has lost
    /// every device finds their list.
    pub fn person_with_code(&self, code: &Key) -> Option<&PersonId> {
        self.lists.iter().find(|(_, list)| list.start_of_code(code).is_some()).map(|(person, _)| person)
    }

    /// Every change to a device list, each after those it follows.
    pub fn device_changes(&self, person: &PersonId) -> impl Iterator<Item = (&ChangeId, &DeviceChange)> {
        self.lists.get(person).into_iter().flat_map(|list| list.graph.nodes.iter().map(|node| (&node.id, &node.what.change)))
    }

    /// Every change to a roster, each after those it follows, and whether it counts.
    pub fn roster_changes(&self, fleet: &FleetId) -> impl Iterator<Item = (&ChangeId, &RosterChange, Standing)> {
        self.rosters.get(fleet).into_iter().flat_map(|roster| {
            roster.graph.nodes.iter().zip(&roster.view.standing).map(|(node, standing)| (&node.id, &node.what.change, *standing))
        })
    }

    // Exchange.

    /// What this keeper has of a fleet: its roster, and the device list of everyone it ever named.
    /// Send it to a peer; the peer's [`Keeper::lacking`] is what to receive.
    pub fn have(&self, fleet: &FleetId) -> Have {
        let roster = self.rosters.get(fleet);
        let people = roster.map(Roster::everyone).unwrap_or_default();
        Have {
            device_lists: people.into_iter().map(|person| (person.clone(), self.newest_of(person))).collect(),
            rosters: [(fleet.clone(), roster.map(|roster| newest(&roster.graph)).unwrap_or_default())].into(),
        }
    }

    /// What this keeper has of one person's device list.
    pub fn have_person(&self, person: &PersonId) -> Have {
        Have { device_lists: [(person.clone(), self.newest_of(person))].into(), rosters: BTreeMap::new() }
    }

    fn newest_of(&self, person: &PersonId) -> BTreeSet<ChangeId> {
        self.lists.get(person).map(|list| newest(&list.graph)).unwrap_or_default()
    }

    /// The changes a peer that has `have` lacks, in an order it can take them. It covers the
    /// records `have` names, and the device lists of everyone in a roster it names. Whether that
    /// peer may see them is for the caller to decide first.
    pub fn lacking(&self, have: &Have) -> Vec<Signed> {
        let rosters: Vec<_> = have.rosters.iter().filter_map(|(fleet, has)| Some((self.rosters.get(fleet)?, has))).collect();
        let mut people: BTreeSet<_> = have.device_lists.keys().collect();
        people.extend(rosters.iter().flat_map(|(roster, _)| roster.everyone()));
        let none = BTreeSet::new();
        let lists = people.into_iter().filter_map(|person| Some((self.lists.get(person)?, have.device_lists.get(person).unwrap_or(&none))));
        let mut changes: Vec<_> = lists.flat_map(|(list, has)| beyond(&list.graph, has)).collect();
        changes.extend(rosters.iter().flat_map(|(roster, has)| beyond(&roster.graph, has)));
        changes
    }

    // Drafting.

    /// A change to a person's device list, for `by` to sign: one of their devices, or the
    /// recovery code. It is refused now if a keeper would refuse it, or not count it, later.
    pub fn draft_device_change(&self, person: &PersonId, by: &Key, action: DeviceAction, at: &str) -> Result<Unsigned, Refusal> {
        let list = self.lists.get(person).ok_or(Refusal::NotHeld)?;
        let start = if matches!(action, DeviceAction::Recover { .. }) {
            list.start_of_code(by).ok_or_else(|| Refusal::NotTheCode(by.clone()))?
        } else {
            // In a dispute a device goes on with the recovery that lists it.
            let starts = list.unsettled_path().into_iter().chain(list.paths()).map(|path| path.last().expect("a first change").place);
            let mut lists_it = starts.filter(|start| list.devices(*start, None).present.contains_key(by));
            lists_it.next().ok_or_else(|| Refusal::NoLongerListed(by.clone()))?
        };
        let after = list.heads(start, by, &action).ok_or(Refusal::TooMuchToFollow)?;
        let change = DeviceChange { list: Some(person.clone()), after, by: by.clone(), at: at.to_owned(), action };
        let draft = Unsigned::new(DEVICE_CHANGE, &change, device_change_signers(&change)?)?;
        let opened = open_offers_of_device_change(&change)?;
        let past = list.graph.up_to(&change.after).ok_or(Refusal::NotAllHeld)?;
        let what = list.check(change, opened, &past)?;
        let mut after = list.clone();
        let place = after.graph.nodes.len();
        let restarts = what.code().is_some();
        let approves = matches!(what.change.action, DeviceAction::AddDevice { .. }).then(|| what.adds_first().clone());
        let signed = Signed { payload_type: String::new(), payload: Bytes(vec![]), signatures: vec![] };
        after.graph.add(Node { id: ChangeId::of(&draft.message()), arrival: u64::MAX, signed, past, what });
        let devices = after.devices(if restarts { place } else { start }, None);
        if !devices.counted.contains(place) || approves.is_some_and(|key| !devices.present.contains_key(&key)) {
            return Err(Refusal::WouldNotCount);
        }
        Ok(draft)
    }

    /// A change to a fleet's roster, for `by.device` to sign. It is refused now if a keeper would
    /// refuse it, or not count it, later. For a settlement, see [`Keeper::draft_settlement`].
    pub fn draft_roster_change(&self, fleet: &FleetId, by: &Author, action: RosterAction, at: &str) -> Result<Unsigned, Refusal> {
        let after = self.rosters.get(fleet).ok_or(Refusal::NotHeld)?.heads(by, &action)?;
        self.draft(fleet, by, action, after, None, at)
    }

    fn draft(
        &self,
        fleet: &FleetId,
        by: &Author,
        action: RosterAction,
        after: BTreeSet<ChangeId>,
        settling: Option<&Settling>,
        at: &str,
    ) -> Result<Unsigned, Refusal> {
        let roster = self.rosters.get(fleet).ok_or(Refusal::NotHeld)?;
        let change = RosterChange { roster: Some(fleet.clone()), after, by: by.clone(), at: at.to_owned(), action };
        let draft = Unsigned::new(ROSTER_CHANGE, &change, roster_change_signers(&change)?)?;
        let offer = open_offer_of_roster_change(&change)?;
        if let Some(RosterOffer::Person(offer, by)) = &offer
            && !self.devices(&offer.offer.person).ok_or(Refusal::NotAllHeld)?.contains_key(by)
        {
            return Err(Refusal::OfferNotByThem(by.clone()));
        }
        let past = roster.graph.up_to(&change.after).ok_or(Refusal::NotAllHeld)?;
        let node = self.check_roster(roster, change, offer, &past).map_err(|placing| match placing {
            Placing::Refuse(refusal) => refusal,
            _ => Refusal::NotAllHeld,
        })?;
        roster.check_draft(&node)?;
        roster.try_out(ChangeId::of(&draft.message()), node, settling, &self.lists)?;
        Ok(draft)
    }

    /// The changes in a fleet that a device of the person's signed and that a settlement can bring
    /// back: those set aside, and those an earlier settlement left out. Show them to whoever signs
    /// the next one.
    pub fn left_out(&self, fleet: &FleetId, person: &PersonId) -> BTreeSet<ChangeId> {
        self.rosters.get(fleet).map(|roster| roster.left_out(person)).unwrap_or_default()
    }

    /// Settles what [`Keeper::unsettled`] names, by taking `person`'s device list as this keeper now
    /// has it. In a disputed recovery, someone else must sign.
    ///
    /// What the person's devices signed then stands as it does now, but for `choices`: what is
    /// [`Keeper::left_out`] stays out for good unless it is kept. A keeper that heard of everything
    /// late has set aside the good with the bad.
    ///
    /// After a flood by many devices it may take several: go on while any is unsettled.
    pub fn draft_settlement(
        &self,
        fleet: &FleetId,
        by: &Author,
        person: &PersonId,
        choices: &Choices,
        at: &str,
    ) -> Result<Unsigned, Refusal> {
        let roster = self.rosters.get(fleet).ok_or(Refusal::NotHeld)?;
        // Before saying what else to choose: no choice helps a device that can't sign.
        roster.check_listed(by)?;
        let list = self.lists.get(person).ok_or(Refusal::NotHeld)?;
        let paths = list.paths();
        let path = match &choices.recovery {
            Some(recovery) => {
                let place = list.graph.place(recovery).ok_or(Refusal::NotThere)?;
                paths.iter().find(|path| {
                    let mut later = path.iter().skip_while(|start| start.place != place);
                    later.next().is_some() && later.all(|start| start.came_first)
                })
            }
            None => {
                let start = roster.view.starts.get(person).map(|(start, _)| start);
                paths.iter().find(|path| path.last().map(|last| &last.place) == start)
            }
        };
        let path = path.ok_or_else(|| {
            let disputed = roster.view.unsettled.iter().find_map(|unsettled| match unsettled {
                Unsettled::Recovery { person: whose, recoveries } if whose == person => Some(recoveries.clone()),
                _ => None,
            });
            disputed.map_or(Refusal::NotThere, Refusal::WhichRecovery)
        })?;
        let start = path.last().expect("a first change").place;
        let present = list.devices(start, None).present;
        let passed_over = DeviceList::passed_over(path);
        // Where a dispute was settled like this before, what stands of the other side was kept. Where it
        // wasn't, this keeper may only have had this side first, and that goes too for a device that
        // came by the other side of both.
        let before = DeviceList::passed_over(path.iter().filter(|start| roster.settled_on(person, start.place)));
        let lost = |key: &Key, counts: bool| list.came_only_by(&passed_over, key) && !(counts && list.came_only_by(&before, key));
        // What it says of the devices it brings back, and of those still listed, must be whole. The
        // others can wait for another settlement.
        let mut must = roster.speakers(person, Some(&choices.keep));
        must.extend(roster.speakers(person, None).into_iter().filter(|key| present.contains_key(key) && list.was_removed(key)));
        let may: Vec<_> =
            roster.speakers(person, Some(&roster.counting(&choices.end))).into_iter().chain(roster.unsettled_devices(person)).collect();
        let heads = list.settled_heads(path, &must, &may).ok_or(Refusal::TooMuchToFollow)?;
        let shown = list.as_of(&heads).expect("changes in the list");
        let mut settling = roster.settlement(by, person, |key| present.contains_key(key), |key| shown.shows_gone(key), lost, choices)?;
        settling.opposed = roster.opposed(person, path);
        self.draft(fleet, by, RosterAction::Settle { person: person.clone(), heads }, settling.after.clone(), Some(&settling), at)
    }
}

/// The first change of a new person's device list, for all the device's keys to sign. `code` is
/// the recovery code's public key.
pub fn begin_person(device: Device, code: &Key, at: &str) -> Result<Unsigned, Refusal> {
    let by = device.key.clone();
    let action = DeviceAction::Begin { device, code: code.clone() };
    let change = DeviceChange { list: None, after: BTreeSet::new(), by, at: at.to_owned(), action };
    Unsigned::new(DEVICE_CHANGE, &change, device_change_signers(&change)?)
}

/// The first change of a new fleet's roster, for `device`, one of the first person's, to sign.
/// `nonce` is 16 random bytes in hex.
pub fn begin_fleet(label: &str, nonce: &str, first: Membership, device: &Key, at: &str) -> Result<Unsigned, Refusal> {
    let by = Author { person: first.person.clone(), device: device.clone() };
    let action = RosterAction::Begin { label: label.to_owned(), nonce: nonce.to_owned(), first };
    let change = RosterChange { roster: None, after: BTreeSet::new(), by, at: at.to_owned(), action };
    Unsigned::new(ROSTER_CHANGE, &change, roster_change_signers(&change)?)
}

fn up_to<T>(graph: &Graph<T>, after: &BTreeSet<ChangeId>) -> Result<Places, Placing> {
    graph.up_to(after).ok_or_else(|| {
        let missing = after.iter().filter(|id| graph.place(id).is_none()).cloned().collect();
        Placing::Wait(WaitingFor::Changes(missing))
    })
}

fn newest<T>(graph: &Graph<T>) -> BTreeSet<ChangeId> {
    graph.newest(0..graph.nodes.len())
}

/// What `graph` holds beyond `has` and everything before it. A change `has` names that isn't here
/// says nothing about the rest, so more may be sent than is lacking.
fn beyond<T>(graph: &Graph<T>, has: &BTreeSet<ChangeId>) -> Vec<Signed> {
    let known = has.iter().filter(|id| graph.place(id).is_some());
    let known = graph.up_to(known).expect("only changes in the graph");
    graph.nodes.iter().enumerate().filter(|(place, _)| !known.contains(*place)).map(|(_, node)| node.signed.clone()).collect()
}
