use std::env::args;
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use fearnought::{serve, split, Options};
use tokio::runtime::Builder;
use tokio::signal::ctrl_c;

const USAGE: &str = "usage: fearnought serve --socket PATH [--feeder 'COMMAND LINE']... [--buffer EVENTS] [--page BYTES]

Serves the Agent View protocol on PATH, a Unix socket (in a directory only
you can reach) or a named pipe on Windows, for the feeders it is given here
or later through POST /feeders. It starts nothing on its own.";

struct Args {
    socket: PathBuf,
    feeders: Vec<Vec<String>>,
    options: Options,
}

fn parse(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    if args.next().as_deref() != Some("serve") {
        return Err(USAGE.into());
    }
    let (mut socket, mut feeders, mut options) = (None, vec![], Options::default());
    while let Some(flag) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{flag} takes a value"));
        match flag.as_str() {
            "--socket" => socket = Some(PathBuf::from(value()?)),
            "--feeder" => feeders.push(split(&value()?).map_err(|why| format!("--feeder: {why}"))?),
            "--buffer" => options.buffer = count(&flag, &value()?)?,
            "--page" => options.page_bytes = count(&flag, &value()?)?,
            "-h" | "--help" => return Err(USAGE.into()),
            _ => return Err(format!("unknown flag {flag}\n\n{USAGE}")),
        }
    }
    let socket = socket.ok_or_else(|| format!("--socket is needed\n\n{USAGE}"))?;
    Ok(Args { socket, feeders, options })
}

fn count(flag: &str, value: &str) -> Result<usize, String> {
    value.parse().ok().filter(|&n| n > 0).ok_or_else(|| format!("{flag} takes a positive number"))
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
    let args = match parse(args().skip(1)) {
        Ok(args) => args,
        Err(why) => {
            eprintln!("{why}");
            return ExitCode::from(2);
        }
    };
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
    let socket = args.socket.clone();
    let ready = || println!("fearnought: serving on {}", socket.display());
    match runtime.block_on(serve(&args.socket, args.options, args.feeders, ready, shutdown())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("fearnought: {}: {error}", args.socket.display());
            ExitCode::FAILURE
        }
    }
}
