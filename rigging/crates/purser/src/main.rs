#[cfg(unix)]
mod cli {
    use std::{io, path::PathBuf, process::ExitCode};

    use clap::{Parser, Subcommand};
    use purser::{
        Running, authority,
        config::Config,
        drive::{self, DriveConfig},
    };
    use tokio::signal::unix::{SignalKind, signal};

    #[derive(Parser)]
    #[command(name = "purser", about = "A CONNECT proxy that injects credentials a harness never holds")]
    struct Cli {
        #[command(subcommand)]
        command: Command,
    }

    #[derive(Subcommand)]
    enum Command {
        /// Run the proxy until SIGINT or SIGTERM.
        Serve {
            #[arg(long)]
            config: PathBuf,
        },
        /// Write a new CA as ca.pem and ca.key into a directory.
        Ca {
            #[arg(long)]
            dir: PathBuf,
            #[arg(long, default_value = "Purser CA")]
            name: String,
        },
        /// Put a client, credential and binding, then run a harness through the proxy.
        Drive {
            #[arg(long)]
            config: PathBuf,
            /// Also write the harness's variables here (mode 0600), for a harness
            /// started elsewhere, such as inside a vessel.
            #[arg(long)]
            env_file: Option<PathBuf>,
            /// The harness and its arguments; without one, wait for a signal.
            #[arg(last = true)]
            command: Vec<String>,
        },
    }

    pub async fn main() -> io::Result<ExitCode> {
        match Cli::parse().command {
            Command::Serve { config } => {
                let running = Running::start(&Config::load(&config)?).await?;
                tracing::info!(address = %running.address(), boot_id = running.boot_id(), "purser listening");
                let mut terminate = signal(SignalKind::terminate())?;
                tokio::select! {
                    result = tokio::signal::ctrl_c() => result?,
                    _ = terminate.recv() => {},
                }
                running.stop().await?;
                Ok(ExitCode::SUCCESS)
            }
            Command::Ca { dir, name } => {
                let (certificate, key) = authority::generate(&dir, &name)?;
                println!("{}\n{}", certificate.display(), key.display());
                Ok(ExitCode::SUCCESS)
            }
            Command::Drive { config, env_file, command } => {
                let config = DriveConfig::load(&config)?;
                let status = drive::run(config, env_file.as_deref(), &command).await?;
                Ok(match status.and_then(|status| status.code()) {
                    Some(code) => ExitCode::from(code as u8),
                    None if status.is_some_and(|status| !status.success()) => ExitCode::FAILURE,
                    None => ExitCode::SUCCESS,
                })
            }
        }
    }
}

#[cfg(unix)]
#[tokio::main]
async fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt().with_writer(std::io::stderr).init();
    match cli::main().await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("purser: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("purser runs on Unix only");
    std::process::ExitCode::FAILURE
}
