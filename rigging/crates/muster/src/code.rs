use bip39::{Language, Mnemonic};
use hkdf::Hkdf;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::SecretKey;

const INFO: &[u8] = b"muster recovery code v1";

/// A person's recovery code: 128 random bits, written down as 12 BIP 39 words.
///
/// Its key comes from the bits themselves by HKDF-SHA256, not by BIP 39's own derivation, so the
/// words are no use as a wallet and a wallet's words are no use here.
#[derive(Clone)]
pub struct RecoveryCode(Zeroizing<[u8; 16]>);

/// Why words are not a recovery code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotACode {
    #[error("a recovery code is 12 words, not {0}")]
    WordCount(usize),
    /// Counted from 1.
    #[error("word {0} is not on the list")]
    UnknownWord(usize),
    #[error("one of the words is wrong, or two are swapped")]
    Checksum,
}

impl RecoveryCode {
    /// The code made from 16 random bytes.
    pub fn from_entropy(entropy: [u8; 16]) -> Self {
        Self(Zeroizing::new(entropy))
    }

    /// Reads words as a person types them: any case, any spacing.
    pub fn from_words(words: &str) -> Result<Self, NotACode> {
        let mut words = Zeroizing::new(words.split_whitespace().flat_map(|word| [" ", word]).skip(1).collect::<String>());
        words.make_ascii_lowercase();
        let count = words.split(' ').filter(|word| !word.is_empty()).count();
        if count != 12 {
            return Err(NotACode::WordCount(count));
        }
        let mnemonic = Mnemonic::parse_in_normalized(Language::English, &words).map_err(|error| match error {
            bip39::Error::UnknownWord(index) => NotACode::UnknownWord(index + 1),
            _ => NotACode::Checksum,
        })?;
        let bytes = Zeroizing::new(mnemonic.to_entropy_array().0);
        Ok(Self::from_entropy(bytes[..16].try_into().expect("12 words hold 16 bytes")))
    }

    /// The words to write down.
    pub fn words(&self) -> Zeroizing<String> {
        Zeroizing::new(Mnemonic::from_entropy(self.0.as_ref()).expect("16 bytes make 12 words").to_string())
    }

    /// The code's key. Only its public half is ever recorded.
    pub fn secret(&self) -> SecretKey {
        let mut seed = Zeroizing::new([0; 32]);
        Hkdf::<Sha256>::new(None, self.0.as_ref()).expand(INFO, seed.as_mut()).expect("32 bytes is a length HKDF gives");
        SecretKey::from_seed(*seed)
    }
}
