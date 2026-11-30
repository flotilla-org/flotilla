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

/// Serves the Agent View protocol on `endpoint`, with `feeders` (each a
/// command's words) started once it listens, and then `ready` run.
pub async fn serve(
    endpoint: &Path,
    options: Options,
    feeders: Vec<Vec<String>>,
    ready: impl FnOnce(),
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let listening = Endpoint::bind(endpoint).await?;
    let server = Arc::new(Server::new(options));
    for argv in feeders {
        Feeder::spawn(&server, argv.clone(), None, HashMap::new())
            .map_err(|error| io::Error::new(error.kind(), format!("feeder {argv:?} didn't start: {error}")))?;
    }
    ready();
    let router = routes::router(server.clone());
    listening
        .serve(router, async move {
            shutdown.await;
            server.close();
        })
        .await
}
