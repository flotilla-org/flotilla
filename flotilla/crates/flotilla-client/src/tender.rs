//! A home's front door as a client's daemon: the publication flotillad makes of it, opened through
//! this account's Tender. The library says why it does not open; this adds what only flotilla knows.

use std::{
    fmt, io,
    path::{Path, PathBuf},
};

use async_trait::async_trait;
use flotilla_protocol::result_set::front_door;
use rigging_stream::{ByteStream, Open};
use tender_client::{Published, Tender};
use tender_types::{
    reason::{CannotOpen, Reason, Refusal},
    PublicationId,
};

/// The front door of a home of a fleet, `tender/<fingerprint>:flotilla/http/<fleet>/<home>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TenderEndpoint {
    door: PublicationId,
    /// The runtime directory of the Tender it is reached through.
    runtime: PathBuf,
}

impl fmt::Display for TenderEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.door)
    }
}

impl TenderEndpoint {
    /// Parse a front door's publication, reached through the Tender whose runtime directory is
    /// `runtime`.
    pub fn parse(spec: &str, runtime: &Path) -> Result<Self, String> {
        match spec.parse::<PublicationId>() {
            Ok(id) if id.scope.owner().is_some() && front_door(&id.name).is_some() => Ok(Self { door: id, runtime: runtime.to_owned() }),
            _ => Err(format!("{spec:?} is not a daemon's front door: expected tender/<fingerprint>:flotilla/http/<fleet>/<home>")),
        }
    }

    /// A stream to the front door, or why this machine has none and what to do about it.
    pub async fn open(&self) -> Result<ByteStream, String> {
        let tender = Tender::at(&self.runtime)?;
        match tender.publication(self.door.clone()).connect().await {
            Ok(connection) => Ok(connection.stream),
            Err(cannot) => {
                // What else its home offers matters only when it doesn't offer this one.
                let published = match cannot.reason {
                    Reason::NotPublished | Reason::Refused { by: Refusal::Audience } => tender.list().await.unwrap_or_default(),
                    _ => Vec::new(),
                };
                Err(explained(&cannot, &published))
            }
        }
    }
}

#[async_trait]
impl Open for TenderEndpoint {
    async fn open(&self) -> io::Result<ByteStream> {
        TenderEndpoint::open(self).await.map_err(io::Error::other)
    }
}

/// Why a front door cannot be opened, for whoever named it: `published` is what this machine is
/// offered.
fn explained(cannot: &CannotOpen, published: &[Published]) -> String {
    let door = &cannot.publication;
    let home = cannot.publisher.as_ref().map_or_else(|| "its home".to_owned(), ToString::to_string);
    let publisher = cannot.publisher.as_ref().map(|publisher| &publisher.fingerprint);
    match &cannot.reason {
        Reason::Unavailable { .. } => {
            format!("the home of {door} has closed it: its Tender, {home}, is reached, but its flotillad is not serving. Try again once it runs")
        }
        Reason::NotPublished if publisher == cannot.instance.as_ref() => {
            format!("{door} is this machine's own, and no flotillad here publishes it")
        }
        Reason::NotPublished | Reason::Refused { by: Refusal::Audience } => {
            let offered = |entry: &&Published| {
                let other = &entry.publication;
                let revoked = matches!(&entry.standing, Err(cannot) if matches!(cannot.reason, Reason::Refused { .. }));
                other != door && other.scope == door.scope && front_door(&other.name).is_some() && !revoked
            };
            if let Some(other) = published.iter().find(offered) {
                return format!("{home} offers this machine no {door}, but does offer {}: check the name", other.publication);
            }
            let fleet = front_door(&door.name).map_or("its fleet", |(fleet, _)| fleet);
            let own = cannot.instance.as_ref().map_or_else(String::new, |own| format!(", {},", own.0));
            format!(
                "this machine is not listed in the fleet {fleet}: {home} is reached, and offers it no {door}. Ask for this machine's \
                 fingerprint{own} to be added to a person's instances in the fleet's designation; if it is there, the home's flotillad is \
                 not running"
            )
        }
        _ => cannot.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use tender_client::Protection;
    use tender_types::{
        reason::{NoRoute, Publisher},
        Fingerprint, Label, UnavailableReason,
    };

    use super::*;

    const DOOR: &str = "tender/ab12:flotilla/http/lab/home-1";

    fn cannot(door: &str, reason: Reason) -> CannotOpen {
        let publication: PublicationId = door.parse().expect("a publication");
        let publisher = publication.scope.owner().map(|fingerprint| Box::new(Publisher { fingerprint, name: "kiwi".into() }));
        CannotOpen { publication, reason, publisher, instance: Some(Fingerprint("ff00".into())) }
    }

    // What flotilla knows of a front door is said where it says what to do next; anything else is the library's to say.
    #[test]
    fn a_door_that_does_not_open_says_what_to_do() {
        for (reason, says) in [
            (Reason::Unavailable { cause: UnavailableReason::PublisherUnavailable }, "its flotillad is not serving"),
            (Reason::Unavailable { cause: UnavailableReason::Withdrawn }, "its flotillad is not serving"),
            (Reason::NotPublished, "fingerprint, ff00,"),
            (Reason::Refused { by: Refusal::Audience }, "fingerprint, ff00,"),
            (Reason::Refused { by: Refusal::Publisher }, "does not trust this machine's Tender"),
            (Reason::NoRoute { cause: NoRoute::NotPaired }, "`tender trust pair`"),
        ] {
            let said = explained(&cannot(DOOR, reason.clone()), &[]);
            assert!(said.contains(says), "{reason:?}: {said}");
        }
        let own = explained(&cannot("tender/ff00:flotilla/http/lab/home-0", Reason::NotPublished), &[]);
        assert!(own.contains("this machine's own"), "{own}");
        // A home that offers another door was misnamed, not closed to this machine.
        let other: PublicationId = "tender/ab12:flotilla/http/lab/home-2".parse().expect("a publication");
        let offered = |standing| [Published { publication: other.clone(), label: Label(String::new()), display: String::new(), standing }];
        let said = explained(&cannot(DOOR, Reason::NotPublished), &offered(Ok(Protection::default())));
        assert!(said.contains(&other.to_string()) && !said.contains("not listed"), "{said}");
        let revoked = cannot(&other.to_string(), Reason::Refused { by: Refusal::Audience });
        assert!(explained(&cannot(DOOR, Reason::NotPublished), &offered(Err(revoked))).contains("not listed"));
    }
}
