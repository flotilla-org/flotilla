//! The rules of a device list: a function of its changes, except where two recoveries used one
//! code.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    ChangeId, Device, DeviceAction, DeviceChange, Key, PersonId, Refusal,
    graph::{Graph, Places},
    open::OpenedOffer,
};

#[derive(Clone, Debug)]
pub(crate) struct DeviceNode {
    pub change: DeviceChange,
    /// The devices it adds, each with the offer it came by. A first change needs none.
    adds: Vec<(Device, Option<ChangeId>)>,
}

impl DeviceNode {
    fn adds(&self, key: &Key) -> bool {
        self.adds.iter().any(|(device, _)| device.key == *key)
    }

    fn removes(&self) -> Option<&Key> {
        match &self.change.action {
            DeviceAction::RemoveDevice { device } => Some(device),
            _ => None,
        }
    }

    /// The key of the device it adds, or the first of them.
    pub fn adds_first(&self) -> &Key {
        &self.adds[0].0.key
    }

    /// The code that can start the list anew after this change, if this change starts it.
    pub fn code(&self) -> Option<&Key> {
        match &self.change.action {
            DeviceAction::Begin { code, .. } | DeviceAction::Recover { code, .. } => Some(code),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct DeviceList {
    pub person: PersonId,
    pub graph: Graph<DeviceNode>,
}

/// The list as it stands from one start: its first change, or a recovery.
#[derive(Clone, Debug, Default)]
pub(crate) struct Devices {
    pub present: BTreeMap<Key, Device>,
    /// The approval each of them is there by.
    approved: BTreeMap<Key, usize>,
    pub counted: Places,
}

/// A place where the list started anew, on the way from its first change to where it is now.
#[derive(Clone, Debug)]
pub(crate) struct Start {
    pub place: usize,
    /// Everything that used the code of the start before, this one included. More than one is a
    /// dispute.
    pub rivals: Vec<usize>,
    /// Whether this keeper had it before any rival.
    pub came_first: bool,
}

/// What some changes, taken together, say of a list.
#[derive(Clone, Debug)]
pub(crate) struct AsOf {
    pub upto: Places,
    listed: BTreeSet<Key>,
    /// None if they hold a dispute themselves.
    present: Option<BTreeSet<Key>>,
    /// Those of them that are back after a time off the list.
    back: BTreeSet<Key>,
}

impl AsOf {
    /// Whether these changes show the device with this key listed, and since gone.
    pub fn shows_gone(&self, key: &Key) -> bool {
        self.listed.contains(key) && self.present.as_ref().is_some_and(|present| !present.contains(key))
    }

    pub fn shows_listed(&self, key: &Key) -> bool {
        self.present.as_ref().is_some_and(|present| present.contains(key))
    }

    /// Whether these changes show the device with this key listed again after a time off the list.
    pub fn shows_back(&self, key: &Key) -> bool {
        self.back.contains(key)
    }

    pub fn back(&self) -> impl Iterator<Item = &Key> {
        self.back.iter()
    }
}

impl DeviceList {
    pub fn new(person: PersonId) -> Self {
        Self { person, graph: Graph::new() }
    }

    /// Whether a change that follows `past` can join the list. It looks at nothing but that past,
    /// so every keeper agrees.
    pub fn check(&self, change: DeviceChange, offers: Vec<OpenedOffer<Device>>, past: &Places) -> Result<DeviceNode, Refusal> {
        if self.last_starts(Some(past)).nth(1).is_some() {
            return Err(Refusal::FollowsRivals);
        }
        for offer in &offers {
            if offer.to != self.person.0 {
                return Err(Refusal::OfferedElsewhere(offer.to.clone()));
            }
            if past.iter().any(|place| self.graph.nodes[place].what.adds.iter().any(|(_, used)| used.as_ref() == Some(&offer.id))) {
                return Err(Refusal::OfferUsed(offer.id.clone()));
            }
        }
        let mut adds: Vec<_> = offers.into_iter().map(|offer| (offer.offer, Some(offer.id))).collect();
        match &change.action {
            DeviceAction::Begin { device, .. } => adds.push((device.clone(), None)),
            DeviceAction::Recover { code, .. } => {
                let start = past.iter().find(|place| self.graph.nodes[*place].what.code() == Some(&change.by));
                let start = start.ok_or_else(|| Refusal::NotTheCode(change.by.clone()))?;
                if self.next_starts(start, Some(past)).next().is_some() {
                    return Err(Refusal::CodeUsed(change.by));
                }
                let had = |node: &DeviceNode| {
                    node.code() == Some(code) || node.adds.iter().any(|(device, _)| device.keys().any(|key| key == code))
                };
                if past.iter().any(|place| had(&self.graph.nodes[place].what))
                    || adds.iter().any(|(device, _)| device.keys().any(|key| key == code))
                {
                    return Err(Refusal::CodeNotNew(code.clone()));
                }
            }
            action => {
                let listed = |key: &Key| self.last_starts(Some(past)).any(|start| self.listed_within(start, past, key));
                if !listed(&change.by) {
                    return Err(Refusal::NotOnTheList(change.by));
                }
                if let DeviceAction::RemoveDevice { device } = action
                    && !listed(device)
                {
                    return Err(Refusal::NotThere);
                }
            }
        }
        Ok(DeviceNode { change, adds })
    }

    /// The recoveries made with the code of the start at `start`.
    fn next_starts<'a>(&'a self, start: usize, within: Option<&'a Places>) -> impl Iterator<Item = usize> + 'a {
        let code = self.graph.nodes[start].what.code();
        self.within(within).filter(move |place| {
            let node = &self.graph.nodes[*place];
            matches!(node.what.change.action, DeviceAction::Recover { .. })
                && Some(&node.what.change.by) == code
                && node.past.contains(start)
        })
    }

    /// Every start whose code is unused.
    fn last_starts<'a>(&'a self, within: Option<&'a Places>) -> impl Iterator<Item = usize> + 'a {
        self.within(within)
            .filter(|place| self.graph.nodes[*place].what.code().is_some())
            .filter(move |start| self.next_starts(*start, within).next().is_none())
    }

    fn within<'a>(&'a self, within: Option<&'a Places>) -> impl Iterator<Item = usize> + 'a {
        (0..self.graph.nodes.len()).filter(move |place| within.is_none_or(|within| within.contains(*place)))
    }

    fn starting_at<'a>(&'a self, start: usize, within: Option<&'a Places>) -> impl Iterator<Item = usize> + 'a {
        self.within(within)
            .filter(move |place| *place == start || self.graph.follows(*place, start) && self.graph.nodes[*place].what.code().is_none())
    }

    /// Whether `key` was listed, from `start`, as far as someone who had seen just `past` knew: a
    /// change there adds it, and follows every removal of it there.
    fn listed_within(&self, start: usize, past: &Places, key: &Key) -> bool {
        let seen: Vec<_> = self.starting_at(start, Some(past)).collect();
        let removals: Vec<_> = seen.iter().copied().filter(|place| self.graph.nodes[*place].what.removes() == Some(key)).collect();
        seen.iter().any(|add| self.graph.nodes[*add].what.adds(key) && removals.iter().all(|removal| self.graph.follows(*add, *removal)))
    }

    /// Of the devices listed from `start`, those that were gone for a time: each with every approval
    /// that brought it back.
    pub fn back_again(&self, start: usize, within: Option<&Places>, devices: &Devices) -> BTreeMap<Key, Places> {
        let nodes = &self.graph.nodes;
        // A recovery that lists what was listed until then brings nothing back.
        let before = (0..start).rev().find(|at| self.graph.follows(start, *at) && nodes[*at].what.code().is_some());
        let until = &nodes[start].past;
        let before = before.map(|before| {
            let devices = self.devices(before, Some(until));
            let again = self.back_again(before, Some(until), &devices);
            (devices, again)
        });
        let mut back = BTreeMap::new();
        for key in devices.present.keys() {
            let adds: Vec<_> = (0..nodes.len()).filter(|add| nodes[*add].what.adds(key)).collect();
            if adds.len() < 2 {
                continue;
            }
            let removals: Vec<_> = devices.counted.iter().filter(|place| nodes[*place].what.removes() == Some(key)).collect();
            let within = |place: &usize| within.is_none_or(|within| within.contains(*place));
            let mut again = Places::default();
            let from_start = nodes[start].what.adds(key) && removals.is_empty();
            if from_start
                && let Some((listed, earlier)) = &before
                && listed.present.contains_key(key)
            {
                again = earlier.get(key).cloned().unwrap_or_default();
            } else if from_start {
                if adds.iter().any(|add| self.graph.follows(start, *add)) {
                    again.insert(start);
                }
            } else {
                let approvals = adds.iter().copied().filter(|add| within(add) && devices.counted.contains(*add));
                let approved = approvals.filter(|place| removals.iter().all(|removal| self.graph.follows(*place, *removal)));
                // One approved twice while on the list was never off it.
                let earlier = |add: &&usize| !removals.is_empty() || !devices.counted.contains(**add);
                let approved = approved.filter(|place| adds.iter().filter(earlier).any(|add| self.graph.follows(*place, *add)));
                again = approved.collect();
            }
            if again.iter().next().is_some() {
                back.insert(key.clone(), again);
            }
        }
        back
    }

    /// The list from the start at `start`, by the rules for changes made at the same time.
    pub fn devices(&self, start: usize, within: Option<&Places>) -> Devices {
        let places: Vec<_> = self.starting_at(start, within).collect();
        let node = |place: usize| &self.graph.nodes[place];
        // A removal counts if its author was listed when they made it. Nothing undoes one: a
        // removed device can always claim it hadn't heard.
        let mut removals: Vec<(usize, &Key)> = Vec::new();
        for place in &places {
            if let Some(key) = node(*place).what.removes()
                && self.listed_within(start, &node(*place).past, &node(*place).what.change.by)
            {
                removals.push((*place, key));
            }
        }
        let removals_of =
            |key: &Key| removals.iter().filter(move |(_, removed)| *removed == key).map(|(place, _)| *place).collect::<Vec<_>>();
        let mut counted = Places::default();
        counted.insert(start);
        for place in places.iter().copied().filter(|place| *place != start) {
            let by = &node(place).what.change.by;
            let counts = if node(place).what.removes().is_some() {
                removals.iter().any(|(removal, _)| *removal == place)
            } else {
                let removed = removals_of(by);
                removed.iter().all(|removal| self.graph.follows(*removal, place) || self.graph.follows(place, *removal))
                    && counted.iter().any(|add| {
                        let before = |removal: &usize| !self.graph.follows(place, *removal) || self.graph.follows(add, *removal);
                        self.graph.follows(place, add) && node(add).what.adds(by) && removed.iter().all(before)
                    })
            };
            if counts {
                counted.insert(place);
            }
        }
        let mut approvals: BTreeMap<&Key, Vec<usize>> = BTreeMap::new();
        for place in counted.iter() {
            for (device, _) in &node(place).what.adds {
                if !removals_of(&device.key).iter().all(|removal| self.graph.follows(place, *removal)) {
                    continue;
                }
                approvals.entry(&device.key).or_default().push(place);
            }
        }
        let mut devices = Devices { counted, ..Devices::default() };
        for (key, places) in approvals {
            // Approved more than once: the newest approval, or of several made at once the lowest id.
            let place = self.graph.place(self.graph.newest(places).first().expect("an approval")).expect("in the graph");
            let (device, _) = node(place).what.adds.iter().find(|(device, _)| device.key == *key).expect("it adds the device");
            devices.present.insert(key.clone(), device.clone());
            devices.approved.insert(key.clone(), place);
        }
        devices
    }

    pub fn was_removed(&self, key: &Key) -> bool {
        self.graph.nodes.iter().any(|node| node.what.removes() == Some(key))
    }

    /// Whether the device with this key was ever added, whatever came of it.
    pub fn ever_listed(&self, key: &Key) -> bool {
        self.graph.nodes.iter().any(|node| node.what.adds(key))
    }

    /// The starts between the first change and each unused code, one path for each, in order.
    pub fn paths(&self) -> Vec<Vec<Start>> {
        let first = Start { place: 0, rivals: vec![0], came_first: true };
        let mut paths = vec![vec![first]];
        let mut done = Vec::new();
        while let Some(path) = paths.pop() {
            let last = path.last().expect("a path has its first change").place;
            let rivals: Vec<_> = self.next_starts(last, None).collect();
            if rivals.is_empty() {
                done.push(path);
                continue;
            }
            for place in &rivals {
                let arrival = |place: usize| self.graph.nodes[place].arrival;
                let came_first = rivals.iter().all(|rival| rival == place || arrival(*place) < arrival(*rival));
                let start = Start { place: *place, rivals: rivals.clone(), came_first };
                paths.push(path.iter().cloned().chain([start]).collect());
            }
        }
        done.sort_by_key(|path| path.iter().map(|start| start.place).collect::<Vec<_>>());
        done
    }

    /// The path this keeper is on with no fleet's settlement: at a dispute, what it had first.
    pub fn unsettled_path(&self) -> Option<Vec<Start>> {
        self.paths().into_iter().find(|path| path.iter().all(|start| start.came_first))
    }

    pub fn as_of(&self, heads: &BTreeSet<ChangeId>) -> Option<AsOf> {
        let upto = self.graph.up_to(heads)?;
        let listed = self
            .within(Some(&upto))
            .flat_map(|place| self.graph.nodes[place].what.adds.iter().map(|(device, _)| device.key.clone()))
            .collect();
        let mut last = self.last_starts(Some(&upto));
        let (present, back) = match (last.next(), last.next()) {
            (Some(start), None) => {
                let devices = self.devices(start, Some(&upto));
                let back = self.back_again(start, Some(&upto), &devices).into_keys().collect();
                (Some(devices.present.into_keys().collect()), back)
            }
            _ => (None, BTreeSet::new()),
        };
        drop(last);
        Some(AsOf { upto, listed, present, back })
    }

    /// Which of `rivals` a settlement on `upto` picks: the one it holds, if it holds just one.
    pub fn picked(rivals: &[usize], upto: &Places) -> Option<usize> {
        let mut held = rivals.iter().copied().filter(|rival| upto.contains(*rival));
        match (held.next(), held.next()) {
            (Some(one), None) => Some(one),
            _ => None,
        }
    }

    /// Whether the device with this key came only by recoveries that a settlement on `upto`
    /// picked another over.
    pub fn picked_against(&self, disputes: &[Vec<usize>], upto: &Places, key: &Key) -> bool {
        disputes.iter().any(|rivals| {
            Self::picked(rivals, upto).is_some_and(|picked| {
                let mut adds = (0..self.graph.nodes.len()).filter(|place| self.graph.nodes[*place].what.adds(key)).peekable();
                let lost =
                    |place: usize| rivals.iter().any(|rival| *rival != picked && (*rival == place || self.graph.follows(place, *rival)));
                adds.peek().is_some() && adds.all(|place| !upto.contains(place) && lost(place))
            })
        })
    }

    /// What a new change by `by` follows: the newest that count from `start`.
    pub fn heads(&self, start: usize, by: &Key, action: &DeviceAction) -> Option<BTreeSet<ChangeId>> {
        let devices = self.devices(start, None);
        let mut needed = vec![start];
        needed.extend(devices.approved.get(by));
        match action {
            DeviceAction::RemoveDevice { device } => needed.extend(devices.approved.get(device)),
            DeviceAction::AddDevice { offer } => needed.extend(devices.counted.iter().filter(|place| {
                // Only what follows its removal brings a device back.
                self.graph.nodes[*place].what.removes().is_some_and(|key| offer.signatures.iter().any(|signature| signature.key == *key))
            })),
            _ => {}
        }
        self.graph.heads(needed, devices.counted.iter())
    }

    /// The recoveries passed over at each of `starts`.
    pub fn passed_over<'a>(starts: impl IntoIterator<Item = &'a Start>) -> Vec<usize> {
        starts.into_iter().flat_map(|start| start.rivals.iter().copied().filter(|rival| *rival != start.place)).collect()
    }

    /// Whether the device with this key was only ever added by one of `recoveries`, or after it.
    pub fn came_only_by(&self, recoveries: &[usize], key: &Key) -> bool {
        let mut adds = (0..self.graph.nodes.len()).filter(|place| self.graph.nodes[*place].what.adds(key)).peekable();
        adds.peek().is_some()
            && adds.all(|place| recoveries.iter().any(|recovery| *recovery == place || self.graph.follows(place, *recovery)))
    }

    /// What a settlement on `path` takes the list to be: every change held but those of the
    /// recoveries it passed over. It covers changes that came to nothing too, or it would say
    /// nothing of a device that one of them listed.
    ///
    /// If that is too much for one, it covers all of `must`, and as many of `may`, in order, as fit.
    /// The rest are for the next settlement. None if `must` doesn't fit.
    pub fn settled_heads(&self, path: &[Start], must: &BTreeSet<Key>, may: &[Key]) -> Option<BTreeSet<ChangeId>> {
        let passed_over = Self::passed_over(path);
        let kept = |place: &usize| passed_over.iter().all(|rival| rival != place && !self.graph.follows(*place, *rival));
        let start = path.last().expect("a first change").place;
        let everything = (0..self.graph.nodes.len()).filter(kept);
        let mut needed = BTreeSet::from([start]);
        needed.extend(must.iter().flat_map(|key| self.whereabouts(start, key)).filter(kept));
        self.graph.heads(everything, []).or_else(|| {
            for key in may {
                let more: BTreeSet<_> = needed.iter().copied().chain(self.whereabouts(start, key).into_iter().filter(kept)).collect();
                if self.graph.heads(more.iter().copied(), []).is_some() {
                    needed = more;
                }
            }
            self.graph.heads(needed.iter().copied(), [])
        })
    }

    /// Enough changes to show, from `start`, that the device with this key is listed, or gone.
    fn whereabouts(&self, start: usize, key: &Key) -> Vec<usize> {
        let mut keys = BTreeSet::from([key.clone()]);
        let devices = self.devices(start, None);
        let node = |place: usize| &self.graph.nodes[place];
        let mut enough = Vec::new();
        let mut done = BTreeSet::new();
        while let Some(key) = keys.pop_first() {
            if let Some(place) = devices.approved.get(&key) {
                enough.push(*place);
            } else {
                let adds: Vec<_> = (0..self.graph.nodes.len()).filter(|place| node(*place).what.adds(&key)).collect();
                for add in adds.iter().copied().filter(|add| devices.counted.contains(*add)) {
                    let removal = |place: &usize| node(*place).what.removes() == Some(&key) && !self.graph.follows(add, *place);
                    enough.extend(devices.counted.iter().find(removal));
                }
                if let Some(add) = adds.first() {
                    enough.push(*add);
                    // It may have come to nothing because whoever added it was gone.
                    let by = &node(*add).what.change.by;
                    if !devices.counted.contains(*add) && !done.contains(by) {
                        keys.insert(by.clone());
                    }
                }
            }
            done.insert(key);
        }
        enough
    }

    /// Where `code` can start the list anew.
    pub fn start_of_code(&self, code: &Key) -> Option<usize> {
        self.last_starts(None).find(|place| self.graph.nodes[*place].what.code() == Some(code))
    }
}
