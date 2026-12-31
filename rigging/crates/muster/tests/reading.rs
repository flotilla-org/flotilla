//! What a program that only passes changes on, or only holds one of a device's keys, reads in them.

mod common;

use common::*;
use muster::{Device, DeviceAction, Offer, PersonId, Record, Refusal, RosterAction, Unsigned, begin_person};

/// A device that connects with a key held elsewhere, such as Tender's.
fn seen_as(name: &str, other: &str) -> Device {
    Device { seen_as: vec![secret(other).key()], ..device(name) }
}

#[test]
fn a_devices_other_key_signs_its_first_change_and_its_offer() {
    let begin = begin_person(seen_as("kiwi", "tender"), &code("ada").key(), AT).expect("a first change");
    let (read, asking) = Unsigned::of_device(begin.payload_type(), begin.payload()).expect("a first change is a device's");
    assert_eq!((&read, asking.key), (&begin, secret("kiwi").key()));

    let person = PersonId(begin.sign(&[&secret("kiwi"), &secret("tender")]).expect("signed").id());
    let offer = Offer { to: person.0, nonce: nonce(), offer: seen_as("mango", "tender") }.draft().expect("an offer");
    let (read, asking) = Unsigned::of_device(offer.payload_type(), offer.payload()).expect("an offer is a device's");
    assert_eq!((read, asking.key), (offer, secret("mango").key()));
}

#[test]
fn a_devices_other_key_signs_nothing_else() {
    let mut keeper = keeper();
    let ada = person(&mut keeper, "kiwi");
    let lab = fleet(&mut keeper, "lab", &ada, "ada", "kiwi");
    let refused = |draft: &Unsigned| Unsigned::of_device(draft.payload_type(), draft.payload()).expect_err("it is not a device's");

    let add = DeviceAction::AddDevice { offer: device_offer(&ada, "mango") };
    let add = keeper.draft_device_change(&ada, &secret("kiwi").key(), add, AT).expect("a later change");
    assert_eq!(refused(&add), Refusal::MisplacedBeginning);

    let joining = Offer { to: lab.0.clone(), nonce: nonce(), offer: membership(&ada, "ada") };
    assert!(matches!(refused(&joining.draft(&secret("kiwi").key()).expect("an offer to join")), Refusal::Unreadable(_)));

    let action = RosterAction::RenamePerson { person: ada.clone(), name: name("adele") };
    let rename = keeper.draft_roster_change(&lab, &author(&ada, "kiwi"), action, AT).expect("a roster change");
    assert!(matches!(refused(&rename), Refusal::PayloadType(_)));
}

#[test]
fn a_change_says_whose_record_it_is_in_and_whom_it_brings() {
    let mut keeper = keeper();
    let ada = person(&mut keeper, "kiwi");
    let sam = person(&mut keeper, "plum");
    let lab = fleet(&mut keeper, "lab", &ada, "ada", "kiwi");
    let action = RosterAction::AddPerson { offer: person_offer(&lab, &sam, "sam", "plum") };
    let add = roster_change(&keeper, &lab, &ada, "kiwi", action).expect("a draft");

    let about = add.about().expect("a good change");
    assert_eq!((about.record, about.person), (Record::Roster(lab.clone()), Some(sam.clone())));

    let mut spoilt = add.clone();
    spoilt.payload.0[0] ^= 1;
    assert!(spoilt.about().is_err());

    keep(&mut keeper, add);
    let action = RosterAction::RemovePerson { person: sam.clone() };
    let remove = roster_change(&keeper, &lab, &ada, "kiwi", action).expect("a draft");
    keep(&mut keeper, remove);
    assert_eq!(keeper.member(&lab, &sam), None);
    assert_eq!(keeper.last_name(&lab, &sam), Some(name("sam")), "what they did is still shown with their name");
    assert!(keeper.ever_named(&lab).contains(&sam));
}

#[test]
fn a_device_removed_was_once_listed() {
    let mut keeper = keeper();
    let ada = person(&mut keeper, "kiwi");
    add_device(&mut keeper, &ada, "kiwi", "mango");
    remove_device(&mut keeper, &ada, "kiwi", "mango");
    assert!(!keeper.devices(&ada).expect("a list").contains_key(&secret("mango").key()));
    assert!(keeper.ever_listed(&ada).contains_key(&secret("mango").key()));
}
