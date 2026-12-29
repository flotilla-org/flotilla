//! The rules of a roster.
//!
//! What counts is a function of the changes held, except for changes by a device since gone from
//! its person's list and for a disputed recovery: there the order of arrival decides until a
//! settlement does.
//!
//! Whether one change counts can rest on another not counting, and that on a third. So the answer
//! is worked out from both ends ([`Rules::decide`]): what surely counts, and what might. A change
//! left between the two, because it and another each rest on the other failing, doesn't count,
//! and a removal left there still removes.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_cbor::Bytes;
use rigging_address::Address;

use crate::{
    AGENT, Author, ChangeId, Device, FleetId, Key, Membership, PersonId, Refusal, RosterAction, RosterChange, SERVICE, ShortName, Signed,
    Worker, WorkerKind,
    devices::{AsOf, DeviceList, Start},
    graph::{Graph, Node, Places},
    ids::address,
    open::{RosterOffer, open_membership},
    rules::{may_change, person_worked_for},
};

#[derive(Clone, Debug)]
pub(crate) struct RosterNode {
    pub change: RosterChange,
    offer: Option<RosterOffer>,
}

impl RosterNode {
    fn author(&self) -> &Author {
        &self.change.by
    }

    /// The person it brings in, with the name they are to have.
    fn brings_in(&self) -> Option<&Membership> {
        match (&self.change.action, &self.offer) {
            (RosterAction::Begin { first, .. }, _) => Some(first),
            (_, Some(RosterOffer::Person(offer, _))) => Some(&offer.offer),
            _ => None,
        }
    }

    fn removes_person(&self) -> Option<&PersonId> {
        match &self.change.action {
            RosterAction::RemovePerson { person } => Some(person),
            _ => None,
        }
    }

    fn is_removal(&self) -> bool {
        matches!(self.change.action, RosterAction::RemovePerson { .. } | RosterAction::RemoveWorker { .. })
    }

    fn settles(&self) -> Option<(&PersonId, &BTreeSet<ChangeId>)> {
        match &self.change.action {
            RosterAction::Settle { person, heads } => Some((person, heads)),
            _ => None,
        }
    }

    /// The person it brings in, and the device of theirs that agreed to it.
    fn agreed(&self) -> Option<Author> {
        match &self.offer {
            Some(RosterOffer::Person(offer, by)) => Some(Author { person: offer.offer.person.clone(), device: by.clone() }),
            _ => None,
        }
    }

    fn worker(&self) -> Option<(&ChangeId, &Worker)> {
        match &self.offer {
            Some(RosterOffer::Worker(offer)) => Some((&offer.id, &offer.offer)),
            _ => None,
        }
    }

    fn offer(&self) -> Option<(&ChangeId, &ChangeId)> {
        match self.offer.as_ref()? {
            RosterOffer::Person(offer, _) => Some((&offer.id, &offer.to)),
            RosterOffer::Worker(offer) => Some((&offer.id, &offer.to)),
        }
    }
}

/// A person in a fleet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    pub name: ShortName,
    /// Whether someone else in the fleet has the name too. It then finds nobody.
    pub name_shared: bool,
    /// Their devices as this fleet has them, by key; none while a recovery is disputed.
    pub devices: BTreeMap<Key, Device>,
}

/// An agent or service in a fleet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerEntry {
    pub id: ChangeId,
    pub worker: Worker,
}

impl WorkerEntry {
    pub fn address(&self) -> Address {
        let kind = match self.worker.kind {
            WorkerKind::Agent => AGENT,
            WorkerKind::Service => SERVICE,
        };
        address(kind, self.id.as_str())
    }
}

/// Whether a change in a roster counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Standing {
    Counts,
    /// It came after a device that signed it was gone from its person's list, and nobody has
    /// settled whether it was made before.
    SetAside,
    /// A removal or a settlement ended it.
    Ended,
    /// Its author may speak, but this build doesn't know what it says.
    NotUnderstood,
}

/// Something only a person can settle, by adding a `Settle` for the person named
/// ([`Keeper::draft_settlement`](crate::Keeper::draft_settlement)). Until then keepers may differ on it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unsettled {
    /// One recovery code was used more than once.
    Recovery { person: PersonId, recoveries: Vec<ChangeId> },
    /// A device is gone from the person's list, and no settlement says which of its changes here
    /// were made before that. The changes are those that rest on when they arrived.
    GoneDevice { person: PersonId, device: Key, changes: Vec<ChangeId> },
}

