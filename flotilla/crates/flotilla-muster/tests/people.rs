//! What a home gives and takes of its people, and how it names them.

use std::collections::{BTreeMap, BTreeSet};

use flotilla_muster::{
    muster::{
        begin_fleet, begin_person, Author, ChangeId, Device, FleetId, Have, Membership, Offer, PersonId, RecoveryCode, RosterAction,
        SecretKey, Signed, Unsigned,
    },
    roster_label, Asker, Caller, Charter, Exchange, FleetSays, People,
};

const AT: &str = "2026-12-31T12:00:00Z";
const NONCE: &str = "000102030405060708090a0b0c0d0e0f";

/// Someone with one device: its key, and its Tender's.
struct Someone {
    id: PersonId,
    device: SecretKey,
    tender: SecretKey,
    begin: Signed,
}

impl Someone {
    fn new(seed: u8) -> Self {
        let (device, tender) = (SecretKey::from_seed([seed; 32]), SecretKey::from_seed([seed + 100; 32]));
        let first = Device { label: "kiwi".into(), key: device.key(), seen_as: vec![tender.key()] };
        let code = RecoveryCode::from_entropy([seed; 16]);
        let begin = begin_person(first, &code.secret().key(), AT).expect("a draft").sign(&[&device, &tender]).expect("signed");
        Self { id: PersonId(begin.id()), device, tender, begin }
    }

    fn author(&self) -> Author {
        Author { person: self.id.clone(), device: self.device.key() }
    }

    fn named(&self, name: &str) -> Membership {
        Membership { person: self.id.clone(), name: name.parse().expect("a name") }
    }

    /// The first change of a roster `label`, with this person in it as `name`.
    fn starts(&self, label: &str, name: &str) -> (FleetId, Signed) {
        let begin = begin_fleet(label, NONCE, self.named(name), &self.device.key(), AT).expect("a draft");
        let begin = begin.sign(&[&self.device]).expect("signed");
        (FleetId(begin.id()), begin)
    }

    /// Has `at` take this person's adding `other` to `fleet` as `name`.
    fn adds(&self, at: &People, fleet: &FleetId, other: &Someone, name: &str) -> ChangeId {
        let nonce = NONCE.to_owned();
        let offer = Offer { to: fleet.0.clone(), nonce, offer: other.named(name) }.draft(&other.device.key()).expect("an offer");
        let offer = offer.sign(&[&other.device]).expect("signed");
        let draft: Unsigned = at
            .read(|records| records.draft_roster_change(fleet, &self.author(), RosterAction::AddPerson { offer }, AT))
            .expect("the records")
            .expect("a draft");
        let change = draft.sign(&[&self.device]).expect("signed");
        let id = change.id();
        kept(at, Asker::Account, vec![change]);
        id
    }

    fn caller(&self, at: &People) -> Caller {
        at.caller(&self.tender.key().fingerprint().to_string()).expect("the records")
    }
}

fn kept(at: &People, from: Asker, changes: Vec<Signed>) {
    assert_eq!(at.take(from, changes).expect("the file"), Vec::new());
}

fn asked(have: Have, everything: bool) -> Exchange {
    Exchange { have, changes: Vec::new(), everything }
}

fn moved(roster: &FleetId) -> Charter {
    Charter { fleet: Some("lab".into()), roster: Some(roster.clone()), ..Charter::default() }
}

