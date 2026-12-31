//! The rules of `DESIGN.md`, one by one: who a key is, what each flow leaves behind, and why each
//! wrong change is refused.

mod common;

use std::collections::BTreeSet;

use common::*;
use flotilla_cbor::{Bytes, DEFAULT_LIMITS, from_slice, to_vec};
use muster::{
    Author, ChangeId, Choices, Device, DeviceAction, DeviceChange, FleetId, Key, MemoryStore, Offer, OfferedThing, Outcome, PersonId,
    RecoveryCode, Refusal, RosterAction, RosterChange, Signature, Signed, Standing, Unsettled, WaitingFor, Who, WorkerKind, begin_fleet,
    begin_person,
};

fn raw_device(list: &PersonId, after: &[&ChangeId], by: &str, action: DeviceAction) -> Signed {
    let after = after.iter().map(|id| (*id).clone()).collect();
    forged(DEVICE, &DeviceChange { list: Some(list.clone()), after, by: key(by), at: AT.into(), action }, &[by])
}

fn raw_roster(fleet: &FleetId, after: &[&ChangeId], person: &PersonId, by: &str, action: RosterAction) -> Signed {
    let after = after.iter().map(|id| (*id).clone()).collect();
    let by_whom = Author { person: person.clone(), device: key(by) };
    forged(ROSTER, &RosterChange { roster: Some(fleet.clone()), after, by: by_whom, at: AT.into(), action }, &[by])
}

/// robert and james, both in lab.
struct Lab {
    keeper: Memory,
    robert: PersonId,
    james: PersonId,
    lab: FleetId,
    /// The change that added james.
    joined: ChangeId,
}

fn lab() -> Lab {
    let mut keeper = keeper();
    let robert = person(&mut keeper, "kiwi");
    let james = person(&mut keeper, "studio");
    let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
    let joined = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&james, "studio"), "james");
    Lab { keeper, robert, james, lab, joined }
}

fn who(keeper: &Memory, fleet: &FleetId, device: &str) -> Who {
    keeper.who(fleet, &key(device).fingerprint())
}

fn is(person: &PersonId, device: &str, called: Option<&str>) -> Who {
    Who::Person { person: person.clone(), device: key(device), name: called.map(name) }
}

fn standing(keeper: &Memory, fleet: &FleetId, id: &ChangeId) -> Standing {
    keeper.roster_changes(fleet).find(|(had, ..)| *had == id).expect("held").2
}

fn copy(keeper: &Memory) -> Memory {
    // What another keeper has after hearing everything one delivery at a time, in order.
    let mut other = common::keeper();
    for change in everything(keeper) {
        other.receive(vec![change]).expect("memory");
    }
    other
}

/// The same keeper, with what it has already counted.
fn copy_as_is(keeper: &Memory) -> Memory {
    muster::Keeper::open(keeper.store().clone()).expect("what it kept")
}

fn everything(keeper: &Memory) -> Vec<Signed> {
    use muster::Store;
    let store = keeper.store();
    let mut held: Vec<_> = store.records().expect("memory").iter().flat_map(|record| store.read(record).expect("memory")).collect();
    held.sort_by_key(|held| held.arrival);
    held.into_iter().map(|held| held.change).collect()
}

mod answers {
    use super::*;

    #[test]
    fn a_key_is_its_persons_in_every_fleet_under_the_name_they_have_there() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let other = fleet(&mut keeper, "changedirection", &james, "james", "studio");
        assert_eq!(who(&keeper, &other, "kiwi"), is(&robert, "kiwi", None), "known, but not in this fleet");
        add_person(&mut keeper, &other, (&james, "studio"), (&robert, "kiwi"), "rob");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        for device in ["kiwi", "phone"] {
            assert_eq!(who(&keeper, &lab, device), is(&robert, device, Some("robert")));
            assert_eq!(who(&keeper, &other, device), is(&robert, device, Some("rob")));
        }
        assert_eq!(keeper.named(&other, &name("rob")), Some(&robert));
        assert_eq!(who(&keeper, &lab, "nobody"), Who::NotKnown);
    }

    #[test]
    fn a_devices_other_keys_are_known_as_that_device() {
        let mut keeper = keeper();
        let kiwi = Device { seen_as: vec![key("kiwi tender")], ..device("kiwi") };
        let begin = begin_person(kiwi, &code("paper").key(), AT).expect("begin");
        let robert = PersonId(keep(&mut keeper, begin.sign(&[&secret("kiwi"), &secret("kiwi tender")]).expect("signed")));
        let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
        assert_eq!(who(&keeper, &lab, "kiwi tender"), is(&robert, "kiwi", Some("robert")));
    }

    #[test]
    fn a_key_two_people_list_is_nobodys() {
        let mut lab = lab();
        for (person, by) in [(&lab.robert, "kiwi"), (&lab.james, "studio")] {
            add_device(&mut lab.keeper, person, by, "shared");
        }
        assert_eq!(who(&lab.keeper, &lab.lab, "shared"), Who::Contested);
    }

    #[test]
    fn a_worker_is_known_until_it_or_whoever_it_works_for_leaves() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let add = |keeper: &mut Memory, label: &str, works_for| {
            let offer = worker_offer(&lab, agent(label, works_for));
            let change = roster_change(keeper, &lab, &james, "studio", RosterAction::AddWorker { offer }).expect("a draft");
            keep(keeper, change)
        };
        let governor = add(&mut keeper, "governor", project("flotilla"));
        let helper = add(&mut keeper, "helper", james.address());
        let worker = |id: &ChangeId, works_for| Who::Worker { worker: id.clone(), kind: WorkerKind::Agent, works_for };
        assert_eq!(who(&keeper, &lab, "governor"), worker(&governor, project("flotilla")));
        assert_eq!(who(&keeper, &lab, "helper"), worker(&helper, james.address()));
        let elsewhere = fleet(&mut keeper, "elsewhere", &james, "james", "studio");
        assert_eq!(who(&keeper, &elsewhere, "governor"), Who::NotKnown, "a worker belongs to one fleet");

        let change = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemoveWorker { worker: governor }).expect("a draft");
        keep(&mut keeper, change);
        assert_eq!(who(&keeper, &lab, "governor"), Who::NotKnown);
        let change = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: james }).expect("a draft");
        keep(&mut keeper, change);
        assert_eq!(who(&keeper, &lab, "helper"), Who::NotKnown, "it worked for someone who has left");
    }

    #[test]
    fn a_keeper_tells_a_peer_only_of_the_fleet_asked_about() {
        let Lab { mut keeper, james, lab, .. } = lab();
        let stranger = person(&mut keeper, "stranger");
        let other = fleet(&mut keeper, "other", &stranger, "stranger", "stranger");
        let have = keeper.have(&lab);
        assert!(!have.device_lists.contains_key(&stranger) && !have.rosters.contains_key(&other));
        let mut peer = common::keeper();
        assert_eq!(sync(&keeper, &mut peer, &lab), 4);
        assert_eq!(sync(&keeper, &mut peer, &lab), 0, "and nothing twice");
        assert!(peer.people(&other).is_none() && peer.devices(&stranger).is_none());
        add_device(&mut keeper, &james, "studio", "phone");
        assert_eq!(keeper.lacking(&peer.have_person(&james)).len(), 1, "only what is new");
        assert_eq!(sync(&keeper, &mut peer, &lab), 1);
        assert_eq!(peer.have(&lab), keeper.have(&lab));
    }
}

mod flows {
    use super::*;

