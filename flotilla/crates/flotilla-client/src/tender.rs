//! A home's front door as a client's daemon: the publication flotillad makes of it, reached at this
//! machine's Binding. When the Binding cannot be used, this account's Tender says why.

use std::{fmt, path::Path, time::Duration};

use flotilla_protocol::result_set::front_door;
use rigging_stream::{local, ByteStream};
use tender_client::TenderControl;
use tender_types::{
    api::{BindingEntry, Diagnostics, PeerState},
    paths::control_socket,
    Binding, BindingState, Fingerprint, PublicationId, UnavailableReason,
};

/// How long this account's Tender may take to say how a Binding stands.
const TENDER_ANSWERS: Duration = Duration::from_secs(5);

/// The front door of a home of a fleet, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenderEndpoint(Binding);

impl fmt::Display for TenderEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.publication)
    }
}

impl TenderEndpoint {
    /// Parse a front door's publication, bound by the Tender whose runtime directory is `runtime`.
    pub fn parse(spec: &str, runtime: &Path) -> Result<Self, String> {
        match spec.parse::<PublicationId>() {
            Ok(id) if id.scope.owner().is_some() && front_door(&id.name).is_some() => Ok(Self(Binding::new(id, runtime))),
            _ => Err(format!("{spec:?} is not a daemon's front door: expected tender/<fingerprint>:flotilla/http/<fleet>/<home>")),
        }
    }

    /// The Binding's Local Endpoint, which speaks what the home's own socket does.
    pub fn local_endpoint(&self) -> &Path {
        &self.0.endpoint
    }

    /// A stream to the front door, or why this machine has none and what to do about it.
    pub async fn open(&self) -> Result<ByteStream, String> {
        if let Some(refusal) = self.refusal().await {
            return Err(refusal);
        }
        local::connect(self.local_endpoint()).await.map_err(|error| format!("cannot reach {self}: {error}"))
    }

    /// Why the Binding cannot be used now; `None` when it can.
    async fn refusal(&self) -> Option<String> {
        let asked = async {
            let control = TenderControl::open(&self.0.runtime)?;
            // The Bindings last: a home already followed by then has its Binding.
            let diagnostics = control.diagnostics().await.map_err(|error| error.to_string())?;
            let bindings = control.bindings().await.map_err(|error| error.to_string())?;
            Ok::<_, String>((diagnostics, bindings))
        };
        let answer = tokio::time::timeout(TENDER_ANSWERS, asked).await;
        match answer.unwrap_or_else(|_| Err(format!("no answer within {}s", TENDER_ANSWERS.as_secs()))) {
            Ok((diagnostics, bindings)) => standing(&self.0.publication, &diagnostics, &bindings),
            Err(error) => Some(format!(
                "no Tender runs on this machine, and {self} is reached only through this account's own ({}: {error}). Start it with \
                 `tender serve`, or its service, and pair it with the home's",
                control_socket(&self.0.runtime).display()
            )),
        }
    }
}

/// Why `door` cannot be used, as this machine's Tender reports it; `None` while it is available.
fn standing(door: &PublicationId, tender: &Diagnostics, bindings: &[BindingEntry]) -> Option<String> {
    let owner = door.scope.owner()?;
    let peer = tender.peers.iter().find(|peer| peer.fingerprint == owner);
    let home = match peer {
        Some(peer) if !peer.name.is_empty() => format!("{} ({})", peer.name, owner.0),
        _ => owner.0.clone(),
    };
    let no_route = || {
        let why = match peer.map(|peer| &peer.state) {
            Some(PeerState::Unreachable { reason }) => format!(": {reason}"),
            _ => String::new(),
        };
        format!("no route to the home of {door}: this machine's Tender cannot reach {home}{why}. `tender diagnostics` shows its peers")
    };
    match bindings.iter().find(|binding| binding.publication == *door).map(|binding| &binding.state) {
        Some(BindingState::Available { .. }) => None,
        Some(BindingState::Unavailable { reason: UnavailableReason::RouteUnavailable, .. }) => Some(no_route()),
        Some(BindingState::Unavailable { reason: UnavailableReason::PublisherUnavailable | UnavailableReason::Withdrawn, .. }) => {
            Some(format!("the home of {door} has closed it: its Tender, {home}, is reached, but its flotillad is not serving. Try again once it runs"))
        }
        Some(BindingState::Revoked) => Some(not_listed(door, &home, &tender.instance.fingerprint, bindings)),
        None if owner == tender.instance.fingerprint => {
            Some(format!("this machine's Tender has no Binding of {door} yet: it is this machine's own, and no flotillad here publishes it"))
        }
        None => match peer.map(|peer| &peer.state) {
            None => Some(format!(
                "this machine's Tender has no Binding of {door} yet: it is not paired with the home's, {home}. Pair them with `tender trust pair`"
            )),
            Some(PeerState::Connecting) => {
                Some(format!("this machine's Tender has no Binding of {door} yet: it is still connecting to {home}. Try again shortly"))
            }
            Some(PeerState::NoRoute | PeerState::Unreachable { .. }) => Some(no_route()),
            Some(PeerState::Following { .. }) => Some(not_listed(door, &home, &tender.instance.fingerprint, bindings)),
        },
    }
}

