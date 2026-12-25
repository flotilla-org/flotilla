mod command;
pub mod feeder;
mod feeders;
mod history;
mod listen;
mod routes;
mod server;

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::Path;
use std::sync::Arc;

pub use command::split;
use feeders::Feeder;
use listen::Endpoint;
pub use server::Options;
use server::Server;
use tokio::sync::oneshot;
use tokio::try_join;

/// Serves the Agent View protocol on `endpoint`, and the control of its feeders
/// on `control` where one is named and nowhere otherwise, with `feeders` (each a
/// command's words) started once it listens, and then `ready` run.
pub async fn serve(
    endpoint: &Path,
    control: Option<&Path>,
    options: Options,
    feeders: Vec<Vec<String>>,
    ready: impl FnOnce(),
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let controlling = match control {
        Some(control) => {
            Some(Endpoint::bind(control).await.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", control.display())))?)
        }
        None => None,
    };
    let listening = Endpoint::bind(endpoint).await?;
    let server = Arc::new(Server::new(options));
    for argv in feeders {
        Feeder::spawn(&server, argv.clone(), None, HashMap::new())
            .map_err(|error| io::Error::new(error.kind(), format!("feeder {argv:?} didn't start: {error}")))?;
    }
    ready();
    let (closing, closed) = oneshot::channel::<()>();
    let control = routes::control(server.clone());
    let conversations = routes::conversations(server.clone());
    let conversations = listening.serve(conversations, async move {
        shutdown.await;
        server.close();
        drop(closing);
    });
    match controlling {
        Some(controlling) => try_join!(conversations, controlling.serve(control, async { drop(closed.await) })).map(drop),
        None => conversations.await,
    }
}