    #[test]
    fn a_removed_device_is_nobodys_and_what_it_did_before_stands() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "phone", "kiwi");
        assert_eq!(labels(&keeper, &robert), ["phone"]);
        assert_eq!(who(&keeper, &lab, "kiwi"), Who::NotKnown);
        assert_eq!(standing(&keeper, &lab, &joined), Standing::Counts);
        assert!(matches!(keeper.unsettled(&lab).collect::<Vec<_>>()[..], [Unsettled::GoneDevice { person, .. }] if *person == robert));

        // Someone new hears it all at once, and can't tell until the settlement.
        let mut late = common::keeper();
        sync(&keeper, &mut late, &lab);
        assert_eq!(standing(&late, &lab, &joined), Standing::SetAside);
        assert_eq!(late.member(&lab, &james), None);
        settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
        sync(&keeper, &mut late, &lab);
        assert_eq!(standing(&late, &lab, &joined), Standing::Counts);
        assert_eq!(late.people(&lab), keeper.people(&lab));
    }

    #[test]
    fn a_removed_device_can_be_approved_again_with_a_fresh_offer() {
        let mut keeper = keeper();
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        assert_eq!(labels(&keeper, &robert), ["kiwi"]);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        assert_eq!(labels(&keeper, &robert), ["kiwi", "phone"]);
    }

    #[test]
    fn the_recovery_code_starts_the_list_anew_and_works_once() {
        let Lab { mut keeper, robert, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        assert_eq!(keeper.person_with_code(&code("kiwi code").key()), Some(&robert));
        let change = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        keep(&mut keeper, change);
        assert_eq!(labels(&keeper, &robert), ["laptop"]);
        assert_eq!(who(&keeper, &lab, "laptop"), is(&robert, "laptop", Some("robert")), "the same person, still in the fleet");
        assert_eq!(keeper.person_with_code(&code("kiwi code").key()), None);
        assert_eq!(recover(&keeper, &robert, "kiwi code", "third", &["thief"]).unwrap_err(), Refusal::NotTheCode(code("kiwi code").key()));
        let change = recover(&keeper, &robert, "second", "third", &["laptop", "phone"]).expect("a draft");
        keep(&mut keeper, change);
        assert_eq!(labels(&keeper, &robert), ["laptop", "phone"], "devices still in hand come along");
        assert_eq!(keeper.unsettled(&lab).count(), 1, "kiwi's changes are to be settled");
    }

    #[test]
    fn a_code_used_twice_is_settled_by_someone_else_fleet_by_fleet() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let other = fleet(&mut keeper, "other", &james, "james", "studio");
        add_person(&mut keeper, &other, (&james, "studio"), (&robert, "kiwi"), "robert");
        let mut there = copy(&keeper);
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let thief = recover(&there, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let (real_id, thief_id) = (keep(&mut keeper, real.clone()), keep(&mut there, thief.clone()));

        // Each stays with what it had, and says so.
        keep(&mut keeper, thief.clone());
        keep(&mut there, real.clone());
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert_eq!(fleet_labels(&there, &lab, &robert), ["thief"]);
        let mut both = [real_id.clone(), thief_id];
        both.sort();
        let disputed = |keeper: &Memory, fleet| {
            keeper.unsettled(fleet).any(|had| matches!(had, Unsettled::Recovery { recoveries, .. } if *recoveries == both))
        };
        assert!(disputed(&keeper, &lab) && disputed(&there, &lab));

        // One that hears of both at once takes neither.
        let mut late = common::keeper();
        sync(&keeper, &mut late, &lab);
        assert_eq!(fleet_labels(&late, &lab, &robert), [""; 0]);
        assert_eq!(who(&late, &lab, "laptop"), Who::NotKnown);
        assert!(
            matches!(settlement(&late, &lab, (&james, "studio"), &robert, None, &[]), Err(Refusal::WhichRecovery(which)) if which == both)
        );

        // Neither claimant can settle it.
        let claim = settlement(&there, &lab, (&robert, "thief"), &robert, None, &[]).expect("a draft");
        keep(&mut there, claim.clone());
        keep(&mut keeper, claim);
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(disputed(&there, &lab));

        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real_id));
        for peer in [&mut there, &mut late] {
            sync(&keeper, peer, &lab);
            assert_eq!(fleet_labels(peer, &lab, &robert), ["laptop"]);
            assert_eq!(who(peer, &lab, "thief"), Who::NotKnown);
            assert!(!disputed(peer, &lab));
        }
        assert_eq!(fleet_labels(&there, &other, &robert), ["thief"], "the other fleet settles for itself");
        assert!(disputed(&there, &other));
    }

    /// A thief with the old paper and a lost device can add a friend, dated back, who settles for
    /// them. That mustn't move a keeper that knows better, nor win over one that doesn't.
    #[test]
    fn a_thiefs_friend_settles_nothing() {
        for before_james in [false, true] {
            let mut keeper = keeper();
            let robert = person(&mut keeper, "kiwi");
            let james = person(&mut keeper, "studio");
            let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
            let mut thiefs = copy(&keeper);
            add_person(&mut keeper, &lab, (&robert, "kiwi"), (&james, "studio"), "james");
            if !before_james {
                sync(&keeper, &mut thiefs, &lab);
            }
            let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let real = keep(&mut keeper, real);
            let friend = person(&mut thiefs, "friend");
            add_person(&mut thiefs, &lab, (&robert, "kiwi"), (&friend, "friend"), "friend");
            let stolen = recover(&thiefs, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
            let stolen = keep(&mut thiefs, stolen);
            settle(&mut thiefs, &lab, (&friend, "friend"), &robert, Some(&stolen));

            for settled in [false, true] {
                if settled {
                    settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
                }
                sync(&thiefs, &mut keeper, &lab);
                assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
                assert_eq!(keeper.member(&lab, &friend), None);
            }
            let mut late = common::keeper();
            sync(&keeper, &mut late, &lab);
            // Written as if james had never been there, it is one stranger's word against another's.
            let sure: &[&str] = if before_james { &[] } else { &["laptop"] };
            assert_eq!(fleet_labels(&late, &lab, &robert), sure);
            assert_eq!(late.member(&lab, &friend), None);
        }
    }

    /// Nor can the thief's recovery bring its own witness.
    #[test]
    fn whoever_a_disputed_recovery_added_cant_settle_it() {
        for knew_the_fleet in [false, true] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            let mut late = if knew_the_fleet { copy(&keeper) } else { common::keeper() };
            let mut thiefs = copy(&keeper);
            let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let real = keep(&mut keeper, real);
            let stolen = recover(&thiefs, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
            let stolen = keep(&mut thiefs, stolen);
            let friend = person(&mut thiefs, "friend");
            add_person(&mut thiefs, &lab, (&robert, "thief"), (&friend, "friend"), "friend");
            settle(&mut thiefs, &lab, (&friend, "friend"), &robert, Some(&stolen));
            let all = [everything(&keeper), everything(&thiefs)].concat();
            late.receive(all).expect("memory");
            assert_eq!(late.member(&lab, &robert).expect("a member").devices.len(), 0);
            assert_eq!(who(&late, &lab, "thief"), Who::NotKnown);
            assert!(late.unsettled(&lab).any(|unsettled| matches!(unsettled, Unsettled::Recovery { .. })));
            settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
            sync(&keeper, &mut late, &lab);
            assert_eq!(fleet_labels(&late, &lab, &robert), ["laptop"]);
        }
    }

    /// Not even by way of a device of its own that it has since removed.
    #[test]
    fn a_disputed_recovery_cant_hide_whom_it_added() {
        for knew_the_fleet in [false, true] {
            let Lab { mut keeper, robert, lab, .. } = lab();
            let mut late = if knew_the_fleet { copy(&keeper) } else { common::keeper() };
            let mut thiefs = copy(&keeper);
            let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            keep(&mut keeper, real);
            let stolen = recover(&thiefs, &robert, "kiwi code", "stolen", &["thief", "thief two"]).expect("a draft");
            let stolen = keep(&mut thiefs, stolen);
            let friend = person(&mut thiefs, "friend");
            add_person(&mut thiefs, &lab, (&robert, "thief two"), (&friend, "friend"), "friend");
            remove_device(&mut thiefs, &robert, "thief", "thief two");
            settle(&mut thiefs, &lab, (&friend, "friend"), &robert, Some(&stolen));
            late.receive([everything(&keeper), everything(&thiefs)].concat()).expect("memory");
            assert_eq!(late.member(&lab, &robert).expect("a member").devices.len(), 0);
            assert_eq!(late.member(&lab, &friend), None);
        }
    }

    /// james heard of what the stolen phone did before he heard it was stolen, and went on from it.
    #[test]
    fn a_settlement_does_what_was_asked_or_isnt_drafted() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let [mallory, sam] = ["mallory", "sam"].map(|new| person(&mut keeper, new));
        let mut there = copy(&keeper);
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let bad = add_person(&mut there, &lab, (&robert, "phone"), (&mallory, "mallory"), "mal");
        let rename = RosterAction::RenamePerson { person: james.clone(), name: name("jim") };
        let rename = roster_change(&there, &lab, &james, "studio", rename).expect("a draft");
        keep(&mut there, rename.clone());
        let good = add_person(&mut there, &lab, (&robert, "phone"), (&sam, "sam"), "sam");
        sync(&there, &mut keeper, &lab);
        assert_eq!(keeper.left_out(&lab, &robert), [bad.clone(), good.clone()].into());

        let choose = |keeper: &Memory, keep: &[&ChangeId], end: &[&ChangeId]| {
            let ids = |ids: &[&ChangeId]| ids.iter().map(|id| (*id).clone()).collect();
            common::choose(keeper, &lab, (&james, "studio"), &robert, &Choices { recovery: None, keep: ids(keep), end: ids(end) })
        };
        let neither = choose(&keeper, &[], &[]).expect("a draft");
        let both = choose(&keeper, &[&bad, &good], &[]).expect("a draft");
        assert_eq!(
            choose(&keeper, &[&good], &[]).unwrap_err(),
            Refusal::KeepsAlso { left_out: vec![bad.clone()], kept: vec![good.clone()] },
            "good follows bad"
        );
        for (settling, stands) in [(neither, false), (both, true)] {
            let mut keeper = copy(&keeper);
            keep(&mut keeper, settling);
            assert_eq!(standing(&keeper, &lab, &rename.id()), Standing::Counts);
            assert_eq!(keeper.member(&lab, &mallory).is_some(), stands);
            assert_eq!(keeper.member(&lab, &sam).is_some(), stands);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
            // The next one changes nothing, whatever it is about.
            add_device(&mut keeper, &robert, "kiwi", "tablet");
            remove_device(&mut keeper, &robert, "kiwi", "tablet");
            settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
            assert_eq!(keeper.member(&lab, &mallory).is_some(), stands);
        }

        // Where it had counted, whoever settles can still say it wasn't robert.
        let removed =
            device_change(&there, &robert, &secret("kiwi"), DeviceAction::RemoveDevice { device: key("phone") }).expect("a draft");
        keep(&mut there, removed);
        assert_eq!(choose(&there, &[], &[&bad]).unwrap_err(), Refusal::KeepsAlso { left_out: vec![bad.clone()], kept: vec![good.clone()] });
        let end = choose(&there, &[], &[&bad, &good]).expect("a draft");
        keep(&mut there, end);
        assert_eq!(there.member(&lab, &mallory), None);
        assert_eq!(standing(&there, &lab, &rename.id()), Standing::Counts);
    }

    /// Nor by a second dispute inside its own branch.
    #[test]
    fn a_dispute_within_a_disputed_recovery_brings_no_witness() {
        for knew_the_fleet in [false, true] {
            let Lab { mut keeper, robert, james, lab, joined } = lab();
            let mut late = if knew_the_fleet { copy(&keeper) } else { common::keeper() };
            let mut thiefs = copy(&keeper);
            let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let real = keep(&mut keeper, real);
            let stolen = recover(&thiefs, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
            keep(&mut thiefs, stolen);
            let friend = person(&mut thiefs, "friend");
            add_person(&mut thiefs, &lab, (&robert, "thief"), (&friend, "friend"), "friend");
            let [a, b] = ["thief a", "thief b"].map(|new| recover(&thiefs, &robert, "stolen", new, &[new]).expect("a draft"));
            let a = keep(&mut thiefs, a);
            keep(&mut thiefs, b);
            settle(&mut thiefs, &lab, (&friend, "friend"), &robert, Some(&a));
            late.receive([everything(&keeper), everything(&thiefs)].concat()).expect("memory");
            assert_eq!(late.member(&lab, &friend), None);
            assert!(late.unsettled(&lab).next().is_some());

            // james can say which, from any keeper.
            if !knew_the_fleet {
                let refused = settlement(&late, &lab, (&james, "studio"), &robert, Some(&real), &[]).unwrap_err();
                assert_eq!(refused, Refusal::KeepsAlso { left_out: vec![joined.clone()], kept: vec![] }, "that james was added");
            }
            let keeping: Vec<_> = if knew_the_fleet { vec![] } else { vec![joined.clone()] };
            let settled = settlement(&late, &lab, (&james, "studio"), &robert, Some(&real), &keeping).expect("a draft");
            keep(&mut late, settled);
            assert_eq!(fleet_labels(&late, &lab, &robert), ["laptop"]);
            assert_eq!(late.member(&lab, &friend), None);
        }
    }

    /// Each of robert's recoveries has someone who settled on it, and each side has put the other's
    /// out. Nothing shows which is right, but nobody may think it is settled.
    #[test]
    fn a_rival_settlement_leaves_a_dispute_open() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        add_device(&mut keeper, &james, "studio", "desk");
        remove_device(&mut keeper, &james, "desk", "studio");
        // This one hears that james joined only once the device he joined with is gone.
        let mut late = common::keeper();
        let (devices, roster) = everything(&keeper).into_iter().partition::<Vec<_>, _>(|change| change.payload_type == DEVICE);
        late.receive(devices).expect("memory");
        late.receive(roster).expect("memory");
        assert_eq!(late.member(&lab, &james), None);

        let real = recover(&late, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let real = keep(&mut late, real);
        settle(&mut late, &lab, (&sam, "sam"), &robert, Some(&real));
        settle(&mut late, &lab, (&robert, "laptop"), &james, None);

        let other = recover(&keeper, &robert, "kiwi code", "other", &["tablet"]).expect("a draft");
        let other = keep(&mut keeper, other);
        settle(&mut keeper, &lab, (&james, "desk"), &robert, Some(&other));
        let remove = roster_change(&keeper, &lab, &james, "desk", RosterAction::RemovePerson { person: sam.clone() });
        keep(&mut keeper, remove.expect("a draft"));

        // Even where a side has put robert out too.
        for robert_out in [true, false] {
            let [mut one, mut two] = [&keeper, &late].map(copy_as_is);
            if robert_out {
                for (keeper, by) in [(&mut one, (&james, "desk")), (&mut two, (&sam, "sam"))] {
                    let remove = RosterAction::RemovePerson { person: robert.clone() };
                    let remove = roster_change(keeper, &lab, by.0, by.1, remove).expect("a draft");
                    keep(keeper, remove);
                }
            }
            sync(&one, &mut two, &lab);
            sync(&two, &mut one, &lab);
            for keeper in [&one, &two] {
                let recovery = |unsettled: &Unsettled| matches!(unsettled, Unsettled::Recovery { person, .. } if *person == robert);
                assert!(keeper.unsettled(&lab).any(recovery), "robert out: {robert_out}");
            }
        }
        sync(&keeper, &mut late, &lab);
        sync(&late, &mut keeper, &lab);
        let open = |keeper: &Memory| {
            let recovery = |unsettled: &Unsettled| matches!(unsettled, Unsettled::Recovery { person, .. } if *person == robert);
            keeper.unsettled(&lab).any(recovery)
        };
        assert_eq!((fleet_labels(&late, &lab, &robert), late.member(&lab, &james)), (vec!["laptop".to_owned()], None));
        assert_eq!((fleet_labels(&keeper, &lab, &robert), keeper.member(&lab, &sam)), (vec!["tablet".to_owned()], None));
        assert!(open(&late) && open(&keeper));

        // sam saying it again doesn't settle it: a newcomer has only one side's word for either.
        settle(&mut late, &lab, (&sam, "sam"), &robert, Some(&real));
        assert!(open(&late));
    }

    /// What a thief's friend says about the list, which counts for nothing, changes none of that.
    #[test]
    fn a_settlement_that_doesnt_count_leaves_nothing_out_and_nothing_open() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let mut thiefs = copy(&keeper);
        let mut late = copy(&keeper);
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let work = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        let work = roster_change(&keeper, &lab, &robert, "laptop", work).expect("a draft");
        let work = keep(&mut keeper, work);
        let stolen = recover(&thiefs, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let stolen = keep(&mut thiefs, stolen);
        let friend = person(&mut thiefs, "friend");
        add_person(&mut thiefs, &lab, (&robert, "thief"), (&friend, "friend"), "friend");
        settle(&mut thiefs, &lab, (&friend, "friend"), &robert, Some(&stolen));
        late.receive([everything(&keeper), everything(&thiefs)].concat()).expect("memory");
        settle(&mut late, &lab, (&james, "studio"), &robert, Some(&real));
        assert_eq!(standing(&late, &lab, &work), Standing::Counts);
        assert_eq!(late.unsettled(&lab).count(), 0);
    }

    /// Nor does it use up the room there is for naming changes.
    #[test]
    fn a_long_history_can_be_settled_past_a_settlement_that_doesnt_count() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let sam = person(&mut keeper, "sam");
        let sam_in = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let mut last = joined;
        let mut history = Vec::new();
        for n in 0..300 {
            let rename = RosterAction::RenamePerson { person: james.clone(), name: name(&format!("j{n}")) };
            history.push(raw_roster(&lab, &[&last], &robert, "phone", rename));
            last = history[n].id();
        }
        keeper.receive(history).expect("memory");
        let gone = remove_device(&mut keeper, &robert, "kiwi", "phone");
        let remove = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: sam.clone() });
        keep(&mut keeper, remove.expect("a draft"));
        let about = RosterAction::Settle { person: robert.clone(), heads: [gone].into() };
        let sams = keep(&mut keeper, raw_roster(&lab, &[&sam_in], &sam, "sam", about));
        assert_ne!(standing(&keeper, &lab, &sams), Standing::Counts);
        settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        assert_eq!(standing(&keeper, &lab, &last), Standing::Counts);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// Each says robert's list ends without the device that removed them.
    #[test]
    fn nobody_removed_can_settle_away_their_removal() {
        for two in [false, true] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            let [sam, kim] = ["sam", "kim"].map(|new| person(&mut keeper, new));
            let sam_in = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
            let kim_in = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&kim, "kim"), "kim");
            let max = person(&mut keeper, "max");
            add_person(&mut keeper, &lab, (&robert, "kiwi"), (&max, "max"), "max");
            for out in [&sam, &kim] {
                let remove = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: out.clone() });
                keep(&mut keeper, remove.expect("a draft"));
            }
            add_device(&mut keeper, &robert, "kiwi", "laptop");
            let gone = remove_device(&mut keeper, &robert, "laptop", "kiwi");
            settle(&mut keeper, &lab, (&robert, "laptop"), &robert, None);
            let before = keeper.people(&lab).cloned();
            let about = || RosterAction::Settle { person: robert.clone(), heads: [gone.clone()].into() };
            keep(&mut keeper, raw_roster(&lab, &[&sam_in], &sam, "sam", about()));
            if two {
                keep(&mut keeper, raw_roster(&lab, &[&kim_in], &kim, "kim", about()));
            }
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            for mut keeper in [keeper, late] {
                assert_eq!(keeper.people(&lab).cloned(), before);
                assert_eq!(keeper.unsettled(&lab).count(), 0);
                settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
                assert_eq!(keeper.people(&lab).cloned(), before);
            }
        }
    }

    /// Nor by siding with a thief who has robert's old words.
    #[test]
    fn nobody_removed_can_settle_a_dispute() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        let sam_in = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let remove = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: sam.clone() });
        keep(&mut keeper, remove.expect("a draft"));
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let about = RosterAction::Settle { person: robert.clone(), heads: [stolen.id()].into() };
        let sams = raw_roster(&lab, &[&sam_in], &sam, "sam", about);
        keeper.receive(vec![stolen, sams]).expect("memory");
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(fleet_labels(&late, &lab, &robert).is_empty());
        for keeper in [&mut keeper, &mut late] {
            assert_eq!(keeper.member(&lab, &sam), None);
            assert!(keeper.unsettled(&lab).any(|unsettled| matches!(unsettled, Unsettled::Recovery { .. })));
        }
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert_eq!(keeper.member(&lab, &sam), None);
    }

    /// robert settles his own list; what his stolen phone said of james's is still out.
    #[test]
    fn a_settlement_doesnt_vouch_for_what_a_lost_device_said_of_someone_else() {
        for settled in [false, true] {
            let Lab { mut keeper, robert, james, lab, joined } = lab();
            let sam = person(&mut keeper, "sam");
            add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let stolen = recover(&keeper, &james, "studio code", "stolen", &["thief"]).expect("a draft");
            let real = recover(&keeper, &james, "studio code", "second", &["desk"]).expect("a draft");
            let real = keep(&mut keeper, real);
            let stolen = keep(&mut keeper, stolen);
            remove_device(&mut keeper, &robert, "kiwi", "phone");
            if settled {
                settle(&mut keeper, &lab, (&sam, "sam"), &james, Some(&real));
            }
            let about = RosterAction::Settle { person: james.clone(), heads: [stolen].into() };
            let phones = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "phone", about));
            settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
            assert_eq!(standing(&keeper, &lab, &phones), Standing::Ended);
            assert_eq!(fleet_labels(&keeper, &lab, &james), ["desk"]);
        }
    }

    /// kiwi did more than one change can name, and a rival settlement leaves it all out.
    #[test]
    fn a_rival_settlement_stops_nobody_settling() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &james, "studio", "desk");
        let mut last = joined.clone();
        let mut history = Vec::new();
        for n in 0..300 {
            let rename = RosterAction::RenamePerson { person: james.clone(), name: name(&format!("j{n}")) };
            history.push(raw_roster(&lab, &[&last], &robert, "kiwi", rename));
            last = history[n].id();
        }
        keeper.receive(history).expect("memory");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let stolen = keep(&mut keeper, stolen);
        settle(&mut keeper, &lab, (&james, "desk"), &robert, Some(&real));
        remove_device(&mut keeper, &james, "desk", "studio");
        settle(&mut keeper, &lab, (&james, "desk"), &james, None);
        let about = RosterAction::Settle { person: robert.clone(), heads: [stolen].into() };
        keep(&mut keeper, raw_roster(&lab, &[&joined], &james, "studio", about));
        for recovery in [None, Some(&real)] {
            settle(&mut keeper, &lab, (&james, "desk"), &robert, recovery);
            assert_eq!(standing(&keeper, &lab, &last), Standing::Counts);
            assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        }
    }

    /// Whom each of robert's recoveries added has settled on it, so neither keeper has anyone's
    /// word but one side's.
    #[test]
    fn whoever_a_recovery_added_doesnt_close_its_dispute() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let mut there = copy(&keeper);
        let mut sides = Vec::new();
        for (keeper, new, friend) in [(&mut keeper, "laptop", "sam"), (&mut there, "thief", "friend")] {
            let recovery = recover(keeper, &robert, "kiwi code", new, &[new]).expect("a draft");
            sides.push(keep(keeper, recovery));
            let added = person(keeper, friend);
            add_person(keeper, &lab, (&robert, new), (&added, friend), friend);
            settle(keeper, &lab, (&added, friend), &robert, sides.last());
        }
        sync(&there, &mut keeper, &lab);
        sync(&keeper, &mut there, &lab);
        for keeper in [&keeper, &there] {
            assert!(keeper.unsettled(&lab).any(|unsettled| matches!(unsettled, Unsettled::Recovery { .. })));
        }
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&sides[0]));
        assert_eq!(keeper.unsettled(&lab).count(), 0);
        sync(&keeper, &mut there, &lab);
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(there.unsettled(&lab).count() > 0 || there.people(&lab) == keeper.people(&lab));
    }

    /// What a thief signed with it after everyone knew stays out when the phone turns up again.
    #[test]
    fn a_device_approved_again_doesnt_bring_what_it_did_while_gone() {
        for again in ["phone", "code"] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            add_device(&mut keeper, &robert, "kiwi", "phone");
            remove_device(&mut keeper, &robert, "kiwi", "phone");
            let settled = settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
            let mallory = person(&mut keeper, "mallory");
            let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
            let thiefs = keep(&mut keeper, raw_roster(&lab, &[&settled], &robert, "phone", add));
            if again == "phone" {
                add_device(&mut keeper, &robert, "kiwi", "phone");
            } else {
                let change = recover(&keeper, &robert, "kiwi code", "second", &["phone"]).expect("a draft");
                keep(&mut keeper, change);
            }
            assert_eq!(standing(&keeper, &lab, &thiefs), Standing::Ended);
            settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
            assert_eq!(standing(&keeper, &lab, &thiefs), Standing::Ended);
            let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
            let rename = roster_change(&keeper, &lab, &robert, "phone", rename).expect("a draft");
            let rename = keep(&mut keeper, rename);
            assert_eq!(standing(&keeper, &lab, &rename), Standing::Counts);
            assert_eq!(keeper.member(&lab, &mallory), None);
        }
    }

    /// Not even if the thief has already settled the list as it was before the phone went.
    #[test]
    fn a_gone_device_cant_settle_its_return_ahead_of_time() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let settled = settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        let about = RosterAction::Settle { person: robert.clone(), heads: [added].into() };
        let early = keep(&mut keeper, raw_roster(&lab, &[&settled], &robert, "phone", about));
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        keep(&mut keeper, raw_roster(&lab, &[&early], &robert, "phone", add));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        assert_eq!(keeper.member(&lab, &mallory), None);
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        assert_eq!(keeper.member(&lab, &mallory), None);
    }

    /// The second time rests on what the settlement leaves out, but the first will do.
    #[test]
    fn whoever_was_added_twice_can_settle() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let mallory = person(&mut keeper, "mallory");
        let mut there = copy(&keeper);
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let bad = add_person(&mut there, &lab, (&robert, "phone"), (&mallory, "mallory"), "mal");
        let again = RosterAction::AddPerson { offer: person_offer(&lab, &robert, "robert", "kiwi") };
        keep(&mut there, raw_roster(&lab, &[&bad], &james, "studio", again));
        sync(&there, &mut keeper, &lab);
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// This keeper had the thief's recovery first, and then james's word that it is the wrong one.
    #[test]
    fn a_settled_dispute_isnt_undone_by_the_side_that_lost() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let sam = person(&mut keeper, "sam");
        let sam_in = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        keep(&mut keeper, stolen.clone());
        let real = keep(&mut keeper, real);
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
        assert_eq!(keeper.unsettled(&lab).count(), 0);
        for (out, of) in [(&james, &joined), (&sam, &sam_in)] {
            let remove = RosterAction::RemovePerson { person: out.clone() };
            keep(&mut keeper, raw_roster(&lab, &[of], &robert, "thief", remove));
            assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
            assert!(keeper.member(&lab, &james).is_some() && keeper.member(&lab, &sam).is_some());
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// Nobody had settled anything yet, so nothing says when the phone signed this.
    #[test]
    fn a_device_approved_again_before_anyone_settled_vouches_for_nothing() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let rename = RosterAction::RenamePerson { person: james.clone(), name: name("jim") };
        let honest = roster_change(&keeper, &lab, &robert, "phone", rename).expect("a draft");
        let honest = keep(&mut keeper, honest);
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        let thiefs = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "phone", add));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        for keeper in [&keeper, &late] {
            assert_eq!(keeper.member(&lab, &mallory), None);
            assert!(keeper.unsettled(&lab).next().is_some());
        }
        settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
        sync(&keeper, &mut late, &lab);
        for keeper in [&keeper, &late] {
            assert_eq!(standing(keeper, &lab, &thiefs), Standing::Ended);
            assert_eq!(standing(keeper, &lab, &honest), Standing::Counts);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// james sides with the thief, but it is the settled side that removed james.
    #[test]
    fn nobody_removed_reopens_a_dispute_by_siding_with_the_thief() {
        for removed_first in [true, false] {
            let Lab { mut keeper, robert, james, lab, joined } = lab();
            let sam = person(&mut keeper, "sam");
            add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
            let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
            let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let stolen = keep(&mut keeper, stolen);
            let real = keep(&mut keeper, real);
            settle(&mut keeper, &lab, (&sam, "sam"), &robert, Some(&real));
            let remove = roster_change(&keeper, &lab, &robert, "laptop", RosterAction::RemovePerson { person: james.clone() });
            let side = RosterAction::Settle { person: robert.clone(), heads: [stolen].into() };
            let side = raw_roster(&lab, &[&joined], &james, "studio", side);
            let mut both = vec![remove.expect("a draft"), side];
            if !removed_first {
                both.reverse();
            }
            both.into_iter().for_each(|change| _ = keep(&mut keeper, change));
            assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
            assert_eq!(keeper.member(&lab, &james), None);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// The laptop removes james, whose settlement is for the laptop's side but leaves robert out.
    #[test]
    fn a_side_can_remove_someone_who_settled_for_it() {
        let mut keeper = common::keeper();
        let sam = person(&mut keeper, "sam");
        let lab = fleet(&mut keeper, "lab", &sam, "sam", "sam");
        let (robert, james) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"));
        let joined = add_person(&mut keeper, &lab, (&sam, "sam"), (&james, "studio"), "james");
        add_person(&mut keeper, &lab, (&sam, "sam"), (&robert, "kiwi"), "robert");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let remove = roster_change(&keeper, &lab, &robert, "laptop", RosterAction::RemovePerson { person: james.clone() });
        keep(&mut keeper, stolen);
        let side = RosterAction::Settle { person: robert.clone(), heads: [real].into() };
        keep(&mut keeper, raw_roster(&lab, &[&joined], &james, "studio", side));
        keep(&mut keeper, remove.expect("a draft"));
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert_eq!(keeper.member(&lab, &james), None);
    }

    /// However it came back, and whoever had said before that it was listed.
    #[test]
    fn nothing_from_a_devices_time_away_comes_back_with_it() {
        for back in ["approved", "recovered", "approved, then recovered"] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let listed = settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
            remove_device(&mut keeper, &robert, "kiwi", "phone");
            let mallory = person(&mut keeper, "mallory");
            let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
            keep(&mut keeper, raw_roster(&lab, &[&listed], &robert, "phone", add));
            if back.starts_with("approved") {
                add_device(&mut keeper, &robert, "kiwi", "phone");
            }
            if back.ends_with("recovered") {
                let change = recover(&keeper, &robert, "kiwi code", "second", &["phone"]).expect("a draft");
                keep(&mut keeper, change);
            }
            assert_eq!(keeper.member(&lab, &mallory), None, "{back}");
        }
    }

    /// robert has since changed something else on top of it, which would bring it back unasked.
    #[test]
    fn whoever_settles_a_returned_device_is_told_what_rests_on_its_time_away() {
        let Lab { mut keeper, robert, lab, joined, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        let thiefs = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "phone", add));
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        let honest = keep(&mut keeper, raw_roster(&lab, &[&thiefs], &robert, "kiwi", rename));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        assert_eq!(standing(&keeper, &lab, &honest), Standing::Counts);
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert_eq!(standing(&keeper, &lab, &thiefs), Standing::Ended);
    }

    /// Two ways bob's list may have gone both have b2, back after a time away on only one of them.
    /// Every order must end, or the keeper would hang at each start.
    #[test]
    fn a_device_back_on_one_side_of_a_dispute_ends_in_every_order() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "a");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "a");
        let bob = person(&mut keeper, "b");
        let begun = bob.0.clone();
        let two = add_device(&mut keeper, &bob, "b", "b2");
        let mut other = common::keeper();
        other.receive(everything(&keeper)).expect("memory");
        let first = recover(&keeper, &bob, "b code", "second", &["b"]).expect("a draft");
        keep(&mut keeper, first);
        let second = recover(&keeper, &bob, "second", "third", &["b2"]).expect("a draft");
        keep(&mut keeper, second);
        let again = keep(&mut other, raw_device(&bob, &[&two], "b2", DeviceAction::AddDevice { offer: device_offer(&bob, "b") }));
        let rival = recover(&other, &bob, "b code", "fourth", &["b2"]).expect("a draft");
        let rival = keep(&mut other, rival);
        keeper.receive(everything(&other)).expect("memory");
        let had = everything(&keeper);

        let settles = |heads: &[&ChangeId]| RosterAction::Settle { person: bob.clone(), heads: heads.iter().copied().cloned().collect() };
        let add = |device: &str| RosterAction::AddPerson { offer: person_offer(&lab, &bob, "bob", device) };
        let r1 = raw_roster(&lab, &[&lab.0], &anna, "a", add("b"));
        let r2 = raw_roster(&lab, &[&r1.id()], &bob, "b", add("b2"));
        let r3 = raw_roster(&lab, &[&r2.id()], &bob, "b2", settles(&[&two]));
        let r4 = raw_roster(&lab, &[&r3.id()], &bob, "b", settles(&[&begun, &again]));
        let r5 = raw_roster(&lab, &[&r4.id()], &bob, "b2", RosterAction::RemovePerson { person: anna.clone() });
        let r6 = raw_roster(&lab, &[&r1.id()], &anna, "a", settles(&[&again, &rival]));
        for at in 1..=5 {
            let mut order = vec![r1.clone(), r2.clone(), r3.clone(), r4.clone(), r5.clone()];
            order.insert(at, r6.clone());
            for lists in [had.clone(), had.iter().rev().cloned().collect()] {
                let mut one = common::keeper();
                one.receive(lists).expect("memory");
                for change in &order {
                    keep(&mut one, change.clone());
                }
                muster::Keeper::open(one.into_store()).expect("what it kept");
            }
        }
    }

    /// Two recoveries both list the phone, and only one had heard that it was removed.
    #[test]
    fn which_side_of_a_dispute_came_first_changes_nothing_unreported() {
        let mut keeper = common::keeper();
        let sam = person(&mut keeper, "sam");
        let lab = fleet(&mut keeper, "lab", &sam, "sam", "sam");
        let (robert, james, tim) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"), person(&mut keeper, "tim"));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        add_person(&mut keeper, &lab, (&sam, "sam"), (&robert, "kiwi"), "robert");
        let joined = add_person(&mut keeper, &lab, (&sam, "sam"), (&james, "studio"), "james");
        let unheard = recover(&keeper, &robert, "kiwi code", "b", &["phone"]).expect("a draft");
        let removed = remove_device(&mut keeper, &robert, "kiwi", "phone");
        let heard = recover(&keeper, &robert, "kiwi code", "a", &["phone"]).expect("a draft");
        let settles =
            |heads: &[&ChangeId]| RosterAction::Settle { person: robert.clone(), heads: heads.iter().copied().cloned().collect() };
        let on_a = raw_roster(&lab, &[&joined], &sam, "sam", settles(&[&heard.id()]));
        let on_b = raw_roster(&lab, &[&on_a.id()], &sam, "sam", settles(&[&heard.id(), &unheard.id()]));
        let on_b_alone = raw_roster(&lab, &[&on_a.id()], &sam, "sam", settles(&[&unheard.id()]));
        let out = raw_roster(&lab, &[&joined], &robert, "phone", RosterAction::RemovePerson { person: james.clone() });
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &tim, "tim", "tim") };
        let tims = raw_roster(&lab, &[&joined], &james, "studio", add);
        let by_tim = raw_roster(&lab, &[&tims.id()], &tim, "tim", settles(&[&removed]));
        for second in [on_b, on_b_alone] {
            let rosters = vec![on_a.clone(), second, out.clone(), tims.clone(), by_tim.clone()];
            let had = everything(&keeper);
            let mut kept = Vec::new();
            for sides in [[&heard, &unheard], [&unheard, &heard]] {
                let mut one = common::keeper();
                one.receive(had.clone()).expect("memory");
                sides.into_iter().for_each(|side| _ = keep(&mut one, side.clone()));
                one.receive(rosters.clone()).expect("memory");
                kept.push(one);
            }
            if kept.iter().all(|keeper| keeper.unsettled(&lab).next().is_none()) {
                assert_eq!(kept[0].people(&lab), kept[1].people(&lab));
            }
        }
    }

    /// Nobody had settled the dispute yet, but the laptop had removed sam before any of it.
    #[test]
    fn nobody_already_removed_hands_a_dispute_to_the_thief() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        let sam_in = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let remove = roster_change(&keeper, &lab, &robert, "laptop", RosterAction::RemovePerson { person: sam.clone() });
        keep(&mut keeper, remove.expect("a draft"));
        let stolen = keep(&mut keeper, stolen);
        let side = RosterAction::Settle { person: robert.clone(), heads: [stolen].into() };
        keep(&mut keeper, raw_roster(&lab, &[&sam_in], &sam, "sam", side));
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert_eq!(keeper.member(&lab, &sam), None);
        assert!(keeper.unsettled(&lab).next().is_some());
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert_eq!(keeper.member(&lab, &sam), None);
    }

    /// The thief's device removes james while each says the other is out. Working it out must end.
    #[test]
    fn whoever_the_thief_removes_can_settle_without_end() {
        let mut keeper = common::keeper();
        let sam = person(&mut keeper, "sam");
        let lab = fleet(&mut keeper, "lab", &sam, "sam", "sam");
        let (robert, james) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"));
        add_person(&mut keeper, &lab, (&sam, "sam"), (&robert, "kiwi"), "robert");
        let joined = add_person(&mut keeper, &lab, (&sam, "sam"), (&james, "studio"), "james");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        keep(&mut keeper, stolen);
        let real = keep(&mut keeper, real);
        keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "thief", RosterAction::RemovePerson { person: james.clone() }));
        let side = RosterAction::Settle { person: robert.clone(), heads: [real.clone()].into() };
        keep(&mut keeper, raw_roster(&lab, &[&joined], &james, "studio", side));
        assert!(keeper.unsettled(&lab).next().is_some());
        settle(&mut keeper, &lab, (&sam, "sam"), &robert, Some(&real));
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(keeper.member(&lab, &james).is_some());
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// james left sam out for what the phone did, and robert then kept sam by name.
    #[test]
    fn what_was_kept_stays_when_the_device_is_back() {
        for (person_by, device) in [("robert", "kiwi"), ("robert", "phone"), ("james", "studio")] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let mut other = common::keeper();
            other.receive(everything(&keeper)).expect("memory");
            let sam = person(&mut keeper, "sam");
            let sams = add_person(&mut keeper, &lab, (&robert, "phone"), (&sam, "sam"), "sam");
            remove_device(&mut keeper, &robert, "kiwi", "phone");
            other.receive(everything(&keeper).into_iter().filter(|change| change.id() != sams).collect()).expect("memory");
            settle(&mut other, &lab, (&james, "studio"), &robert, None);
            keeper.receive(everything(&other)).expect("memory");
            settle_keeping(&mut keeper, &lab, (&robert, "kiwi"), &robert, None, &[sams]);
            assert!(keeper.member(&lab, &sam).is_some());
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let by = if person_by == "robert" { &robert } else { &james };
            settle(&mut keeper, &lab, (by, device), &robert, None);
            assert!(keeper.member(&lab, &sam).is_some(), "{device}");
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// The tablet's side lost, but james kept that it had added sam. Settling again mustn't end that.
    #[test]
    fn what_was_kept_of_the_side_that_lost_stays() {
        for (by, left_out_first) in [("james", false), ("james", true), ("robert", false), ("robert", true)] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            let mut other = common::keeper();
            other.receive(everything(&keeper)).expect("memory");
            let laptops = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let tablets = recover(&other, &robert, "kiwi code", "third", &["tablet"]).expect("a draft");
            keep(&mut other, tablets);
            let sam = person(&mut other, "sam");
            let sams = add_person(&mut other, &lab, (&robert, "tablet"), (&sam, "sam"), "sam");
            let laptops = keep(&mut keeper, laptops);
            keeper.receive(everything(&other)).expect("memory");
            if left_out_first {
                settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&laptops));
                assert_eq!(keeper.member(&lab, &sam), None);
            }
            settle_keeping(&mut keeper, &lab, (&james, "studio"), &robert, Some(&laptops), &[sams]);
            assert!(keeper.member(&lab, &sam).is_some());
            assert_eq!(keeper.unsettled(&lab).count(), 0);
            let by = if by == "james" { (&james, "studio") } else { (&robert, "laptop") };
            for recovery in [None, Some(&laptops)] {
                if by.0 == &james || recovery.is_none() {
                    settle(&mut keeper, &lab, by, &robert, recovery);
                }
                assert!(keeper.member(&lab, &sam).is_some());
                assert_eq!(keeper.unsettled(&lab).count(), 0);
            }
        }
    }

    /// james settled without having heard of the rename, and after what the thief did. He had heard that
    /// the phone was gone, so his settlement left the rename out and kept what the thief did. Only one that
    /// follows his can bring the rename back.
    #[test]
    fn a_refusal_names_what_was_to_be_kept_too() {
        let ThiefAndRename { mut keeper, robert, james, mallory, lab, thiefs, honest } = thief_and_rename(true);
        assert_eq!(standing(&keeper, &lab, &honest), Standing::Ended);
        assert_eq!(standing(&keeper, &lab, &thiefs), Standing::Counts);
        let both = Choices { keep: [honest.clone()].into(), end: [thiefs.clone()].into(), ..Choices::default() };
        let refused = choose(&keeper, &lab, (&robert, "kiwi"), &robert, &both).expect_err("it can't do both");
        assert_eq!(refused, Refusal::KeepsAlso { left_out: vec![thiefs], kept: vec![honest] });
        let settled = choose(&keeper, &lab, (&robert, "kiwi"), &robert, &Choices { keep: [].into(), ..both }).expect("a draft");
        keep(&mut keeper, settled);
        assert_eq!(keeper.member(&lab, &james).expect("a member").name, name("james"));
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// The same, but james hadn't heard that the phone was gone. His settlement says nothing against
    /// the rename, so robert keeps it and ends what the thief did.
    #[test]
    fn a_settlement_from_before_a_device_went_leaves_out_nothing_it_did() {
        let ThiefAndRename { mut keeper, robert, james, mallory, lab, thiefs, honest } = thief_and_rename(false);
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        for keeper in [&keeper, &late] {
            assert_eq!(standing(keeper, &lab, &honest), Standing::Counts);
            assert_eq!(standing(keeper, &lab, &thiefs), Standing::Ended);
            assert_eq!(keeper.member(&lab, &james).expect("a member").name, name("jim"));
            assert_eq!(keeper.member(&lab, &mallory), None);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    struct ThiefAndRename {
        keeper: Memory,
        robert: PersonId,
        james: PersonId,
        mallory: PersonId,
        lab: FleetId,
        thiefs: ChangeId,
        honest: ChangeId,
    }

    /// robert's phone renames james on one keeper, and on another a thief adds mallory with it. There
    /// james settles robert's list, `knowing` or not that the phone is gone. It is approved again after.
    fn thief_and_rename(knowing: bool) -> ThiefAndRename {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let mut other = copy(&keeper);
        let rename = RosterAction::RenamePerson { person: james.clone(), name: name("jim") };
        let honest = roster_change(&keeper, &lab, &robert, "phone", rename).expect("a draft");
        let honest = keep(&mut keeper, honest);
        let mallory = person(&mut other, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        let thiefs = keep(&mut other, raw_roster(&lab, &[&joined], &robert, "phone", add));
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        if knowing {
            other.receive(keeper.lacking(&other.have_person(&robert))).expect("memory");
        }
        settle(&mut other, &lab, (&james, "studio"), &robert, None);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        keeper.receive(everything(&other)).expect("memory");
        ThiefAndRename { keeper, robert, james, mallory, lab, thiefs, honest }
    }

    /// james's first code was used twice, and so was the code of the recovery that robert takes to be
    /// right. The tablet came by the wrong recovery both times, so each of the two choices rules out one
    /// of its approvals. Together they show it was never james's, and close what it did.
    #[test]
    fn a_device_from_the_wrong_side_of_two_disputes_is_settled() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let first = recover(&keeper, &james, "studio code", "second code", &["phone"]).expect("a draft");
        let rival = recover(&keeper, &james, "studio code", "thief code", &["tablet"]).expect("a draft");
        keep(&mut keeper, first);
        let right = recover(&keeper, &james, "second code", "third code", &["laptop"]).expect("a draft");
        let wrong = recover(&keeper, &james, "second code", "thief code 2", &["tablet"]).expect("a draft");
        for change in [&rival, &wrong, &right] {
            keep(&mut keeper, change.clone());
        }
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("bob") };
        let tablets = keep(&mut keeper, raw_roster(&lab, &[&joined], &james, "tablet", rename));
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");

        settle_keeping(&mut late, &lab, (&robert, "kiwi"), &james, Some(&right.id()), &[joined]);
        sync(&late, &mut keeper, &lab);
        for keeper in [&keeper, &late] {
            assert_eq!(keeper.unsettled(&lab).count(), 0);
            assert_eq!(standing(keeper, &lab, &tablets), Standing::Ended);
            assert_eq!(fleet_labels(keeper, &lab, &james), ["laptop"]);
        }
    }

    /// robert settled the first dispute before the second. The keeper had the second wrong recovery first,
    /// so what the tablet did then counts there. Settling on the right one ends it, without his having to
    /// say so, though the tablet came by the first wrong recovery as well.
    #[test]
    fn settling_the_second_dispute_ends_what_a_device_from_both_wrong_sides_did() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let first = recover(&keeper, &james, "studio code", "second code", &["phone"]).expect("a draft");
        let rival = recover(&keeper, &james, "studio code", "thief code", &["tablet"]).expect("a draft");
        let first = keep(&mut keeper, first);
        keep(&mut keeper, rival);
        settle_keeping(&mut keeper, &lab, (&robert, "kiwi"), &james, Some(&first), &[joined]);
        let right = recover(&keeper, &james, "second code", "third code", &["laptop"]).expect("a draft");
        let wrong = recover(&keeper, &james, "second code", "thief code 2", &["tablet"]).expect("a draft");
        keep(&mut keeper, wrong);
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("bob") };
        let tablets = roster_change(&keeper, &lab, &james, "tablet", rename).expect("a draft");
        let tablets = keep(&mut keeper, tablets);
        assert_eq!(standing(&keeper, &lab, &tablets), Standing::Counts);
        let right = keep(&mut keeper, right);
        settle(&mut keeper, &lab, (&robert, "kiwi"), &james, Some(&right));
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        for keeper in [&keeper, &late] {
            assert_eq!(keeper.unsettled(&lab).count(), 0);
            assert_eq!(standing(keeper, &lab, &tablets), Standing::Ended);
            assert_eq!(fleet_labels(keeper, &lab, &james), ["laptop"]);
        }
    }

    /// robert added james on two keepers at once, both times agreed to by james's phone. On one, whoever
    /// had the phone then removed james, and robert settled james's list after that, with the phone still
    /// on it. On the other, james settled it from his laptop. Then the laptop removed the phone.
    ///
    /// A keeper that was there says james is out, and a newcomer that he is in, and both report the
    /// phone. From what the newcomer has, robert or james can settle that james stays. That was refused
    /// once, as robert's earlier settlement was thought to leave out the second adding and so to need
    /// following, and it follows the removal. But it shows the phone listed.
    #[test]
    fn a_settlement_that_shows_a_lost_device_listed_stops_nobody_settling() {
        for settles in ["kiwi", "laptop"] {
            let mut keeper = common::keeper();
            let (robert, james) = (person(&mut keeper, "kiwi"), person(&mut keeper, "phone"));
            add_device(&mut keeper, &james, "phone", "laptop");
            let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
            let mut other = copy(&keeper);

            let added = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&james, "phone"), "james");
            let remove = RosterAction::RemovePerson { person: james.clone() };
            let removed = roster_change(&keeper, &lab, &james, "phone", remove).expect("a draft");
            let removed = keep(&mut keeper, removed);
            let roberts = settle(&mut keeper, &lab, (&robert, "kiwi"), &james, None);

            let again = add_person(&mut other, &lab, (&robert, "kiwi"), (&james, "phone"), "james");
            let own = settle(&mut other, &lab, (&james, "laptop"), &james, None);

            keeper.receive(everything(&other)).expect("memory");
            remove_device(&mut keeper, &james, "laptop", "phone");
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            let mut changes = vec![added.clone(), removed.clone()];
            changes.sort();
            for (keeper, in_fleet) in [(&keeper, false), (&late, true)] {
                assert_eq!(keeper.member(&lab, &james).is_some(), in_fleet);
                let gone = Unsettled::GoneDevice { person: james.clone(), device: key("phone"), changes: changes.clone() };
                assert_eq!(keeper.unsettled(&lab).collect::<Vec<_>>(), [&gone]);
            }

            let by = if settles == "kiwi" { &robert } else { &james };
            let settled = settle(&mut late, &lab, (by, settles), &james, None);
            sync(&late, &mut keeper, &lab);
            let mut newcomer = common::keeper();
            newcomer.receive(everything(&keeper)).expect("memory");
            // Whoever is removed can't settle that away, so james's own closes it only for a keeper that
            // didn't have the removal first.
            assert_eq!(keeper.unsettled(&lab).next().is_none(), settles == "kiwi");
            assert_eq!(keeper.member(&lab, &james).is_some(), settles == "kiwi");
            for keeper in [&late, &newcomer].into_iter().chain((settles == "kiwi").then_some(&keeper)) {
                assert_eq!(keeper.unsettled(&lab).count(), 0);
                assert_eq!(fleet_labels(keeper, &lab, &james), ["laptop"]);
                assert!([&roberts, &again, &own, &settled].iter().all(|id| standing(keeper, &lab, id) == Standing::Counts));
                assert!([&added, &removed].iter().all(|id| standing(keeper, &lab, id) == Standing::Ended));
            }
        }
    }

    /// Shown back once, it stays back, however often it is approved after that.
    #[test]
    fn a_returned_device_can_be_approved_once_more() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let rename = RosterAction::RenamePerson { person: james.clone(), name: name("jim") };
        let rename = roster_change(&keeper, &lab, &robert, "phone", rename).expect("a draft");
        keep(&mut keeper, rename);
        assert_eq!(keeper.member(&lab, &james).map(|member| member.name.clone()), Some(name("jim")));
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// This keeper heard james's old device remove sam before that device was gone. robert has settled
    /// that, and sam has only said the same, which can't put it back in doubt.
    #[test]
    fn saying_the_same_as_a_settlement_doesnt_reopen_it() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let mut other = common::keeper();
        other.receive(everything(&keeper)).expect("memory");
        let remove = roster_change(&keeper, &lab, &james, "studio", RosterAction::RemovePerson { person: sam.clone() });
        let remove = keep(&mut keeper, remove.expect("a draft"));
        add_device(&mut other, &james, "studio", "desk");
        remove_device(&mut other, &james, "desk", "studio");
        settle(&mut other, &lab, (&robert, "kiwi"), &james, None);
        settle(&mut other, &lab, (&sam, "sam"), &james, None);
        keeper.receive(everything(&other)).expect("memory");
        assert_eq!(standing(&keeper, &lab, &remove), Standing::Ended);
        assert!(keeper.member(&lab, &sam).is_some());
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// The tablet's settlement can't cover what only james's named, of the side that lost.
    #[test]
    fn a_device_the_winning_side_approved_again_speaks_once_shown() {
        for by in ["phone", "tablet"] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            let sam = person(&mut keeper, "sam");
            add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let rename = |called| RosterAction::RenamePerson { person: james.clone(), name: name(called) };
            let signed = roster_change(&keeper, &lab, &robert, "phone", rename("jim")).expect("a draft");
            keep(&mut keeper, signed);
            let laptops = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let tablets = recover(&keeper, &robert, "kiwi code", "third", &["tablet"]).expect("a draft");
            let laptops = keep(&mut keeper, laptops);
            let tablets = keep(&mut keeper, tablets);
            settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&laptops));
            settle(&mut keeper, &lab, (&sam, "sam"), &robert, Some(&tablets));
            add_device(&mut keeper, &robert, "tablet", "phone");
            settle(&mut keeper, &lab, (&robert, by), &robert, None);
            let signed = roster_change(&keeper, &lab, &robert, "phone", rename("jimmy")).expect("a draft");
            let signed = keep(&mut keeper, signed);
            assert_eq!(standing(&keeper, &lab, &signed), Standing::Counts);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// This keeper only had the laptop's side first. Nobody had chosen it, or kept what the thief did.
    #[test]
    fn choosing_the_side_a_keeper_had_first_ends_what_the_other_did() {
        let Lab { mut keeper, robert: anna, james, lab, .. } = lab();
        let (robert, sam) = (person(&mut keeper, "laptop0"), person(&mut keeper, "sam"));
        add_person(&mut keeper, &lab, (&anna, "kiwi"), (&robert, "laptop0"), "rob");
        let sam_in = add_person(&mut keeper, &lab, (&anna, "kiwi"), (&sam, "sam"), "sam");
        let real = recover(&keeper, &robert, "laptop0 code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "laptop0 code", "stolen", &["thief"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let stolen = keep(&mut keeper, stolen);
        settle(&mut keeper, &lab, (&sam, "sam"), &robert, Some(&stolen));
        let mallory = person(&mut keeper, "mallory");
        add_person(&mut keeper, &lab, (&robert, "thief"), (&mallory, "mallory"), "mal");
        keep(&mut keeper, raw_roster(&lab, &[&sam_in], &anna, "kiwi", RosterAction::RemovePerson { person: sam.clone() }));
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(keeper.unsettled(&lab).next().is_some());
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        for keeper in [&keeper, &late] {
            assert_eq!(fleet_labels(keeper, &lab, &robert), ["laptop"]);
            assert_eq!(keeper.member(&lab, &mallory), None);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// james kept what the side that lost had done. Settling something else, or the same again once it
    /// is in doubt, mustn't end that.
    #[test]
    fn what_was_kept_stays_when_a_dispute_is_open_again() {
        for case in ["another, one side", "another, other side", "another, none chosen", "again", "again, chosen"] {
            let mut keeper = common::keeper();
            let robert = person(&mut keeper, "kiwi");
            let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
            let (james, tim, sam) = (person(&mut keeper, "studio"), person(&mut keeper, "tim"), person(&mut keeper, "sam"));
            let joined = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&james, "studio"), "james");
            add_person(&mut keeper, &lab, (&james, "studio"), (&tim, "tim"), "tim");
            let mut other = common::keeper();
            other.receive(everything(&keeper)).expect("memory");
            let laptops = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
            let tablets = recover(&other, &robert, "kiwi code", "third", &["tablet"]).expect("a draft");
            keep(&mut other, tablets);
            let sams = add_person(&mut other, &lab, (&robert, "tablet"), (&sam, "sam"), "sam");
            let laptops = keep(&mut keeper, laptops);
            keeper.receive(everything(&other)).expect("memory");
            settle_keeping(&mut keeper, &lab, (&james, "studio"), &robert, Some(&laptops), &[sams]);
            assert!(keeper.member(&lab, &sam).is_some());
            assert_eq!(keeper.unsettled(&lab).count(), 0);
            if case.starts_with("another") {
                let one = recover(&keeper, &robert, "second", "fourth", &["desk"]).expect("a draft");
                let two = recover(&keeper, &robert, "second", "fifth", &["shed"]).expect("a draft");
                let (one, two) = (keep(&mut keeper, one), keep(&mut keeper, two));
                assert!(keeper.unsettled(&lab).next().is_some());
                let recovery = match case {
                    "another, one side" => Some(&one),
                    "another, other side" => Some(&two),
                    _ => None,
                };
                settle(&mut keeper, &lab, (&james, "studio"), &robert, recovery);
            } else {
                let remove = RosterAction::RemovePerson { person: james.clone() };
                keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "kiwi", remove));
                assert!(keeper.unsettled(&lab).next().is_some());
                let recovery = (case == "again, chosen").then_some(&laptops);
                settle(&mut keeper, &lab, (&tim, "tim"), &robert, recovery);
            }
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            assert!(keeper.member(&lab, &sam).is_some(), "{case}");
            assert!(late.member(&lab, &sam).is_some(), "{case}");
        }
    }

    /// james's adding and his settlement stand by each other, until anna's makes his needless.
    #[test]
    fn a_settlement_that_makes_another_needless_ends_nothing_unasked() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let (robert, james) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        add_person(&mut keeper, &lab, (&anna, "anna"), (&robert, "kiwi"), "robert");
        let mut other = common::keeper();
        other.receive(everything(&keeper)).expect("memory");
        let joined = add_person(&mut keeper, &lab, (&robert, "phone"), (&james, "studio"), "james");
        remove_device(&mut other, &robert, "kiwi", "phone");
        let phones = recover(&other, &robert, "kiwi code", "second", &["phone"]).expect("a draft");
        let thiefs = recover(&other, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let phones = keep(&mut other, phones);
        settle(&mut other, &lab, (&robert, "phone"), &robert, None);
        keep(&mut other, thiefs);
        keeper.receive(everything(&other)).expect("memory");
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&phones));
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        assert!(late.member(&lab, &james).is_some());
        let refused = settlement(&late, &lab, (&anna, "anna"), &robert, None, &[]).expect_err("james would be out");
        assert_eq!(refused, Refusal::SettlesOtherwise(vec![joined.clone()]));
        settle_keeping(&mut late, &lab, (&anna, "anna"), &robert, None, &[joined]);
        assert!(late.member(&lab, &james).is_some());
        assert_eq!(late.unsettled(&lab).count(), 0);
    }

    /// The phone speaks because of a settlement that follows what james's lost device did, and that
    /// has to be left out or kept. robert is told which.
    #[test]
    fn a_returned_device_is_told_what_its_return_rests_on() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let rename = RosterAction::RenamePerson { person: james.clone(), name: name("jim") };
        let lost = roster_change(&keeper, &lab, &james, "studio", rename).expect("a draft");
        let lost = keep(&mut keeper, lost);
        settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
        add_device(&mut keeper, &james, "studio", "desk");
        remove_device(&mut keeper, &james, "desk", "studio");
        let settle_by = |device: &str, keep: BTreeSet<ChangeId>, end: BTreeSet<ChangeId>| {
            choose(&keeper, &lab, (&robert, device), &james, &Choices { keep, end, ..Choices::default() })
        };
        let refused = settle_by("phone", BTreeSet::new(), [lost.clone()].into()).expect_err("it would not speak");
        assert_eq!(refused, Refusal::KeepsAlso { left_out: vec![lost.clone()], kept: vec![] });
        settle_by("phone", [lost.clone()].into(), BTreeSet::new()).expect("a draft");
        settle_by("kiwi", BTreeSet::new(), [lost].into()).expect("the kiwi was never gone");
    }

    /// The phone is back and has been shown. james then settled about the tablet without having heard
    /// what the phone did since, which needs no naming: the phone is on the list.
    #[test]
    fn what_a_returned_device_does_needs_no_naming() {
        for changes in [1, 300] {
            let Lab { mut keeper, robert, james, lab, .. } = lab();
            for device in ["phone", "tablet"] {
                add_device(&mut keeper, &robert, "kiwi", device);
            }
            remove_device(&mut keeper, &robert, "kiwi", "phone");
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let shown = settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
            let mut other = common::keeper();
            other.receive(everything(&keeper)).expect("memory");
            let mut last = shown.clone();
            let mut honest = Vec::new();
            for n in 0..changes {
                let rename = RosterAction::RenamePerson { person: james.clone(), name: name(&format!("jim{n}")) };
                honest.push(raw_roster(&lab, &[&last], &robert, "phone", rename));
                last = honest.last().expect("one").id();
            }
            keeper.receive(honest).expect("memory");
            let mallory = person(&mut other, "mallory");
            let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
            keep(&mut other, raw_roster(&lab, &[&shown], &robert, "tablet", add));
            settle(&mut other, &lab, (&james, "studio"), &robert, None);
            remove_device(&mut keeper, &robert, "kiwi", "tablet");
            keeper.receive(everything(&other)).expect("memory");
            settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
            assert_eq!(standing(&keeper, &lab, &last), Standing::Counts);
            assert_eq!(keeper.member(&lab, &mallory), None);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// james and anna settled for different sides, and both kept that the tablet had added sam.
    #[test]
    fn settling_a_conflict_says_what_stands_between() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let (robert, james, tim) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"), person(&mut keeper, "tim"));
        for (whom, device, called) in [(&robert, "kiwi", "robert"), (&james, "studio", "james"), (&tim, "tim", "tim")] {
            add_person(&mut keeper, &lab, (&anna, "anna"), (whom, device), called);
        }
        let mut other = common::keeper();
        other.receive(everything(&keeper)).expect("memory");
        let laptops = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let tablets = recover(&other, &robert, "kiwi code", "third", &["tablet"]).expect("a draft");
        let tablets = keep(&mut other, tablets);
        let sam = person(&mut other, "sam");
        let sams = add_person(&mut other, &lab, (&robert, "tablet"), (&sam, "sam"), "sam");
        let laptops = keep(&mut keeper, laptops);
        keeper.receive(everything(&other)).expect("memory");
        other.receive(everything(&keeper)).expect("memory");
        settle_keeping(&mut keeper, &lab, (&james, "studio"), &robert, Some(&laptops), std::slice::from_ref(&sams));
        settle_keeping(&mut other, &lab, (&anna, "anna"), &robert, Some(&tablets), &[]);
        keeper.receive(everything(&other)).expect("memory");
        assert!(keeper.member(&lab, &sam).is_some());
        assert!(keeper.unsettled(&lab).next().is_some());
        let refused = settlement(&keeper, &lab, (&tim, "tim"), &robert, Some(&laptops), &[]).expect_err("it would settle nothing");
        assert_eq!(refused, Refusal::KeepsAlso { left_out: vec![sams.clone()], kept: vec![] });
        let mut ending = common::keeper();
        ending.receive(everything(&keeper)).expect("memory");
        settle_keeping(&mut keeper, &lab, (&tim, "tim"), &robert, Some(&laptops), std::slice::from_ref(&sams));
        assert!(keeper.member(&lab, &sam).is_some());
        // Ending it takes a second one, as the first can't follow anna's.
        for _ in 0..2 {
            let choices = Choices { recovery: Some(laptops.clone()), end: [sams.clone()].into(), ..Choices::default() };
            let settled = choose(&ending, &lab, (&tim, "tim"), &robert, &choices).expect("a draft");
            keep(&mut ending, settled);
        }
        for (keeper, sams) in [(&keeper, true), (&ending, false)] {
            assert_eq!(keeper.member(&lab, &sam).is_some(), sams);
            assert_eq!(fleet_labels(keeper, &lab, &robert), ["laptop"]);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// The settlement that showed the phone back follows what the tablet did. About robert's own list
    /// the phone's settlement shows that itself.
    #[test]
    fn a_returned_device_can_settle_its_own_list_afresh() {
        let Lab { mut keeper, robert, lab, joined, .. } = lab();
        for device in ["phone", "tablet"] {
            add_device(&mut keeper, &robert, "kiwi", device);
        }
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        let thiefs = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "tablet", add));
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        remove_device(&mut keeper, &robert, "kiwi", "tablet");
        let choices = Choices { end: [thiefs].into(), ..Choices::default() };
        let settled = choose(&keeper, &lab, (&robert, "phone"), &robert, &choices).expect("a draft");
        keep(&mut keeper, settled);
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// The adding that anna ends is what robert's rename rests on.
    #[test]
    fn ending_one_thing_names_what_else_would_end() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "tablet");
        let joined = add_person(&mut keeper, &lab, (&anna, "anna"), (&robert, "tablet"), "robert");
        let rename = RosterAction::RenamePerson { person: anna.clone(), name: name("ann") };
        let rename = roster_change(&keeper, &lab, &robert, "kiwi", rename).expect("a draft");
        let rename = keep(&mut keeper, rename);
        remove_device(&mut keeper, &robert, "kiwi", "tablet");
        let choices = Choices { end: [joined].into(), ..Choices::default() };
        let refused = choose(&keeper, &lab, (&anna, "anna"), &robert, &choices).expect_err("the rename would end too");
        assert_eq!(refused, Refusal::SettlesOtherwise(vec![rename]));
    }

    /// mallory is in only by the thief, and settled for the thief. That goes with the thief's side.
    #[test]
    fn a_settlement_by_whom_the_losing_side_added_needs_no_answer() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = keep(&mut keeper, stolen);
        let mallory = person(&mut keeper, "mallory");
        add_person(&mut keeper, &lab, (&robert, "thief"), (&mallory, "mallory"), "mal");
        let real = keep(&mut keeper, real);
        settle(&mut keeper, &lab, (&mallory, "mallory"), &robert, Some(&stolen));
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        for keeper in [&keeper, &late] {
            assert_eq!(fleet_labels(keeper, &lab, &robert), ["laptop"]);
            assert_eq!(keeper.member(&lab, &mallory), None);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// anna and tim settled for different sides. mallory's adding was ended before that, and sam's is
    /// what stands between them. Naming both would bring mallory back.
    #[test]
    fn a_refusal_names_nothing_already_ended() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let (robert, james, tim) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"), person(&mut keeper, "tim"));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        for (whom, device, called) in [(&robert, "kiwi", "robert"), (&james, "studio", "james"), (&tim, "tim", "tim")] {
            add_person(&mut keeper, &lab, (&anna, "anna"), (whom, device), called);
        }
        let mut other = common::keeper();
        other.receive(everything(&keeper)).expect("memory");
        let mallory = person(&mut other, "mallory");
        let thiefs = add_person(&mut other, &lab, (&robert, "phone"), (&mallory, "mallory"), "mal");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        let laptops = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let tablets = recover(&other, &robert, "kiwi code", "third", &["tablet"]).expect("a draft");
        let tablets = keep(&mut other, tablets);
        let sam = person(&mut other, "sam");
        let sams = add_person(&mut other, &lab, (&robert, "tablet"), (&sam, "sam"), "sam");
        let laptops = keep(&mut keeper, laptops);
        let disputed = everything(&keeper).into_iter().filter(|change| change.id() == laptops).collect();
        other.receive(disputed).expect("memory");
        settle(&mut other, &lab, (&anna, "anna"), &robert, Some(&tablets));
        keeper.receive(everything(&other)).expect("memory");
        assert_eq!(standing(&keeper, &lab, &thiefs), Standing::Ended);
        assert!(keeper.member(&lab, &sam).is_some());
        let refused = settlement(&keeper, &lab, (&tim, "tim"), &robert, Some(&laptops), &[]).expect_err("it would settle nothing");
        assert_eq!(refused, Refusal::KeepsAlso { left_out: vec![sams.clone()], kept: vec![] });
        settle_keeping(&mut keeper, &lab, (&tim, "tim"), &robert, Some(&laptops), &[sams]);
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(keeper.member(&lab, &sam).is_some());
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// robert ended what the thief did with the phone. A newcomer believes mallory instead, whose own
    /// settlement keeps it. Whoever settles there is asked, or it would be for good.
    #[test]
    fn whoever_settles_is_asked_about_what_someone_ended() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        add_person(&mut keeper, &lab, (&anna, "anna"), (&robert, "kiwi"), "robert");
        let mallory = person(&mut keeper, "mallory");
        let thiefs = add_person(&mut keeper, &lab, (&robert, "phone"), (&mallory, "mallory"), "mal");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let phones = recover(&keeper, &robert, "kiwi code", "second", &["phone"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let phones = keep(&mut keeper, phones);
        let choices = Choices { end: [thiefs.clone()].into(), ..Choices::default() };
        let ended = choose(&keeper, &lab, (&robert, "phone"), &robert, &choices).expect("a draft");
        keep(&mut keeper, ended);
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
        let heads = [phones].into();
        let own = raw_roster(&lab, &[&thiefs], &mallory, "mallory", RosterAction::Settle { person: robert.clone(), heads });
        for change in [stolen, own] {
            keep(&mut keeper, change);
        }
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        assert_eq!(keeper.member(&lab, &mallory), None);
        assert!(late.member(&lab, &mallory).is_some());
        let refused = settlement(&late, &lab, (&anna, "anna"), &robert, None, &[]).expect_err("it would end it");
        assert_eq!(refused, Refusal::SettlesOtherwise(vec![thiefs.clone()]));
        let ended = choose(&late, &lab, (&anna, "anna"), &robert, &choices).expect("a draft");
        let ended = keep(&mut late, ended);
        keeper.receive(everything(&late)).expect("memory");
        assert_eq!(standing(&keeper, &lab, &ended), Standing::Counts);
        for keeper in [&keeper, &late] {
            assert_eq!(keeper.member(&lab, &mallory), None);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
        }
    }

    /// james has answered anna's settlement, so tim's needn't.
    #[test]
    fn a_settlement_that_was_answered_needs_no_other_answer() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let (robert, james, tim) = (person(&mut keeper, "kiwi"), person(&mut keeper, "studio"), person(&mut keeper, "tim"));
        add_device(&mut keeper, &robert, "kiwi", "phone");
        for (whom, device, called) in [(&robert, "kiwi", "robert"), (&james, "studio", "james"), (&tim, "tim", "tim")] {
            add_person(&mut keeper, &lab, (&anna, "anna"), (whom, device), called);
        }
        let (sam, mallory) = (person(&mut keeper, "sam"), person(&mut keeper, "mallory"));
        let sams = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let thiefs = add_person(&mut keeper, &lab, (&robert, "phone"), (&mallory, "mallory"), "mal");
        let laptops = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let tablets = recover(&keeper, &robert, "kiwi code", "third", &["tablet"]).expect("a draft");
        let laptops = keep(&mut keeper, laptops);
        let tablets = keep(&mut keeper, tablets);
        settle(&mut keeper, &lab, (&anna, "anna"), &robert, Some(&tablets));
        let mut ending = |by: (&PersonId, &str), end: &[&ChangeId]| {
            let end = end.iter().copied().cloned().collect();
            let settled = choose(&keeper, &lab, by, &robert, &Choices { recovery: Some(laptops.clone()), end, ..Choices::default() });
            keep(&mut keeper, settled.expect("a draft"));
        };
        ending((&james, "studio"), &[&thiefs]);
        ending((&james, "studio"), &[]);
        ending((&tim, "tim"), &[&sams]);
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        assert!(keeper.member(&lab, &sam).is_none() && keeper.member(&lab, &mallory).is_none());
        assert_eq!(keeper.unsettled(&lab).count(), 0);
    }

    /// anna's lost tablet added james and removed anna, and james settled that this stands. Taking that
    /// back isn't enough, as his own place rests on the tablet. tim's doesn't.
    #[test]
    fn whom_a_lost_device_added_cannot_close_what_it_did_to_the_first_person() {
        for settles in ["studio", "tim"] {
            let mut keeper = common::keeper();
            let anna = person(&mut keeper, "anna");
            add_device(&mut keeper, &anna, "anna", "tablet");
            let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
            let (james, tim) = (person(&mut keeper, "studio"), person(&mut keeper, "tim"));
            add_person(&mut keeper, &lab, (&anna, "anna"), (&tim, "tim"), "tim");
            let added = add_person(&mut keeper, &lab, (&anna, "tablet"), (&james, "studio"), "james");
            let gone = remove_device(&mut keeper, &anna, "anna", "tablet");
            let remove = RosterAction::RemovePerson { person: anna.clone() };
            let removed = keep(&mut keeper, raw_roster(&lab, &[&added], &anna, "tablet", remove));
            settle_keeping(&mut keeper, &lab, (&anna, "anna"), &anna, None, std::slice::from_ref(&added));
            let stands = RosterAction::Settle { person: anna.clone(), heads: [gone].into() };
            keep(&mut keeper, raw_roster(&lab, &[&removed], &james, "studio", stands));
            let choices = Choices { keep: [added].into(), end: [removed.clone()].into(), ..Choices::default() };
            let by = if settles == "tim" { &tim } else { &james };
            let settled = choose(&keeper, &lab, (by, settles), &anna, &choices).expect("a draft");
            keep(&mut keeper, settled);
            settle_keeping(&mut keeper, &lab, (&anna, "anna"), &anna, None, &[]);
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            assert_eq!(standing(&keeper, &lab, &removed), Standing::Ended);
            assert!([&anna, &james].iter().all(|person| keeper.member(&lab, person).is_some()));
            for keeper in [&keeper, &late] {
                assert_eq!(keeper.unsettled(&lab).next().is_none(), settles == "tim");
            }
            assert!([&anna, &james].iter().all(|person| late.member(&lab, person).is_some() == (settles == "tim")));
        }
    }

    /// tim closed it, by the word of anna's first device. When she replaces that, it is open again. Who
    /// can then close it alone is someone whose place holds from before the loss, or anna if james's
    /// adding was ended and he was added again.
    #[test]
    fn replacing_the_first_persons_device_can_reopen_what_a_lost_one_did() {
        for way in ["sam since", "sam before", "kim before, by sam", "added again"] {
            let mut keeper = common::keeper();
            let anna = person(&mut keeper, "anna");
            for device in ["tablet", "laptop"] {
                add_device(&mut keeper, &anna, "anna", device);
            }
            let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
            let (james, tim) = (person(&mut keeper, "studio"), person(&mut keeper, "tim"));
            let (sam, kim) = (person(&mut keeper, "sam"), person(&mut keeper, "kim"));
            add_person(&mut keeper, &lab, (&anna, "anna"), (&tim, "tim"), "tim");
            if way.contains("before") {
                add_person(&mut keeper, &lab, (&anna, "laptop"), (&sam, "sam"), "sam");
            }
            if way.starts_with("kim") {
                add_person(&mut keeper, &lab, (&sam, "sam"), (&kim, "kim"), "kim");
            }
            let added = add_person(&mut keeper, &lab, (&anna, "tablet"), (&james, "studio"), "james");
            let gone = remove_device(&mut keeper, &anna, "anna", "tablet");
            let remove = RosterAction::RemovePerson { person: anna.clone() };
            let removed = keep(&mut keeper, raw_roster(&lab, &[&added], &anna, "tablet", remove));
            let stands = RosterAction::Settle { person: anna.clone(), heads: [gone].into() };
            keep(&mut keeper, raw_roster(&lab, &[&removed], &james, "studio", stands));
            let choices = if way == "added again" {
                Choices { end: [added, removed].into(), ..Choices::default() }
            } else {
                Choices { keep: [added].into(), end: [removed].into(), ..Choices::default() }
            };
            let settled = choose(&keeper, &lab, (&tim, "tim"), &anna, &choices).expect("a draft");
            keep(&mut keeper, settled);
            assert_eq!(keeper.unsettled(&lab).count(), 0);
            if way == "sam since" {
                add_person(&mut keeper, &lab, (&anna, "laptop"), (&sam, "sam"), "sam");
            } else if way == "added again" {
                add_person(&mut keeper, &lab, (&anna, "laptop"), (&james, "studio"), "james");
            }
            remove_device(&mut keeper, &anna, "laptop", "anna");
            assert!(keeper.unsettled(&lab).next().is_some());
            let everyone = [(&anna, "laptop"), (&tim, "tim"), (&james, "studio"), (&sam, "sam"), (&anna, "laptop")];
            let settling = match way {
                "sam before" => &everyone[3..4],
                "kim before, by sam" => &[(&kim, "kim")],
                "added again" => &everyone[..1],
                _ => &everyone,
            };
            for by in settling {
                if let Ok(settled) = settlement(&keeper, &lab, *by, &anna, None, &[]) {
                    keep(&mut keeper, settled);
                }
            }
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            for keeper in [&keeper, &late] {
                assert_eq!(keeper.unsettled(&lab).next().is_none(), way != "sam since", "{way}");
            }
            if way != "sam since" {
                assert!([&anna, &james, &tim].iter().all(|person| late.member(&lab, person).is_some()));
            }
        }
    }

    /// anna can choose better. A device that can't sign is told that instead.
    #[test]
    fn a_device_that_cannot_sign_is_not_told_what_to_choose() {
        let mut keeper = common::keeper();
        let anna = person(&mut keeper, "anna");
        let lab = fleet(&mut keeper, "lab", &anna, "anna", "anna");
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "tablet");
        let joined = add_person(&mut keeper, &lab, (&anna, "anna"), (&robert, "tablet"), "robert");
        let rename = RosterAction::RenamePerson { person: anna.clone(), name: name("ann") };
        let rename = roster_change(&keeper, &lab, &robert, "kiwi", rename).expect("a draft");
        let rename = keep(&mut keeper, rename);
        remove_device(&mut keeper, &robert, "kiwi", "tablet");
        let choices = Choices { keep: [rename].into(), end: [joined].into(), ..Choices::default() };
        let draft = |by| choose(&keeper, &lab, by, &robert, &choices).expect_err("the rename rests on the adding");
        assert!(matches!(draft((&anna, "anna")), Refusal::KeepsAlso { .. }));
        assert_eq!(draft((&robert, "tablet")), Refusal::NoLongerListed(key("tablet")));
        assert_eq!(draft((&anna, "never hers")), Refusal::NoLongerListed(key("never hers")));
    }

    /// It was never off the list, so there is nothing to settle.
    #[test]
    fn approving_a_device_twice_changes_nothing() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        for called in ["jim", "jimmy"] {
            let rename = RosterAction::RenamePerson { person: james.clone(), name: name(called) };
            let rename = roster_change(&keeper, &lab, &robert, "phone", rename).expect("a draft");
            keep(&mut keeper, rename);
            add_device(&mut keeper, &robert, "kiwi", "phone");
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            for keeper in [&keeper, &late] {
                assert_eq!(keeper.member(&lab, &james).map(|member| member.name.clone()), Some(name(called)));
                assert_eq!(keeper.unsettled(&lab).count(), 0);
            }
        }
    }

    /// The settlement that showed the phone back left out what the thief had done with it.
    #[test]
    fn what_was_left_out_stays_out_when_the_device_goes_again() {
        let Lab { mut keeper, robert, lab, joined, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        let thiefs = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "phone", add));
        let heads: Vec<_> = keeper.have(&lab).rosters[&lab].iter().cloned().collect();
        assert!(heads.contains(&thiefs));
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        let honest = keep(&mut keeper, raw_roster(&lab, &heads.iter().collect::<Vec<_>>(), &robert, "kiwi", rename));
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        assert_eq!(standing(&keeper, &lab, &honest), Standing::Counts);
        assert_eq!(keeper.member(&lab, &mallory), None);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "phone"), &robert, None);
        assert_eq!(standing(&keeper, &lab, &honest), Standing::Counts);
        assert_eq!(keeper.member(&lab, &mallory), None);
    }

    /// The recovery lists the phone and hadn't heard that it was removed.
    #[test]
    fn a_gone_device_a_recovery_brings_back_cant_vouch_for_itself() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        let back = recover(&keeper, &robert, "kiwi code", "second", &["phone"]).expect("a draft");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let gone = settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        let still = RosterAction::Settle { person: robert.clone(), heads: [added].into() };
        let still = keep(&mut keeper, raw_roster(&lab, &[&gone], &robert, "phone", still));
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        keep(&mut keeper, raw_roster(&lab, &[&still], &robert, "phone", add));
        keep(&mut keeper, back);
        assert_eq!(keeper.member(&lab, &mallory), None);
    }

    /// The thief says the phone is still listed, from when it was, and builds on that.
    #[test]
    fn a_gone_device_cant_say_it_is_back() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let gone = settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        let still = RosterAction::Settle { person: robert.clone(), heads: [added].into() };
        let still = keep(&mut keeper, raw_roster(&lab, &[&gone], &robert, "phone", still));
        let mallory = person(&mut keeper, "mallory");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        keep(&mut keeper, raw_roster(&lab, &[&still], &robert, "phone", add));
        assert_eq!(keeper.member(&lab, &mallory), None);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        assert_eq!(keeper.member(&lab, &mallory), None);
        settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        assert_eq!(keeper.member(&lab, &mallory), None);
    }

    /// sam isn't in yet, for want of a settlement of sam's list. One of robert's mustn't undo the adding.
    #[test]
    fn a_settlement_keeps_what_waits_for_another() {
        let Lab { mut keeper, robert, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let sam = person(&mut keeper, "sam");
        let wrong = recover(&keeper, &sam, "sam code", "wrong", &["wrong"]).expect("a draft");
        let right = recover(&keeper, &sam, "sam code", "right", &["right"]).expect("a draft");
        keep(&mut keeper, wrong);
        let right = keep(&mut keeper, right);
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &sam, "sam", "right") };
        let heads: Vec<_> = keeper.have(&lab).rosters[&lab].iter().cloned().collect();
        keep(&mut keeper, raw_roster(&lab, &heads.iter().collect::<Vec<_>>(), &robert, "phone", add));
        assert_eq!(keeper.member(&lab, &sam), None);
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        settle(&mut keeper, &lab, (&robert, "kiwi"), &sam, Some(&right));
        assert_eq!(fleet_labels(&keeper, &lab, &sam), ["right"]);
    }

    /// The phone added james before it was gone, and james has since removed robert.
    #[test]
    fn whoever_settles_cant_keep_what_removes_them() {
        let mut keeper = common::keeper();
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let lab = fleet(&mut keeper, "lab", &robert, "robert", "kiwi");
        let james = person(&mut keeper, "studio");
        let joined = add_person(&mut keeper, &lab, (&robert, "phone"), (&james, "studio"), "james");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        let remove = RosterAction::RemovePerson { person: robert.clone() };
        keep(&mut late, raw_roster(&lab, &[&joined], &james, "studio", remove));
        assert_eq!(late.member(&lab, &james), None);
        let settle = |keep: &[ChangeId]| settlement(&late, &lab, (&robert, "kiwi"), &robert, None, keep);
        assert_eq!(settle(std::slice::from_ref(&joined)).expect_err("robert would be out"), Refusal::WouldNotCount);
        let settled = settle(&[]).expect("a draft");
        keep(&mut late, settled);
        assert!(late.member(&lab, &robert).is_some());
        assert_eq!(late.member(&lab, &james), None);
        assert_eq!(late.unsettled(&lab).count(), 0);
    }

    /// Whoever settles james's list doesn't have to keep his joining for him: he has said so.
    #[test]
    fn someones_own_agreement_is_in_nobodys_way() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let [one, other] = ["one", "other"].map(|new| recover(&keeper, &james, "studio code", new, &["tablet"]).expect("a draft"));
        let one = keep(&mut keeper, one);
        settle(&mut keeper, &lab, (&james, "tablet"), &james, None);
        keep(&mut keeper, other);
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        assert_eq!(late.member(&lab, &james), None);
        settle(&mut late, &lab, (&robert, "kiwi"), &james, Some(&one));
        assert_eq!(standing(&late, &lab, &joined), Standing::Counts);
        let choices = Choices { recovery: Some(one), end: [joined.clone()].into(), ..Choices::default() };
        assert_eq!(choose(&late, &lab, (&robert, "kiwi"), &james, &choices).unwrap_err(), Refusal::SettlesOtherwise(vec![joined]));
    }

    /// sam's devices are in doubt until their dispute is settled, but they did remove james.
    #[test]
    fn a_settlement_by_someone_it_shows_removed_isnt_believed() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let [one, other] = ["one", "other"].map(|new| recover(&keeper, &sam, "sam code", new, &["sam"]).expect("a draft"));
        let one = keep(&mut keeper, one);
        keep(&mut keeper, other);
        let mut there = copy(&keeper);
        settle(&mut there, &lab, (&james, "studio"), &sam, Some(&one));
        let remove = RosterAction::RemovePerson { person: james.clone() };
        let remove = roster_change(&keeper, &lab, &sam, "sam", remove).expect("a draft");
        keep(&mut keeper, remove);
        sync(&there, &mut keeper, &lab);
        assert_eq!(keeper.member(&lab, &james), None);
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        for keeper in [&keeper, &late] {
            let recovery = |unsettled: &Unsettled| matches!(unsettled, Unsettled::Recovery { person, .. } if *person == sam);
            assert!(keeper.unsettled(&lab).any(recovery));
        }
        settle(&mut late, &lab, (&robert, "kiwi"), &sam, Some(&one));
        sync(&late, &mut keeper, &lab);
        assert_eq!(late.people(&lab), keeper.people(&lab));
    }

    /// Once one dispute is settled, whom that recovery's devices add can settle the next.
    #[test]
    fn a_settled_recovery_can_bring_a_witness_for_the_next() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = keep(&mut keeper, real);
        keep(&mut keeper, stolen);
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real));
        let sam = person(&mut keeper, "sam");
        add_person(&mut keeper, &lab, (&robert, "laptop"), (&sam, "sam"), "sam");
        let [third, other] = ["third", "other"].map(|new| recover(&keeper, &robert, "second", new, &[new]).expect("a draft"));
        let third = keep(&mut keeper, third);
        keep(&mut keeper, other);
        settle(&mut keeper, &lab, (&sam, "sam"), &robert, Some(&third));
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        assert_eq!(fleet_labels(&late, &lab, &robert), ["third"]);
        assert_eq!(late.people(&lab), keeper.people(&lab));
    }

    /// Honest changes rest on what was left out, and so does everything after them.
    #[test]
    fn what_was_left_out_is_in_nobodys_way_later() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let [mallory, sam] = ["mallory", "sam"].map(|new| person(&mut keeper, new));
        let mut there = copy(&keeper);
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let bad = add_person(&mut there, &lab, (&robert, "phone"), (&mallory, "mallory"), "mal");
        let rename = RosterAction::RenamePerson { person: james.clone(), name: name("jim") };
        let rename = roster_change(&there, &lab, &james, "studio", rename).expect("a draft");
        keep(&mut there, rename);
        sync(&there, &mut keeper, &lab);
        settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        add_device(&mut keeper, &robert, "kiwi", "tablet");
        add_person(&mut keeper, &lab, (&robert, "tablet"), (&sam, "sam"), "sam");
        remove_device(&mut keeper, &robert, "kiwi", "tablet");
        for by in [(&robert, "kiwi"), (&james, "studio"), (&sam, "sam")] {
            let mut keeper = copy(&keeper);
            settle(&mut keeper, &lab, by, &robert, None);
            let mut late = common::keeper();
            late.receive(everything(&keeper)).expect("memory");
            if by.0 == &sam {
                // sam's word alone doesn't show a newcomer that sam is in the fleet.
                assert_eq!(late.member(&lab, &sam), None);
                assert!(late.unsettled(&lab).next().is_some());
                late = copy(&keeper);
            }
            for keeper in [&keeper, &late] {
                assert_eq!(keeper.member(&lab, &mallory), None);
                assert!(keeper.member(&lab, &sam).is_some());
                assert_eq!(keeper.unsettled(&lab).count() == 0, by.0 != &sam);
            }
            // It takes naming it, and then it stays.
            settle_keeping(&mut keeper, &lab, by, &robert, None, std::slice::from_ref(&bad));
            assert!(keeper.member(&lab, &mallory).is_some());
            settle(&mut keeper, &lab, by, &robert, None);
            assert!(keeper.member(&lab, &mallory).is_some());
        }
    }

    #[test]
    fn settling_a_dispute_keeps_what_the_right_devices_did() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let mut late = copy(&keeper);
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let work = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        let work = roster_change(&keeper, &lab, &robert, "laptop", work).expect("a draft");
        let work = keep(&mut keeper, work);
        late.receive([everything(&keeper), vec![stolen]].concat()).expect("memory");
        settle(&mut late, &lab, (&james, "studio"), &robert, Some(&real));
        assert_eq!(standing(&late, &lab, &work), Standing::Counts);
    }

    #[test]
    fn settlements_against_each_other_can_be_settled() {
        let Lab { mut keeper, robert, lab, .. } = lab();
        let first = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        keep(&mut keeper, first);
        let mut there = copy(&keeper);
        let one = settle(&mut keeper, &lab, (&robert, "laptop"), &robert, None);
        let back = recover(&there, &robert, "second", "third", &["kiwi"]).expect("a draft");
        keep(&mut there, back);
        let other = settle(&mut there, &lab, (&robert, "kiwi"), &robert, None);
        sync(&there, &mut keeper, &lab);
        assert!([one, other].iter().all(|settled| standing(&keeper, &lab, settled) != Standing::Counts));
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        // kiwi is back on the list, but nothing in the fleet shows it yet.
        assert_eq!(roster_change(&keeper, &lab, &robert, "kiwi", rename.clone()).unwrap_err(), Refusal::WouldNotCount);
        let last = settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        assert!(roster_change(&keeper, &lab, &robert, "kiwi", rename).is_ok());
        assert_eq!(standing(&keeper, &lab, &last), Standing::Counts);
        assert_eq!(keeper.unsettled(&lab).count(), 0);
        let mut late = common::keeper();
        late.receive(everything(&keeper)).expect("memory");
        assert_eq!(late.people(&lab), keeper.people(&lab));
    }

    #[test]
    fn settling_on_the_right_recovery_after_the_wrong_one() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let real = keep(&mut keeper, real);
        let mut there = copy(&keeper);
        let stolen = keep(&mut keeper, stolen);
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        let rename = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "laptop", rename));
        settle(&mut keeper, &lab, (&james, "studio"), &robert, Some(&stolen));
        let sam = person(&mut keeper, "sam");
        let by_thief = add_person(&mut keeper, &lab, (&robert, "thief"), (&sam, "sam"), "sam");
        assert_eq!(keeper.left_out(&lab, &robert), [rename.clone()].into());
        settle_keeping(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real), std::slice::from_ref(&rename));
        assert_eq!(standing(&keeper, &lab, &rename), Standing::Counts);
        assert_eq!(standing(&keeper, &lab, &by_thief), Standing::Ended, "without having to say so");
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
        sync(&keeper, &mut there, &lab);
        assert_eq!(there.people(&lab), keeper.people(&lab));
    }

    #[test]
    fn approving_a_device_again_brings_back_nothing_that_was_ended() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        let mallory = person(&mut keeper, "mallory");
        let add = || RosterAction::AddPerson { offer: person_offer(&lab, &mallory, "mal", "mallory") };
        let dated_back = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "phone", add()));
        for again in [false, true] {
            if again {
                add_device(&mut keeper, &robert, "kiwi", "phone");
            }
            assert_eq!(standing(&keeper, &lab, &dated_back), Standing::Ended);
            assert_eq!(keeper.member(&lab, &mallory), None);
            settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        }
        assert_eq!(standing(&keeper, &lab, &dated_back), Standing::Ended, "nor does settling that it is back");
        let mut forgiven = copy(&keeper);
        let change = settlement(&forgiven, &lab, (&james, "studio"), &robert, None, std::slice::from_ref(&dated_back)).expect("a draft");
        keep(&mut forgiven, change);
        assert_eq!(standing(&forgiven, &lab, &dated_back), Standing::Counts, "unless someone says so");
        let change = roster_change(&keeper, &lab, &robert, "phone", add()).expect("a draft");
        keep(&mut keeper, change);
        assert!(keeper.member(&lab, &mallory).is_some(), "it speaks again for what it does now");
    }

    #[test]
    fn a_removed_device_cant_agree_to_a_fleet_for_its_person() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let sam = person(&mut keeper, "sam");
        add_device(&mut keeper, &sam, "sam", "tablet");
        let offer = person_offer(&lab, &sam, "sam", "tablet");
        let mut heard_early = copy(&keeper);
        let add = raw_roster(&lab, &[&joined], &james, "studio", RosterAction::AddPerson { offer });
        keep(&mut heard_early, add.clone());
        remove_device(&mut keeper, &sam, "sam", "tablet");
        keep(&mut keeper, add.clone());
        assert_eq!(standing(&keeper, &lab, &add.id()), Standing::SetAside);
        assert_eq!(keeper.member(&lab, &sam), None);
        assert!(
            keeper
                .unsettled(&lab)
                .any(|had| matches!(had, Unsettled::GoneDevice { person, device, .. } if *person == sam && *device == key("tablet")))
        );
        sync(&keeper, &mut heard_early, &lab);
        assert!(heard_early.member(&lab, &sam).is_some());

        // The device that is gone can't say again that it was them.
        let heads = [sam.0.clone()].into();
        let mut insisting = copy(&keeper);
        keep(
            &mut insisting,
            raw_roster(&lab, &[&add.id()], &sam, "sam", RosterAction::RenamePerson { person: sam.clone(), name: name("s") }),
        );
        keep(&mut insisting, raw_roster(&lab, &[&add.id()], &sam, "tablet", RosterAction::Settle { person: sam.clone(), heads }));
        assert_eq!(insisting.member(&lab, &sam), None);

        // Nor does it help that the person was here before.
        let mut before = copy(&keeper);
        let earlier = add_person(&mut before, &lab, (&robert, "kiwi"), (&sam, "sam"), "sam");
        let settled = settle(&mut before, &lab, (&sam, "sam"), &sam, None);
        let remove = roster_change(&before, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: sam.clone() }).expect("a draft");
        let removed = keep(&mut before, remove);
        let offer = person_offer(&lab, &sam, "sam", "tablet");
        keep(&mut before, raw_roster(&lab, &[&removed], &james, "studio", RosterAction::AddPerson { offer }));
        assert_eq!(before.member(&lab, &sam), None, "{earlier} and {settled} were for then");

        // The person can say it was them after all, or anyone settle that it wasn't.
        let mine = settlement(&keeper, &lab, (&sam, "sam"), &sam, None, &[add.id()]).expect("a draft");
        for (settling, stays) in [(mine, true), (settlement(&keeper, &lab, (&robert, "kiwi"), &sam, None, &[]).expect("a draft"), false)] {
            for keeper in [&keeper, &heard_early] {
                let mut keeper = copy(keeper);
                keep(&mut keeper, settling.clone());
                assert_eq!(keeper.member(&lab, &sam).is_some(), stays);
                assert_eq!(keeper.unsettled(&lab).count(), 0);
            }
        }
    }

    #[test]
    fn a_later_settlement_ends_what_two_disagree_on() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &sam, "sam", "sam") };
        let add = roster_change(&keeper, &lab, &robert, "phone", add).expect("a draft");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        keep(&mut keeper, add.clone());
        let with = settlement(&keeper, &lab, (&james, "studio"), &robert, None, &[add.id()]).expect("a draft");
        let without = settlement(&keeper, &lab, (&robert, "kiwi"), &robert, None, &[]).expect("a draft");
        keep(&mut keeper, with);
        assert!(keeper.member(&lab, &sam).is_some());
        keep(&mut keeper, without);
        assert!(keeper.member(&lab, &sam).is_none(), "only what both include");
        let last = settlement(&keeper, &lab, (&james, "studio"), &robert, None, &[add.id()]).expect("a draft");
        keep(&mut keeper, last);
        assert!(keeper.member(&lab, &sam).is_some());
    }

    #[test]
    fn a_claim_to_ones_own_recovery_ends_nothing() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        let (mut there, real) = (copy(&keeper), keep(&mut keeper, real));
        keep(&mut there, stolen.clone());
        let claim = settlement(&there, &lab, (&robert, "thief"), &robert, None, &[]).expect("a draft");
        keep(&mut keeper, stolen);
        let claim = keep(&mut keeper, claim);
        settle_keeping(&mut keeper, &lab, (&james, "studio"), &robert, Some(&real), std::slice::from_ref(&claim));
        assert_eq!(standing(&keeper, &lab, &claim), Standing::Counts, "james was talked into it");
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("rob") };
        let joined = keeper.roster_changes(&lab).nth(1).expect("james was added").0.clone();
        let rename = keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "laptop", rename));
        assert_eq!(standing(&keeper, &lab, &rename), Standing::Counts);
    }

    #[test]
    fn a_fresh_laptop_can_keep_what_the_lost_devices_did() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let recovery = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        keep(&mut keeper, recovery);
        for keep_james in [false, true] {
            let mut laptop = common::keeper();
            sync(&keeper, &mut laptop, &lab);
            assert_eq!(standing(&laptop, &lab, &joined), Standing::SetAside);
            let kept = if keep_james { vec![joined.clone()] } else { vec![] };
            let change = settlement(&laptop, &lab, (&robert, "laptop"), &robert, None, &kept).expect("a draft");
            keep(&mut laptop, change);
            assert_eq!(laptop.member(&lab, &james).is_some(), keep_james);
        }
    }

    #[test]
    fn a_flood_of_changes_stops_nobody_from_ending_it() {
        let flood = |list: &PersonId, after: &ChangeId, by: &str| {
            let one = |n| {
                let at = format!("{n}");
                forged(
                    DEVICE,
                    &serde_json::json!({ "list": list, "after": [after], "by": key(by), "at": at, "action": { "type": "x" } }),
                    &[by],
                )
            };
            (0..1000).map(one).collect::<Vec<_>>()
        };
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        // By a device on the list.
        let mut flooded = copy(&keeper);
        flooded.receive(flood(&robert, &added, "phone")).expect("memory");
        assert!(recover(&flooded, &robert, "kiwi code", "second", &["laptop"]).is_ok());
        remove_device(&mut flooded, &robert, "kiwi", "phone");
        add_device(&mut flooded, &robert, "kiwi", "tablet");
        assert_eq!(labels(&flooded, &robert), ["kiwi", "tablet"]);
        // By one gone, which has also listed another that spoke.
        let mut flooded = copy(&keeper);
        remove_device(&mut flooded, &robert, "kiwi", "phone");
        flooded.receive(flood(&robert, &added, "phone")).expect("memory");
        keep(&mut flooded, raw_device(&robert, &[&added], "phone", DeviceAction::AddDevice { offer: device_offer(&robert, "friend") }));
        for by in ["phone", "friend"] {
            keep(&mut flooded, raw_roster(&lab, &[&joined], &robert, by, RosterAction::RemovePerson { person: james.clone() }));
        }
        assert_eq!(flooded.unsettled(&lab).count(), 2);
        settle(&mut flooded, &lab, (&james, "studio"), &robert, None);
        assert_eq!(flooded.unsettled(&lab).count(), 0);
        assert!(flooded.member(&lab, &james).is_some());
        // By a member, of the roster.
        let mut flooded = keeper;
        let one = |n| {
            let action = RosterAction::RenamePerson { person: james.clone(), name: name(&format!("j{n}")) };
            raw_roster(&lab, &[&joined], &james, "studio", action)
        };
        flooded.receive((0..1000).map(one).collect()).expect("memory");
        let remove = roster_change(&flooded, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: james.clone() }).expect("a draft");
        keep(&mut flooded, remove);
        assert_eq!(flooded.member(&lab, &james), None);
    }

    #[test]
    fn a_flood_makes_no_settlement_end_what_it_shouldnt() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let sam = person(&mut keeper, "sam");
        let rename = |by: &PersonId, device: &str, n| {
            let action = RosterAction::RenamePerson { person: james.clone(), name: name(&format!("j{n}")) };
            raw_roster(&lab, &[&joined], by, device, action)
        };
        keeper.receive((0..1000).map(|n| rename(&james, "studio", n)).collect()).expect("memory");
        add_person(&mut keeper, &lab, (&robert, "phone"), (&sam, "sam"), "sam");
        let mut there = muster::Keeper::open(keeper.store().clone()).expect("what it kept");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&robert, "kiwi"), &robert, None);
        assert!(keeper.member(&lab, &sam).is_some());

        // By the device itself, before anyone knew: it is too much to keep, so it has to be ended.
        let flood: Vec<_> = (0..300).map(|n| rename(&robert, "phone", n)).collect();
        there.receive(flood.clone()).expect("memory");
        remove_device(&mut there, &robert, "kiwi", "phone");
        assert_eq!(settlement(&there, &lab, (&robert, "kiwi"), &robert, None, &[]).unwrap_err(), Refusal::TooMuchToFollow);
        let choices = Choices { end: flood.iter().map(Signed::id).collect(), ..Choices::default() };
        let end = choose(&there, &lab, (&robert, "kiwi"), &robert, &choices).expect("a draft");
        keep(&mut there, end);
        assert!(there.member(&lab, &sam).is_some());
        assert_eq!(there.unsettled(&lab).count(), 0);
    }

    #[test]
    fn many_devices_are_settled_a_part_at_a_time() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        let rename = || RosterAction::RenamePerson { person: james.clone(), name: name("x") };
        let friends = (0..600).map(|n| format!("f{n}")).flat_map(|friend| {
            let add = DeviceAction::AddDevice { offer: device_offer(&robert, &friend) };
            [raw_device(&robert, &[&added], "phone", add), raw_roster(&lab, &[&joined], &robert, &friend, rename())]
        });
        keeper.receive(friends.collect()).expect("memory");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "phone", RosterAction::RemovePerson { person: james.clone() }));
        let ends = keeper
            .roster_changes(&lab)
            .filter(|(_, change, _)| change.action == rename())
            .map(|(id, ..)| id.clone())
            .collect::<BTreeSet<_>>();
        let choices = Choices { end: ends.clone(), ..Choices::default() };
        // Whom the phone approved before it went is still listed, and speaks for robert.
        assert!(matches!(choose(&keeper, &lab, (&robert, "kiwi"), &robert, &choices), Err(Refusal::SettlesOtherwise(_))));
        let change = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        keep(&mut keeper, change);
        let mut settlements = 0;
        while keeper.unsettled(&lab).next().is_some() {
            let change = choose(&keeper, &lab, (&robert, "laptop"), &robert, &choices).expect("a draft");
            keep(&mut keeper, change);
            settlements += 1;
            assert!(settlements <= 2, "each gets further");
        }
        assert_eq!(settlements, 2);
        assert!(ends.iter().all(|end| standing(&keeper, &lab, end) == Standing::Ended));
        assert_eq!(keeper.unsettled(&lab).count(), 0);
        assert!(keeper.member(&lab, &james).is_some());
    }

    #[test]
    fn an_approval_that_couldnt_count_isnt_drafted() {
        let mut keeper = keeper();
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "tablet");
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        let remove = |n| {
            let action = serde_json::json!({ "type": "remove-device", "device": key("tablet") });
            let change =
                serde_json::json!({ "list": robert, "after": [added], "by": key("phone"), "at": format!("{n}"), "action": action });
            forged(DEVICE, &change, &["phone"])
        };
        keeper.receive((0..300).map(remove).collect()).expect("memory");
        let add = |new| DeviceAction::AddDevice { offer: device_offer(&robert, new) };
        assert_eq!(device_change(&keeper, &robert, &secret("kiwi"), add("tablet")).unwrap_err(), Refusal::TooMuchToFollow);
        assert!(device_change(&keeper, &robert, &secret("kiwi"), add("other")).is_ok());
        assert!(recover(&keeper, &robert, "kiwi code", "second", &["tablet"]).is_ok());
    }

    /// The second of two recoveries mustn't displace the first because of a restart between them.
    #[test]
    fn first_is_still_first_after_a_restart() {
        let Lab { mut keeper, robert, lab, .. } = lab();
        let real = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let stolen = recover(&keeper, &robert, "kiwi code", "stolen", &["thief"]).expect("a draft");
        keep(&mut keeper, real);
        let mut keeper = muster::Keeper::open(keeper.into_store()).expect("what it kept");
        keep(&mut keeper, stolen);
        assert_eq!(fleet_labels(&keeper, &lab, &robert), ["laptop"]);
    }

    #[test]
    fn one_name_for_two_people_finds_neither_until_one_is_renamed() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let (sam, other_sam) = (person(&mut keeper, "sam one"), person(&mut keeper, "sam two"));
        let mut there = copy(&keeper);
        add_person(&mut keeper, &lab, (&robert, "kiwi"), (&sam, "sam one"), "sam");
        add_person(&mut there, &lab, (&james, "studio"), (&other_sam, "sam two"), "sam");
        sync(&there, &mut keeper, &lab);
        assert_eq!(keeper.named(&lab, &name("sam")), None);
        assert!(keeper.member(&lab, &sam).is_some_and(|member| member.name_shared));
        assert_eq!(who(&keeper, &lab, "sam two"), is(&other_sam, "sam two", Some("sam")));
        let rename = RosterAction::RenamePerson { person: other_sam.clone(), name: name("samuel") };
        let change = roster_change(&keeper, &lab, &robert, "kiwi", rename).expect("a draft");
        keep(&mut keeper, change);
        assert_eq!(keeper.named(&lab, &name("sam")), Some(&sam));
        assert_eq!(keeper.named(&lab, &name("samuel")), Some(&other_sam));
    }
}

