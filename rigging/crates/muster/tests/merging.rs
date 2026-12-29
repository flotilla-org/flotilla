//! Two keepers with the same changes give the same answer, however those arrived.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{Memory, choose, code, device_change, keeper, name, person_offer, project, roster_change, secret, settlement, worker_offer};
use hegel::{TestCase, generators as gs};
use muster::{
    ChangeId, Choices, Device, DeviceAction, DeviceChange, FleetId, Keeper, Membership, Offer, Outcome, PersonId, Refusal, RosterAction,
    RosterChange, Signed, Standing, Unsettled, begin_fleet, begin_person,
};

const PEOPLE: usize = 3;

struct World {
    people: Vec<PersonId>,
    /// Each person's device names and codes, spent ones included.
    devices: Vec<Vec<String>>,
    codes: Vec<Vec<String>>,
    fleet: FleetId,
    keepers: Vec<Memory>,
    all: Vec<Signed>,
}

fn pick(tc: &TestCase, below: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(below - 1))
}

impl World {
    /// Three people with a device each, one of them with a fleet, and the others in it or not.
    fn new(all_in: bool) -> Self {
        let mut all = Vec::new();
        let mut people = Vec::new();
        for person in 0..PEOPLE {
            let first = format!("p{person} d0");
            let begin = begin_person(common::device(&first), &code(&format!("p{person} c0")).key(), common::AT).expect("a first change");
            let begin = begin.sign(&[&secret(&first)]).expect("signed");
            people.push(PersonId(begin.id()));
            all.push(begin);
        }
        let first = Membership { person: people[0].clone(), name: name("p0") };
        let begin = begin_fleet("lab", &common::nonce(), first, &secret("p0 d0").key(), common::AT).expect("a first change");
        let begin = begin.sign(&[&secret("p0 d0")]).expect("signed");
        let fleet = FleetId(begin.id());
        all.push(begin);
        if all_in {
            let mut keeper = keeper();
            keeper.receive(all.clone()).expect("memory");
            for person in 1..PEOPLE {
                let offer = person_offer(&fleet, &people[person], &format!("p{person}"), &format!("p{person} d0"));
                let change = roster_change(&keeper, &fleet, &people[0], "p0 d0", RosterAction::AddPerson { offer }).expect("a draft");
                keeper.receive(vec![change.clone()]).expect("memory");
                all.push(change);
            }
        }
        let keepers = (0..3)
            .map(|_| {
                let mut keeper = keeper();
                keeper.receive(all.clone()).expect("memory");
                keeper
            })
            .collect();
        Self {
            devices: (0..PEOPLE).map(|person| vec![format!("p{person} d0")]).collect(),
            codes: (0..PEOPLE).map(|person| vec![format!("p{person} c0")]).collect(),
            people,
            fleet,
            keepers,
            all,
        }
    }

    /// An offer by a new device of the person's, or by one they had before.
    fn offer(&mut self, tc: &TestCase, who: usize) -> Signed {
        let devices = &mut self.devices[who];
        let at = pick(tc, devices.len() + 2);
        if at >= devices.len() {
            devices.push(format!("p{who} d{}", devices.len()));
        }
        let name = &devices[at.min(devices.len() - 1)];
        // Another key it is seen by, so that which approval holds can be told.
        let seen = format!("{name} seen {}", pick(tc, 3));
        let offer = Device { seen_as: vec![secret(&seen).key()], ..common::device(name) };
        let offer = Offer { to: self.people[who].0.clone(), nonce: common::nonce(), offer };
        offer.draft().and_then(|draft| draft.sign(&[&secret(name), &secret(&seen)])).expect("a device's offer")
    }