/// A roster worked out.
#[derive(Clone, Debug, Default)]
pub(crate) struct View {
    pub people: BTreeMap<PersonId, Member>,
    pub workers: BTreeMap<ChangeId, WorkerEntry>,
    pub standing: Vec<Standing>,
    pub unsettled: BTreeSet<Unsettled>,
    /// The changes, each with a device that signed it, for which that device can't speak.
    unheard: BTreeSet<(usize, Author)>,
    /// Where each person's list starts, as this fleet has it, and their devices from there; none
    /// while neither recovery of a dispute can be chosen. Someone gone from the fleet has them too.
    pub starts: BTreeMap<PersonId, (usize, BTreeMap<Key, Device>)>,
    /// Changes by devices on their person's list.
    by_listed: Places,
    /// People brought in with the word of a device on their list.
    agreed_by_listed: Places,
}

/// How whoever signs a settlement wants it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Choices {
    /// Of two recoveries made with one code, the one to settle on.
    pub recovery: Option<ChangeId>,
    /// Changes to keep, of those [`Keeper::left_out`](crate::Keeper::left_out) names.
    pub keep: BTreeSet<ChangeId>,
    /// Changes to end that count now, such as what a stolen device did before anyone knew.
    pub end: BTreeSet<ChangeId>,
}

/// What a settlement follows, and so what it does.
#[derive(Debug, Default)]
pub(crate) struct Settling {
    pub after: BTreeSet<ChangeId>,
    with: Places,
    /// Never followed: a settlement that did could not be followed by one that ends them.
    without: Places,
    /// Those of `without` that it has no room to end.
    later: Places,
}

#[derive(Clone, Debug)]
pub(crate) struct Roster {
    pub fleet: FleetId,
    pub graph: Graph<RosterNode>,
    /// The changes seen while their author's device was listed. They stay when it goes, until a
    /// settlement says otherwise.
    seen_listed: Places,
    /// The same of the device that agreed to a membership.
    seen_agreed: Places,
    pub view: View,
}

impl Roster {
    pub fn new(fleet: FleetId) -> Self {
        Self { fleet, graph: Graph::new(), seen_listed: Places::default(), seen_agreed: Places::default(), view: View::default() }
    }

    /// Everyone the roster ever brought in or settled, whose device lists are needed to judge it.
    pub fn everyone(&self) -> BTreeSet<&PersonId> {
        let brought_in = self.graph.nodes.iter().filter_map(|node| node.what.brings_in()).map(|membership| &membership.person);
        let settled = self.graph.nodes.iter().filter_map(|node| node.what.settles()).map(|(person, _)| person);
        brought_in.chain(settled).collect()
    }

    /// Whether a change that follows `past` can join the roster. It looks at nothing but that
    /// past and `settled`, what a settlement's heads show, so every keeper agrees.
    ///
    /// Whether the author was still in the fleet is not asked here: that can rest on a removal a
    /// settlement later ends. Such a change is held, and working the roster out leaves it uncounted.
    pub fn check(
        &self,
        change: RosterChange,
        offer: Option<RosterOffer>,
        past: &Places,
        settled: Option<&AsOf>,
    ) -> Result<RosterNode, Refusal> {
        let node = RosterNode { change, offer };
        if matches!(node.change.action, RosterAction::Begin { .. }) {
            return Ok(node);
        }
        let author = node.author();
        let seen = |person: &PersonId| {
            past.iter().any(|place| self.graph.nodes[place].what.brings_in().is_some_and(|membership| membership.person == *person))
        };
        if !seen(&author.person) {
            return Err(Refusal::NotInTheFleet(author.person.clone()));
        }
        if let Some((id, to)) = node.offer() {
            if *to != self.fleet.0 {
                return Err(Refusal::OfferedElsewhere(to.clone()));
            }
            if past.iter().any(|place| self.graph.nodes[place].what.offer().is_some_and(|(used, _)| used == id)) {
                return Err(Refusal::OfferUsed(id.clone()));
            }
        }
        may_change(&author.person, node.offer.as_ref())?;
        match &node.change.action {
            RosterAction::RenamePerson { person, .. } | RosterAction::RemovePerson { person } if !seen(person) => Err(Refusal::NotThere),
            RosterAction::RemoveWorker { worker } => {
                let added = self.graph.place(worker).filter(|place| past.contains(*place));
                if added.is_some_and(|place| self.graph.nodes[place].what.worker().is_some()) { Ok(node) } else { Err(Refusal::NotThere) }
            }
            RosterAction::Settle { person, .. }
                if *person == author.person && settled.is_some_and(|settled| settled.shows_gone(&author.device)) =>
            {
                Err(Refusal::SettlesItself)
            }
            _ => Ok(node),
        }
    }