/// The table of `DESIGN.md` for changes made without knowing of each other.
mod at_once {
    use super::*;

    /// Both keepers with both changes, each its own first.
    fn swapped(keeper: Memory, here: Signed, there: Signed, fleet: &FleetId) -> [Memory; 2] {
        let mut two = [copy(&keeper), keeper];
        for (keeper, changes) in two.iter_mut().zip([[&here, &there], [&there, &here]]) {
            for change in changes {
                keep(keeper, change.clone());
            }
        }
        assert_eq!(two[0].people(fleet), two[1].people(fleet));
        two
    }

    #[test]
    fn two_devices_that_remove_each_other_are_both_out() {
        let Lab { mut keeper, robert, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let remove =
            |by, old| device_change(&keeper, &robert, &secret(by), DeviceAction::RemoveDevice { device: key(old) }).expect("a draft");
        let (here, there) = (remove("kiwi", "phone"), remove("phone", "kiwi"));
        for keeper in swapped(keeper, here, there, &lab) {
            assert_eq!(labels(&keeper, &robert), [""; 0]);
            assert!(recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).is_ok(), "the code puts them back");
        }
    }

    /// The newest approval holds, or the lowest id of the newest, in whatever order they come.
    #[test]
    fn of_three_approvals_every_keeper_takes_the_same() {
        let mut keeper = keeper();
        let robert = person(&mut keeper, "kiwi");
        let approve = |seen: &str, after: &[&ChangeId]| {
            let offer = Device { seen_as: vec![key(seen)], ..device("phone") };
            let offer = forged(OFFER, &Offer { to: robert.0.clone(), nonce: nonce(), offer }, &["phone", seen]);
            raw_device(&robert, after, "kiwi", DeviceAction::AddDevice { offer })
        };
        // Only this order of ids can go wrong.
        let (x, y, z) = loop {
            let (x, z) = (approve("x", &[&robert.0]), approve("z", &[&robert.0]));
            let y = approve("y", &[&x.id()]);
            if x.id() < z.id() && z.id() < y.id() {
                break (x, y, z);
            }
        };
        for order in [[&x, &y, &z], [&x, &z, &y], [&z, &x, &y]] {
            let mut keeper = copy(&keeper);
            for change in order {
                keep(&mut keeper, change.clone());
            }
            assert_eq!(keeper.devices(&robert).expect("held")[&key("phone")].seen_as, [key("z")]);
        }
    }

