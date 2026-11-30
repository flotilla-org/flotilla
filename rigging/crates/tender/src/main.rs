use std::{io, process::ExitCode};

use tender::cli;
use tracing_subscriber::fmt;

#[tokio::main]
async fn main() -> ExitCode {
    fmt().with_writer(io::stderr).init();
    match cli::main().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tender: {error}");
            ExitCode::FAILURE
        }
    }
}
