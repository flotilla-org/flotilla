use std::io;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use commands::{run, Command, EXITS};
use fearnought::{serve, split, Options};
use tokio::runtime::Builder;
use tokio::signal::ctrl_c;

mod commands;

/// Agent View servers and the conversations on them.
///
/// `fearnought serve --socket PATH` serves conversations; the other commands
/// read and drive one from a terminal, named by its crew's address or its
/// server's socket.
#[derive(Parser)]
#[command(version, after_help = EXITS)]
struct Cli {
    #[command(subcommand)]
    command: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Serve the Agent View protocol
    ///
    /// On PATH, a Unix socket (in a directory only you can reach) or a named
    /// pipe on Windows, for the feeders it is given here or later through
    /// POST /feeders. It starts nothing on its own.
    Serve(Serve),
    #[command(flatten)]
    Conversation(Command),
}

#[derive(Args)]
struct Serve {
    #[arg(long, value_name = "PATH")]
    socket: PathBuf,
    /// A feeder to start; repeatable
    #[arg(long = "feeder", value_name = "COMMAND LINE", value_parser = words)]
    feeders: Vec<Words>,
    /// The most events kept of each conversation
    #[arg(long, value_name = "EVENTS")]
    buffer: Option<NonZeroUsize>,
    /// The least a snapshot holds
    #[arg(long, value_name = "BYTES")]
    page: Option<NonZeroUsize>,
}

/// A command line's words. Its own type, as clap reads a `Vec` as repeats.
#[derive(Clone)]
struct Words(Vec<String>);

fn words(line: &str) -> Result<Words, String> {
    split(line).map(Words)
}

/// A missing parent is made private; an existing one must already be.
#[cfg(unix)]
fn prepare(socket: &Path) -> io::Result<()> {
    use std::fs::{create_dir_all, set_permissions, Permissions};
    use std::os::unix::fs::PermissionsExt;

    match socket.parent() {
        Some(parent) if !parent.as_os_str().is_empty() && !parent.exists() => {
            create_dir_all(parent)?;
            set_permissions(parent, Permissions::from_mode(0o700))
        }
        _ => Ok(()),
    }
}

#[cfg(windows)]
fn prepare(_: &Path) -> io::Result<()> {
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = ctrl_c().await;
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Verb::Serve(args) => start(args),
        Verb::Conversation(command) => run(command),
    }
}

fn start(args: Serve) -> ExitCode {
    if let Err(error) = prepare(&args.socket) {
        eprintln!("fearnought: {}: {error}", args.socket.display());
        return ExitCode::FAILURE;
    }
    let runtime = match Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("fearnought: {error}");
            return ExitCode::FAILURE;
        }
    };
    let mut options = Options::default();
    options.buffer = args.buffer.map_or(options.buffer, NonZeroUsize::get);
    options.page_bytes = args.page.map_or(options.page_bytes, NonZeroUsize::get);
    let feeders = args.feeders.into_iter().map(|Words(words)| words).collect();
    let ready = || println!("fearnought: serving on {}", args.socket.display());
    match runtime.block_on(serve(&args.socket, options, feeders, ready, shutdown())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fearnought: {}: {error}", args.socket.display());
            ExitCode::FAILURE
        }
    }
}
