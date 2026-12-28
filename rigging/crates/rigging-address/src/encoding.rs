//! Canonical percent-encoding of one segment value.
//!
//! Only RFC 3986 unreserved bytes (`A–Z a–z 0–9 - . _ ~`) stay bare. Every
//! other byte of the UTF-8 value is written `%XX` with uppercase hex, so one
//! value has exactly one spelling and an encoded value never contains `/`,
//! `:`, `@` or a space.

use crate::Error;

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

/// Appends the canonical encoding of `value` to `out`.
pub(crate) fn encode_into(value: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for byte in value.bytes() {
        if is_unreserved(byte) {
            out.push(char::from(byte));
        } else {
            out.extend(['%', char::from(HEX[usize::from(byte >> 4)]), char::from(HEX[usize::from(byte & 15)])]);
        }
    }
}

/// The canonical encoding of `value`.
pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    encode_into(value, &mut out);
    out
}

/// Decodes a value that must already be in canonical form.
///
/// Refuses lowercase hex, an escape of an unreserved byte, a bare reserved
/// byte, a truncated escape and an escape sequence that is not UTF-8.
pub fn decode_canonical(encoded: &str) -> Result<String, Error> {
    decode(encoded, true)
}

/// Decodes a value typed by a person, or read without checking its address:
/// escapes may use either hex case and may escape unreserved bytes. Bare
/// reserved bytes are kept as written.
pub fn decode_lenient(encoded: &str) -> Result<String, Error> {
    decode(encoded, false)
}

fn decode(encoded: &str, canonical: bool) -> Result<String, Error> {
    let non_canonical = || Error::NonCanonicalEncoding(encoded.to_string());
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            let digits = bytes.get(index + 1..index + 3).ok_or_else(|| Error::InvalidEscape(encoded.to_string()))?;
            let value = hex_pair(digits, canonical).ok_or_else(|| {
                if hex_pair(digits, false).is_some() { non_canonical() } else { Error::InvalidEscape(encoded.to_string()) }
            })?;
            if canonical && is_unreserved(value) {
                return Err(non_canonical());
            }
            out.push(value);
            index += 3;
        } else {
            if canonical && !is_unreserved(byte) {
                return Err(non_canonical());
            }
            out.push(byte);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Error::InvalidEscape(encoded.to_string()))
}

fn hex_pair(digits: &[u8], uppercase_only: bool) -> Option<u8> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' if !uppercase_only => Some(byte - b'a' + 10),
        _ => None,
    };
    Some((digit(digits[0])? << 4) | digit(digits[1])?)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Only unreserved bytes stay bare; everything else is encoded with uppercase
    // hex. Addresses are stored, so this is fixed. All of ASCII, and characters of two to four
    // bytes.
    #[test]
    fn encodes_every_reserved_byte_with_uppercase_hex() {
        let ascii: String = (0..=127_u8).map(char::from).collect();
        assert_eq!(
            encode(&ascii),
            "%00%01%02%03%04%05%06%07%08%09%0A%0B%0C%0D%0E%0F%10%11%12%13%14%15%16%17%18%19%1A%1B%1C%1D%1E%1F\
             %20%21%22%23%24%25%26%27%28%29%2A%2B%2C-.%2F0123456789%3A%3B%3C%3D%3E%3F%40\
             ABCDEFGHIJKLMNOPQRSTUVWXYZ%5B%5C%5D%5E_%60abcdefghijklmnopqrstuvwxyz%7B%7C%7D~%7F"
        );
        assert_eq!(encode("é中🚀"), "%C3%A9%E4%B8%AD%F0%9F%9A%80");
    }

    // The parser refuses non-canonical input in stored data.
    #[test]
    fn canonical_decode_refuses_every_other_spelling() {
        for spelling in ["a%2fb", "a%41", "a b", "a/b", "a:b", "%", "%2", "%G0", "%FF"] {
            assert!(decode_canonical(spelling).is_err(), "{spelling:?} must be refused");
        }
        assert_eq!(decode_canonical("a%2Fb").as_deref(), Ok("a/b"));
    }

    #[test]
    fn lenient_decode_accepts_lowercase_hex_and_redundant_escapes() {
        assert_eq!(decode_lenient("a%2fb%41").as_deref(), Ok("a/bA"));
        for malformed in ["a%+1", "a%2", "a%zz", "%ff"] {
            assert!(decode_lenient(malformed).is_err(), "{malformed}");
        }
    }
}
