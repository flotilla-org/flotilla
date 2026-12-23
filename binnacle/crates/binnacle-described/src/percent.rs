//! Percent-encoding, as links and addresses carry text.

/// `text` percent-encoded but for RFC 3986's unreserved characters.
pub fn encoded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `value` with its percent-encoding undone; `None` for a malformed escape or
/// where that is not text.
pub fn decoded(value: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(value.len());
    let mut rest = value.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => {
                let mut digit = || char::from(rest.next()?).to_digit(16);
                (digit()? * 16 + digit()?) as u8
            }
            other => other,
        });
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::decoded;

    #[test]
    fn escapes_decode_only_from_two_hex_digits() {
        assert_eq!(
            decoded("flotilla-org%2Fcleat").as_deref(),
            Some("flotilla-org/cleat")
        );
        assert_eq!(decoded("%e2%9c%93").as_deref(), Some("\u{2713}"));
        for bad in ["a%+1", "a%2", "a%zz", "%ff"] {
            assert_eq!(decoded(bad), None, "{bad}");
        }
    }
}
