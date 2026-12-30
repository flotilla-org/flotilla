//! What Tender's answers mean for one publication: whether it opens, and why
//! not. It asks nothing, so it holds however the answers came.

use std::collections::BTreeMap;

use tender_types::{
    BindingState, Fingerprint, PublicationId, UnavailableReason,
    api::{BindingEntry, Diagnostics, Event, PeerState, PeerStatus},
    protection::Protection,
    reason::{CannotOpen, NoRoute, Passing, Publisher, Reason, Refusal},
};

use crate::publications::{Published, Reach, Unanswered};

/// What Tender has said of its members and its Bindings.
#[derive(Default)]
pub(crate) struct Known {
    instance: Option<Fingerprint>,
    peers: BTreeMap<Fingerprint, PeerStatus>,
    bindings: BTreeMap<PublicationId, BindingEntry>,
    /// Whether an event feed has given its whole current state.
    current: bool,
}

/// How a member's Tender that does not trust this instance reads in
/// [`PeerState::Unreachable`]: the refusal it answered with.
const DENIED: &str = "Denied";

impl Known {
    /// Nothing yet, from the Tender of `instance`.
    pub(crate) fn by(instance: Fingerprint) -> Self {
        Self { instance: Some(instance), ..Self::default() }
    }

    /// The Bindings last: a member already followed by then has its own.
    pub(crate) async fn ask(reach: &dyn Reach) -> Result<Self, Unanswered> {
        let Diagnostics { instance, peers, .. } = reach.diagnostics().await?;
        let peers = peers.into_iter().map(|peer| (peer.fingerprint.clone(), peer)).collect();
        Ok(Self { instance: Some(instance.fingerprint), peers, ..Self::of(reach.bindings().await?) })
    }

    pub(crate) fn of(bindings: Vec<BindingEntry>) -> Self {
        Self { bindings: bindings.into_iter().map(|entry| (entry.publication.clone(), entry)).collect(), ..Self::default() }
    }

    /// Takes one event; whether the feed has given its whole current state.
    pub(crate) fn apply(&mut self, event: Event) -> bool {
        match event {
            Event::Peer { peer } => drop(self.peers.insert(peer.fingerprint.clone(), peer)),
            Event::PeerRemoved { fingerprint } => drop(self.peers.remove(&fingerprint)),
            Event::Binding { binding } => drop(self.bindings.insert(binding.publication.clone(), binding)),
            Event::BindingRemoved { publication } => drop(self.bindings.remove(&publication)),
            Event::Current => self.current = true,
            Event::Epoch { .. } | Event::Publication { .. } | Event::PublicationRemoved { .. } => {}
        }
        self.current
    }

    pub(crate) fn published(&self) -> Vec<Published> {
        let published = |entry: &BindingEntry| Published {
            publication: entry.publication.clone(),
            label: entry.label.clone(),
            display: entry.display.clone(),
            standing: self.standing(&entry.publication),
        };
        self.bindings.values().map(published).collect()
    }

    /// How a connection to `id` opened now is protected, or why none can be.
    pub(crate) fn standing(&self, id: &PublicationId) -> Result<Protection, CannotOpen> {
        let binding = self.bindings.get(id);
        let route = match binding.map(|binding| &binding.state) {
            Some(BindingState::Unavailable { route, .. }) => route.as_ref().map(|route| route.instance.clone()),
            _ => None,
        };
        let publisher = id.scope.owner().or(route);
        let peer = publisher.as_ref().and_then(|publisher| self.peers.get(publisher)).map(|peer| &peer.state);
        let reason = match binding.map(|binding| &binding.state) {
            // An older Tender says nothing of protection: nothing is known.
            Some(BindingState::Available { .. }) => return Ok(binding.and_then(|binding| binding.protection.clone()).unwrap_or_default()),
            Some(BindingState::Unavailable { reason: UnavailableReason::RouteUnavailable, .. }) => match peer {
                Some(state) => unreached(state).unwrap_or(Reason::NoRoute { cause: NoRoute::NoLink }),
                None => Reason::NoRoute { cause: NoRoute::NoLink },
            },
            Some(BindingState::Unavailable { reason, .. }) => match binding.and_then(|binding| binding.unnamed) {
                Some(cause) => Reason::Unnamed { cause },
                None => Reason::Unavailable { cause: *reason },
            },
            Some(BindingState::Revoked) => Reason::Refused { by: Refusal::Audience },
            None => match (&publisher, peer) {
                (Some(_), Some(state)) => unreached(state).unwrap_or(Reason::NotPublished),
                (Some(publisher), None) if self.instance.as_ref() != Some(publisher) => Reason::NoRoute { cause: NoRoute::NotPaired },
                (Some(_), None) => Reason::NotPublished,
                // Any member may publish it, so one still to be heard from may be the one.
                (None, _) if self.peers.values().any(|peer| peer.state == PeerState::Connecting) => {
                    Reason::TryAgain { cause: Passing::Connecting }
                }
                (None, _) => Reason::NotPublished,
            },
        };
        let publisher = publisher.map(|fingerprint| {
            let name = self.peers.get(&fingerprint).map(|peer| peer.name.clone()).unwrap_or_default();
            Box::new(Publisher { fingerprint, name })
        });
        Err(CannotOpen { publication: id.clone(), reason, publisher, instance: self.instance.clone() })
    }
}

