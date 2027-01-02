//! A tag value in the narrow form vendors' labels take. Archil's label values
//! hold letters, digits, `.`, `_` and `-`; Sprites' labels the same and `:`.
//! A drydock label is arbitrary text (flotilla's carry `/`, spaces and `#`),
//! so a module that keeps it as a vendor label encodes it reversibly here and
//! decodes it on the way back, and the label reads back as it was written. A
//! vendor's length limit counts the encoded form: a module refuses a value
//! that does not fit, never cuts it.

/// `value` in characters every such label takes: letters, digits, `.` and `-`
/// as they are, and every other byte of its UTF-8 (`_` included) as `_` and
/// two lowercase hex digits.
pub fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if plain(byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("_{byte:02x}"));
        }
    }
    encoded
}

/// The value [`encode`] made, or none when `encoded` is not exactly what it
/// would make of some text: a label drydock did not write.
pub fn decode(encoded: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&first, tail)) = rest.split_first() {
        if plain(first) {
            bytes.push(first);
            rest = tail;
            continue;
        }
        let (&[b'_', high, low], tail) = rest.split_first_chunk::<3>()? else { return None };
        let hex = |d: u8| match d {
            b'0'..=b'9' => Some(d - b'0'),
            b'a'..=b'f' => Some(d - b'a' + 10),
            _ => None,
        };
        let byte = hex(high)? << 4 | hex(low)?;
        if plain(byte) {
            return None;
        }
        bytes.push(byte);
        rest = tail;
    }
    String::from_utf8(bytes).ok().filter(|value| !value.is_empty())
}

/// A byte a label carries as itself.
fn plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;

    // Letters, digits, `.` and `-` stay; every other byte, `_` and each byte
    // of a multibyte character included, is `_` and its hex; the result
    // decodes to the value.
    #[test]
    fn values_round_trip_in_label_characters() {
        for (value, encoded) in [("crew-1.a", "crew-1.a"), ("check/archil #2", "check_2farchil_20_232"), ("a_b", "a_5fb"), ("é", "_c3_a9")]
        {
            assert_eq!(encode(value), encoded);
            assert_eq!(decode(encoded).as_deref(), Some(value));
        }
    }

    // A label drydock did not write does not decode: an escaped plain byte,
    // uppercase or short hex, a bare `_`, bytes that are not UTF-8, nothing.
    #[test]
    fn only_what_encode_makes_decodes() {
        for foreign in ["_61", "_2F", "_2", "a_", "_ff", "", "a b"] {
            assert_eq!(decode(foreign), None, "{foreign:?}");
        }
    }
}
