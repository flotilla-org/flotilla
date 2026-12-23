//! The link of an inbox: a list over Flotilla's `inbox` table
//! (docs/core/sidebar-design/inbox.md).
use binnacle_described::address_kind;

use crate::described::encode;
use crate::subjects::seat;

const NAMESPACE: &str = "flotilla";

/// What waits on a participant, first; the table has these states.
const VIEWS: [(&str, &str); 3] = [("Waiting", "waiting"), ("Set aside", "set aside"), ("Everything", "")];

/// The link of the inbox of the participant at `address`, or of the person
/// reading it when empty.
pub fn link(address: &str) -> String {
    let mut link = format!("flotilla:/tables/inbox?namespace={NAMESPACE}&rows=list&sort=-state,-at");
    match address {
        "" => link.push_str(&format!("&reader=to&empty={}", encode("Nothing is waiting on you."))),
        _ => link.push_str(&format!("&where={}", encode(&format!("to == {}", serde_json::json!(address))))),
    }
    for (at, (label, value)) in VIEWS.iter().enumerate() {
        let label = if at == 0 && address.is_empty() { "Waiting on you" } else { label };
        link.push_str(&format!("&tab={}", encode(&format!("state:{label}:{value}"))));
    }
    link
}

/// Whether messages can be sent to the subject at `address`: a session's
/// crew member is one, whatever launch fills its seat.
pub fn has_one(kind: &str, address: &str) -> bool {
    kind == "session" && address_kind(seat(address)) == Some("role")
}

/// The link of what waits on the person reading it, for a summary of it.
pub fn waiting() -> String {
    format!("flotilla:/tables/inbox?namespace={NAMESPACE}&rows=list&sort=-at&reader=to&where={}", encode("state == \"waiting\""))
}