    /// Whether this keeper's own view makes `node` a mistake to sign: what its author would want
    /// to be told, though two keepers may differ on it.
    pub fn check_draft(&self, node: &RosterNode, past: &Places) -> Result<(), Refusal> {
        let author = node.author();
        if !self.view.starts.get(&author.person).is_some_and(|(_, devices)| devices.contains_key(&author.device)) {
            return Err(Refusal::NoLongerListed(author.device.clone()));
        }
        // Someone set aside with the device that agreed for them can say so of themself.
        let agrees = node.settles().is_some_and(|(person, _)| *person == author.person)
            && past.iter().any(|place| {
                self.view.standing[place] == Standing::SetAside
                    && self.graph.nodes[place].what.agreed().is_some_and(|who| who.person == author.person)
            });
        if !agrees && !self.view.people.contains_key(&author.person) {
            return Err(Refusal::NoLongerInTheFleet(author.person.clone()));
        }
        let free = |name: &ShortName, person: &PersonId| {
            let taken = self.view.people.iter().any(|(other, member)| other != person && member.name == *name);
            if taken { Err(Refusal::NameTaken(name.clone())) } else { Ok(()) }
        };
        let present = |person: &PersonId| if self.view.people.contains_key(person) { Ok(()) } else { Err(Refusal::NotThere) };
        match &node.change.action {
            RosterAction::AddPerson { .. } => {
                let membership = node.brings_in().expect("an offer of membership was opened with it");
                if present(&membership.person).is_ok() {
                    return Err(Refusal::AlreadyIn(membership.person.clone()));
                }
                free(&membership.name, &membership.person)
            }
            RosterAction::RenamePerson { person, name } => {
                present(person)?;
                free(name, person)
            }
            RosterAction::RemovePerson { person } => present(person),
            RosterAction::RemoveWorker { worker } if !self.view.workers.contains_key(worker) => Err(Refusal::NotThere),
            _ => Ok(()),
        }
    }

    /// The changes in `counts` that bring `person` in and follow every removal of them in `might`.
    fn brought_in<'a>(&'a self, person: &'a PersonId, counts: &'a Places, might: &'a Places) -> impl Iterator<Item = usize> + 'a {
        counts.iter().filter(move |place| {
            self.graph.nodes[*place].what.brings_in().is_some_and(|membership| membership.person == *person)
                && self.follows_removals(*place, person, might)
        })
    }

    fn removals_of<'a>(&'a self, person: &'a PersonId) -> impl Iterator<Item = usize> + 'a {
        (0..self.graph.nodes.len()).filter(move |place| self.graph.nodes[*place].what.removes_person() == Some(person))
    }

    fn follows_removals(&self, place: usize, person: &PersonId, might: &Places) -> bool {
        self.removals_of(person).filter(|removal| might.contains(*removal)).all(|removal| self.graph.follows(place, removal))
    }

    /// What `person` is called: by the newest naming, or of two made at once the lower id.
    fn name(&self, person: &PersonId, counts: &Places, might: &Places) -> Option<ShortName> {
        let named = |place: usize| match &self.graph.nodes[place].what.change.action {
            RosterAction::RenamePerson { person: renamed, name } if renamed == person => Some(name),
            _ => self.graph.nodes[place]
                .what
                .brings_in()
                .filter(|membership| membership.person == *person)
                .map(|membership| &membership.name),
        };
        let namings = counts.iter().filter(|place| named(*place).is_some() && self.follows_removals(*place, person, might));
        let newest = self.graph.newest(namings);
        let place = self.graph.place(newest.first()?).expect("a naming in the graph");
        named(place).cloned()
    }

    /// Works the roster out again, after it or a device list it needs has changed.
    pub fn work_out(&mut self, lists: &BTreeMap<PersonId, DeviceList>) {
        self.view = Rules::new(self, lists).view();
        self.seen_listed.add_all(&self.view.by_listed);
        self.seen_agreed.add_all(&self.view.agreed_by_listed);
    }

    /// What a new change by `by` follows: the newest that count.
    pub fn heads(&self, by: &Author, action: &RosterAction) -> Result<BTreeSet<ChangeId>, Refusal> {
        let nodes = &self.graph.nodes;
        let counts = |place: usize| matches!(self.view.standing[place], Standing::Counts | Standing::NotUnderstood);
        let about = match action {
            RosterAction::AddPerson { offer } => match open_membership(offer)? {
                RosterOffer::Person(offer, _) => Some(offer.offer.person),
                RosterOffer::Worker(_) => None,
            },
            RosterAction::RenamePerson { person, .. } | RosterAction::RemovePerson { person } | RosterAction::Settle { person, .. } => {
                Some(person.clone())
            }
            _ => None,
        };
        let needs = |place: usize| {
            let node = &nodes[place].what;
            let of = |person: &PersonId| *person == by.person || Some(person) == about.as_ref();
            let renamed = match &node.change.action {
                RosterAction::RenamePerson { person, .. } => {
                    Some(person) == about.as_ref() && matches!(action, RosterAction::RenamePerson { .. })
                }
                _ => false,
            };
            node.brings_in().is_some_and(|membership| of(&membership.person))
                || node.removes_person().is_some_and(of)
                || node.settles().is_some_and(|(person, _)| Some(person) == about.as_ref())
                || renamed
                || matches!(action, RosterAction::RemoveWorker { worker } if *worker == nodes[place].id)
        };
        let known = || (0..nodes.len()).filter(|place| counts(*place));
        self.graph.heads(known().filter(|place| needs(*place)), known()).ok_or(Refusal::TooMuchToFollow)
    }

