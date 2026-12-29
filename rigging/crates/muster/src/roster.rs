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

use rigging_address::Address;

use crate::{
    AGENT, Author, ChangeId, Device, FleetId, Key, Membership, PersonId, Refusal, RosterAction, RosterChange, SERVICE, ShortName, Worker,
    WorkerKind,
    devices::{AsOf, DeviceList, Start},
    graph::{Graph, Places},
    ids::address,
    open::RosterOffer,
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
    /// It came after its author's device was gone from the list, and nobody has settled whether
    /// it was made before.
    SetAside,
    /// A removal or a settlement ended it.
    Ended,
}

/// Something only a person can settle, by adding a `Settle` for the person named
/// ([`Keeper::settlement`](crate::Keeper::settlement)). Until then keepers may differ on it.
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
    /// Where each person's list starts, as this fleet has it, and their devices from there; none
    /// while neither recovery of a dispute can be chosen. Someone gone from the fleet has them too.
    pub starts: BTreeMap<PersonId, (usize, BTreeMap<Key, Device>)>,
    /// Changes by devices on their person's list, which this keeper has therefore seen counting.
    pub by_listed: Places,
    might: Places,
}

#[derive(Clone, Debug)]
pub(crate) struct Roster {
    pub fleet: FleetId,
    pub graph: Graph<RosterNode>,
    /// The changes seen while their author's device was listed. They stay when it goes, until a
    /// settlement says otherwise.
    pub seen_listed: Places,
    pub view: View,
}

impl Roster {
    pub fn new(fleet: FleetId) -> Self {
        Self { fleet, graph: Graph::new(), seen_listed: Places::default(), view: View::default() }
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
    pub fn check_draft(&self, node: &RosterNode) -> Result<(), Refusal> {
        let author = node.author();
        let member = self.view.people.get(&author.person).ok_or_else(|| Refusal::NoLongerInTheFleet(author.person.clone()))?;
        if !member.devices.contains_key(&author.device) {
            return Err(Refusal::NoLongerListed(author.device.clone()));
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
    }

    /// What a new change follows: the newest that count, and every settlement that might, so that
    /// a new settlement overrides them.
    pub fn heads(&self) -> BTreeSet<ChangeId> {
        self.graph.newest((0..self.graph.nodes.len()).filter(|place| {
            self.view.standing[*place] == Standing::Counts
                || self.graph.nodes[*place].what.settles().is_some() && self.view.might.contains(*place)
        }))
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
        let mut rules = Self { roster, people, settlements, brings_in, removes, granted: Places::default() };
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
        self.device_stands(place, counts, might) && self.person_stands(place, counts, might)
    }

    /// Settles what would otherwise go round in a circle. When every device of whoever added James
    /// is lost and their recovery is disputed, a keeper that had neither recovery first needs
    /// James's settlement to know that he was added before, and needs him in the fleet to count it.
    ///
    /// So where this keeper has nothing else to go by, a settlement that holds up once it is
    /// believed is believed, unless another that also does picks a different recovery.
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
                    let holding: Vec<_> = picks.into_iter().filter(|(place, _)| self.holds_up(*place)).collect();
                    if holding.iter().all(|(_, picked)| *picked == holding[0].1) {
                        holding.iter().for_each(|(place, _)| _ = granted.insert(*place));
                    }
                }
            }
            if granted.iter().next().is_none() {
                return;
            }
            self.granted.add_all(&granted);
        }
    }

    /// Whether the settlement at `place`, once it counts, shows that its author could make it.
    fn holds_up(&self, place: usize) -> bool {
        let mut granted = self.granted.clone();
        granted.insert(place);
        let believed = Self { granted, ..self.clone() };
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

    /// Whether the author's device can speak for them: it is on their list, or the change was made
    /// before it went.
    fn device_stands(&self, place: usize, counts: &Places, might: &Places) -> bool {
        // The first change is what the fleet is; whoever trusts its id has settled it.
        if place == 0 {
            return true;
        }
        let author = self.roster.graph.nodes[place].what.author();
        self.listed(author, counts, might) || self.made_before(place, author, counts, might)
    }

    fn listed(&self, author: &Author, counts: &Places, might: &Places) -> bool {
        self.people.get(&author.person).is_some_and(|of| {
            of.paths.iter().any(|path| path.present.contains_key(&author.device) && self.on_path(&author.person, path, counts, might))
        })
    }

    /// Whether a change by a device now gone was made before that. The newest settlements that show
    /// it gone say so by following the change; with none, it was if this keeper had it by then.
    fn made_before(&self, place: usize, author: &Author, counts: &Places, might: &Places) -> bool {
        let graph = &self.roster.graph;
        let about: Vec<_> = self.about_gone(author).collect();
        (self.roster.seen_listed.contains(place) || about.iter().any(|settled| counts.contains(*settled) && graph.follows(*settled, place)))
            && about
                .iter()
                .filter(|settled| might.contains(**settled) && **settled != place && !graph.follows(**settled, place))
                .all(|settled| self.overridden(*settled, &about, counts))
    }

    /// The settlements that show the author's device gone.
    fn about_gone(&self, author: &Author) -> impl Iterator<Item = usize> {
        let of = &self.people[&author.person];
        self.settlements
            .iter()
            .filter(|settlement| {
                let others = || self.author_of(settlement.place) != &author.person;
                settlement.person == &author.person
                    && (settlement.as_of.shows_gone(&author.device)
                        || others() && of.list.picked_against(&of.disputes, &settlement.as_of.upto, &author.device))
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
        let mut view = View { might: might.clone(), ..View::default() };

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

        let mut by_arrival: BTreeMap<&Author, Vec<ChangeId>> = BTreeMap::new();
        for (place, node) in graph.nodes.iter().enumerate() {
            let author = node.what.author();
            let listed = self.listed(author, &counts, &might);
            if listed {
                view.by_listed.insert(place);
            }
            let unsettled = place != 0 && !listed && !self.about_gone(author).any(|settled| counts.contains(settled));
            if unsettled {
                by_arrival.entry(author).or_default().push(node.id.clone());
            }
            view.standing.push(match (counts.contains(place), unsettled && !roster.seen_listed.contains(place)) {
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