    #[test]
    fn two_people_who_remove_each_other_are_both_out() {
        let Lab { keeper, robert, james, lab, .. } = lab();
        let remove = |by: &PersonId, device, old: &PersonId| {
            roster_change(&keeper, &lab, by, device, RosterAction::RemovePerson { person: old.clone() }).expect("a draft")
        };
        let (here, there) = (remove(&robert, "kiwi", &james), remove(&james, "studio", &robert));
        for keeper in swapped(keeper, here, there, &lab) {
            assert_eq!(keeper.people(&lab).expect("held").len(), 0);
        }
    }

    #[test]
    fn a_removal_beats_what_the_removed_added_and_a_second_approval() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let remove =
            device_change(&keeper, &robert, &secret("kiwi"), DeviceAction::RemoveDevice { device: key("phone") }).expect("a draft");
        for (by, new) in [("phone", "tablet"), ("kiwi", "phone")] {
            let add = DeviceAction::AddDevice { offer: device_offer(&robert, new) };
            let add = device_change(&keeper, &robert, &secret(by), add).expect("a draft");
            for keeper in swapped(copy(&keeper), remove.clone(), add.clone(), &lab) {
                assert_eq!(labels(&keeper, &robert), ["kiwi"]);
            }
        }
        let sam = person(&mut keeper, "sam");
        let remove = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: james.clone() }).expect("a draft");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &sam, "sam", "sam") };
        let add = roster_change(&keeper, &lab, &james, "studio", add).expect("a draft");
        for keeper in swapped(keeper, remove, add.clone(), &lab) {
            assert_eq!(keeper.people(&lab).expect("held").keys().collect::<Vec<_>>(), [&robert]);
            assert_eq!(standing(&keeper, &lab, &add.id()), Standing::Ended);
        }
    }

    #[test]
    fn a_person_added_again_has_no_name_from_before() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let mut there = copy(&keeper);
        let remove = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: james.clone() }).expect("a draft");
        keep(&mut keeper, remove);
        let again = add_person(&mut keeper, &lab, (&robert, "kiwi"), (&james, "studio"), "jim");
        let rename = (0..).map(|n| {
            let rename = RosterAction::RenamePerson { person: james.clone(), name: name(&format!("j{n}")) };
            roster_change(&there, &lab, &robert, "kiwi", rename).expect("a draft")
        });
        let rename = rename.into_iter().find(|rename| rename.id() < again).expect("one that would win");
        keep(&mut there, rename);
        sync(&there, &mut keeper, &lab);
        assert_eq!(keeper.member(&lab, &james).expect("a member").name, name("jim"));
    }

    /// phone is removed, and approved again only by a device that was itself out.
    #[test]
    fn a_device_speaks_only_since_an_approval_that_counts() {
        let mut keeper = keeper();
        let robert = person(&mut keeper, "kiwi");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        add_device(&mut keeper, &robert, "kiwi", "tablet");
        let removed = remove_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "tablet");
        let add =
            |after: &ChangeId, by, new| raw_device(&robert, &[after], by, DeviceAction::AddDevice { offer: device_offer(&robert, new) });
        let approved = keep(&mut keeper, add(&removed, "tablet", "phone"));
        keep(&mut keeper, add(&approved, "phone", "thief"));
        assert_eq!(labels(&keeper, &robert), ["kiwi"]);
    }

    #[test]
    fn a_recovery_beats_every_device() {
        let Lab { mut keeper, robert, lab, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let recover = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let add = DeviceAction::AddDevice { offer: device_offer(&robert, "thief") };
        let add = device_change(&keeper, &robert, &secret("phone"), add).expect("a draft");
        for keeper in swapped(keeper, recover, add, &lab) {
            assert_eq!(labels(&keeper, &robert), ["laptop"]);
        }
    }

    #[test]
    fn two_additions_both_count_and_of_two_renames_the_lower_id() {
        let Lab { keeper, robert, james, lab, .. } = lab();
        let add = |new| {
            let add = DeviceAction::AddDevice { offer: device_offer(&robert, new) };
            device_change(&keeper, &robert, &secret("kiwi"), add).expect("a draft")
        };
        for keeper in swapped(copy(&keeper), add("phone"), add("tablet"), &lab) {
            assert_eq!(labels(&keeper, &robert), ["kiwi", "phone", "tablet"]);
        }
        let rename = |by: &PersonId, device, called| {
            let rename = RosterAction::RenamePerson { person: james.clone(), name: name(called) };
            roster_change(&keeper, &lab, by, device, rename).expect("a draft")
        };
        let (here, there) = (rename(&robert, "kiwi", "jim"), rename(&james, "studio", "jimmy"));
        let wins = if here.id() < there.id() { "jim" } else { "jimmy" };
        for keeper in swapped(copy(&keeper), here, there, &lab) {
            assert_eq!(keeper.member(&lab, &james).expect("a member").name, name(wins));
        }
    }

    #[test]
    fn one_agents_offer_approved_twice_is_one_agent() {
        let Lab { keeper, robert, james, lab, .. } = lab();
        let offer = worker_offer(&lab, agent("governor", project("flotilla")));
        let add = |by, device| roster_change(&keeper, &lab, by, device, RosterAction::AddWorker { offer: offer.clone() }).expect("a draft");
        let (here, there) = (add(&robert, "kiwi"), add(&james, "studio"));
        let (low, high) = (here.id().min(there.id()), here.id().max(there.id()));
        for mut keeper in swapped(copy(&keeper), here, there, &lab) {
            assert_eq!(keeper.workers(&lab).map(|entry| &entry.id).collect::<Vec<_>>(), [&low]);
            // Whoever saw only the other one can end it too.
            let end = raw_roster(&lab, &[&high], &robert, "kiwi", RosterAction::RemoveWorker { worker: high.clone() });
            keep(&mut keeper, end);
            assert_eq!(keeper.workers(&lab).count(), 0);
        }
    }

    #[test]
    fn a_change_too_late_or_dated_back_is_set_aside_until_settled() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let sam = person(&mut keeper, "sam");
        let add = RosterAction::AddPerson { offer: person_offer(&lab, &sam, "sam", "sam") };
        let late = roster_change(&keeper, &lab, &robert, "phone", add).expect("a draft");
        let mut there = copy(&keeper);
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        // One heard of the change before the removal, one after.
        keep(&mut there, late.clone());
        keep(&mut keeper, late.clone());
        assert_eq!(standing(&keeper, &lab, &late.id()), Standing::SetAside);
        sync(&keeper, &mut there, &lab);
        assert_eq!(standing(&there, &lab, &late.id()), Standing::Counts);
        assert_ne!(keeper.people(&lab), there.people(&lab));
        assert!(keeper.unsettled(&lab).next().is_some() && there.unsettled(&lab).next().is_some());

        // A settlement by whoever leaves it out ends it everywhere; one that follows it keeps it.
        let mut kept = [copy(&keeper), copy(&there)];
        for (settler, keeps) in [(keeper, false), (there, true)] {
            let mut settler = settler;
            settle(&mut settler, &lab, (&james, "studio"), &robert, None);
            for other in &mut kept {
                let mut other = copy(other);
                sync(&settler, &mut other, &lab);
                assert_eq!(other.people(&lab), settler.people(&lab));
                assert_eq!(other.member(&lab, &sam).is_some(), keeps);
                assert_eq!(standing(&other, &lab, &joined), Standing::Counts);
            }
        }
    }
}