    /// One person does something on one keeper, as far as that keeper knows. Keepers that haven't
    /// heard of a removal or a recovery are how a change is made too late, or dated back.
    fn act(&mut self, tc: &TestCase) {
        let at = pick(tc, self.keepers.len());
        // Much of it is about one person, or few histories would have two things in one another's way.
        let who = pick(tc, PEOPLE);
        let other = if pick(tc, 2) == 0 { 1 } else { pick(tc, PEOPLE) };
        let by = self.devices[who][pick(tc, self.devices[who].len())].clone();
        let person = self.people[who].clone();
        let on = |world: &Self, action| roster_change(&world.keepers[at], &world.fleet, &person, &by, action);
        // Whose list it settles, if nothing is chosen.
        let mut settles = None;
        let change = match pick(tc, 18) {
            0 | 1 => {
                let to = pick(tc, self.keepers.len());
                let changes = self.keepers[at].lacking(&self.keepers[to].have(&self.fleet));
                self.keepers[to].receive(changes).expect("memory");
                return;
            }
            2 => {
                let offer = self.offer(tc, who);
                device_change(&self.keepers[at], &person, &secret(&by), DeviceAction::AddDevice { offer })
            }
            3 => {
                let old = &self.devices[who][pick(tc, self.devices[who].len())];
                device_change(&self.keepers[at], &person, &secret(&by), DeviceAction::RemoveDevice { device: secret(old).key() })
            }
            4 => {
                let old = self.codes[who][pick(tc, self.codes[who].len())].clone();
                let new = format!("p{who} c{}", self.codes[who].len());
                let devices = vec![self.offer(tc, who)];
                let change =
                    device_change(&self.keepers[at], &person, &code(&old), DeviceAction::Recover { devices, code: code(&new).key() });
                self.codes[who].push(new);
                change
            }
            5 | 6 => {
                let theirs = &self.devices[other][pick(tc, self.devices[other].len())];
                let offer = person_offer(&self.fleet, &self.people[other], ["sam", "kim"][pick(tc, 2)], theirs);
                on(self, RosterAction::AddPerson { offer })
            }
            7 => {
                on(self, RosterAction::RenamePerson { person: self.people[other].clone(), name: name(["sam", "kim", "lee"][pick(tc, 3)]) })
            }
            8 => on(self, RosterAction::RemovePerson { person: self.people[other].clone() }),
            9 => {
                let boss = if pick(tc, 2) == 0 { project("flotilla") } else { person.address() };
                let worker = common::agent(&format!("agent {}", pick(tc, 4)), boss);
                on(self, RosterAction::AddWorker { offer: worker_offer(&self.fleet, worker) })
            }
            10 => {
                let workers: Vec<_> = self.keepers[at].workers(&self.fleet).map(|entry| entry.id.clone()).collect();
                if workers.is_empty() {
                    return;
                }
                on(self, RosterAction::RemoveWorker { worker: workers[pick(tc, workers.len())].clone() })
            }
            11 | 12 => return self.sign_by_hand(tc, at, (&person, &by), other),
            13 | 14 => {
                let by = self.devices[other][pick(tc, self.devices[other].len())].clone();
                return self.sign_a_list_by_hand(tc, at, other, &by);
            }
            _ => {
                let keeper = &self.keepers[at];
                let person_other = &self.people[other];
                let recoveries: Vec<_> = keeper
                    .unsettled(&self.fleet)
                    .filter_map(|unsettled| match unsettled {
                        Unsettled::Recovery { person, recoveries } if person == person_other => Some(recoveries),
                        _ => None,
                    })
                    .flatten()
                    .collect();
                let recovery = if recoveries.is_empty() { None } else { recoveries.get(pick(tc, recoveries.len() + 1)).copied() };
                let aside = set_aside(keeper, &self.fleet);
                let keep = if pick(tc, 2) == 0 { &aside[..] } else { &[] };
                settles = (recovery.is_none() && keep.is_empty()).then(|| person_other.clone());
                settlement(keeper, &self.fleet, (&person, &by), person_other, recovery, keep)
            }
        };
        let Ok(change) = change else { return };
        let counting = |world: &Self| -> BTreeSet<_> {
            let changes = world.keepers[at].roster_changes(&world.fleet);
            let theirs = changes.filter(|(_, had, standing)| *standing == Standing::Counts && Some(&had.by.person) == settles.as_ref());
            theirs.map(|(id, ..)| id.clone()).collect()
        };
        let counted = counting(self);
        let id = change.id();
        // Two keepers can lead one device to exactly the same change.
        if self.all.iter().all(|had| had.id() != change.id()) {
            self.all.push(change.clone());
        }
        for receipt in self.keepers[at].receive(vec![change]).expect("memory") {
            assert!(receipt.outcome.is_held(), "a keeper takes what it drafted: {receipt:?}");
        }
        let ended = |standing: Standing| matches!(standing, Standing::Ended | Standing::SetAside);
        assert!(!self.keepers[at].roster_changes(&self.fleet).any(|(had, _, standing)| *had == id && ended(standing)), "and counts it");
        assert!(settles.is_none() || counted.is_subset(&counting(self)), "nothing that counted ends without a word");
    }

