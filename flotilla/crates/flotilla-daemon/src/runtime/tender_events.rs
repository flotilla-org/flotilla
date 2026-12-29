//! This account's Tender's change feed (`GET /v1/events`), followed for as long as the daemon runs:
//! each Binding of a home's front door that appears, changes state or goes tells what waits on that
//! home to try again, and starts or stops following the home's log through the door. One feed per
//! daemon, read again when Tender's control socket comes back; what it says is held only for the
//! feed that says it. A home is followed only through a door its fleet's designation lists the
//! publisher of among its homes (#5116), and the doors are weighed again when the designation
//! changes. A host whose designation lists no home follows each of its fleet's doors that is
//! published to it: a home joining a fleet has its first designation from the home that lists it
//! (#5372), and is itself reached by nobody until then. A host that has not yet read its designation
//! follows nobody: one that cannot be read may list homes, and does not say which.
//!
//! A front door's publication pairs its publisher's Tender instance with its home, so the feed also
//! says which homes the designation lists. This host is told them only while the designation reads
//! and the home of every instance it lists is known: then a home not among them has left the fleet.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use futures::StreamExt;

use crate::fleet_members::FleetMembers;
use flotilla_protocol::result_set::front_door;
use flotilla_provider_runtime::{http_channel_label, HttpClient, ReqwestHttpClient};
use flotilla_provisioning::engine::controller::DoorChanges;
use flotilla_store::load_metrics::{attributed, caller};
use reqwest::{header, Method, Request, Url};
use rigging_http_wire::{Encoding, Items};
use tender_types::{
    api::{BindingEntry, Event, EVENTS},
    paths::control_socket,
    BindingState, PublicationId,
};
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::{debug, info, warn};

use super::tender_link::TenderWatch;
use crate::server::change_stream::Replication;

/// Follows the feed of the Tender whose runtime directory is `runtime`, telling `doors` and
/// `replication` of the front doors of `fleet`, this host's, whose publishers `members` lists as
/// the fleet's homes, until the task is aborted.
pub(super) fn spawn_door_changes(
    runtime: PathBuf,
    fleet: String,
    members: FleetMembers,
    doors: DoorChanges,
    replication: Arc<Replication>,
) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("tender change feed"), follow(runtime, fleet, members, doors, replication)))
}

async fn follow(runtime: PathBuf, fleet: String, members: FleetMembers, doors: DoorChanges, replication: Arc<Replication>) {
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut watch = TenderWatch::new(runtime.clone(), wake);
    loop {
        watch.arm();
        let followed = read(&runtime, &fleet, &members, &doors, &replication).await;
        // Nothing says when the designation changes until the feed is followed again.
        members.tell_homes(None);
        match followed {
            Ok(()) => info!("Tender's change feed ended; following it again when Tender starts"),
            Err(reason) => warn!(%reason, "Tender's change feed is not followed until Tender's control socket changes"),
        }
        if woken.recv().await.is_none() {
            return;
        }
        while woken.try_recv().is_ok() {}
    }
}

/// The Bindings of this fleet's front doors the feed has told of: each home's, by publication, with
/// the local endpoint of each that is available.
struct Doors {
    fleet: String,
    doors: BTreeMap<PublicationId, (String, Option<PathBuf>)>,
    /// Another fleet's doors, told of once each.
    ignored: BTreeSet<PublicationId>,
    /// The Tender instances the fleet's designation lists as its homes, empty until it is first read;
    /// `None` while it lists none, when every door of the fleet published to this host is followed,
    /// for the first designation.
    homes: Option<BTreeSet<String>>,
    /// Whether the designation could be read when it last changed; `homes` is as last read.
    readable: bool,
    /// Doors of the fleet whose publisher the designation does not list, told of once each.
    unlisted: BTreeSet<PublicationId>,
}

impl Doors {
    fn new(fleet: &str) -> Self {
        Self {
            fleet: fleet.to_owned(),
            doors: BTreeMap::new(),
            ignored: BTreeSet::new(),
            homes: Some(BTreeSet::new()),
            readable: false,
            unlisted: BTreeSet::new(),
        }
    }

    /// Takes the designation's homes as they are now, answering every home a door was told of, so
    /// each is weighed again: a home newly listed is followed, one no longer listed is not. A
    /// designation that could not be read keeps those last read.
    fn designated(&mut self, homes: Result<Option<BTreeSet<String>>, String>) -> BTreeSet<String> {
        self.readable = homes.is_ok();
        match homes {
            Ok(homes) if self.homes != homes => {
                self.homes = homes;
                self.unlisted.clear();
            }
            Ok(_) => {}
            Err(reason) => {
                warn!(%reason, "keeping the fleet's homes as last read: none is followed until the designation is first read")
            }
        }
        self.doors.values().map(|(home, _)| home.clone()).collect()
    }

    /// Whether the designation lists the publisher of `publication` among the fleet's homes, or
    /// lists none yet.
    fn listed(&self, publication: &PublicationId) -> bool {
        match &self.homes {
            None => true,
            Some(homes) => publication.scope.owner().is_some_and(|publisher| homes.contains(&publisher.0)),
        }
    }