    /// What a settlement about `person` by `by` follows, for the changes the person's devices
    /// signed to stand as `choices` has it. `present` are the devices it finds listed, `gone` those it shows gone, and
    /// `lost` those of a recovery it passes over. Of any others it says nothing, for want of room,
    /// and leaves what they signed to another settlement.
    ///
    /// It ends whatever it leaves out, and vouches for all it follows, so it can't follow an honest
    /// change that itself follows one to be left out.
    pub fn settlement(
        &self,
        by: &Author,
        person: &PersonId,
        present: impl Fn(&Key) -> bool,
        gone: impl Fn(&Key) -> bool,
        lost: impl Fn(&Key) -> bool,
        choices: &Choices,
    ) -> Result<Settling, Refusal> {
        let graph = &self.graph;
        let place_of = |id: &ChangeId| graph.place(id).ok_or(Refusal::NotThere);
        let keep: BTreeSet<_> = choices.keep.iter().map(place_of).collect::<Result<_, _>>()?;
        let end: BTreeSet<_> = choices.end.iter().map(place_of).collect::<Result<_, _>>()?;
        let mut settling = Settling::default();
        for (place, node) in graph.nodes.iter().enumerate().skip(1) {
            let signers = [Some(node.what.author().clone()), node.what.agreed()].into_iter().flatten().filter(|who| who.person == *person);
            let signers: Vec<_> = signers.collect();
            let unheard = signers.iter().any(|who| lost(&who.device) || self.view.unheard.contains(&(place, who.clone())));
            let later = !signers.is_empty() && signers.iter().all(|who| !present(&who.device) && !gone(&who.device) && !lost(&who.device));
            if end.contains(&place) || unheard && !keep.contains(&place) {
                settling.without.insert(place);
                if later {
                    settling.later.insert(place);
                }
            } else if keep.contains(&place) || signers.iter().any(|who| gone(&who.device)) {
                settling.with.insert(place);
            }
        }
        let counts = |place: usize| self.view.standing[place] == Standing::Counts;
        let mut needed: Vec<_> = settling.with.iter().collect();
        for (place, node) in graph.nodes.iter().enumerate() {
            let in_the_way = || {
                node.what.settles().is_some_and(|(about, _)| about == person)
                    && counts(place)
                    && settling.with.iter().any(|with| !graph.follows(place, with))
            };
            let brings_author = || node.what.brings_in().is_some_and(|membership| membership.person == by.person) && counts(place);
            if in_the_way() || brings_author() {
                needed.push(place);
            }
        }
        let follows_any = |place: usize| settling.without.iter().filter(move |without| graph.follows(place, *without));
        let also: BTreeSet<_> = needed.iter().flat_map(|place| follows_any(*place)).collect();
        if !also.is_empty() {
            return Err(Refusal::KeepsAlso(also.into_iter().map(|place| graph.nodes[place].id.clone()).collect()));
        }
        let known = (0..graph.nodes.len())
            .filter(|place| matches!(self.view.standing[*place], Standing::Counts | Standing::NotUnderstood))
            .filter(|place| !settling.without.contains(*place) && follows_any(*place).next().is_none());
        settling.after = graph.heads(needed, known).ok_or(Refusal::TooMuchToFollow)?;
        Ok(settling)
    }

    /// Tries `node` out: whether it would count, and what `settling` is about stand as asked.
    pub fn try_out(
        &self,
        id: ChangeId,
        node: RosterNode,
        settling: Option<&Settling>,
        lists: &BTreeMap<PersonId, DeviceList>,
    ) -> Result<(), Refusal> {
        let mut after = self.clone();
        let past = self.graph.up_to(&node.change.after).ok_or(Refusal::NotAllHeld)?;
        let signed = Signed { payload_type: String::new(), payload: Bytes(vec![]), signatures: vec![] };
        after.graph.add(Node { id, arrival: u64::MAX, signed, past, what: node });
        after.work_out(lists);
        let counts = |roster: &Self, place: usize| roster.view.standing[place] == Standing::Counts;
        if !matches!(after.view.standing.last(), Some(Standing::Counts | Standing::NotUnderstood)) {
            return Err(Refusal::WouldNotCount);
        }
        let otherwise: Vec<_> = settling
            .into_iter()
            .flat_map(|settling| {
                let ended = settling.with.iter().filter(|place| counts(self, *place) && !counts(&after, *place));
                ended.chain(settling.without.iter().filter(|place| !settling.later.contains(*place) && counts(&after, *place)))
            })
            .map(|place| self.graph.nodes[place].id.clone())
            .collect();
        if otherwise.is_empty() { Ok(()) } else { Err(Refusal::SettlesOtherwise(otherwise)) }
    }

