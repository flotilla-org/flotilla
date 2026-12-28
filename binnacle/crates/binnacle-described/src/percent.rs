//! Percent-encoding, as links and addresses carry text.

/// `text` percent-encoded but for RFC 3986's unreserved characters.
pub use rigging_address::encode as encoded;

/// `value` with its percent-encoding undone; `None` for a malformed escape or
/// where that is not text.
pub fn decoded(value: &str) -> Option<String> {
    rigging_address::decode_lenient(value).ok()
}
