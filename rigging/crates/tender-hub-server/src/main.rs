//! `tender-hub`: the hub as an ordinary server.

use std::{net::SocketAddr, path::PathBuf, process::ExitCode};

use clap::Parser;
use tender_hub::Settings;
use tender_hub_server::{Hub, secret};
use tender_types::Fingerprint;
use tokio::{net::TcpListener, select, signal::ctrl_c};

/// Joins machines of a fleet that can only dial out.
#[derive(Parser)]
#[command(name = "tender-hub")]
struct Options {
    /// Where to listen, in plain HTTP: put a proxy with a certificate before it.
    #[arg(long, default_value = "127.0.0.1:8737")]
    listen: SocketAddr,
    /// Where the secret, each fleet's homes and a week of logs are kept.
    #[arg(long)]
    state: PathBuf,
    /// The Tender fingerprint of the first home of a fleet that may use this
    /// hub, once for each fleet. That home adds the fleet's others.
    #[arg(long = "first-home", required = true)]
    first_homes: Vec<String>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    match run(Options::parse()).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tender-hub: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(options: Options) -> std::io::Result<()> {
    std::fs::create_dir_all(&options.state)?;
    let settings = Settings::new(secret(&options.state)?, options.first_homes.into_iter().map(Fingerprint));
    let hub = Hub::open(&options.state, settings)?;
    let listener = TcpListener::bind(options.listen).await?;
    tracing::info!(address = %listener.local_addr()?, "listening");
    select! {
        never = hub.serve(listener) => match never {},
        stopped = ctrl_c() => stopped,
    }
}