    /// Changes signed by a device of the person's that wasn't heard: it was gone, or a settlement
    /// left them out.
    pub fn left_out(&self, person: &PersonId) -> BTreeSet<ChangeId> {
        self.view.unheard.iter().filter(|(_, who)| who.person == *person).map(|(place, _)| self.graph.nodes[*place].id.clone()).collect()
    }

    /// The person's devices that have signed something here, or one of `these`.
    pub fn speakers(&self, person: &PersonId, these: Option<&BTreeSet<ChangeId>>) -> BTreeSet<Key> {
        let named = |id: &ChangeId| these.is_none_or(|these| these.contains(id));
        let nodes = self.graph.nodes.iter().filter(|node| named(&node.id));
        let speakers = nodes.flat_map(|node| [Some(node.what.author().clone()), node.what.agreed()]).flatten();
        speakers.filter(|who| who.person == *person).map(|who| who.device).collect()
    }

    /// Those of `these` that count.
    pub fn counting(&self, these: &BTreeSet<ChangeId>) -> BTreeSet<ChangeId> {
        let counts = |id: &&ChangeId| self.graph.place(id).is_some_and(|place| self.view.standing[place] == Standing::Counts);
        these.iter().filter(counts).cloned().collect()
    }

    pub fn unsettled_devices(&self, person: &PersonId) -> BTreeSet<Key> {
        let gone = self.view.unsettled.iter().filter_map(|unsettled| match unsettled {
            Unsettled::GoneDevice { person: whose, device, .. } if whose == person => Some(device.clone()),
            _ => None,
        });
        gone.collect()
    }
}

/// The parts of working out a roster that don't change while it is done.
#[derive(Clone)]
struct Rules<'a> {
    roster: &'a Roster,
    people: BTreeMap<&'a PersonId, ListOf<'a>>,
    settlements: Vec<Settlement<'a>>,
    brings_in: BTreeMap<&'a PersonId, Vec<usize>>,
    removes: BTreeMap<&'a PersonId, Vec<usize>>,
    /// Settlements that count although only they themselves say their author may speak.
    granted: Places,
    /// While judging a settlement of this dispute, the person and its recoveries: no device
    /// that any of them listed speaks, or a recovery could bring its own witness.
    doubted: Option<(PersonId, Vec<usize>)>,
}

#[derive(Clone)]
struct ListOf<'a> {
    list: &'a DeviceList,
    paths: Vec<Path>,
    disputes: Vec<Vec<usize>>,
}

#[derive(Clone)]
struct Path {
    starts: Vec<Start>,
    present: BTreeMap<Key, Device>,
}

#[derive(Clone)]
struct Settlement<'a> {
    place: usize,
    person: &'a PersonId,
    as_of: AsOf,
}

impl<'a> Rules<'a> {
    fn new(roster: &'a Roster, lists: &'a BTreeMap<PersonId, DeviceList>) -> Self {
        let mut people = BTreeMap::new();
        for list in roster.everyone().into_iter().filter_map(|person| lists.get(person)) {
            let paths: Vec<_> = list
                .paths()
                .into_iter()
                .map(|starts| Path { present: list.devices(starts.last().expect("a first change").place, None).present, starts })
                .collect();
            let disputes: BTreeSet<_> = paths
                .iter()
                .flat_map(|path| &path.starts)
                .filter(|start| start.rivals.len() > 1)
                .map(|start| start.rivals.clone())
                .collect();
            people.insert(&list.person, ListOf { list, paths, disputes: disputes.into_iter().collect() });
        }
        let settlements = (0..roster.graph.nodes.len())
            .filter_map(|place| {
                let (person, heads) = roster.graph.nodes[place].what.settles()?;
                let as_of = lists.get(person)?.as_of(heads)?;
                Some(Settlement { place, person, as_of })
            })
            .collect();
        let mut brings_in: BTreeMap<_, Vec<_>> = BTreeMap::new();
        let mut removes: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (place, node) in roster.graph.nodes.iter().enumerate() {
            if let Some(membership) = node.what.brings_in() {
                brings_in.entry(&membership.person).or_default().push(place);
            }
            if let Some(person) = node.what.removes_person() {
                removes.entry(person).or_default().push(place);
            }
        }
        let mut rules = Self { roster, people, settlements, brings_in, removes, granted: Places::default(), doubted: None };
        rules.grant();
        rules
    }

    /// The largest set whose every member's needs are met, taking `might` as all that could stand
    /// against one.
    fn counted(&self, might: &Places) -> Places {
        let mut counts = Places::default();
        loop {
            let mut grew = false;
            for place in 0..self.roster.graph.nodes.len() {
                if !counts.contains(place) && (self.granted.contains(place) || self.stands(place, &counts, might)) {
                    grew |= counts.insert(place);
                }
            }
            if !grew {
                return counts;
            }
        }
    }