    /// What the library wouldn't draft: any device, gone or not, follows whatever it likes.
    fn sign_by_hand(&mut self, tc: &TestCase, at: usize, by: (&PersonId, &str), other: usize) {
        let keeper = &self.keepers[at];
        let ids: Vec<_> = keeper.roster_changes(&self.fleet).map(|(id, ..)| id.clone()).collect();
        let person = self.people[other].clone();
        let action = match pick(tc, 4) {
            0 => RosterAction::RemovePerson { person },
            1 => {
                let theirs = &self.devices[other][pick(tc, self.devices[other].len())];
                RosterAction::AddPerson { offer: person_offer(&self.fleet, &person, "sam", theirs) }
            }
            _ => {
                let held: Vec<_> = keeper.device_changes(&person).map(|(id, _)| id.clone()).collect();
                RosterAction::Settle { person, heads: (0..=pick(tc, 2)).map(|_| held[pick(tc, held.len())].clone()).collect() }
            }
        };
        let after = (0..=pick(tc, 2)).map(|_| ids[pick(tc, ids.len())].clone()).collect();
        let change =
            RosterChange { roster: Some(self.fleet.clone()), after, by: common::author(by.0, by.1), at: common::AT.into(), action };
        self.take_forged(at, common::forged(common::ROSTER, &change, &[by.1]));
    }

    /// The same for a device list: an approval or a removal that follows any of it, or a recovery by
    /// someone who has heard only some of it.
    fn sign_a_list_by_hand(&mut self, tc: &TestCase, at: usize, who: usize, by: &str) {
        let person = self.people[who].clone();
        let held: Vec<_> = self.keepers[at].device_changes(&person).map(|(id, _)| id.clone()).collect();
        let action = match pick(tc, 4) {
            0 => DeviceAction::AddDevice { offer: self.offer(tc, who) },
            1 => DeviceAction::RemoveDevice { device: secret(&self.devices[who][pick(tc, self.devices[who].len())]).key() },
            _ => {
                let mut heard = keeper();
                let some = self.all.iter().filter(|change| held.contains(&change.id()) && pick(tc, 4) != 0).cloned().collect();
                heard.receive(some).expect("memory");
                let old = code(&self.codes[who][pick(tc, self.codes[who].len())]);
                let new = format!("p{who} c{}", self.codes[who].len());
                let devices = vec![self.offer(tc, who)];
                let recover = DeviceAction::Recover { devices, code: code(&new).key() };
                if let Ok(change) = device_change(&heard, &person, &old, recover) {
                    self.codes[who].push(new);
                    self.take_forged(at, change);
                }
                return;
            }
        };
        let after = (0..=pick(tc, 2)).map(|_| held[pick(tc, held.len())].clone()).collect();
        let change = DeviceChange { list: Some(person), after, by: secret(by).key(), at: common::AT.into(), action };
        self.take_forged(at, common::forged(common::DEVICE, &change, &[by]));
    }

    fn take_forged(&mut self, at: usize, change: Signed) {
        // One that can't be placed yet, or ever, is no part of what the keepers share.
        let mut trial = Keeper::open(self.keepers[at].store().clone()).expect("what it kept");
        let kept = trial.receive(vec![change.clone()]).expect("memory").iter().all(|receipt| receipt.outcome == Outcome::Kept);
        if kept {
            self.keepers[at].receive(vec![change.clone()]).expect("memory");
            if self.all.iter().all(|had| had.id() != change.id()) {
                self.all.push(change);
            }
        }
    }

    /// Everything a keeper can be asked of the fleet. It has no say in a dispute of someone who
    /// isn't in it.
    fn answers(&self, keeper: &Memory) -> impl PartialEq + std::fmt::Debug + use<> {
        let have = keeper.have(&self.fleet);
        let here = self.people.iter().zip(&self.devices).filter(|(person, _)| keeper.member(&self.fleet, person).is_some());
        let keys = here
            .flat_map(|(_, devices)| {
                devices
                    .iter()
                    .flat_map(|device| [device.clone(), format!("{device} seen 0"), format!("{device} seen 1"), format!("{device} seen 2")])
            })
            .chain((0..4).map(|agent| format!("agent {agent}")));
        let who: BTreeMap<_, _> = keys.map(|key| (key.clone(), keeper.who(&self.fleet, &secret(&key).key().fingerprint()))).collect();
        let changes: BTreeMap<_, _> = keeper.roster_changes(&self.fleet).map(|(id, _, standing)| (id.clone(), standing)).collect();
        let named: Vec<_> = ["p0", "sam", "kim", "lee"].map(|called| keeper.named(&self.fleet, &name(called)).cloned()).into();
        let workers: Vec<_> = keeper.workers(&self.fleet).cloned().collect();
        (keeper.people(&self.fleet).cloned(), workers, who, named, changes, have.rosters)
    }

