//! This account's Tender's change feed (`GET /v1/events`), followed for as long as the daemon runs:
//! each Binding of a home's front door that appears, changes state or goes tells what waits on that
//! home to try again. One feed per daemon, read again when Tender's control socket comes back;
//! flotilla keeps nothing of what it says.

use std::path::{Path, PathBuf};

use flotilla_protocol::result_set::front_door_home;
use flotilla_provider_runtime::{http_channel_label, HttpClient, ReqwestHttpClient};
use flotilla_provisioning::engine::controller::DoorChanges;
use flotilla_store::load_metrics::{attributed, caller};
use reqwest::{header, Method, Request, Url};
use rigging_http_wire::{Encoding, Items};
use tender_types::{
    api::{Event, EVENTS},
    paths::control_socket,
};
use tokio::{sync::mpsc, task::JoinHandle};
use tracing::{info, warn};

use super::tender_link::TenderWatch;

/// Follows the feed of the Tender whose runtime directory is `runtime`, telling `doors`, until the
/// task is aborted.
pub(super) fn spawn_door_changes(runtime: PathBuf, doors: DoorChanges) -> JoinHandle<()> {
    tokio::spawn(attributed(caller("tender change feed"), follow(runtime, doors)))
}

async fn follow(runtime: PathBuf, doors: DoorChanges) {
    let (wake, mut woken) = mpsc::unbounded_channel();
    let mut watch = TenderWatch::new(runtime.clone(), wake);
    loop {
        watch.arm();
        match read(&runtime, &doors).await {
            Ok(()) => info!("Tender's change feed ended; following it again when Tender starts"),
            Err(reason) => warn!(%reason, "Tender's change feed is not followed until Tender's control socket changes"),
        }
        if woken.recv().await.is_none() {
            return;
        }
        while woken.try_recv().is_ok() {}
    }
}

/// Reads the feed until it ends, telling `doors` of each home whose front door's Binding changed.
async fn read(runtime: &Path, doors: &DoorChanges) -> Result<(), String> {
    let client = ReqwestHttpClient::local(&control_socket(runtime))?;
    let url = Url::parse(&format!("http://tender{EVENTS}")).map_err(|error| error.to_string())?;
    let mut request = Request::new(Method::GET, url);
    request.headers_mut().insert(header::ACCEPT, header::HeaderValue::from_static(Encoding::Json.sequence_type()));
    let response = client.execute_streaming(request, &http_channel_label("GET", EVENTS)).await?;
    if !response.status().is_success() {
        return Err(format!("Tender answered {}", response.status()));
    }
    let (mut body, mut items) = (response.into_body(), Items::new(Encoding::Json));
    loop {
        while let Some(event) = items.take::<Event>()? {
            let home = match &event {
                Event::Binding { binding } => front_door_home(&binding.publication.name),
                Event::BindingRemoved { publication } => front_door_home(&publication.name),
                _ => None,
            };
            if let Some(home) = home {
                doors.changed(home);
            }
        }
        match body.chunk().await? {
            Some(bytes) => items.push(&bytes),
            None => return Ok(()),
        }
    }
}
