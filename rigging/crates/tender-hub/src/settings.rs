//! Which places a hub has, and the key it proves at each.

use std::{
    collections::BTreeMap,
    fmt::{self, Debug, Formatter},
};

use sha2::{Digest, Sha256};
use tender_protocol::Key;
use tender_types::Fingerprint;

const LABEL: &[u8] = b"tender-hub-place-v1";

/// A fleet's place.
#[derive(Clone, Debug)]
pub struct Vouched {
    /// The key that the hub proves there. Its fingerprint is the place's name.
    pub key: Key,
    /// The home that is in before anyone has said who else is.
    pub first_home: Fingerprint,
}

/// Who may have a place. So far whoever runs the hub names each fleet's first
/// home; another way to vouch for one would be asked here too.
#[derive(Clone)]
pub struct Settings {
    secret: [u8; 32],
    named: BTreeMap<Fingerprint, Fingerprint>,
}

/// Nothing of its secret.
impl Debug for Settings {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings").field("named", &self.named).finish_non_exhaustive()
    }
}

impl Settings {
    /// Every place's address is made from `secret`: another one changes them all.
    pub fn new(secret: [u8; 32], first_homes: impl IntoIterator<Item = Fingerprint>) -> Self {
        let named = first_homes.into_iter().map(|home| (key(&secret, &home).fingerprint(), home)).collect();
        Self { secret, named }
    }

    pub fn place(&self, place: &Fingerprint) -> Option<Vouched> {
        let first_home = self.named.get(place)?.clone();
        Some(Vouched { key: key(&self.secret, &first_home), first_home })
    }

    pub fn places(&self) -> impl Iterator<Item = &Fingerprint> {
        self.named.keys()
    }

    /// The place of the fleet that began with `first_home`.
    pub fn place_of(&self, first_home: &Fingerprint) -> Option<&Fingerprint> {
        self.named.iter().find(|(_, home)| *home == first_home).map(|(place, _)| place)
    }
}

/// A hub's secret from its 64 hex digits.
pub fn secret(text: &str) -> Option<[u8; 32]> {
    let digits = (text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(text)?;
    let mut secret = [0; 32];
    for (index, byte) in secret.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digits[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(secret)
}

fn key(secret: &[u8; 32], first_home: &Fingerprint) -> Key {
    let digest = Sha256::new().chain_update(LABEL).chain_update(secret).chain_update(&first_home.0).finalize();
    Key::from_secret(digest.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_first_home_has_a_place_of_its_own() {
        let [one, other, unnamed] = ["a", "b", "c"].map(|home| Fingerprint(home.repeat(64)));
        let settings = Settings::new([1; 32], [one.clone(), other.clone()]);
        let places = [&one, &other].map(|home| settings.place_of(home).expect("named").clone());
        assert_ne!(places[0], places[1]);
        for (place, home) in places.iter().zip([&one, &other]) {
            let vouched = settings.place(place).expect("vouched for");
            assert_eq!((&vouched.key.fingerprint(), &vouched.first_home), (place, home));
        }
        assert_eq!(settings.place_of(&unnamed), None);
        assert!(settings.place(&unnamed).is_none());
        assert_eq!(super::secret(&"0f".repeat(32)), Some([15; 32]));
        assert_eq!(super::secret(&"+f".repeat(32)), None);
        let another = Settings::new([2; 32], [one.clone()]);
        assert_ne!(another.place_of(&one), Some(&places[0]), "the secret makes the address");
    }
}