/// The table of `DESIGN.md` for what is replayed, moved, altered or old.
mod refused {
    use super::*;

    #[test]
    fn a_change_the_keeper_has_does_nothing() {
        let Lab { mut keeper, lab, .. } = lab();
        let before = (keeper.people(&lab).cloned(), everything(&keeper));
        for receipt in keeper.receive(before.1.clone()).expect("memory") {
            assert_eq!(receipt.outcome, Outcome::HadIt);
        }
        assert_eq!((keeper.people(&lab).cloned(), everything(&keeper)), before);
    }

    #[test]
    fn an_old_copy_undoes_nothing() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let old = copy(&keeper);
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "phone", "kiwi");
        let change = roster_change(&keeper, &lab, &robert, "phone", RosterAction::RemovePerson { person: james.clone() }).expect("a draft");
        keep(&mut keeper, change);
        keeper.receive(everything(&old)).expect("memory");
        assert_eq!(labels(&keeper, &robert), ["phone"]);
        assert_eq!(keeper.member(&lab, &james), None);
    }

    #[test]
    fn one_altered_byte_anywhere_spoils_a_change() {
        let Lab { mut keeper, robert, .. } = lab();
        let add = DeviceAction::AddDevice { offer: device_offer(&robert, "phone") };
        let good = device_change(&keeper, &robert, &secret("kiwi"), add).expect("a draft");
        for at in 0..good.payload.0.len() {
            let mut bad = good.clone();
            bad.payload.0[at] ^= 1;
            assert_eq!(refusal(&mut keeper, bad), Refusal::BadSignature(key("kiwi")), "payload byte {at}");
        }
        for at in 0..64 {
            let mut bad = good.clone();
            bad.signatures[0].sig.0[at] ^= 1;
            assert_eq!(refusal(&mut keeper, bad), Refusal::BadSignature(key("kiwi")), "signature byte {at}");
        }
        // Another type is another message, so the signature is not of it.
        let retyped = Signed { payload_type: ROSTER.into(), ..good.clone() };
        assert_eq!(refusal(&mut keeper, retyped), Refusal::BadSignature(key("kiwi")));
        keep(&mut keeper, good);
    }

    #[test]
    fn an_envelope_carries_the_signatures_it_needs_and_no_others() {
        let Lab { mut keeper, robert, .. } = lab();
        let good = device_change(&keeper, &robert, &secret("kiwi"), DeviceAction::AddDevice { offer: device_offer(&robert, "phone") });
        let good = good.expect("a draft");
        let with = |by: &[&str]| signed(DEVICE, good.payload.0.clone(), by);
        assert_eq!(with(&["kiwi"]), good);
        assert_eq!(refusal(&mut keeper, with(&[])), Refusal::NotSignedBy(key("kiwi")));
        assert_eq!(refusal(&mut keeper, with(&["studio"])), Refusal::NotSignedBy(key("kiwi")), "someone else");
        assert_eq!(refusal(&mut keeper, with(&["kiwi", "studio"])), Refusal::ExtraSignature(key("studio")));
        assert_eq!(refusal(&mut keeper, with(&["kiwi", "kiwi"])), Refusal::ExtraSignature(key("kiwi")));

        // A listed machine that didn't agree to it.
        let phone = Device { seen_as: vec![key("studio")], ..device("phone") };
        let offer = |by: &[&str]| forged(OFFER, &Offer { to: robert.0.clone(), nonce: nonce(), offer: phone.clone() }, by);
        let add = |offer| raw_device(&robert, &[&robert.0], "kiwi", DeviceAction::AddDevice { offer });
        assert_eq!(refusal(&mut keeper, add(offer(&["phone"]))), Refusal::NotSignedBy(key("studio")));
        assert_eq!(refusal(&mut keeper, add(offer(&["studio"]))), Refusal::NotSignedBy(key("phone")));
        keep(&mut keeper, add(offer(&["phone", "studio"])));
    }

    #[test]
    fn an_offer_is_no_change_and_a_change_no_offer() {
        let Lab { mut keeper, robert, .. } = lab();
        let offer = device_offer(&robert, "phone");
        assert_eq!(refusal(&mut keeper, offer), Refusal::PayloadType(OFFER.into()));
        let change = everything(&keeper).remove(0);
        assert_eq!(OfferedThing::read(&change).unwrap_err(), Refusal::PayloadType(DEVICE.into()));
        let add = raw_device(&robert, &[&robert.0], "kiwi", DeviceAction::AddDevice { offer: change });
        assert_eq!(refusal(&mut keeper, add), Refusal::PayloadType(DEVICE.into()));
        assert_eq!(
            refusal(&mut keeper, signed("application/json", b"{}".to_vec(), &["kiwi"])),
            Refusal::PayloadType("application/json".into())
        );
    }

    #[test]
    fn a_change_or_offer_for_one_is_no_good_to_another() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        // Whose list it is for is signed, so the most a mover can do is sign it again as themself.
        let add = |offer| raw_device(&james, &[&james.0], "studio", DeviceAction::AddDevice { offer });
        assert_eq!(refusal(&mut keeper, add(device_offer(&robert, "phone"))), Refusal::OfferedElsewhere(robert.0.clone()));
        let other = fleet(&mut keeper, "other", &james, "james", "studio");
        let person = raw_roster(
            &other,
            &[&other.0],
            &james,
            "studio",
            RosterAction::AddPerson { offer: person_offer(&lab, &robert, "rob", "kiwi") },
        );
        assert_eq!(refusal(&mut keeper, person), Refusal::OfferedElsewhere(lab.0.clone()));
        let worker = worker_offer(&other, agent("governor", project("flotilla")));
        let worker = raw_roster(&lab, &[&joined], &robert, "kiwi", RosterAction::AddWorker { offer: worker });
        assert_eq!(refusal(&mut keeper, worker), Refusal::OfferedElsewhere(other.0));
        // A change that follows another list's changes waits for ever, as those never join this one.
        let moved = raw_device(&james, &[&robert.0], "studio", DeviceAction::AddDevice { offer: device_offer(&james, "phone") });
        assert_eq!(outcome(&mut keeper, moved), Outcome::Waiting(WaitingFor::Changes([robert.0].into())));
    }

    #[test]
    fn an_offer_works_once() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let offer = device_offer(&robert, "phone");
        let add = DeviceAction::AddDevice { offer: offer.clone() };
        let change = device_change(&keeper, &robert, &secret("kiwi"), add.clone()).expect("a draft");
        keep(&mut keeper, change);
        let removed = remove_device(&mut keeper, &robert, "kiwi", "phone");
        let again = raw_device(&robert, &[&removed], "kiwi", add);
        assert_eq!(refusal(&mut keeper, again), Refusal::OfferUsed(offer.id()));

        let offer = worker_offer(&lab, agent("governor", project("flotilla")));
        let add = RosterAction::AddWorker { offer: offer.clone() };
        let change = roster_change(&keeper, &lab, &james, "studio", add.clone()).expect("a draft");
        let worker = keep(&mut keeper, change);
        let change = roster_change(&keeper, &lab, &james, "studio", RosterAction::RemoveWorker { worker }).expect("a draft");
        keep(&mut keeper, change);
        assert_eq!(roster_change(&keeper, &lab, &james, "studio", add).unwrap_err(), Refusal::OfferUsed(offer.id()));
    }

    #[test]
    fn a_removed_person_or_device_can_add_nothing_dated_back_or_not() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let sam = person(&mut keeper, "sam");
        let add = || RosterAction::AddPerson { offer: person_offer(&lab, &sam, "sam", "sam") };
        let change = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: james.clone() }).expect("a draft");
        let removed = keep(&mut keeper, change);
        for after in [&joined, &removed] {
            let change = raw_roster(&lab, &[after], &james, "studio", add());
            let id = keep(&mut keeper, change);
            assert_eq!(standing(&keeper, &lab, &id), Standing::Ended);
            assert_eq!(keeper.member(&lab, &sam), None);
        }
        // A removal by someone who may not have heard still counts, and by someone who had doesn't.
        let change = raw_roster(&lab, &[&removed], &james, "studio", RosterAction::RemovePerson { person: robert.clone() });
        let id = keep(&mut keeper, change);
        assert_eq!(standing(&keeper, &lab, &id), Standing::Ended);
        assert!(keeper.member(&lab, &robert).is_some());
        let change = raw_roster(&lab, &[&joined], &james, "studio", RosterAction::RemovePerson { person: robert.clone() });
        keep(&mut keeper, change);
        assert_eq!(keeper.people(&lab).expect("held").len(), 0);

        add_device(&mut keeper, &robert, "kiwi", "phone");
        let removed = remove_device(&mut keeper, &robert, "kiwi", "phone");
        let add = DeviceAction::AddDevice { offer: device_offer(&robert, "thief") };
        assert_eq!(refusal(&mut keeper, raw_device(&robert, &[&removed], "phone", add)), Refusal::NotOnTheList(key("phone")));
    }

    #[test]
    fn a_change_waits_for_what_it_follows_and_whoever_made_it() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let added = add_device(&mut keeper, &robert, "kiwi", "phone");
        settle(&mut keeper, &lab, (&james, "studio"), &robert, None);
        let changes = everything(&keeper);
        let by_id = |id: &ChangeId| changes.iter().find(|change| change.id() == *id).expect("held").clone();
        let settlement = changes.last().expect("one").clone();
        let mut late = common::keeper();
        assert_eq!(outcome(&mut late, by_id(&lab.0)), Outcome::Waiting(WaitingFor::Device(robert.clone(), key("kiwi"))));
        assert_eq!(
            outcome(&mut late, by_id(&lab.0)),
            Outcome::Waiting(WaitingFor::Device(robert.clone(), key("kiwi"))),
            "each time it is sent"
        );
        assert_eq!(outcome(&mut late, by_id(&joined)), Outcome::Waiting(WaitingFor::Changes([lab.0.clone()].into())));
        let receipts = late.receive(vec![by_id(&robert.0)]).expect("memory");
        assert_eq!(receipts.len(), 2, "the fleet goes in with its first person, and what follows still waits");
        assert!(receipts.iter().all(|receipt| receipt.outcome == Outcome::Kept), "{receipts:?}");
        keep(&mut late, by_id(&james.0));
        assert_eq!(outcome(&mut late, settlement.clone()), Outcome::Waiting(WaitingFor::Changes([added.clone()].into())));
        let receipts = late.receive(vec![by_id(&added)]).expect("memory");
        assert_eq!(receipts.len(), 2, "the settlement goes in with it: {receipts:?}");
        assert_eq!(late.people(&lab), keeper.people(&lab));
    }

    #[test]
    fn a_kind_of_change_from_later_is_kept_passed_on_and_not_counted() {
        #[derive(serde::Serialize)]
        struct Later<'a> {
            roster: &'a FleetId,
            after: [&'a ChangeId; 1],
            by: Author,
            at: &'a str,
            action: serde_json::Value,
        }
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let action = serde_json::json!({ "type": "allow", "person": james, "what": ["deploy"] });
        let later = Later { roster: &lab, after: [&joined], by: author(&robert, "kiwi"), at: AT, action };
        let later = forged(ROSTER, &later, &["kiwi"]);
        let before = keeper.people(&lab).cloned();
        keep(&mut keeper, later.clone());
        assert_eq!(keeper.people(&lab).cloned(), before);
        assert_eq!(standing(&keeper, &lab, &later.id()), Standing::NotUnderstood);
        assert!(keeper.roster_changes(&lab).any(|(id, change, _)| *id == later.id() && change.action == RosterAction::Unknown));
        let mut peer = common::keeper();
        sync(&keeper, &mut peer, &lab);
        assert!(everything(&peer).contains(&later), "byte for byte");
        // What follows it is judged as ever.
        let rename = RosterAction::RenamePerson { person: james, name: name("jim") };
        let change = roster_change(&keeper, &lab, &robert, "kiwi", rename).expect("a draft");
        assert!(from_slice::<RosterChange>(&change.payload.0, &DEFAULT_LIMITS).expect("cbor").after.contains(&later.id()));
        keep(&mut keeper, change);
    }

    #[test]
    fn a_device_list_change_that_breaks_a_rule() {
        let mut keeper = keeper();
        let robert = person(&mut keeper, "kiwi");
        let first = &robert.0;
        let mut why = |change| refusal(&mut keeper, change);
        let add = |offer| DeviceAction::AddDevice { offer };
        let remove = |device: &str| DeviceAction::RemoveDevice { device: key(device) };
        assert_eq!(
            why(raw_device(&robert, &[first], "stranger", add(device_offer(&robert, "phone")))),
            Refusal::NotOnTheList(key("stranger"))
        );
        assert_eq!(why(raw_device(&robert, &[first], "kiwi", remove("kiwi"))), Refusal::RemovesItself);
        assert_eq!(why(raw_device(&robert, &[first], "kiwi", remove("phone"))), Refusal::NotThere);
        assert_eq!(why(raw_device(&robert, &[], "kiwi", remove("phone"))), Refusal::MisplacedBeginning);
        let begin = DeviceAction::Begin { device: device("phone"), code: key("code") };
        assert_eq!(why(raw_device(&robert, &[first], "phone", begin)), Refusal::MisplacedBeginning);

        let first_change = |by: &str, device: Device, code: Key, at: &str| {
            let action = DeviceAction::Begin { device, code };
            forged(DEVICE, &DeviceChange { list: None, after: BTreeSet::new(), by: key(by), at: at.into(), action }, &[by])
        };
        assert_eq!(why(first_change("kiwi", device("phone"), key("code"), AT)), Refusal::BeganByAnother);
        assert_eq!(why(first_change("kiwi", device("kiwi"), key("kiwi"), AT)), Refusal::RepeatedKey(key("kiwi")));
        for at in ["", "a time\n", &"9".repeat(41)] {
            assert_eq!(why(first_change("kiwi", device("kiwi"), key("code"), at)), Refusal::BadTime);
        }
        for label in ["", "  ", "two\nlines", "right to\u{202e}left", "nothing\u{200b}here", &"x".repeat(65)] {
            let device = Device { label: label.into(), ..device("kiwi") };
            assert_eq!(why(first_change("kiwi", device, key("code"), AT)), Refusal::BadLabel, "{label:?}");
        }
        let twice = Device { seen_as: vec![key("kiwi")], ..device("kiwi") };
        assert_eq!(why(first_change("kiwi", twice, key("code"), AT)), Refusal::RepeatedKey(key("kiwi")));
        let elsewhere: Key = "p256:02ab".parse().expect("a key");
        assert_eq!(why(first_change("kiwi", device("kiwi"), elsewhere.clone(), AT)), Refusal::UnknownAlgorithm(elsewhere));
        let weak: Key = format!("ed25519:01{}", "00".repeat(31)).parse().expect("a key");
        assert_eq!(why(first_change("kiwi", device("kiwi"), weak.clone(), AT)), Refusal::BadKey(weak));

        let offer = Offer { to: first.clone(), nonce: "x".repeat(32), offer: device("phone") };
        assert_eq!(why(raw_device(&robert, &[first], "kiwi", add(forged(OFFER, &offer, &["phone"])))), Refusal::BadNonce);
        // Said another way, or with a field left out, it is not the same bytes everywhere.
        let odd = |odd: serde_json::Value| signed(DEVICE, to_vec(&odd, &DEFAULT_LIMITS).expect("cbor"), &["kiwi"]);
        let begin = |device| serde_json::json!({ "after": [], "by": key("kiwi"), "at": AT, "action": { "type": "begin", "device": device, "code": key("code") } });
        let plain = serde_json::json!({ "label": "kiwi", "key": key("kiwi") });
        assert_eq!(why(odd(begin(plain.clone()))), Refusal::OddlyEncoded, "no list, not even null");
        let mut good = begin(plain);
        good["list"] = serde_json::Value::Null;
        for device in
            [serde_json::json!(["kiwi", key("kiwi"), []]), serde_json::json!({ "label": "kiwi", "key": key("kiwi"), "seen_as": [] })]
        {
            let mut bad = good.clone();
            bad["action"]["device"] = device;
            assert_eq!(why(odd(bad)), Refusal::OddlyEncoded);
        }
        let mut long = to_vec(&good, &DEFAULT_LIMITS).expect("cbor");
        let at = long.windows(3).position(|bytes| bytes == b"bat").expect("the field");
        long.splice(at..=at, [0x78, 2]);
        assert_eq!(why(signed(DEVICE, long, &["kiwi"])), Refusal::OddlyEncoded, "a length written long");
        // However near the limit it is.
        let mut seen: Vec<_> = (0..950).map(|n| format!("k{n}")).collect();
        let kiwi = loop {
            let device = serde_json::json!({ "label": "kiwi", "key": key("kiwi"), "seen_as": seen.iter().map(|seen| key(seen)).collect::<Vec<_>>() });
            let mut whole = begin(device.clone());
            let bare = to_vec(&whole, &DEFAULT_LIMITS).expect("cbor").len();
            whole["list"] = serde_json::Value::Null;
            if bare <= 64 * 1024 {
                break (begin(device), 64 * 1024 - bare);
            }
            seen.pop();
        };
        let (mut near, room) = kiwi;
        near["action"]["device"]["label"] = "x".repeat(3 + room.min(60)).into();
        let by: Vec<_> = ["kiwi"].into_iter().chain(seen.iter().map(String::as_str)).collect();
        let near = to_vec(&near, &DEFAULT_LIMITS).expect("cbor");
        assert!(near.len() > 64 * 1024 - 5 && near.len() <= 64 * 1024, "{}", near.len());
        assert_eq!(why(signed(DEVICE, near, &by)), Refusal::OddlyEncoded);
        for unreadable in [b"\xff".to_vec(), vec![], to_vec(&"text", &DEFAULT_LIMITS).expect("cbor")] {
            assert!(matches!(why(signed(DEVICE, unreadable, &["kiwi"])), Refusal::Unreadable(_)));
        }
    }

    #[test]
    fn a_recovery_that_breaks_a_rule() {
        let mut keeper = keeper();
        let robert = person(&mut keeper, "kiwi");
        let used = recover(&keeper, &robert, "kiwi code", "second", &["laptop"]).expect("a draft");
        let rival = recover(&keeper, &robert, "kiwi code", "other", &["tablet"]).expect("a draft");
        let (used, rival) = (keep(&mut keeper, used), keep(&mut keeper, rival));
        let raw = |after: &[&ChangeId], by: &str, new: &Key, devices: &[&str]| {
            let devices = devices.iter().map(|device| device_offer(&robert, device)).collect();
            let action = DeviceAction::Recover { devices, code: new.clone() };
            let after = after.iter().map(|id| (*id).clone()).collect();
            let change = DeviceChange { list: Some(robert.clone()), after, by: code(by).key(), at: AT.into(), action };
            let envelope = signed(DEVICE, to_vec(&change, &DEFAULT_LIMITS).expect("cbor"), &[]);
            let draft =
                [format!("DSSEv1 {} {DEVICE} {} ", DEVICE.len(), envelope.payload.0.len()).as_bytes(), &envelope.payload.0].concat();
            Signed { signatures: vec![sign_as_code(by, &draft)], ..envelope }
        };
        let new = code("new").key();
        let mut why = |change| refusal(&mut keeper, change);
        assert_eq!(why(raw(&[&robert.0], "made up", &new, &["x"])), Refusal::NotTheCode(code("made up").key()));
        assert_eq!(why(raw(&[&used], "kiwi code", &new, &["x"])), Refusal::CodeUsed(code("kiwi code").key()));
        for old in [code("kiwi code").key(), key("kiwi"), code("second").key(), key("x")] {
            assert_eq!(why(raw(&[&used], "second", &old, &["x"])), Refusal::CodeNotNew(old));
        }
        assert_eq!(why(raw(&[&used], "second", &new, &["x", "x"])), Refusal::RepeatedKey(key("x")));
        assert_eq!(why(raw(&[&used, &rival], "second", &new, &["x"])), Refusal::FollowsRivals);
        let add = DeviceAction::AddDevice { offer: device_offer(&robert, "x") };
        assert_eq!(why(raw_device(&robert, &[&used, &rival], "laptop", add)), Refusal::FollowsRivals);
    }

    fn sign_as_code(name: &str, message: &[u8]) -> Signature {
        use ed25519_dalek::{Signer, SigningKey};
        // The seed a code gives, by the published recipe rather than the library's own.
        let mut seed = [0; 32];
        hkdf::Hkdf::<sha2::Sha256>::new(None, &common::seed::<16>(name)).expand(b"muster recovery code v1", &mut seed).expect("32 bytes");
        Signature { key: code(name).key(), sig: Bytes(SigningKey::from_bytes(&seed).sign(message).to_vec()) }
    }

    #[test]
    fn a_roster_change_that_breaks_a_rule() {
        let Lab { mut keeper, robert, james, lab, joined } = lab();
        let sam = person(&mut keeper, "sam");
        let mut why = |change| refusal(&mut keeper, change);
        let by_robert = |action| raw_roster(&lab, &[&joined], &robert, "kiwi", action);
        let worker = |worker| RosterAction::AddWorker { offer: worker_offer(&lab, worker) };
        let forged_worker = |worker, by: &[&str]| {
            by_robert(RosterAction::AddWorker { offer: forged(OFFER, &Offer { to: lab.0.clone(), nonce: nonce(), offer: worker }, by) })
        };
        let not_in = raw_roster(&lab, &[&joined], &sam, "sam", RosterAction::RemovePerson { person: robert.clone() });
        assert_eq!(why(not_in), Refusal::NotInTheFleet(sam.clone()));
        assert_eq!(why(by_robert(RosterAction::RemovePerson { person: sam.clone() })), Refusal::NotThere);
        assert_eq!(why(by_robert(RosterAction::RenamePerson { person: sam.clone(), name: name("sam") })), Refusal::NotThere);
        assert_eq!(why(by_robert(RosterAction::RemoveWorker { worker: joined.clone() })), Refusal::NotThere);
        assert_eq!(why(by_robert(worker(agent("helper", james.address())))), Refusal::OnlyTheyCanAdd(james.clone()));
        let odd = rigging_address::Address::root(rigging_address::Kind::new("vessel"), "work").expect("an address");
        assert_eq!(why(forged_worker(agent("helper", odd.clone()), &["helper"])), Refusal::BadWorksFor(odd));
        let part = project("flotilla").qualified("plans").expect("an address");
        assert_eq!(why(forged_worker(agent("helper", part.clone()), &["helper"])), Refusal::BadWorksFor(part));
        let keyless = muster::Worker { keys: vec![], ..agent("helper", project("flotilla")) };
        assert_eq!(why(forged_worker(keyless, &[])), Refusal::NoKeys);
        let double = muster::Worker { keys: vec![key("helper"); 2], ..agent("helper", project("flotilla")) };
        assert_eq!(why(forged_worker(double, &["helper"])), Refusal::RepeatedKey(key("helper")));
        assert_eq!(why(by_robert(RosterAction::Settle { person: james.clone(), heads: BTreeSet::new() })), Refusal::SettlesOnNothing);

        let membership = |by: &[&str]| forged(OFFER, &Offer { to: lab.0.clone(), nonce: nonce(), offer: membership(&sam, "sam") }, by);
        let unsigned = why(by_robert(RosterAction::AddPerson { offer: membership(&[]) }));
        assert!(matches!(unsigned, Refusal::Unreadable(_)));
        assert_eq!(why(by_robert(RosterAction::AddPerson { offer: membership(&["sam", "kiwi"]) })), Refusal::ExtraSignature(key("kiwi")));

        let begin = |label: &str, nonce: &str, first: &PersonId| {
            let action = RosterAction::Begin { label: label.into(), nonce: nonce.into(), first: common::membership(first, "robert") };
            let by = Author { person: robert.clone(), device: key("kiwi") };
            forged(ROSTER, &RosterChange { roster: None, after: BTreeSet::new(), by, at: AT.into(), action }, &["kiwi"])
        };
        assert_eq!(why(begin("lab", "short", &robert)), Refusal::BadNonce);
        assert_eq!(why(begin("", &nonce(), &robert)), Refusal::BadLabel);
        assert_eq!(why(begin("lab", &nonce(), &james)), Refusal::BeganByAnother);
        assert_eq!(
            why(raw_roster(&lab, &[], &robert, "kiwi", RosterAction::RemovePerson { person: james.clone() })),
            Refusal::MisplacedBeginning
        );

        // Someone who isn't on the person's list speaks for nobody, however long it is waited for.
        let stranger = raw_roster(&lab, &[&joined], &robert, "stranger", RosterAction::RemovePerson { person: james });
        assert_eq!(outcome(&mut keeper, stranger), Outcome::Waiting(WaitingFor::Device(robert.clone(), key("stranger"))));
        let forged_offer = person_offer(&lab, &sam, "sam", "stranger");
        let add = raw_roster(&lab, &[&joined], &robert, "kiwi", RosterAction::AddPerson { offer: forged_offer });
        assert_eq!(outcome(&mut keeper, add), Outcome::Waiting(WaitingFor::Device(sam, key("stranger"))));
    }

    #[test]
    fn a_device_cant_settle_its_own_removal() {
        let Lab { mut keeper, robert, lab, joined, .. } = lab();
        add_device(&mut keeper, &robert, "kiwi", "phone");
        let removed = remove_device(&mut keeper, &robert, "kiwi", "phone");
        let action = RosterAction::Settle { person: robert.clone(), heads: [removed].into() };
        let own = raw_roster(&lab, &[&joined], &robert, "phone", action.clone());
        assert_eq!(refusal(&mut keeper, own), Refusal::SettlesItself);
        keep(&mut keeper, raw_roster(&lab, &[&joined], &robert, "kiwi", action));
    }

    #[test]
    fn a_draft_says_what_its_author_should_know() {
        let Lab { mut keeper, robert, james, lab, .. } = lab();
        let sam = person(&mut keeper, "sam");
        add_device(&mut keeper, &robert, "kiwi", "phone");
        remove_device(&mut keeper, &robert, "kiwi", "phone");
        let on =
            |keeper: &Memory, person: &PersonId, device: &str, action| roster_change(keeper, &lab, person, device, action).unwrap_err();
        let add = |person, called, device| RosterAction::AddPerson { offer: person_offer(&lab, person, called, device) };
        assert_eq!(on(&keeper, &robert, "kiwi", add(&sam, "james", "sam")), Refusal::NameTaken(name("james")));
        assert_eq!(on(&keeper, &robert, "kiwi", add(&james, "jim", "studio")), Refusal::AlreadyIn(james.clone()));
        assert_eq!(on(&keeper, &robert, "kiwi", add(&sam, "sam", "kiwi")), Refusal::OfferNotByThem(key("kiwi")));
        let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("james") };
        assert_eq!(on(&keeper, &robert, "kiwi", rename), Refusal::NameTaken(name("james")));
        assert_eq!(
            on(&keeper, &robert, "phone", RosterAction::RemovePerson { person: james.clone() }),
            Refusal::NoLongerListed(key("phone"))
        );
        let device = DeviceAction::AddDevice { offer: device_offer(&robert, "tablet") };
        assert_eq!(device_change(&keeper, &robert, &secret("phone"), device.clone()).unwrap_err(), Refusal::NoLongerListed(key("phone")));
        let nobody = PersonId("0".repeat(64).parse::<ChangeId>().expect("an id"));
        assert_eq!(device_change(&keeper, &nobody, &secret("phone"), device).unwrap_err(), Refusal::NotHeld);
        let action = RosterAction::Settle { person: nobody.clone(), heads: [nobody.0.clone()].into() };
        assert_eq!(on(&keeper, &robert, "kiwi", action), Refusal::NotAllHeld);

        let change = roster_change(&keeper, &lab, &robert, "kiwi", RosterAction::RemovePerson { person: james.clone() }).expect("a draft");
        keep(&mut keeper, change);
        let remove = RosterAction::RemovePerson { person: robert.clone() };
        assert_eq!(on(&keeper, &james, "studio", remove), Refusal::NoLongerInTheFleet(james.clone()));
        assert_eq!(on(&keeper, &robert, "kiwi", RosterAction::RemovePerson { person: james }), Refusal::NotThere);
        // A draft signed by the wrong key never leaves.
        let draft = begin_fleet("lab", &nonce(), membership(&robert, "robert"), &key("kiwi"), AT).expect("a draft");
        assert_eq!(draft.sign(&[&secret("phone")]).unwrap_err(), Refusal::NotSignedBy(key("kiwi")));
    }
}