    fn stands(&self, place: usize, counts: &Places, might: &Places) -> bool {
        self.devices_stand(place, counts, might) && self.person_stands(place, counts, might)
    }

    /// Settles what would otherwise go round in a circle. When every device of whoever added James
    /// is lost and their recovery is disputed, a keeper that had neither recovery first needs
    /// James's settlement to know that he was added before, and needs him in the fleet to count it.
    ///
    /// So where this keeper has nothing else to go by, a settlement that holds up once it is
    /// believed is believed. If two do that pick different recoveries, they stand against each
    /// other as any two that disagree.
    fn grant(&mut self) {
        loop {
            let (counts, might) = self.decide();
            let mut granted = Places::default();
            for (person, of) in &self.people {
                if of.disputes.is_empty() || of.paths.iter().any(|path| self.on_path(person, path, &counts, &might)) {
                    continue;
                }
                for start in
                    of.paths.iter().flat_map(|path| &path.starts).filter(|start| start.rivals.len() > 1 && start.rivals[0] == start.place)
                {
                    let picks: Vec<_> = self.picks(person, start).collect();
                    if picks.iter().any(|(place, _)| counts.contains(*place)) {
                        continue;
                    }
                    let holding = picks.into_iter().map(|(place, _)| place).filter(|place| self.holds_up(*place, person, &start.rivals));
                    holding.for_each(|place| _ = granted.insert(place));
                }
            }
            if granted.iter().next().is_none() {
                return;
            }
            self.granted.add_all(&granted);
        }
    }

    /// Whether the settlement at `place`, once it counts, shows that its author could make it,
    /// whichever of the recoveries is the right one.
    fn holds_up(&self, place: usize, person: &PersonId, rivals: &[usize]) -> bool {
        let mut granted = self.granted.clone();
        granted.insert(place);
        let believed = Self { granted, doubted: Some((person.clone(), rivals.to_vec())), ..self.clone() };
        let (counts, might) = believed.decide();
        believed.stands(place, &counts, &might)
    }

    /// What surely counts, and what might. More that might stand against a change means less that
    /// surely counts, and the other way round, so the two close in on each other.
    fn decide(&self) -> (Places, Places) {
        let mut surely = Places::default();
        loop {
            let might = self.counted(&surely);
            let next = self.counted(&might);
            if next.iter().eq(surely.iter()) {
                return (surely, might);
            }
            surely = next;
        }
    }

    /// Whether the author was in the fleet: some change that counts brought them in, no removal
    /// came between, and none was made at the same time. A removal needs only the first two, as a
    /// removed person can always claim they hadn't heard.
    fn person_stands(&self, place: usize, counts: &Places, might: &Places) -> bool {
        let graph = &self.roster.graph;
        let node = &graph.nodes[place];
        if place == 0 {
            return true;
        }
        let person = &node.what.author().person;
        let removals: Vec<_> = self.removes.get(person).into_iter().flatten().copied().filter(|removal| might.contains(*removal)).collect();
        let at_once = |removal: usize| removal != place && !graph.follows(place, removal) && !graph.follows(removal, place);
        if !node.what.is_removal() && removals.iter().any(|removal| at_once(*removal)) {
            return false;
        }
        self.brings_in.get(person).into_iter().flatten().any(|add| {
            counts.contains(*add)
                && graph.follows(place, *add)
                && removals.iter().all(|removal| !graph.follows(place, *removal) || graph.follows(*add, *removal))
        })
    }

    /// Whether the author's device can speak for them, and the device that agreed to a membership
    /// for whoever it brings in.
    fn devices_stand(&self, place: usize, counts: &Places, might: &Places) -> bool {
        // The first change is what the fleet is; whoever trusts its id has settled it.
        if place == 0 {
            return true;
        }
        let node = &self.roster.graph.nodes[place].what;
        self.speaks(place, node.author(), &self.roster.seen_listed, counts, might)
            && node.agreed().is_none_or(|who| self.agrees(place, &who, counts, might))
    }

    fn agrees(&self, place: usize, who: &Author, counts: &Places, might: &Places) -> bool {
        self.speaks(place, who, &self.roster.seen_agreed, counts, might) || self.agreed_since(place, &who.person, counts, might)
    }