// One machine holds two fleets' people. Someone of one fleet, asking there, is given that fleet's and
// told of nothing else, whatever they say they have; so is a caller let in only to give back, who is
// given nothing. The machine's own account is given all of it.
#[test]
fn a_fleet_is_told_of_its_own_people_alone() {
    let (ada, sam, eve) = (Someone::new(1), Someone::new(2), Someone::new(3));
    let ((lab, lab_begin), (other, other_begin)) = (ada.starts("lab", "ada"), eve.starts("other", "eve"));
    let home = People::in_memory();
    let all = vec![ada.begin.clone(), sam.begin.clone(), eve.begin.clone(), lab_begin.clone(), other_begin.clone()];
    kept(&home, Asker::Account, all);
    ada.adds(&home, &lab, &sam, "sam");
    home.chartered(moved(&lab));

    let probing =
        Have { rosters: [(other.clone(), Default::default())].into(), device_lists: [(eve.id.clone(), Default::default())].into() };
    for have in [Have::default(), probing] {
        let told = home.exchange(Asker::Member, asked(have.clone(), true)).expect("an answer");
        let given: Vec<_> = told.changes.iter().map(Signed::id).collect();
        assert_eq!(given.len(), 4, "the roster's two changes and two device lists: {given:?}");
        assert!(!given.contains(&eve.begin.id()) && !given.contains(&other.0));
        assert!(!told.have.rosters.contains_key(&other) && !told.have.device_lists.contains_key(&eve.id));
        let told = home.exchange(Asker::GivingBack, asked(have, true)).expect("an answer");
        assert!(told.changes.is_empty() && told.have == Have::default());
        let which = FleetSays { name: Some("lab".into()), roster: Some(lab.clone()), ..FleetSays::default() };
        assert_eq!(told.fleet, which);
    }
    let told = home.exchange(Asker::Account, asked(Have::default(), true)).expect("an answer");
    assert_eq!(told.changes.len(), 6);

    // Nor does a member have the home keep another fleet's.
    let bare = People::in_memory();
    bare.chartered(moved(&lab));
    for from in [Asker::Member, Asker::GivingBack] {
        let refused = bare.take(from, vec![eve.begin.clone(), other_begin.clone()]).expect("the file");
        assert_eq!(refused.len(), 2, "{refused:?}");
    }
    kept(&bare, Asker::GivingBack, vec![ada.begin.clone(), lab_begin]);
    assert_eq!(ada.caller(&bare), Caller::Person(ada.id.clone()));
}

// A Tender key finds the one person in the roster who has it. Nobody in it, and two of them, find
// nobody; and a charter with no roster lets Muster decide nothing.
#[test]
fn a_key_finds_the_one_person_who_has_it() {
    let (ada, mut sam, eve) = (Someone::new(1), Someone::new(2), Someone::new(3));
    let (lab, lab_begin) = ada.starts("lab", "ada");
    let home = People::in_memory();
    kept(&home, Asker::Account, vec![ada.begin.clone(), eve.begin.clone(), lab_begin]);
    assert_eq!(ada.caller(&home), Caller::NotKnown, "the charter still decides");
    home.chartered(moved(&lab));
    assert_eq!((ada.caller(&home), eve.caller(&home)), (Caller::Person(ada.id.clone()), Caller::NotKnown));

    // sam uses the account ada does: the same Tender.
    sam.tender = ada.tender.clone();
    let first = Device { label: "shared".into(), key: sam.device.key(), seen_as: vec![sam.tender.key()] };
    let begin = begin_person(first, &RecoveryCode::from_entropy([2; 16]).secret().key(), AT).expect("a draft");
    sam.begin = begin.sign(&[&sam.device, &sam.tender]).expect("signed");
    sam.id = PersonId(sam.begin.id());
    kept(&home, Asker::Account, vec![sam.begin.clone()]);
    ada.adds(&home, &lab, &sam, "sam");
    assert_eq!(ada.caller(&home), Caller::Contested);
}

// A typed name is the one person who goes by it. A record's is whom the charter meant before the
// move, and an id since; and either is shown by the name they go by, told apart where two share it.
#[test]
fn people_are_typed_and_shown_by_name() {
    let (ada, sam, other) = (Someone::new(1), Someone::new(2), Someone::new(3));
    let (lab, lab_begin) = ada.starts("lab", "ada");
    let home = People::in_memory();
    assert_eq!((home.typed("ada"), home.shown("ada")), (Ok("ada".into()), "ada".into()), "the charter's names, before the move");
    kept(&home, Asker::Account, vec![ada.begin.clone(), sam.begin.clone(), other.begin.clone(), lab_begin.clone()]);
    ada.adds(&home, &lab, &sam, "sam");
    home.chartered(Charter { names_before: BTreeMap::from([("countess".to_owned(), ada.id.clone())]), ..moved(&lab) });

    let id = ada.id.to_string();
    assert_eq!((home.typed("ada"), home.typed(&id)), (Ok(id.clone()), Ok(id.clone())));
    assert!(home.typed("countess").expect_err("no longer a name").contains("nobody"));
    assert_eq!((home.recorded("countess"), home.recorded("ada"), home.recorded(&id)), (id.clone(), "ada".into(), id.clone()));
    let said = [format!("person:{id}"), "person:countess".into(), "person:stranger".into(), "host:kiwi/session:s".into()];
    let shown = ["person:ada", "person:ada", "person:stranger", "host:kiwi/session:s"];
    assert_eq!(said.map(|address| home.shown_address(&address)), shown);

    // Two homes apart each let in a sam, and then meet.
    let away = People::in_memory();
    kept(&away, Asker::Account, vec![ada.begin.clone(), other.begin.clone(), lab_begin]);
    ada.adds(&away, &lab, &other, "sam");
    away.chartered(moved(&lab));
    kept(&home, Asker::Member, away.lacked_by(&home.have().expect("what it has")).expect("the records"));
    assert!(home.typed("sam").expect_err("two people").contains("two people"));
    let (one, two) = (home.shown(&sam.id.to_string()), home.shown(&other.id.to_string()));
    assert!(one != two && one.starts_with("sam (") && two.starts_with("sam ("), "{one} {two}");
}