mod stores {
    use std::cell::Cell;

    use muster::{Held, Keeper, OpenError, Record, Store};

    use super::*;

    #[test]
    fn the_one_in_memory_keeps_the_contract() {
        muster::contract::check(MemoryStore::default, |store| store);
    }

    #[test]
    fn a_store_that_was_tampered_with_does_not_open() {
        let Lab { keeper, robert, james, .. } = lab();
        let good = keeper.store();
        let list = Record::DeviceList(robert);
        let opens = |alter: &dyn Fn(&mut Changes)| {
            let records = good.records().expect("memory");
            let read =
                |record: &Record| good.read(record).expect("memory").into_iter().map(|held| (record.clone(), held)).collect::<Vec<_>>();
            let mut all: Vec<_> = records.iter().flat_map(read).collect();
            all.sort_by_key(|(record, _)| *record != list);
            alter(&mut all);
            let mut store = MemoryStore::default();
            all.iter().for_each(|(record, held)| store.add(record, held).expect("memory"));
            match Keeper::open(store) {
                Ok(_) => true,
                Err(OpenError::Damaged { .. }) => false,
                Err(OpenError::Store(never)) => match never {},
            }
        };
        assert!(opens(&|_| {}));
        assert!(!opens(&|all| drop(all.remove(0))), "one is missing");
        assert!(!opens(&|all| all[0].1.change.payload.0[9] ^= 1), "one is altered");
        assert!(!opens(&|all| all[0].1.id = james.0.clone()), "one has another's id");
        assert!(!opens(&|all| all[0].0 = Record::DeviceList(james.clone())), "one is in another's list");
        assert!(!opens(&|all| all[0].1.arrival = 99), "one came after what follows it");
    }