    /// Whether a device can speak for its person in the change at `place`: it is on their list, or
    /// the change was made before it went.
    fn speaks(&self, place: usize, who: &Author, seen: &Places, counts: &Places, might: &Places) -> bool {
        let graph = &self.roster.graph;
        if self
            .doubted
            .as_ref()
            .is_some_and(|(person, rivals)| *person == who.person && self.people[person].list.came_only_by(rivals, &who.device))
        {
            return false;
        }
        let about: Vec<_> = self.about_gone(who).collect();
        // Settlements that show it gone, and leave this change out.
        let against: Vec<_> = about
            .iter()
            .copied()
            .filter(|settled| might.contains(*settled) && *settled != place && !graph.follows(*settled, place))
            .collect();
        // A settlement overrides those it follows, and then its own word goes.
        let overridden = |settled: usize| self.overridden(settled, &about, counts);
        let made_before = || {
            (seen.contains(place) || about.iter().any(|settled| counts.contains(*settled) && graph.follows(*settled, place)))
                && against.iter().all(|settled| overridden(*settled))
        };
        // On the list again after a time off it, it speaks for what it does since, and not for
        // what a settlement left out in the meantime.
        let speaks_now = || {
            let vouched = |settled: usize| {
                self.settlements.iter().any(|later| {
                    counts.contains(later.place)
                        && later.person == &who.person
                        && later.as_of.shows_listed(&who.device)
                        && graph.follows(later.place, settled)
                        && graph.follows(later.place, place)
                })
            };
            self.listed(who, counts, might)
                && against.iter().all(|settled| graph.follows(place, *settled) || overridden(*settled) || vouched(*settled))
        };
        speaks_now() || made_before()
    }

    /// Whether `person`, with a device now on their list, has settled their list in this fleet
    /// since the change at `place` brought them in. They then agree to be here, whatever became of
    /// the device that first said so.
    fn agreed_since(&self, place: usize, person: &PersonId, counts: &Places, might: &Places) -> bool {
        self.settlements.iter().any(|settlement| {
            settlement.person == person
                && self.author_of(settlement.place) == person
                && self.roster.graph.follows(settlement.place, place)
                && self.listed(self.roster.graph.nodes[settlement.place].what.author(), counts, might)
        })
    }

    fn listed(&self, who: &Author, counts: &Places, might: &Places) -> bool {
        let doubted = |path: &Path| {
            self.doubted
                .as_ref()
                .is_some_and(|(person, rivals)| *person == who.person && path.starts.iter().any(|start| start.rivals == *rivals))
        };
        self.people.get(&who.person).is_some_and(|of| {
            of.paths
                .iter()
                .any(|path| path.present.contains_key(&who.device) && !doubted(path) && self.on_path(&who.person, path, counts, might))
        })
    }

    /// The settlements that show the author's device gone.
    fn about_gone(&self, author: &Author) -> impl Iterator<Item = usize> {
        let of = self.people.get(&author.person);
        self.settlements
            .iter()
            .filter(move |settlement| {
                let others = || self.author_of(settlement.place) != &author.person;
                settlement.person == &author.person
                    && (settlement.as_of.shows_gone(&author.device)
                        || others() && of.is_some_and(|of| of.list.picked_against(&of.disputes, &settlement.as_of.upto, &author.device)))
            })
            .map(|settlement| settlement.place)
    }

    fn author_of(&self, place: usize) -> &PersonId {
        &self.roster.graph.nodes[place].what.author().person
    }

    fn overridden(&self, place: usize, about: &[usize], counts: &Places) -> bool {
        about.iter().any(|later| counts.contains(*later) && self.roster.graph.follows(*later, place))
    }

    /// Whether this is how the person's list went: at each dispute, someone else settled on this
    /// recovery, or nobody settled and this keeper had it first.
    fn on_path(&self, person: &PersonId, path: &Path, counts: &Places, might: &Places) -> bool {
        path.starts.iter().filter(|start| start.rivals.len() > 1).all(|start| {
            let picks: Vec<_> = self.picks(person, start).collect();
            let about: Vec<_> = picks.iter().map(|(place, _)| *place).collect();
            (start.came_first || picks.iter().any(|(place, picked)| *picked == start.place && counts.contains(*place)))
                && picks
                    .iter()
                    .filter(|(place, picked)| *picked != start.place && might.contains(*place))
                    .all(|(place, _)| self.overridden(*place, &about, counts))
        })
    }

    /// Settlements of a dispute, by anyone but the person: each with the recovery it picks.
    fn picks(&self, person: &PersonId, start: &Start) -> impl Iterator<Item = (usize, usize)> {
        self.settlements
            .iter()
            .filter(move |settlement| settlement.person == person && self.author_of(settlement.place) != person)
            .filter_map(|settlement| DeviceList::picked(&start.rivals, &settlement.as_of.upto).map(|picked| (settlement.place, picked)))
    }

