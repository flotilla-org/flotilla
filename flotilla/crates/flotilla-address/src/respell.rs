use crate::{Address, Condition};

/// The canonical spelling of `text`, an address or a condition, where it is another: for text
/// compared or indexed as it is held, without parsing it. `None` when `text` needs no change, or
/// is neither.
///
/// Shim `address-about-qualifier`: only an artifact's `about:`, read as `of:`, has a second spelling.
pub fn respell(text: &str) -> Option<String> {
    if !text.contains("/about:") {
        return None;
    }
    let address = text.parse::<Address>().map(|address| address.to_string());
    let canonical = address.or_else(|_| text.parse::<Condition>().map(|condition| condition.to_string())).ok()?;
    (canonical != text).then_some(canonical)
}