    type Changes = Vec<(Record, Held)>;

    /// Fails once, before or after keeping the change.
    #[derive(Debug, Default)]
    struct Faulty {
        store: MemoryStore,
        adds_left: Cell<Option<(u32, bool)>>,
    }

    impl Store for Faulty {
        type Error = &'static str;

        fn add(&mut self, record: &Record, change: &Held) -> Result<(), Self::Error> {
            match self.adds_left.take() {
                Some((0, keeps)) => {
                    if keeps {
                        self.store.add(record, change).expect("memory");
                    }
                    return Err("out of room");
                }
                left => self.adds_left.set(left.map(|(left, keeps)| (left - 1, keeps))),
            }
            self.store.add(record, change).map_err(|never| match never {})
        }

        fn read(&self, record: &Record) -> Result<Vec<Held>, Self::Error> {
            self.store.read(record).map_err(|never| match never {})
        }

        fn records(&self) -> Result<Vec<Record>, Self::Error> {
            self.store.records().map_err(|never| match never {})
        }
    }

    #[test]
    fn after_a_store_fails_a_new_keeper_carries_on() {
        let Lab { keeper, lab, .. } = lab();
        let changes = everything(&keeper);
        for fails_at in 0..4 {
            for keeps in [false, true] {
                let store = Faulty { adds_left: Cell::new(Some((fails_at, keeps))), ..Faulty::default() };
                let mut failing = Keeper::open(store).expect("an empty store");
                assert_eq!(failing.receive(changes.clone()).unwrap_err(), "out of room");
                let mut again = Keeper::open(failing.into_store()).expect("what it kept");
                assert!(again.receive(changes.clone()).expect("it works now").iter().all(|receipt| receipt.outcome.is_held()));
                assert_eq!(again.people(&lab), keeper.people(&lab));
            }
        }
    }
}

mod codes {
    use muster::NotACode;

    use super::*;

    #[test]
    fn words_are_read_as_people_type_them_and_mistakes_are_told_apart() {
        let code = RecoveryCode::from_entropy([0x7f; 16]);
        let words = code.words().to_string();
        let sloppy = format!("  {}\n", words.to_uppercase().replace(' ', "   "));
        assert_eq!(RecoveryCode::from_words(&sloppy).expect("the same words").secret().key(), code.secret().key());
        let wrong = |text: &str| RecoveryCode::from_words(text).err().expect("not a code");
        assert!(matches!(wrong(&words.replacen("legal", "eagle", 1)), NotACode::Checksum));
        assert!(matches!(wrong(&words.replacen("winner", "winer", 1)), NotACode::UnknownWord(_)));
        assert!(matches!(wrong("legal winner"), NotACode::WordCount(_)));
    }
}
