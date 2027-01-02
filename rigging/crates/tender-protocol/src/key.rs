use std::fmt::{self, Debug, Formatter};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};
use tender_types::{Fingerprint, PublicKey};

/// An instance's or a device's own key, apart from any SSH key, account name
/// or route. What kind it is stays in this crate, so that another can be added.
#[derive(Clone)]
pub struct Key(SigningKey);

impl Key {
    /// An Ed25519 key from its 32 secret bytes.
    pub fn from_secret(bytes: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&bytes))
    }

    pub fn fingerprint(&self) -> Fingerprint {
        fingerprint(&self.public_bytes())
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey::from_bytes(&self.public_bytes())
    }

    /// Signs `message` as it is. The handshake signs messages that start with
    /// `tender-ssh-v1` or `caller`, and TLS 1.3 ones that start with 64 spaces,
    /// so nothing else may sign one that does.
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.0.sign(message).to_bytes()
    }

    /// The Ed25519 public key as it is, for a message that carries it so.
    pub fn public_bytes(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }
}

/// Whose it is, and nothing of its secret.
impl Debug for Key {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "Key({})", self.fingerprint().0)
    }
}

pub(crate) fn fingerprint(key: &[u8; 32]) -> Fingerprint {
    Fingerprint(Sha256::digest(key).iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether the holder of `key` signed `message`.
pub(crate) fn signed(key: &[u8; 32], message: &[u8], signature: &[u8]) -> bool {
    let (Ok(key), Ok(signature)) = (VerifyingKey::from_bytes(key), Signature::from_slice(signature)) else { return false };
    key.verify(message, &signature).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Logged by mistake, a key says whose it is and nothing more.
    #[test]
    fn a_key_prints_nothing_of_its_secret() {
        let key = Key::from_secret([7; 32]);
        assert_eq!(format!("{key:?}"), format!("Key({})", key.fingerprint().0));
    }
}
