//! Opening an envelope: its signatures, then everything about it that doesn't depend on any other
//! change.

use std::collections::BTreeSet;

use serde::{Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::{
    ChangeId, Device, DeviceAction, DeviceChange, FleetId, Key, Membership, Offer, OfferedThing, PersonId, Record, Refusal, RosterAction,
    RosterChange, Signed, Unsigned, Worker,
    envelope::{Content, LIMITS},
    ids::is_lower_hex,
    rules::person_worked_for,
};

pub(crate) const DEVICE_CHANGE: &str = "application/vnd.muster.device-change.v1+cbor";
pub(crate) const ROSTER_CHANGE: &str = "application/vnd.muster.roster-change.v1+cbor";
pub(crate) const OFFER: &str = "application/vnd.muster.offer.v1+cbor";

/// A change whose own signatures and contents are good, with the offers it holds opened too.
#[derive(Clone, Debug)]
pub(crate) struct Opened {
    pub id: ChangeId,
    pub record: Record,
    pub signed: Signed,
    pub body: Body,
}

#[derive(Clone, Debug)]
pub(crate) enum Body {
    Device(DeviceChange, Vec<OpenedOffer<Device>>),
    Roster(RosterChange, Option<RosterOffer>),
}

impl Body {
    /// Whether this leaves every change held before it counting, or not, as it did, and every
    /// device listed that was. Those that don't can bring back a removal or a settlement that did
    /// not count, or end one that did.
    pub fn only_adds(&self) -> bool {
        match self {
            Self::Device(change, _) => matches!(change.action, DeviceAction::Begin { .. }),
            Self::Roster(change, _) => !matches!(change.action, RosterAction::Settle { .. } | RosterAction::RemovePerson { .. }),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OpenedOffer<T> {
    pub id: ChangeId,
    pub to: ChangeId,
    pub offer: T,
}

#[derive(Clone, Debug)]
pub(crate) enum RosterOffer {
    /// With the key that signed it, which only the person's device list can vouch for.
    Person(OpenedOffer<Membership>, Key),
    Worker(OpenedOffer<Worker>),
}

pub(crate) fn open(signed: Signed) -> Result<Opened, Refusal> {
    let id = signed.id();
    let (record, body) = match signed.payload_type.as_str() {
        DEVICE_CHANGE => {
            let change: DeviceChange = signed.open(DEVICE_CHANGE, device_change_signers)?;
            let person = change.list.clone().unwrap_or_else(|| PersonId(id.clone()));
            let offers = open_offers_of_device_change(&change)?;
            (Record::DeviceList(person), Body::Device(change, offers))
        }
        ROSTER_CHANGE => {
            let change: RosterChange = signed.open(ROSTER_CHANGE, roster_change_signers)?;
            let fleet = change.roster.clone().unwrap_or_else(|| FleetId(id.clone()));
            let offer = open_offer_of_roster_change(&change)?;
            (Record::Roster(fleet), Body::Roster(change, offer))
        }
        other => return Err(Refusal::PayloadType(other.to_owned())),
    };
    Ok(Opened { id, record, signed, body })
}

pub(crate) fn open_offers_of_device_change(change: &DeviceChange) -> Result<Vec<OpenedOffer<Device>>, Refusal> {
    match &change.action {
        DeviceAction::AddDevice { offer } => Ok(vec![open_offer(offer, device_signers)?]),
        DeviceAction::Recover { devices, .. } => {
            let offers = devices.iter().map(|offer| open_offer(offer, device_signers)).collect::<Result<Vec<_>, _>>()?;
            distinct(offers.iter().map(|offer| &offer.offer.key))?;
            Ok(offers)
        }
        _ => Ok(vec![]),
    }
}

pub(crate) fn open_offer_of_roster_change(change: &RosterChange) -> Result<Option<RosterOffer>, Refusal> {
    Ok(match &change.action {
        RosterAction::AddPerson { offer } => Some(open_membership(offer)?),
        RosterAction::AddWorker { offer } => Some(RosterOffer::Worker(open_offer(offer, worker_signers)?)),
        _ => None,
    })
}

/// Checks a change to a device list, and says who must sign it.
pub(crate) fn device_change_signers(change: &DeviceChange) -> Result<Vec<Key>, Refusal> {
    time(&change.at)?;
    let begins = matches!(change.action, DeviceAction::Begin { .. });
    if begins != change.list.is_none() || begins != change.after.is_empty() {
        return Err(Refusal::MisplacedBeginning);
    }
    let mut signers = vec![change.by.clone()];
    match &change.action {
        DeviceAction::Begin { device, code } => {
            if change.by != device.key {
                return Err(Refusal::BeganByAnother);
            }
            signers = device_signers(device)?;
            distinct(device.keys().chain([code]))?;
        }
        DeviceAction::RemoveDevice { device } => {
            device.verifying()?;
            if *device == change.by {
                return Err(Refusal::RemovesItself);
            }
        }
        DeviceAction::Recover { code, .. } => distinct([code])?,
        DeviceAction::AddDevice { .. } | DeviceAction::Unknown => {}
    }
    Ok(signers)
}

/// Checks a change to a roster, and says who must sign it.
pub(crate) fn roster_change_signers(change: &RosterChange) -> Result<Vec<Key>, Refusal> {
    time(&change.at)?;
    let begins = matches!(change.action, RosterAction::Begin { .. });
    if begins != change.roster.is_none() || begins != change.after.is_empty() {
        return Err(Refusal::MisplacedBeginning);
    }
    match &change.action {
        RosterAction::Begin { label: text, nonce: random, first } => {
            label(text)?;
            nonce(random)?;
            if first.person != change.by.person {
                return Err(Refusal::BeganByAnother);
            }
        }
        RosterAction::Settle { heads, .. } if heads.is_empty() => return Err(Refusal::SettlesOnNothing),
        _ => {}
    }
    Ok(vec![change.by.device.clone()])
}

impl Content for DeviceChange {
    fn understood(&self) -> bool {
        self.action != DeviceAction::Unknown
    }
}

impl Content for RosterChange {
    fn understood(&self) -> bool {
        self.action != RosterAction::Unknown
    }
}

impl<T: Serialize + DeserializeOwned> Content for Offer<T> {}

fn open_offer<T: Serialize + DeserializeOwned>(
    signed: &Signed,
    signers: impl FnOnce(&T) -> Result<Vec<Key>, Refusal>,
) -> Result<OpenedOffer<T>, Refusal> {
    let offer: Offer<T> = signed.open(OFFER, |offer: &Offer<T>| {
        nonce(&offer.nonce)?;
        signers(&offer.offer)
    })?;
    Ok(OpenedOffer { id: signed.id(), to: offer.to, offer: offer.offer })
}

pub(crate) fn open_membership(signed: &Signed) -> Result<RosterOffer, Refusal> {
    // Which of the person's devices signed it is not said inside, so it is the one that did.
    let [by] = signed.signatures.as_slice() else {
        let extra = signed.signatures.get(1).map(|signature| Refusal::ExtraSignature(signature.key.clone()));
        return Err(extra.unwrap_or_else(|| Refusal::Unreadable("the offer has no signature".into())));
    };
    let offer = open_offer(signed, |_: &Membership| Ok(vec![by.key.clone()]))?;
    Ok(RosterOffer::Person(offer, by.key.clone()))
}

fn device_signers(device: &Device) -> Result<Vec<Key>, Refusal> {
    label(&device.label)?;
    distinct(device.keys())?;
    Ok(device.keys().cloned().collect())
}

fn worker_signers(worker: &Worker) -> Result<Vec<Key>, Refusal> {
    label(&worker.label)?;
    if worker.keys.is_empty() {
        return Err(Refusal::NoKeys);
    }
    distinct(&worker.keys)?;
    person_worked_for(worker)?;
    Ok(worker.keys.clone())
}

/// What a change is about, as the change alone says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub id: ChangeId,
    pub record: Record,
    /// The person a roster's change brings in, or settles on: whose device list judging it needs.
    pub person: Option<PersonId>,
    /// The label a roster's first change gives its fleet.
    pub label: Option<String>,
}

impl Signed {
    /// What this change is about, once its own signatures and contents are found good. Whether a
    /// keeper would take it rests on what the keeper holds.
    pub fn about(&self) -> Result<About, Refusal> {
        let Opened { id, record, body, .. } = open(self.clone())?;
        let (person, label) = match body {
            Body::Roster(change, offer) => match (change.action, offer) {
                (RosterAction::Begin { first, label, .. }, _) => (Some(first.person), Some(label)),
                (RosterAction::Settle { person, .. }, _) => (Some(person), None),
                (_, Some(RosterOffer::Person(offer, _))) => (Some(offer.offer.person), None),
                _ => (None, None),
            },
            Body::Device(..) => (None, None),
        };
        Ok(About { id, record, person, label })
    }
}

impl Unsigned {
    /// Reads what a device asks one of its other keys to sign: its person's first change, or an
    /// offer of itself. Anything else is refused, so whoever holds that key, such as Tender, signs
    /// nothing a device could sign alone, and signs only for a device that lists the key.
    pub fn of_device(payload_type: &str, payload: &[u8]) -> Result<(Self, Device), Refusal> {
        let (draft, device) = match payload_type {
            DEVICE_CHANGE => {
                let change: DeviceChange = read(payload)?;
                let signers = device_change_signers(&change)?;
                let draft = Self::new(DEVICE_CHANGE, &change, signers)?;
                let DeviceAction::Begin { device, .. } = change.action else {
                    return Err(Refusal::MisplacedBeginning);
                };
                (draft, device)
            }
            OFFER => {
                let offer: Offer<Device> = read(payload)?;
                (offer.draft()?, offer.offer)
            }
            other => return Err(Refusal::PayloadType(other.to_owned())),
        };
        if draft.payload() == payload { Ok((draft, device)) } else { Err(Refusal::OddlyEncoded) }
    }
}

fn read<T: DeserializeOwned>(payload: &[u8]) -> Result<T, Refusal> {
    flotilla_cbor::from_slice(payload, &LIMITS).map_err(|error| Refusal::Unreadable(error.to_string()))
}

impl OfferedThing {
    /// Reads an offer, to show it to whoever may approve it: whom it is to, and what it holds.
    pub fn read(signed: &Signed) -> Result<(ChangeId, Self), Refusal> {
        // The three hold different fields, so at most one of them reads.
        match open_offer(signed, device_signers) {
            Ok(offer) => return Ok((offer.to, Self::Device(offer.offer))),
            Err(Refusal::Unreadable(_)) => {}
            Err(refusal) => return Err(refusal),
        }
        match open_offer(signed, worker_signers) {
            Ok(offer) => return Ok((offer.to, Self::Worker(offer.offer))),
            Err(Refusal::Unreadable(_)) => {}
            Err(refusal) => return Err(refusal),
        }
        match open_membership(signed)? {
            RosterOffer::Person(offer, by) => Ok((offer.to, Self::Membership(offer.offer, by))),
            RosterOffer::Worker(_) => unreachable!("a membership was opened"),
        }
    }
}

impl Offer<Device> {
    /// To be signed by every key of the device.
    pub fn draft(&self) -> Result<Unsigned, Refusal> {
        nonce(&self.nonce)?;
        Unsigned::new(OFFER, self, device_signers(&self.offer)?)
    }
}

impl Offer<Worker> {
    /// To be signed by every key of the agent or service.
    pub fn draft(&self) -> Result<Unsigned, Refusal> {
        nonce(&self.nonce)?;
        Unsigned::new(OFFER, self, worker_signers(&self.offer)?)
    }
}

impl Offer<Membership> {
    /// To be signed by `device`, one of the person's.
    pub fn draft(&self, device: &Key) -> Result<Unsigned, Refusal> {
        nonce(&self.nonce)?;
        Unsigned::new(OFFER, self, vec![device.clone()])
    }
}

/// The 24 digits both screens show for one offer, in groups of four. An offer swapped on its way
/// gives other digits, and finding one that gives the same takes about 2^79 tries.
pub fn check_number(offer: &Signed) -> String {
    let digest = Sha256::digest(format!("muster check number v1 {}", offer.id()));
    let number = u128::from_be_bytes(digest[..16].try_into().expect("16 of 32 bytes")) % 10u128.pow(24);
    let digits = format!("{number:024}");
    [0, 4, 8, 12, 16, 20].map(|start| &digits[start..start + 4]).join(" ")
}

/// Every key usable, and none there twice.
fn distinct<'a>(keys: impl IntoIterator<Item = &'a Key>) -> Result<(), Refusal> {
    let mut seen = BTreeSet::new();
    for key in keys {
        key.verifying()?;
        if !seen.insert(key) {
            return Err(Refusal::RepeatedKey(key.clone()));
        }
    }
    Ok(())
}

/// A label is shown beside a decision to trust something, so it can't hide or reorder text.
fn label(text: &str) -> Result<(), Refusal> {
    let invisible = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{180b}'..='\u{180d}' | '\u{2800}' | '\u{fff9}'..='\u{fffb}' | '\u{1d173}'..='\u{1d17a}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180e}' | '\u{3164}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let good = (1..=64).contains(&text.chars().count()) && !text.trim().is_empty() && !text.contains(invisible);
    if good { Ok(()) } else { Err(Refusal::BadLabel) }
}

fn nonce(text: &str) -> Result<(), Refusal> {
    if text.len() == 32 && is_lower_hex(text) { Ok(()) } else { Err(Refusal::BadNonce) }
}

fn time(text: &str) -> Result<(), Refusal> {
    let good = (1..=40).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic() || byte == b' ');
    if good { Ok(()) } else { Err(Refusal::BadTime) }
}
