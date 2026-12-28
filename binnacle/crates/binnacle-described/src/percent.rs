//! Percent-encoding, as links and addresses carry text.

/// `text` percent-encoded but for RFC 3986's unreserved characters.
pub use rigging_address::encode as encoded;

/// `value` with its percent-encoding undone; `None` for a malformed escape or
/// where that is not text.
pub fn decoded(value: &str) -> Option<String> {
    rigging_address::decode_lenient(value).ok()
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
