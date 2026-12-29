//! People, devices and keepers to test with. Every key comes from its name, so a failure repeats.
#![allow(dead_code, reason = "each test file uses its own part")]

use std::sync::atomic::{AtomicU64, Ordering};

use flotilla_cbor::{Bytes, DEFAULT_LIMITS, to_vec};
use muster::{
    Author, ChangeId, Choices, Device, DeviceAction, FleetId, Keeper, Key, Membership, MemoryStore, Offer, Outcome, PersonId, RecoveryCode,
    Refusal, RosterAction, SecretKey, ShortName, Signature, Signed, Worker, WorkerKind, begin_fleet, begin_person,
};
use rigging_address::{Address, Kind};

pub const AT: &str = "2027-01-04T10:01:00Z";

pub type Memory = Keeper<MemoryStore>;

pub fn seed<const N: usize>(name: &str) -> [u8; N] {
    // FNV-1a, stretched: different names give different keys, and nothing more is asked of it.
    let mut state = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3));
    std::array::from_fn(|_| {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (state >> 56) as u8
    })
}

pub fn secret(name: &str) -> SecretKey {
    SecretKey::from_seed(seed(name))
}

pub fn code(name: &str) -> SecretKey {
    RecoveryCode::from_entropy(seed(name)).secret()
}

pub fn nonce() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("{:032x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub fn name(name: &str) -> ShortName {
    name.parse().expect("a short name")
}

pub fn device(name: &str) -> Device {
    Device { label: name.to_owned(), key: secret(name).key(), seen_as: vec![] }
}

pub fn device_offer(to: &PersonId, name: &str) -> Signed {
    let offer = Offer { to: to.0.clone(), nonce: nonce(), offer: device(name) };
    offer.draft().and_then(|draft| draft.sign(&[&secret(name)])).expect("a device's offer")
}

pub fn membership(person: &PersonId, called: &str) -> Membership {
    Membership { person: person.clone(), name: name(called) }
}

pub fn person_offer(to: &FleetId, person: &PersonId, called: &str, device: &str) -> Signed {
    let offer = Offer { to: to.0.clone(), nonce: nonce(), offer: membership(person, called) };
    offer.draft(&secret(device).key()).and_then(|draft| draft.sign(&[&secret(device)])).expect("a person's offer")
}

pub fn agent(name: &str, works_for: Address) -> Worker {
    Worker { kind: WorkerKind::Agent, label: name.to_owned(), works_for, keys: vec![secret(name).key()] }
}

pub fn project(name: &str) -> Address {
    Address::root(Kind::new("project"), name).expect("a project")
}

pub fn worker_offer(to: &FleetId, worker: Worker) -> Signed {
    let keys = [&secret(&worker.label)];
    let offer = Offer { to: to.0.clone(), nonce: nonce(), offer: worker };
    offer.draft().and_then(|draft| draft.sign(&keys)).expect("a worker's offer")
}

pub fn keeper() -> Memory {
    Keeper::open(MemoryStore::default()).expect("an empty store")
}

/// Gives a keeper one change that it must keep.
pub fn keep(keeper: &mut Memory, change: Signed) -> ChangeId {
    let id = change.id();
    let receipts = keeper.receive(vec![change]).expect("memory");
    let receipt = receipts.iter().find(|receipt| receipt.id == id).expect("a receipt");
    assert_eq!(receipt.outcome, Outcome::Kept);
    id
}

pub fn outcome(keeper: &mut Memory, change: Signed) -> Outcome {
    let id = change.id();
    keeper.receive(vec![change]).expect("memory").into_iter().find(|receipt| receipt.id == id).expect("a receipt").outcome
}