/// Why nothing of a member in `state` is heard; `None` while it is followed.
fn unreached(state: &PeerState) -> Option<Reason> {
    Some(match state {
        PeerState::Following { .. } => return None,
        PeerState::Connecting => Reason::TryAgain { cause: Passing::Connecting },
        PeerState::NoRoute => Reason::NoRoute { cause: NoRoute::NoLink },
        PeerState::Unreachable { reason } if reason == DENIED => Reason::Refused { by: Refusal::Publisher },
        PeerState::Unreachable { reason } => Reason::NoRoute { cause: NoRoute::Failing { detail: reason.clone() } },
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, from_value, json};
    use tender_types::Unnamed;

    use super::*;

    const ID: &str = "tender/ab12:flotilla/http";

    /// How `id` stands for an instance `ff00` whose member `ab12` is in state `peer`, if it has
    /// that member, and whose one Binding is of `ID` in state `binding`, if it has one.
    fn reason(id: &str, peer: Option<Value>, binding: Option<Value>) -> Option<Reason> {
        let peer = peer.map(|state| from_value(json!({ "name": "kiwi", "fingerprint": "ab12", "state": state })).expect("a member"));
        let entry = |state| {
            let publication = ID.parse::<PublicationId>().expect("a publication");
            json!({ "publication": publication, "label": "", "display": "", "local_endpoint": "/t/b", "state": state })
        };
        let mut known = Known::of(binding.map(entry).map(|entry| from_value(entry).expect("a Binding")).into_iter().collect());
        known.instance = Some(Fingerprint("ff00".into()));
        known.peers = peer.into_iter().map(|peer: PeerStatus| (peer.fingerprint.clone(), peer)).collect();
        known.standing(&id.parse().expect("a publication")).err().map(|cannot| cannot.reason)
    }

    // Each way a publication can stand has its own reason, its publisher named by its scope or not.
    #[test]
    fn each_standing_has_its_reason() {
        let following = || Some(json!({ "state": "following", "publications": 1 }));
        let state = |state: &str| Some(json!({ "state": state }));
        let unreachable = |reason: &str| Some(json!({ "state": "unreachable", "reason": reason }));
        let unavailable = |reason: &str| Some(json!({ "state": "unavailable", "reason": reason, "route": null }));
        let no_route = |cause| Reason::NoRoute { cause };
        let connecting = || Reason::TryAgain { cause: Passing::Connecting };
        for (what, id, peer, binding, expected) in [
            ("unpaired", ID, None, None, no_route(NoRoute::NotPaired)),
            ("connecting", ID, state("connecting"), None, connecting()),
            ("no link", ID, state("no_route"), None, no_route(NoRoute::NoLink)),
            ("failing", ID, unreachable("timed out"), None, no_route(NoRoute::Failing { detail: "timed out".into() })),
            ("not trusted there", ID, unreachable("Denied"), None, Reason::Refused { by: Refusal::Publisher }),
            ("route lost", ID, state("no_route"), unavailable("route_unavailable"), no_route(NoRoute::NoLink)),
            ("route returning", ID, state("connecting"), unavailable("route_unavailable"), connecting()),
            (
                "not served",
                ID,
                following(),
                unavailable("publisher_unavailable"),
                Reason::Unavailable { cause: UnavailableReason::PublisherUnavailable },
            ),
            ("withdrawn", ID, following(), unavailable("withdrawn"), Reason::Unavailable { cause: UnavailableReason::Withdrawn }),
            ("revoked", ID, following(), state("revoked"), Reason::Refused { by: Refusal::Audience }),
            ("not offered", ID, following(), None, Reason::NotPublished),
            ("its own", "tender/ff00:x", None, None, Reason::NotPublished),
            ("offered by nobody", "vessel/7:x", following(), None, Reason::NotPublished),
            ("perhaps offered soon", "vessel/7:x", state("connecting"), None, connecting()),
        ] {
            assert_eq!(reason(id, peer, binding), Some(expected), "{what}");
        }
        // Unavailable is all an older client reads of a refusal for want of a name.
        let mut known = Known::of(vec![
            from_value(json!({
                "publication": ID.parse::<PublicationId>().expect("a publication"), "label": "", "display": "", "local_endpoint": "/t/b",
                "state": unavailable("publisher_unavailable"), "unnamed": "no_room",
            }))
            .expect("a Binding"),
        ]);
        known.instance = Some(Fingerprint("ff00".into()));
        let cannot = known.standing(&ID.parse().expect("a publication")).expect_err("refused");
        assert_eq!(cannot.reason, Reason::Unnamed { cause: Unnamed::NoRoom });
        assert_eq!(reason(ID, following(), Some(json!({ "state": "available", "route": { "instance": "ab12", "via": null } }))), None);
    }
}