    /// The homes of the instances the designation lists, by the doors told of. `None` while it does
    /// not read or lists none, or while an instance it lists has no door: that one may be any home's.
    fn listed_homes(&self) -> Option<BTreeSet<String>> {
        let listed = self.homes.as_ref().filter(|_| self.readable)?;
        let mut homes = BTreeSet::new();
        for instance in listed {
            let published = |publication: &PublicationId| publication.scope.owner().is_some_and(|publisher| publisher.0 == *instance);
            let mut of = self.doors.iter().filter(|(publication, _)| published(publication)).map(|(_, (home, _))| home.clone()).peekable();
            of.peek()?;
            homes.extend(of);
        }
        Some(homes)
    }

    /// Records `binding`, returning the home whose door it is, when it is a door of this fleet. A
    /// door of another fleet is never followed: one Tender may trust hosts of several fleets.
    fn bound(&mut self, binding: &BindingEntry) -> Option<String> {
        let (fleet, home) = front_door(&binding.publication.name)?;
        if fleet != self.fleet {
            if self.ignored.insert(binding.publication.clone()) {
                debug!(publication = %binding.publication, %fleet, own = %self.fleet, "ignoring another fleet's front door");
            }
            return None;
        }
        let home = home.to_owned();
        let door = matches!(binding.state, BindingState::Available { .. }).then(|| binding.local_endpoint.clone());
        self.doors.insert(binding.publication.clone(), (home.clone(), door));
        Some(home)
    }

    fn removed(&mut self, publication: &PublicationId) -> Option<String> {
        self.ignored.remove(publication);
        self.unlisted.remove(publication);
        self.doors.remove(publication).map(|(home, _)| home)
    }

    /// An available door of `home` whose publisher the designation lists among the fleet's homes.
    fn door(&mut self, home: &str) -> Option<PathBuf> {
        let mut found = None;
        for (publication, (of, door)) in &self.doors {
            let Some(door) = door.as_ref().filter(|_| of == home) else { continue };
            if !self.listed(publication) {
                if self.unlisted.insert(publication.clone()) {
                    info!(%publication, %home, "not following a home whose Tender instance the fleet's designation does not list among its homes");
                }
                continue;
            }
            found.get_or_insert_with(|| door.clone());
        }
        found
    }

    /// Follows `home` through an available door of it, telling `doors` of its restarts, or stops following it when it has none.
    async fn settle(&mut self, home: &str, replication: &Replication, doors: &DoorChanges) {
        match self.door(home) {
            Some(door) => replication.follow(home, door, doors).await,
            None => replication.unfollow(home).await,
        }
    }
}

/// Reads the feed until it ends, telling `doors` of each home whose front door's Binding changed
/// and `replication` where each home's available door is.
async fn read(runtime: &Path, fleet: &str, members: &FleetMembers, doors: &DoorChanges, replication: &Replication) -> Result<(), String> {
    let client = ReqwestHttpClient::local(&control_socket(runtime))?;
    let url = Url::parse(&format!("http://tender{EVENTS}")).map_err(|error| error.to_string())?;
    let mut request = Request::new(Method::GET, url);
    request.headers_mut().insert(header::ACCEPT, header::HeaderValue::from_static(Encoding::Json.sequence_type()));
    let response = client.execute_streaming(request, &http_channel_label("GET", EVENTS)).await?;
    if !response.status().is_success() {
        return Err(format!("Tender answered {}", response.status()));
    }
    let (mut body, mut items) = (response.into_body(), Items::new(Encoding::Json));
    let mut bound = Doors::new(fleet);
    // Followed from before the first reading, so a change between them is not missed.
    let mut designations = members.changes().await?;
    bound.designated(designated_homes(members).await);
    loop {
        while let Some(event) = items.take::<Event>()? {
            let home = match &event {
                Event::Binding { binding } => bound.bound(binding),
                Event::BindingRemoved { publication } => bound.removed(publication),
                // Every Binding Tender holds has been told: a home followed with none has no door.
                Event::Current => {
                    for home in replication.followed() {
                        bound.settle(&home, replication, doors).await;
                    }
                    None
                }
                _ => None,
            };
            if let Some(home) = home {
                bound.settle(&home, replication, doors).await;
                doors.changed(&home);
            }
        }
        members.tell_homes(bound.listed_homes());
        tokio::select! {
            chunk = body.chunk() => match chunk? {
                Some(bytes) => items.push(&bytes),
                None => return Ok(()),
            },
            changed = designations.next() => {
                if changed.is_none() {
                    return Err("this host's FleetDesignation is no longer followed".into());
                }
                let homes = bound.designated(designated_homes(members).await);
                for home in homes.into_iter().chain(replication.followed()).collect::<BTreeSet<_>>() {
                    bound.settle(&home, replication, doors).await;
                    doors.changed(&home);
                }
            }
        }
    }
}

/// The Tender instances the designation lists as the fleet's homes, or `None` while it lists none.
async fn designated_homes(members: &FleetMembers) -> Result<Option<BTreeSet<String>>, String> {
    Ok(members.designation().await?.ok().map(|spec| spec.homes.into_iter().collect()))
}
