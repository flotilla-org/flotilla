//! What every implementation must agree on, byte for byte: `vectors.json`. `DESIGN.md` uses the
//! same people and devices for its examples.
//!
//! To write the file again after a change that is meant to alter it:
//! `cargo test -p muster --test vectors -- --ignored`, then read the difference.

mod common;

use std::collections::BTreeSet;

use common::{Memory, keep, keeper, name, project};
use ed25519_dalek::{Signer, SigningKey, Verifier, VerifyingKey};
use flotilla_cbor::{Bytes, DEFAULT_LIMITS, from_slice, to_vec};
use muster::{
    Author, Device, DeviceAction, FleetId, Key, Membership, Offer, OfferedThing, Outcome, PersonId, RecoveryCode, Refusal, RosterAction,
    SecretKey, Signature, Signed, Worker, WorkerKind, begin_fleet, begin_person, check_number,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Vectors {
    keys: Vec<KeyVector>,
    recovery_codes: Vec<CodeVector>,
    signed: Vec<SignedVector>,
    refused: Vec<RefusedVector>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct KeyVector {
    seed: String,
    key: Key,
    fingerprint: String,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct CodeVector {
    entropy: String,
    words: String,
    key: Key,
}

/// `message` is what each key signs, and the id is its SHA-256. `envelope` is the CBOR that is
/// kept and sent.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SignedVector {
    what: String,
    id: String,
    payload_type: String,
    payload: String,
    message: String,
    signatures: Vec<SignatureVector>,
    envelope: String,
    /// Of an offer: the digits both screens show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    check_number: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SignatureVector {
    key: Key,
    sig: String,
}

/// An envelope that a looser check than Muster's would take.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct RefusedVector {
    what: String,
    envelope: String,
    why: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex")).collect()
}

fn array<const N: usize>(text: &str) -> [u8; N] {
    unhex(text).try_into().expect("the length asked for")
}

fn secret(name: &str) -> SecretKey {
    SecretKey::from_seed(Sha256::digest(name).into())
}

fn device(label: &str, seen_as: Vec<Key>) -> Device {
    Device { label: label.into(), key: secret(label).key(), seen_as }
}

fn nonce(from: &str) -> String {
    hex(&Sha256::digest(from)[..16])
}

fn at(minute: u8) -> String {
    format!("2027-01-04T10:{minute:02}:00Z")
}

fn code(from: &str) -> RecoveryCode {
    RecoveryCode::from_entropy(Sha256::digest(from)[..16].try_into().expect("16 bytes"))
}

/// One of every record.
fn records() -> Vec<(&'static str, Signed)> {
    let mut made = Vec::new();
    let mut note = |what, signed: Signed| {
        made.push((what, signed.clone()));
        signed
    };
    let (kiwi, tender, phone, laptop) = (secret("kiwi"), secret("kiwi tender"), secret("phone"), secret("new laptop"));

    let begin = begin_person(device("kiwi", vec![tender.key()]), &code("paper").secret().key(), &at(1)).expect("begin");
    let begin = note("a person begins", begin.sign(&[&kiwi, &tender]).expect("signed"));
    let mut robert_only = keeper();
    let robert = PersonId(keep(&mut robert_only, begin.clone()));
    let mut lab_keeper = keeper();
    keep(&mut lab_keeper, begin.clone());

    let offer = Offer { to: robert.0.clone(), nonce: nonce("phone"), offer: device("phone", vec![]) };
    let offer = note("a device's offer", offer.draft().expect("offer").sign(&[&phone]).expect("signed"));
    let action = DeviceAction::AddDevice { offer };
    let add = lab_keeper.draft_device_change(&robert, &kiwi.key(), action, &at(2)).expect("add");
    let add = note("a device is added", add.sign(&[&kiwi]).expect("signed"));
    keep(&mut lab_keeper, add.clone());

    let offer = Offer { to: robert.0.clone(), nonce: nonce("new laptop"), offer: device("new laptop", vec![]) };
    let offer = offer.draft().expect("offer").sign(&[&laptop]).expect("signed");
    let action = DeviceAction::Recover { devices: vec![offer], code: code("paper 2").secret().key() };
    let old_code = code("paper").secret();
    let recover = robert_only.draft_device_change(&robert, &old_code.key(), action, &at(8)).expect("recover");
    note("a person recovers", recover.sign(&[&old_code]).expect("signed"));

    let by = |person: &PersonId, key: &SecretKey| Author { person: person.clone(), device: key.key() };
    let first = Membership { person: robert.clone(), name: name("robert") };
    let lab = note(
        "a fleet begins",
        begin_fleet("lab", &nonce("lab"), first, &kiwi.key(), &at(13)).expect("lab").sign(&[&kiwi]).expect("signed"),
    );
    let lab = FleetId(keep(&mut lab_keeper, lab));
    let change = |keeper: &Memory, fleet: &FleetId, person: &PersonId, key: &SecretKey, action, minute| {
        keeper.draft_roster_change(fleet, &by(person, key), action, &at(minute)).expect("a draft").sign(&[key]).expect("signed")
    };
    let worker = |kind, label: &str, works_for, key: &SecretKey, random: &str| {
        let worker = Worker { kind, label: label.into(), works_for, keys: vec![key.key()] };
        let offer = Offer { to: lab.0.clone(), nonce: nonce(random), offer: worker };
        offer.draft().expect("offer").sign(&[key]).expect("signed")
    };
    let offer = note("an agent's offer", worker(WorkerKind::Agent, "Claude on kiwi", robert.address(), &secret("claude"), "a"));
    let agent = note("an agent is added", change(&lab_keeper, &lab, &robert, &kiwi, RosterAction::AddWorker { offer }, 16));
    let agent = keep(&mut lab_keeper, agent);
    let offer = note("a service's offer", worker(WorkerKind::Service, "issue relay", project("flotilla"), &secret("relay"), "s"));
    let service = note("a service is added", change(&lab_keeper, &lab, &robert, &kiwi, RosterAction::AddWorker { offer }, 17));
    keep(&mut lab_keeper, service);
    note("an agent is removed", change(&lab_keeper, &lab, &robert, &kiwi, RosterAction::RemoveWorker { worker: agent }, 21));

    let action = DeviceAction::RemoveDevice { device: kiwi.key() };
    let remove = lab_keeper.draft_device_change(&robert, &phone.key(), action, &at(3)).expect("remove");
    keep(&mut lab_keeper, note("a device is removed", remove.sign(&[&phone]).expect("signed")));
    let settle = lab_keeper.draft_settlement(&lab, &by(&robert, &phone), &robert, None, &BTreeSet::new(), &at(18)).expect("a settlement");
    note("a list is settled", settle.sign(&[&phone]).expect("signed"));

    let studio = secret("james studio");
    let mut other_keeper = keeper();
    let james_code = RecoveryCode::from_entropy([3; 16]).secret().key();
    let james_device = Device { label: "studio".into(), key: studio.key(), seen_as: vec![] };
    let james = begin_person(james_device, &james_code, &at(12)).expect("begin").sign(&[&studio]).expect("signed");
    let james = PersonId(keep(&mut other_keeper, james));
    keep(&mut other_keeper, begin);
    keep(&mut other_keeper, add);
    let first = Membership { person: james.clone(), name: name("james") };
    let other =
        begin_fleet("changedirection", &nonce("cd"), first, &studio.key(), &at(14)).expect("begin").sign(&[&studio]).expect("signed");
    let other = FleetId(keep(&mut other_keeper, other));
    let offer = Offer { to: other.0.clone(), nonce: nonce("join"), offer: Membership { person: robert.clone(), name: name("rob") } };
    let offer = note("a person's offer", offer.draft(&phone.key()).expect("offer").sign(&[&phone]).expect("signed"));
    let join = note("a person is added", change(&other_keeper, &other, &james, &studio, RosterAction::AddPerson { offer }, 15));
    keep(&mut other_keeper, join);
    let rename = RosterAction::RenamePerson { person: robert.clone(), name: name("robert") };
    note("a person is renamed", change(&other_keeper, &other, &robert, &phone, rename, 19));
    note("a person is removed", change(&other_keeper, &other, &james, &studio, RosterAction::RemovePerson { person: robert }, 20));
    made
}

/// Ed25519's group order, little end first.
const ORDER: &str = "edd3f55c1a631258d69cf7a2def9de1400000000000000000000000000000010";

fn refused() -> Vec<(&'static str, Signed)> {
    let (_, good) = records().swap_remove(1);
    let with = |key: &Key, sig: Vec<u8>| {
        // The offer, but of the device with this key.
        let offer: Offer<Device> = from_slice(&good.payload.0, &DEFAULT_LIMITS).expect("an offer");
        let offer = Offer { offer: Device { key: key.clone(), ..offer.offer }, ..offer };
        let payload = Bytes(to_vec(&offer, &DEFAULT_LIMITS).expect("cbor"));
        Signed { payload, signatures: vec![Signature { key: key.clone(), sig: Bytes(sig) }], ..good.clone() }
    };
    let ed25519 = |bytes: &str| format!("ed25519:{bytes}").parse::<Key>().expect("a key");

    // S + L in place of S: the same signature spelled another way.
    let mut malleated = good.clone();
    let sig = &mut malleated.signatures[0].sig.0;
    let mut carry = 0;
    for (byte, order) in sig[32..].iter_mut().zip(array::<32>(ORDER)) {
        let sum = u16::from(*byte) + u16::from(order) + carry;
        *byte = sum as u8;
        carry = sum >> 8;
    }

    // With the identity point for both key and R, and S = 0, the bare equation holds for any
    // message. So does it for a key of order two or four, for some messages.
    let identity = format!("01{}", "00".repeat(31));
    let nobody = [unhex(&identity), vec![0; 32]].concat();
    let order_four = "00".repeat(32);
    // The identity again, spelled with y = p + 1.
    let respelled = format!("ee{}7f", "ff".repeat(30));

    let other = secret("kiwi");
    vec![
        ("a signature with S past the group order", malleated),
        ("a key that is the identity point", with(&ed25519(&identity), nobody.clone())),
        ("a key of small order", with(&ed25519(&order_four), nobody.clone())),
        ("a key spelled a second way", with(&ed25519(&respelled), nobody)),
        ("a usable point spelled a second way", with(&second_spelling(), vec![0; 64])),
        ("a signature whose R is of small order", {
            let sig = without_nonce(&SigningKey::from_bytes(&Sha256::digest("phone").into()), &message(&good));
            Signed { signatures: vec![Signature { key: secret("phone").key(), sig: Bytes(sig) }], ..good.clone() }
        }),
        ("a key of another algorithm", with(&"p256:02ab".parse().expect("a key"), vec![0; 64])),
        ("a short signature", with(&secret("phone").key(), vec![0; 63])),
        ("another key's signature under this key's name", {
            let message = SigningKey::from_bytes(&Sha256::digest("kiwi").into()).sign(&message(&good)).to_vec();
            Signed { signatures: vec![Signature { key: secret("phone").key(), sig: Bytes(message) }], ..good.clone() }
        }),
        ("a second signature nobody asked for", {
            let extra = SigningKey::from_bytes(&Sha256::digest("kiwi").into()).sign(&message(&good)).to_vec();
            let mut signed = good.clone();
            signed.signatures.push(Signature { key: other.key(), sig: Bytes(extra) });
            signed
        }),
    ]
}

/// A y past the field's prime names the point that y less the prime does. Few points have one.
fn second_spelling() -> Key {
    let spelled = |y: u8| format!("{:02x}{}7f", 0xed + y, "ff".repeat(30));
    let good = |hex: &String| VerifyingKey::from_bytes(&array(hex)).is_ok_and(|key| !key.is_weak());
    let hex = (2..19).map(spelled).find(good).expect("a point of large order");
    format!("ed25519:{hex}").parse().expect("a key")
}

/// A signature made as if the secret nonce were 0, which satisfies the bare equation.
fn without_nonce(key: &SigningKey, message: &[u8]) -> Vec<u8> {
    let mut r = [0; 32];
    r[0] = 1;
    let k = Sha512::new().chain_update(r).chain_update(key.verifying_key()).chain_update(message).finalize();
    let a = key.to_scalar();
    let mut s = a;
    s -= a;
    for bit in (0..512).rev() {
        s += s;
        if k[bit / 8] >> (bit % 8) & 1 == 1 {
            s += a;
        }
    }
    let sig = [r, s.to_bytes()].concat();
    key.verifying_key().verify(message, &sig.as_slice().try_into().expect("64 bytes")).expect("a loose check takes it");
    sig
}

fn message(signed: &Signed) -> Vec<u8> {
    let head = format!("DSSEv1 {} {} {} ", signed.payload_type.len(), signed.payload_type, signed.payload.0.len());
    [head.as_bytes(), &signed.payload.0].concat()
}

fn made() -> Vectors {
    let keys = ["9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60".to_owned()].into_iter();
    let keys = keys.chain(["kiwi", "phone"].map(|name| hex(&Sha256::digest(name))));
    let codes = ["7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f7f".to_owned(), "00".repeat(16), hex(&Sha256::digest("paper")[..16])];
    Vectors {
        keys: keys
            .map(|seed| {
                let key = SecretKey::from_seed(array(&seed)).key();
                KeyVector { seed, fingerprint: key.fingerprint().to_string(), key }
            })
            .collect(),
        recovery_codes: codes
            .map(|entropy| {
                let code = RecoveryCode::from_entropy(array(&entropy));
                CodeVector { entropy, words: code.words().to_string(), key: code.secret().key() }
            })
            .into(),
        signed: records()
            .into_iter()
            .map(|(what, signed)| SignedVector {
                what: what.into(),
                id: signed.id().to_string(),
                payload_type: signed.payload_type.clone(),
                payload: hex(&signed.payload.0),
                message: hex(&message(&signed)),
                signatures: signed.signatures.iter().map(|had| SignatureVector { key: had.key.clone(), sig: hex(&had.sig.0) }).collect(),
                envelope: hex(&to_vec(&signed, &DEFAULT_LIMITS).expect("cbor")),
                check_number: what.ends_with("offer").then(|| check_number(&signed)),
            })
            .collect(),
        refused: refused()
            .into_iter()
            .map(|(what, signed)| RefusedVector {
                what: what.into(),
                envelope: hex(&to_vec(&signed, &DEFAULT_LIMITS).expect("cbor")),
                why: OfferedThing::read(&signed).expect_err(what).to_string(),
            })
            .collect(),
    }
}

fn checked_in() -> Vectors {
    serde_json::from_str(include_str!("vectors.json")).expect("the vectors")
}

#[test]
fn everything_comes_out_as_checked_in() {
    let (made, checked_in) = (made(), checked_in());
    assert_eq!(made.keys, checked_in.keys);
    assert_eq!(made.recovery_codes, checked_in.recovery_codes);
    for (made, checked_in) in made.signed.iter().zip(&checked_in.signed) {
        assert_eq!(made, checked_in, "{}", made.what);
    }
    assert_eq!(made, checked_in);
}

/// The published answers for the first of each, from RFC 8032 (7.1, test 1) and BIP 39.
#[test]
fn the_first_vectors_are_the_published_ones() {
    let vectors = checked_in();
    assert_eq!(vectors.keys[0].key.as_str(), "ed25519:d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a");
    assert_eq!(vectors.recovery_codes[0].words, "legal winner thank year wave sausage worth useful legal winner thank yellow");
}

#[test]
fn envelopes_are_read_from_their_bytes_alone() {
    let vectors = checked_in();
    let mut keeper = keeper();
    let changes: Vec<Signed> = vectors
        .signed
        .iter()
        .filter(|vector| !vector.what.ends_with("offer"))
        .map(|vector| from_slice(&unhex(&vector.envelope), &DEFAULT_LIMITS).expect("an envelope"))
        .collect();
    let offers = vectors.signed.iter().filter(|vector| vector.what.ends_with("offer"));
    for vector in offers {
        let offer: Signed = from_slice(&unhex(&vector.envelope), &DEFAULT_LIMITS).expect("an envelope");
        OfferedThing::read(&offer).expect("a good offer");
        assert_eq!(Some(check_number(&offer)), vector.check_number);
    }
    for receipt in keeper.receive(changes).expect("memory") {
        // The second fleet's beginning is not among them, so what follows it waits.
        assert!(matches!(receipt.outcome, Outcome::Kept | Outcome::Waiting(_)), "{receipt:?}");
    }
    for vector in &vectors.refused {
        let signed: Signed = from_slice(&unhex(&vector.envelope), &DEFAULT_LIMITS).expect("an envelope");
        let refusal: Refusal = OfferedThing::read(&signed).expect_err(&vector.what);
        assert_eq!(refusal.to_string(), vector.why, "{}", vector.what);
    }
}

#[test]
#[ignore = "writes vectors.json"]
fn write() {
    let text = serde_json::to_string_pretty(&made()).expect("json");
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors.json"), text + "\n").expect("write the vectors");
}