pub fn refusal(keeper: &mut Memory, change: Signed) -> Refusal {
    match outcome(keeper, change) {
        Outcome::Refused(refusal) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A new person whose first device has this name, and whose code is `<device> code`.
pub fn person(keeper: &mut Memory, first: &str) -> PersonId {
    let begin = begin_person(device(first), &code(&format!("{first} code")).key(), AT).expect("a first change");
    PersonId(keep(keeper, begin.sign(&[&secret(first)]).expect("signed")))
}

pub fn fleet(keeper: &mut Memory, label: &str, first: &PersonId, called: &str, device: &str) -> FleetId {
    let begin = begin_fleet(label, &nonce(), membership(first, called), &secret(device).key(), AT).expect("a first change");
    FleetId(keep(keeper, begin.sign(&[&secret(device)]).expect("signed")))
}

pub fn author(person: &PersonId, device: &str) -> Author {
    Author { person: person.clone(), device: secret(device).key() }
}

pub fn device_change(keeper: &Memory, person: &PersonId, by: &SecretKey, action: DeviceAction) -> Result<Signed, Refusal> {
    keeper.draft_device_change(person, &by.key(), action, AT)?.sign(&[by])
}

pub fn roster_change(keeper: &Memory, fleet: &FleetId, person: &PersonId, device: &str, action: RosterAction) -> Result<Signed, Refusal> {
    keeper.draft_roster_change(fleet, &author(person, device), action, AT)?.sign(&[&secret(device)])
}

pub fn add_device(keeper: &mut Memory, person: &PersonId, by: &str, new: &str) -> ChangeId {
    let action = DeviceAction::AddDevice { offer: device_offer(person, new) };
    let change = device_change(keeper, person, &secret(by), action).expect("a draft");
    keep(keeper, change)
}

pub fn remove_device(keeper: &mut Memory, person: &PersonId, by: &str, old: &str) -> ChangeId {
    let action = DeviceAction::RemoveDevice { device: secret(old).key() };
    let change = device_change(keeper, person, &secret(by), action).expect("a draft");
    keep(keeper, change)
}

pub fn recover(keeper: &Memory, person: &PersonId, old: &str, new: &str, devices: &[&str]) -> Result<Signed, Refusal> {
    let devices = devices.iter().map(|device| device_offer(person, device)).collect();
    device_change(keeper, person, &code(old), DeviceAction::Recover { devices, code: code(new).key() })
}

pub fn add_person(keeper: &mut Memory, fleet: &FleetId, by: (&PersonId, &str), new: (&PersonId, &str), called: &str) -> ChangeId {
    let action = RosterAction::AddPerson { offer: person_offer(fleet, new.0, called, new.1) };
    let change = roster_change(keeper, fleet, by.0, by.1, action).expect("a draft");
    keep(keeper, change)
}

pub fn settlement(
    keeper: &Memory,
    fleet: &FleetId,
    by: (&PersonId, &str),
    about: &PersonId,
    recovery: Option<&ChangeId>,
    keep: &[ChangeId],
) -> Result<Signed, Refusal> {
    let choices = Choices { recovery: recovery.cloned(), keep: keep.iter().cloned().collect(), ..Choices::default() };
    choose(keeper, fleet, by, about, &choices)
}

pub fn choose(keeper: &Memory, fleet: &FleetId, by: (&PersonId, &str), about: &PersonId, choices: &Choices) -> Result<Signed, Refusal> {
    keeper.draft_settlement(fleet, &author(by.0, by.1), about, choices, AT)?.sign(&[&secret(by.1)])
}

pub fn settle(keeper: &mut Memory, fleet: &FleetId, by: (&PersonId, &str), about: &PersonId, recovery: Option<&ChangeId>) -> ChangeId {
    settle_keeping(keeper, fleet, by, about, recovery, &[])
}

pub fn settle_keeping(
    keeper: &mut Memory,
    fleet: &FleetId,
    by: (&PersonId, &str),
    about: &PersonId,
    recovery: Option<&ChangeId>,
    keeping: &[ChangeId],
) -> ChangeId {
    let change = settlement(keeper, fleet, by, about, recovery, keeping).expect("a draft");
    keep(keeper, change)
}

/// Brings `to` everything `from` has of a fleet, and says how many changes that took.
pub fn sync(from: &Memory, to: &mut Memory, fleet: &FleetId) -> usize {
    let changes = from.lacking(&to.have(fleet));
    let count = changes.len();
    for receipt in to.receive(changes).expect("memory") {
        assert!(receipt.outcome.is_held(), "{receipt:?}");
    }
    count
}

pub fn labels(keeper: &Memory, person: &PersonId) -> Vec<String> {
    let mut labels: Vec<_> = keeper.devices(person).expect("a list").values().map(|device| device.label.clone()).collect();
    labels.sort();
    labels
}

pub fn fleet_labels(keeper: &Memory, fleet: &FleetId, person: &PersonId) -> Vec<String> {
    let mut labels: Vec<_> = keeper.member(fleet, person).expect("a member").devices.values().map(|device| device.label.clone()).collect();
    labels.sort();
    labels
}

pub fn key(name: &str) -> Key {
    secret(name).key()
}

/// An envelope signed by these, whatever it says. A keeper has to judge it: nothing here does.
pub fn forged<T: serde::Serialize>(payload_type: &str, payload: &T, by: &[&str]) -> Signed {
    signed(payload_type, to_vec(payload, &DEFAULT_LIMITS).expect("cbor"), by)
}

pub fn signed(payload_type: &str, payload: Vec<u8>, by: &[&str]) -> Signed {
    use ed25519_dalek::{Signer, SigningKey};
    let message = [format!("DSSEv1 {} {payload_type} {} ", payload_type.len(), payload.len()).as_bytes(), &payload].concat();
    let sign = |name: &&str| Signature { key: key(name), sig: Bytes(SigningKey::from_bytes(&seed(name)).sign(&message).to_vec()) };
    Signed { payload_type: payload_type.into(), payload: Bytes(payload), signatures: by.iter().map(sign).collect() }
}

pub const DEVICE: &str = "application/vnd.muster.device-change.v1+cbor";
pub const ROSTER: &str = "application/vnd.muster.roster-change.v1+cbor";
pub const OFFER: &str = "application/vnd.muster.offer.v1+cbor";