    fn view(&self) -> View {
        let roster = self.roster;
        let graph = &roster.graph;
        let (counts, might) = self.decide();
        let mut view = View::default();

        let mut disputes = Vec::new();
        for (person, of) in &self.people {
            let mut paths = of.paths.iter().filter(|path| self.on_path(person, path, &counts, &might));
            let path = paths.next();
            if let Some(path) = path {
                let start = path.starts.last().expect("a first change").place;
                view.starts.insert((*person).clone(), (start, path.present.clone()));
            }
            let settled = |start: &Start| self.picks(person, start).any(|(place, picked)| picked == start.place && counts.contains(place));
            // The disputes met on the way: all of them if there is no way through.
            let met = path.map_or_else(
                || of.disputes.clone(),
                |path| {
                    path.starts.iter().filter(|start| start.rivals.len() > 1 && !settled(start)).map(|start| start.rivals.clone()).collect()
                },
            );
            for rivals in met {
                let recoveries = rivals.iter().map(|rival| of.list.graph.nodes[*rival].id.clone()).collect::<BTreeSet<_>>();
                disputes.push(Unsettled::Recovery { person: (*person).clone(), recoveries: recoveries.into_iter().collect() });
            }
        }

        let mut by_arrival: BTreeMap<Author, Vec<ChangeId>> = BTreeMap::new();
        for (place, node) in graph.nodes.iter().enumerate() {
            let mut set_aside = false;
            let mut speaker = |who: &Author, seen: &Places, vouched: bool| {
                if !vouched && place != 0 && !self.about_gone(who).any(|settled| counts.contains(settled)) {
                    by_arrival.entry(who.clone()).or_default().push(node.id.clone());
                    set_aside |= !seen.contains(place);
                }
            };
            let author = node.what.author();
            let listed = self.listed(author, &counts, &might);
            if listed {
                view.by_listed.insert(place);
            }
            speaker(author, &roster.seen_listed, listed);
            if place != 0 && !self.speaks(place, author, &roster.seen_listed, &counts, &might) {
                view.unheard.insert((place, author.clone()));
            }
            if let Some(who) = node.what.agreed() {
                let agreed = self.listed(&who, &counts, &might) || self.agreed_since(place, &who.person, &counts, &might);
                if agreed {
                    view.agreed_by_listed.insert(place);
                }
                speaker(&who, &roster.seen_agreed, agreed);
                if !self.agrees(place, &who, &counts, &might) {
                    view.unheard.insert((place, who));
                }
            }
            view.standing.push(match (counts.contains(place), set_aside) {
                (true, _) if node.what.change.action == RosterAction::Unknown => Standing::NotUnderstood,
                (true, _) => Standing::Counts,
                (false, true) => Standing::SetAside,
                (false, false) => Standing::Ended,
            });
        }
        let rests_on_arrival: BTreeSet<_> = by_arrival.keys().map(|author| &author.person).collect();
        for (author, changes) in &by_arrival {
            let changes: BTreeSet<_> = changes.iter().cloned().collect();
            view.unsettled.insert(Unsettled::GoneDevice {
                person: author.person.clone(),
                device: author.device.clone(),
                changes: changes.into_iter().collect(),
            });
        }

        let everyone = roster.everyone();
        let here: Vec<_> = everyone.into_iter().filter(|person| roster.brought_in(person, &counts, &might).next().is_some()).collect();
        for person in &here {
            let name = roster.name(person, &counts, &might).expect("being brought in names them");
            let devices = view.starts.get(*person).map(|(_, devices)| devices.clone()).unwrap_or_default();
            view.people.insert((*person).clone(), Member { name, name_shared: false, devices });
        }
        // Someone gone from the fleet, all of whose changes are settled, can keep their dispute.
        view.unsettled.extend(disputes.into_iter().filter(|dispute| match dispute {
            Unsettled::Recovery { person, .. } => view.people.contains_key(person) || rests_on_arrival.contains(person),
            Unsettled::GoneDevice { .. } => true,
        }));
        let mut names: BTreeMap<ShortName, usize> = BTreeMap::new();
        for member in view.people.values() {
            *names.entry(member.name.clone()).or_default() += 1;
        }
        for member in view.people.values_mut() {
            member.name_shared = names[&member.name] > 1;
        }

        // One offer approved twice at once is one worker, known by the lower id, and a removal of
        // either ends both.
        let offer_at = |id: &ChangeId| graph.place(id).and_then(|place| graph.nodes[place].what.worker()).map(|(offer, _)| offer);
        let removed: BTreeSet<_> = (might.iter())
            .filter_map(|place| match &graph.nodes[place].what.change.action {
                RosterAction::RemoveWorker { worker } => offer_at(worker),
                _ => None,
            })
            .collect();
        let mut workers: BTreeMap<&ChangeId, WorkerEntry> = BTreeMap::new();
        for place in counts.iter() {
            let node = &graph.nodes[place];
            let Some((offer, worker)) = node.what.worker() else { continue };
            let boss = person_worked_for(worker).expect("checked when it was opened");
            if removed.contains(offer) || boss.is_some_and(|person| !view.people.contains_key(&person)) {
                continue;
            }
            let entry = WorkerEntry { id: node.id.clone(), worker: worker.clone() };
            workers.entry(offer).and_modify(|had| had.id = had.id.clone().min(node.id.clone())).or_insert(entry);
        }
        view.workers = workers.into_values().map(|entry| (entry.id.clone(), entry)).collect();
        view
    }
}