    /// A fresh keeper given everything in a drawn order and in drawn pieces.
    fn delivered(&self, tc: &TestCase) -> Memory {
        let mut order: Vec<_> = self.all.clone();
        for last in (1..order.len()).rev() {
            order.swap(last, pick(tc, last + 1));
        }
        let mut keeper = keeper();
        let singly = tc.draw(gs::booleans());
        while !order.is_empty() {
            let rest = order.split_off(if singly { 1 } else { 1 + pick(tc, order.len()) });
            // Some of it comes twice.
            let piece = order.iter().chain(order.first()).cloned().collect();
            keeper.receive(piece).expect("memory");
            order = rest;
        }
        let held = keeper.roster_changes(&self.fleet).count()
            + self.people.iter().map(|person| keeper.device_changes(person).count()).sum::<usize>();
        assert_eq!(held, self.all.len(), "nothing a keeper drafted is refused or left waiting");
        keeper
    }

    /// Whoever can settles what `keeper` finds unsettled, one thing after another: two settlements
    /// made without one another can disagree. If `best`, it is the first whose settlement leaves less
    /// unsettled, if there is one.
    fn settle(&self, keeper: &Memory, best: bool) -> Vec<Signed> {
        let mut settlements = Vec::new();
        let mut trying = Keeper::open(keeper.store().clone()).expect("what it kept");
        let unsettled: BTreeSet<_> = keeper.unsettled(&self.fleet).cloned().collect();
        for unsettled in unsettled {
            if !trying.unsettled(&self.fleet).any(|still| *still == unsettled) {
                continue;
            }
            let keeper = &trying;
            let (about, recoveries): (_, Vec<_>) = match &unsettled {
                Unsettled::Recovery { person, recoveries } => (person, recoveries.iter().map(Some).collect()),
                Unsettled::GoneDevice { person, .. } => (person, vec![None]),
            };
            let draft = |by: (&PersonId, &str), recovery: Option<&ChangeId>| {
                let choose = |keep: BTreeSet<ChangeId>, end: BTreeSet<ChangeId>| {
                    let choices = Choices { recovery: recovery.cloned(), keep, end };
                    choose(keeper, &self.fleet, by, about, &choices)
                };
                let set = |ids: Vec<ChangeId>| ids.into_iter().collect::<BTreeSet<_>>();
                let none = BTreeSet::new;
                // Each refusal says what can be named to be kept, or ended.
                match choose(none(), none()) {
                    Err(Refusal::KeepsAlso { left_out, kept }) => choose(set(left_out), none()).or_else(|_| choose(none(), set(kept))).ok(),
                    Err(Refusal::SettlesOtherwise(these)) => {
                        choose(set(these.clone()), none()).or_else(|_| choose(none(), set(these))).ok()
                    }
                    // What a device did before it was gone can be what removes whoever settles. Then
                    // they have to end that.
                    Err(Refusal::WouldNotCount) => choose(none(), keeper.left_out(&self.fleet, about)).ok(),
                    settled => settled.ok(),
                }
            };
            // On one of the recoveries, whoever settles may turn out to have been removed.
            let who = self.people.iter().zip(&self.devices).filter(|(person, _)| recoveries[0].is_none() || *person != about);
            let by = who.flat_map(|(person, devices)| devices.iter().map(move |device| (person, device.as_str())));
            let mut drafts = by.flat_map(|by| recoveries.iter().map(move |recovery| (by, *recovery))).filter_map(|(by, of)| draft(by, of));
            let signed = if best {
                let left = |signed: &Signed| {
                    let mut after = Keeper::open(keeper.store().clone()).expect("what it kept");
                    after.receive(vec![signed.clone()]).expect("memory");
                    after.unsettled(&self.fleet).count()
                };
                let before = keeper.unsettled(&self.fleet).count();
                let drafts: Vec<_> = drafts.collect();
                drafts.iter().find(|signed| left(signed) < before).or(drafts.first()).cloned()
            } else {
                drafts.next()
            };
            if let Some(signed) = signed {
                trying.receive(vec![signed.clone()]).expect("memory");
                settlements.push(signed);
            }
        }
        settlements
    }
}