// Before the move a roster is the fleet's by the home it was started at. Someone in two fleets of
// one name gives neither the other's people, and a home that holds both tells its members of its own.
#[test]
fn two_fleets_of_one_name_are_told_apart() {
    let (ada, eve) = (Someone::new(1), Someone::new(3));
    let (here, there) = ("a".repeat(64), "b".repeat(64));
    let (lab, lab_begin) = ada.starts(&roster_label("lab", &here), "ada");
    let (other, other_begin) = eve.starts(&roster_label("lab", &there), "eve");
    let charter = |home: &str| Charter { fleet: Some("lab".into()), homes: [home.to_owned()].into(), ..Charter::default() };
    let held = People::in_memory();
    kept(&held, Asker::Account, vec![ada.begin.clone(), eve.begin.clone(), lab_begin.clone(), other_begin.clone()]);
    for (home, roster, begins) in [(&here, &lab, [&ada.begin, &lab_begin]), (&there, &other, [&eve.begin, &other_begin])] {
        held.chartered(charter(home));
        let told = held.exchange(Asker::Member, asked(Have::default(), true)).expect("an answer");
        let expected: BTreeSet<_> = begins.iter().map(|change| change.id()).collect();
        assert_eq!(told.changes.iter().map(Signed::id).collect::<BTreeSet<_>>(), expected);
        let owed = held.owed_to(&told.fleet, &Have::default()).expect("the records");
        assert_eq!(owed.iter().map(Signed::id).collect::<BTreeSet<_>>(), expected);
        assert_eq!(held.roster_of(&told.fleet), Ok(Some(roster.clone())));
    }

    // The home of the one takes nothing of the other's.
    let home = People::in_memory();
    home.chartered(charter(&here));
    let refused = home.take(Asker::Member, vec![eve.begin.clone(), other_begin]).expect("the file");
    assert_eq!(refused.len(), 2, "{refused:?}");
    kept(&home, Asker::Member, vec![ada.begin.clone(), lab_begin]);
}

// Someone who lost every device starts again on the same machine. Once the fleet has removed who they
// were, the machine is theirs, though the old list still names it.
#[test]
fn someone_who_started_again_is_who_they_are_now() {
    let (sam, before, mut now) = (Someone::new(2), Someone::new(1), Someone::new(3));
    now.tender = before.tender.clone();
    let first = Device { label: "kiwi".into(), key: now.device.key(), seen_as: vec![now.tender.key()] };
    let begin = begin_person(first, &RecoveryCode::from_entropy([3; 16]).secret().key(), AT).expect("a draft");
    now.begin = begin.sign(&[&now.device, &now.tender]).expect("signed");
    now.id = PersonId(now.begin.id());
    let (lab, lab_begin) = sam.starts("lab", "sam");
    let home = People::in_memory();
    kept(&home, Asker::Account, vec![sam.begin.clone(), before.begin.clone(), now.begin.clone(), lab_begin]);
    home.chartered(moved(&lab));
    sam.adds(&home, &lab, &before, "ada");
    assert_eq!(now.caller(&home), Caller::Person(before.id.clone()));
    sam.adds(&home, &lab, &now, "ada-again");
    assert_eq!(now.caller(&home), Caller::Contested);

    let remove = RosterAction::RemovePerson { person: before.id.clone() };
    let draft = home.read(|records| records.draft_roster_change(&lab, &sam.author(), remove, AT)).expect("the records").expect("a draft");
    kept(&home, Asker::Account, vec![draft.sign(&[&sam.device]).expect("signed")]);
    assert_eq!(now.caller(&home), Caller::Person(now.id.clone()));
    let keys = home.keys();
    let tender = now.tender.key().fingerprint().to_string();
    assert!(keys.wanted.contains_key(&tender) && !keys.gone.contains(&tender));
}