fn not_listed(door: &PublicationId, home: &str, this_machine: &Fingerprint, bindings: &[BindingEntry]) -> String {
    let fleet = front_door(&door.name).map_or("its fleet", |(fleet, _)| fleet);
    let offered = |entry: &&BindingEntry| {
        let other = &entry.publication;
        other.scope == door.scope && front_door(&other.name).is_some() && entry.state != BindingState::Revoked
    };
    let other = bindings.iter().find(offered).map(|entry| &entry.publication);
    match other {
        Some(other) => format!("{home} offers this machine no {door}, but does offer {other}: check the name"),
        None => format!(
            "this machine is not listed in the fleet {fleet}: {home} is reached, and offers it no {door}. Ask for this machine's \
             fingerprint, {}, to be added to a person's instances in the fleet's designation; if it is there, the home's flotillad is \
             not running",
            this_machine.0
        ),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const DOOR: &str = "tender/ab12:flotilla/http/lab/home-1";

    /// What a Tender whose fingerprint is `ff00` makes of `door`, with its peer `ab12` in state
    /// `peer`, if it has that peer, and its Bindings each a publication and a state.
    fn standing_of(door: &str, peer: Option<serde_json::Value>, bindings: &[(&str, serde_json::Value)]) -> Option<String> {
        let peers: Vec<_> = peer.into_iter().map(|state| json!({ "name": "kiwi", "fingerprint": "ab12", "state": state })).collect();
        let instance = json!({ "key": "", "fingerprint": "ff00", "peer_socket": "/t/peer" });
        let tender = json!({ "instance": instance, "publications": 0, "trusted": 1, "bindings": bindings.len(), "peers": peers });
        let binding = |(publication, state): &(&str, serde_json::Value)| {
            let publication = publication.parse::<PublicationId>().expect("a publication");
            json!({ "publication": publication, "label": "", "display": "", "local_endpoint": "/t/b", "state": state })
        };
        let bindings = json!(bindings.iter().map(binding).collect::<Vec<_>>());
        standing(
            &door.parse().expect("a publication"),
            &serde_json::from_value(tender).expect("diagnostics"),
            &serde_json::from_value::<Vec<BindingEntry>>(bindings).expect("bindings"),
        )
    }

    // Behaviour: each way a Binding can stand has its own message, saying what to do next.
    #[test]
    fn a_door_is_refused_for_the_reason_tender_gives() {
        let following = || Some(json!({ "state": "following", "publications": 1 }));
        let unavailable = |reason: &str| json!({ "state": "unavailable", "reason": reason, "route": null });
        let revoked = json!({ "state": "revoked" });
        for (what, peer, bindings, says) in [
            ("unpaired", None, vec![], "`tender trust pair`"),
            ("connecting", Some(json!({ "state": "connecting" })), vec![], "still connecting to kiwi (ab12)"),
            ("no route", Some(json!({ "state": "no_route" })), vec![], "no route to the home"),
            ("unreachable", Some(json!({ "state": "unreachable", "reason": "refused" })), vec![], "kiwi (ab12): refused"),
            ("route lost", following(), vec![(DOOR, unavailable("route_unavailable"))], "no route to the home"),
            ("publisher gone", following(), vec![(DOOR, unavailable("publisher_unavailable"))], "its flotillad is not serving"),
            ("withdrawn", following(), vec![(DOOR, unavailable("withdrawn"))], "its flotillad is not serving"),
            ("not listed", following(), vec![], "fingerprint, ff00,"),
            ("revoked", following(), vec![(DOOR, revoked)], "fingerprint, ff00,"),
        ] {
            let refused = standing_of(DOOR, peer, &bindings).unwrap_or_else(|| panic!("{what} is refused"));
            assert!(refused.contains(says), "{what}: {refused}");
        }
        let available = json!({ "state": "available", "route": { "instance": "ab12", "via": null } });
        assert_eq!(standing_of(DOOR, following(), &[(DOOR, available.clone())]), None);
        let own = standing_of("tender/ff00:flotilla/http/lab/home-0", None, &[]).expect("refused");
        assert!(own.contains("this machine's own") && !own.contains("tender trust pair"), "{own}");
        // A home that offers another door was misnamed, not closed to this machine.
        let other = "tender/ab12:flotilla/http/lab/home-2";
        let refused = standing_of(DOOR, following(), &[(other, available)]).expect("refused");
        assert!(refused.contains(other) && !refused.contains("not listed"), "{refused}");
    }
}