#[hegel::test(test_cases = 400)]
fn the_same_changes_give_the_same_answer(tc: TestCase) {
    let mut world = World::new(tc.draw(gs::booleans()));
    for _ in 0..pick(&tc, 40) {
        world.act(&tc);
    }
    let mut keepers: Vec<_> = (0..3).map(|_| world.delivered(&tc)).collect();

    // A person's own list never differs, but for a code used twice.
    for person in &world.people {
        let disputed = keepers.iter().any(|keeper| {
            keeper
                .unsettled(&world.fleet)
                .any(|unsettled| matches!(unsettled, Unsettled::Recovery { person: whose, .. } if whose == person))
        }) || twice(&world, person);
        if !disputed {
            assert_eq!(keepers[0].devices(person), keepers[1].devices(person));
            assert_eq!(keepers[0].devices(person), keepers[2].devices(person));
        }
    }

    // Where nothing is left to settle, nothing differs at all.
    let settled = |keeper: &Memory| keeper.unsettled(&world.fleet).next().is_none();
    let mut rounds = 0;
    while !keepers.iter().all(settled) && rounds < 6 {
        rounds += 1;
        for at in 0..keepers.len() {
            let first = keepers.iter().position(|keeper| !settled(keeper));
            let settlements = world.settle(&keepers[at], rounds == 3 && first == Some(at));
            for keeper in &mut keepers {
                keeper.receive(settlements.clone()).expect("memory");
            }
        }
    }
    // The first person's place in the fleet rests on nobody's word, so while every keeper has them
    // there, with a device and no code of their own used twice, they can settle anything. But whoever's
    // recovery they would settle may have removed them, or have vouched for someone who did, and
    // then that is for someone else to settle.
    let founder = &world.people[0];
    let can_settle = |keeper: &Memory| {
        let disputed = keeper.unsettled(&world.fleet).any(|unsettled| matches!(unsettled, Unsettled::Recovery { .. }));
        let mut changes = keeper.roster_changes(&world.fleet);
        let removed = changes.any(|(_, change, _)| matches!(&change.action, RosterAction::RemovePerson { person } if person == founder));
        // Someone the founder's lost device added can have settled that it did remove the founder.
        // Those two can't close that. Someone else may have, in the round that tries everyone.
        let changes: BTreeMap<_, _> = keeper.roster_changes(&world.fleet).map(|(id, change, _)| (id, change)).collect();
        let follows_removal = |change: &RosterChange| {
            let (mut seen, mut next) = (BTreeSet::new(), change.after.iter().collect::<Vec<_>>());
            while let Some(id) = next.pop() {
                let before = changes[id];
                if matches!(&before.action, RosterAction::RemovePerson { person } if person == founder) {
                    return true;
                }
                if seen.insert(id) {
                    next.extend(&before.after);
                }
            }
            false
        };
        let vouched = changes.values().any(|change| {
            let about = matches!(&change.action, RosterAction::Settle { person, .. } if person == founder);
            about && change.by.person != *founder && follows_removal(change)
        });
        !(removed && (disputed || vouched))
            && !twice(&world, founder)
            && keeper.member(&world.fleet, founder).is_some_and(|member| !member.devices.is_empty())
    };
    let answers: Vec<_> = keepers.iter().map(|keeper| world.answers(keeper)).collect();
    if keepers.iter().all(settled) {
        assert!(answers.windows(2).all(|pair| pair[0] == pair[1]), "{answers:#?}");
    }
    if keepers.iter().all(can_settle) {
        assert!(
            keepers.iter().all(settled),
            "{:#?}",
            keepers.iter().map(|keeper| keeper.unsettled(&world.fleet).collect::<Vec<_>>()).collect::<Vec<_>>()
        );
    }
    // A restart changes nothing.
    for keeper in keepers {
        let before = world.answers(&keeper);
        let unsettled: Vec<_> = keeper.unsettled(&world.fleet).cloned().collect();
        let again = Keeper::open(keeper.into_store()).expect("what it kept");
        assert_eq!(world.answers(&again), before);
        assert_eq!(again.unsettled(&world.fleet).cloned().collect::<Vec<_>>(), unsettled);
    }
}

fn set_aside(keeper: &Memory, fleet: &FleetId) -> Vec<ChangeId> {
    keeper.roster_changes(fleet).filter(|(.., standing)| *standing == Standing::SetAside).map(|(id, ..)| id.clone()).collect()
}

/// Whether some code of the person's was used more than once.
fn twice(world: &World, person: &PersonId) -> bool {
    let mut keeper = keeper();
    keeper.receive(world.all.clone()).expect("memory");
    let mut codes = BTreeSet::new();
    keeper
        .device_changes(person)
        .filter(|(_, change)| matches!(change.action, DeviceAction::Recover { .. }))
        .any(|(_, change)| !codes.insert(change.by.clone()))
}

#[test]
fn a_draft_no_keeper_would_count_is_refused() {
    let mut world = World::new(false);
    let keeper = &mut world.keepers[0];
    let stranger =
        roster_change(keeper, &world.fleet, &world.people[1], "p1 d0", RosterAction::RemovePerson { person: world.people[0].clone() });
    assert_eq!(stranger.unwrap_err(), Refusal::NotInTheFleet(world.people[1].clone()));
}
