//! The link of an inbox: a list over Flotilla's `inbox` table
//! (docs/core/sidebar-design/inbox.md).
use binnacle_described::{address_kind, encoded};

use crate::subjects::seat;
use crate::{row_at, Link};

const NAMESPACE: &str = "flotilla";
const TABLE: &str = "inbox";

/// What waits on a participant, first; the table has these states.
const VIEWS: [(&str, &str); 3] = [("Waiting", "waiting"), ("Set aside", "set aside"), ("Everything", "")];

/// The link of the inbox of the participant at `address`, or of the person
/// reading it when empty.
pub fn link(address: &str) -> String {
    let mut link = format!("flotilla:/tables/{TABLE}?namespace={NAMESPACE}&rows=list&sort=-state,-at");
    match address {
        "" => link.push_str(&format!("&reader=to&empty={}", encoded("Nothing is waiting on you."))),
        _ => link.push_str(&format!("&where={}", encoded(&format!("to == {}", serde_json::json!(address))))),
    }
    for (at, (label, value)) in VIEWS.iter().enumerate() {
        let label = if at == 0 && address.is_empty() { "Waiting on you" } else { label };
        link.push_str(&format!("&tab={}", encoded(&format!("state:{label}:{value}"))));
    }
    link
}

/// The link of the message at `address` alone, in whatever state it is.
pub fn message_link(address: &str) -> String {
    format!("flotilla:/tables/{TABLE}?namespace={NAMESPACE}&rows=list&where={}", encoded(&row_at(address)))
}

/// Whose inbox `link` is, where that is not whoever is reading: the address
/// [`link`] was given.
pub(crate) fn addressee(link: &Link) -> Option<String> {
    let [to] = link.wheres.as_slice() else { return None };
    let to = to.strip_prefix("to == ").filter(|_| link.table == TABLE && !link.own)?;
    serde_json::from_str(to).ok()
}

/// Whether messages can be sent to the subject at `address`: a session's
/// crew member is one, whatever launch fills its seat.
pub fn has_one(kind: &str, address: &str) -> bool {
    kind == "session" && address_kind(seat(address)) == Some("role")
}
