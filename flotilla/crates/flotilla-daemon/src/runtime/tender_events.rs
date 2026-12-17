//! This account's Tender's change feed (`GET /v1/events`), followed for as long as the daemon runs:
//! each Binding of a home's front door that appears, changes state or goes tells what waits on that
//! home to try again, and starts or stops following the home's log through the door. One feed per
//! daemon, read again when Tender's control socket comes back; what it says is held only for the
//! feed that says it.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

use flotilla_protocol::result_set::front_door_home;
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
use tracing::{info, warn};

use super::tender_link::TenderWatch;
use crate::server::change_stream::Replication;

/// Follows the feed of the Tender whose runtime directory is `runtime`, telling `doors` and
/// `replication`, until the task is aborted.
pub(super) fn spawn_door_changes(runtime: PathBuf, doors: DoorChanges, replication: Arc<Replication>) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("tender change feed"), follow(runtime, doors, replication)))
}

async fn follow(runtime: PathBuf, doors: DoorChanges, replication: Arc<Replication>) {
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut watch = TenderWatch::new(runtime.clone(), wake);
    loop {
        watch.arm();
        match read(&runtime, &doors, &replication).await {
            Ok(()) => info!("Tender's change feed ended; following it again when Tender starts"),
            Err(reason) => warn!(%reason, "Tender's change feed is not followed until Tender's control socket changes"),
        }
        if woken.recv().await.is_none() {
            return;
        }
        while woken.try_recv().is_ok() {}
    }
}

/// The Bindings of front doors the feed has told of: each home's, by publication, with the local
/// endpoint of each that is available.
#[derive(Default)]
struct Doors(BTreeMap<PublicationId, (String, Option<PathBuf>)>);

impl Doors {
    /// Records `binding`, returning the home whose door it is.
    fn bound(&mut self, binding: &BindingEntry) -> Option<String> {
        let home = front_door_home(&binding.publication.name)?.to_owned();
        let door = matches!(binding.state, BindingState::Available { .. }).then(|| binding.local_endpoint.clone());
        self.0.insert(binding.publication.clone(), (home.clone(), door));
        Some(home)
    }

    fn removed(&mut self, publication: &PublicationId) -> Option<String> {
        self.0.remove(publication).map(|(home, _)| home)
    }

    /// An available door of `home`.
    fn door(&self, home: &str) -> Option<PathBuf> {
        self.0.values().find(|(of, door)| of == home && door.is_some()).and_then(|(_, door)| door.clone())
    }

    /// Follows `home` through an available door of it, or stops following it when it has none.
    async fn settle(&self, home: &str, replication: &Replication) {
        match self.door(home) {
            Some(door) => replication.follow(home, door).await,
            None => replication.unfollow(home).await,
        }
    }
}

/// Reads the feed until it ends, telling `doors` of each home whose front door's Binding changed
/// and `replication` where each home's available door is.
async fn read(runtime: &Path, doors: &DoorChanges, replication: &Replication) -> Result<(), String> {
    let client = ReqwestHttpClient::local(&control_socket(runtime))?;
    let url = Url::parse(&format!("http://tender{EVENTS}")).map_err(|error| error.to_string())?;
    let mut request = Request::new(Method::GET, url);
    request.headers_mut().insert(header::ACCEPT, header::HeaderValue::from_static(Encoding::Json.sequence_type()));
    let response = client.execute_streaming(request, &http_channel_label("GET", EVENTS)).await?;
    if !response.status().is_success() {
        return Err(format!("Tender answered {}", response.status()));
    }
    let (mut body, mut items) = (response.into_body(), Items::new(Encoding::Json));
    let mut bound = Doors::default();
    loop {
        while let Some(event) = items.take::<Event>()? {
            let home = match &event {
                Event::Binding { binding } => bound.bound(binding),
                Event::BindingRemoved { publication } => bound.removed(publication),
                // Every Binding Tender holds has been told: a home followed with none has no door.
                Event::Current => {
                    for home in replication.followed() {
                        bound.settle(&home, replication).await;
                    }
                    None
                }
                _ => None,
            };
            if let Some(home) = home {
                bound.settle(&home, replication).await;
                doors.changed(&home);
            }
        }
        match body.chunk().await? {
            Some(bytes) => items.push(&bytes),
            None => return Ok(()),
        }
    }
}
