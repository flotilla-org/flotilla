use crate::{Address, Condition};

/// The canonical spelling of `text`, an address or a condition, where it is another: for text
/// compared or indexed as it is held, without parsing it. `None` when `text` needs no change, or
/// is neither.
///
/// Shim `address-of-qualifier`: only an artifact's address has a second spelling, by an `of:` read
/// as `about:`, or by a subject itself such an address ([`crate::held_subject`]).
pub fn respell(text: &str) -> Option<String> {
    // The `about:` of an address held as a subject is encoded.
    if !text.contains("/of:") && !text.contains("about%") {
        return None;
    }
    let address = text.parse::<Address>().map(|address| address.to_string());
    let canonical = address.or_else(|_| text.parse::<Condition>().map(|condition| condition.to_string())).ok()?;
    (canonical != text).then_some(canonical)
}
