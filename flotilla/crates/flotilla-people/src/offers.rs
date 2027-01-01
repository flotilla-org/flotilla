//! Offers as text someone copies from one machine to another. An offer is signed and is good for
//! one person or fleet, so it is no secret: but one swapped on its way would be another device's, and
//! the number both machines show for it says whether it was.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use flotilla_cbor::DEFAULT_LIMITS;
use flotilla_muster::muster::{check_number, Signed};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "flotilla-offer-";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packet {
    pub offer: Signed,
    /// The changes whoever approves needs to have: a person's device list, with their offer to join.
    #[serde(default)]
    pub with: Vec<Signed>,
}

impl Packet {
    pub fn text(&self) -> Result<String, String> {
        let bytes = flotilla_cbor::to_vec(self, &DEFAULT_LIMITS).map_err(|error| error.to_string())?;
        Ok(format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// Reads one, whatever line breaks it gathered on its way.
    pub fn read(text: &str) -> Result<Self, String> {
        let text: String = text.split_whitespace().collect();
        let encoded = text.strip_prefix(PREFIX).ok_or_else(|| format!("that is not an offer: one starts with {PREFIX}"))?;
        let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| "that offer is damaged or cut short".to_owned())?;
        flotilla_cbor::from_slice(&bytes, &DEFAULT_LIMITS).map_err(|_| "that offer is damaged or cut short".to_owned())
    }

    pub fn check_number(&self) -> String {
        check_number(&self.offer)
    }
}
