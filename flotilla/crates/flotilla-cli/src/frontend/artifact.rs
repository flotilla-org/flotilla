use super::connection::{connect_cli_socket, host_daemon_socket_required};
use crate::cli::args::{ArtifactSubCommand, Cli, CliPaths};
use color_eyre::Result;
use flotilla_protocol::{output::OutputFormat, Response};
use std::path::PathBuf;

pub async fn run_artifact_command(cli: &Cli, command: ArtifactSubCommand, format: OutputFormat) -> Result<()> {
    // A crew in its vessel puts and lists its convoy's artifacts as verbs, as itself (#4967).
    #[cfg(unix)]
    if let Some(seat) = super::verbs::crew_seat() {
        if let Some(answer) = crew_artifact(cli, &command, &seat).await {
            match answer.map_err(|error| color_eyre::eyre::eyre!(error))? {
                Response::ArtifactGet { size, view_url } => {
                    let ArtifactSubCommand::Get { reference, output } = command else { unreachable!("a get answered") };
                    print_get(&output.unwrap_or_else(|| default_output(&reference)), size, view_url, &reference, format);
                }
                answer => print_answer(answer, format)?,
            }
            return Ok(());
        }
    }
    let CliPaths { config_dir, state_dir, socket_path } = cli.client_paths().map_err(|error| color_eyre::eyre::eyre!(error))?;
    let remote = cli.remote_daemon().map_err(|error| color_eyre::eyre::eyre!(error))?;
    let daemon = connect_cli_socket(
        remote.as_ref(),
        &socket_path,
        &config_dir,
        &state_dir,
        host_daemon_socket_required(std::env::var_os("FLOTILLA_CONTAINED_HOST_DAEMON").as_deref()),
    )
    .await
    .map_err(|error| color_eyre::eyre::eyre!(error))?;
    match command {
        ArtifactSubCommand::Put { kind, about, summary, file } => {
            if about.is_none() && kind != "decision-ledger" {
                return Err(color_eyre::eyre::eyre!("--about is required except for decision-ledger"));
            }
            let source_path = tokio::fs::canonicalize(&file).await?;
            let media_type = media_type(&file);
            let summary = summary.into_iter().collect();
            let (address, digest, view_url) = daemon
                .artifact_put(kind, about.unwrap_or_default(), summary, media_type.to_string(), source_path)
                .await
                .map_err(|error| color_eyre::eyre::eyre!(error))?;
            print_answer(Response::ArtifactPut { address, digest, view_url }, format)?;
        }
        ArtifactSubCommand::Get { reference, output } => {
            let path = output.unwrap_or_else(|| default_output(&reference));
            let destination = if path.is_absolute() { path.clone() } else { std::env::current_dir()?.join(&path) };
            let (size, view_url) =
                daemon.artifact_get(reference.clone(), destination).await.map_err(|error| color_eyre::eyre::eyre!(error))?;
            print_get(&path, size, view_url, &reference, format);
        }
        ArtifactSubCommand::List { convoy, kind, about, project } => {
            if project.is_some() {
                return Err(color_eyre::eyre::eyre!("--project lists a crew's project; an operator lists with --convoy"));
            }
            let items = daemon.artifact_list(convoy, kind, about).await.map_err(|error| color_eyre::eyre::eyre!(error))?;
            print_answer(Response::ArtifactList { items }, format)?;
        }
    }
    Ok(())
}

fn default_output(reference: &str) -> PathBuf {
    PathBuf::from(reference.rsplit('/').next().unwrap_or(reference))
}

fn print_get(path: &std::path::Path, size: u64, view_url: Option<String>, reference: &str, format: OutputFormat) {
    match format {
        OutputFormat::Json => {
            let mut value = serde_json::json!({"path": path, "size": size, "address": reference});
            if let Some(url) = view_url {
                value["view_url"] = url.into();
            }
            println!("{value}");
        }
        OutputFormat::Human => {
            println!("{}\n{reference}", path.display());
            if let Some(url) = view_url {
                println!("{url}");
            }
        }
    }
}

/// The media type a file's extension says.
fn media_type(file: &std::path::Path) -> &'static str {
    match file.extension().and_then(|value| value.to_str()).unwrap_or("") {
        "json" => "application/json",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "txt" | "log" => "text/plain",
        "yaml" | "yml" => "application/yaml",
        _ => "application/octet-stream",
    }
}

/// `command` as the crew's verb, answered: a put or a listing of its own convoy's artifacts.
/// None for any other artifact command, which keeps its route.
#[cfg(unix)]
async fn crew_artifact(
    cli: &Cli,
    command: &ArtifactSubCommand,
    seat: &flotilla_client::crew_verbs::Seat,
) -> Option<Result<Response, String>> {
    use flotilla_client::crew_verbs;
    let call = match command {
        ArtifactSubCommand::Put { kind, about, summary, file } => {
            if about.is_none() && kind != "decision-ledger" {
                return Some(Err("--about is required except for decision-ledger".into()));
            }
            let path = match tokio::fs::canonicalize(file).await {
                Ok(path) => path,
                Err(error) => return Some(Err(format!("{}: {error}", file.display()))),
            };
            let summary = summary.iter().cloned().collect();
            crew_verbs::artifact_put(seat, kind, about.as_deref().unwrap_or_default(), &summary, media_type(file), &path)
        }
        ArtifactSubCommand::List { convoy, kind, about, project } => {
            // Listing a project, or another convoy of it, is the crew's project read; the
            // default is its own convoy's.
            if project.is_none() && convoy.as_ref().is_none_or(|convoy| convoy == &seat.convoy) {
                crew_verbs::artifact_list(seat, kind.as_deref(), about.as_deref())
            } else {
                let seat = seated(cli, seat, project.is_none()).await;
                seat.and_then(|seat| {
                    crew_verbs::project_artifacts(&seat, project.as_deref(), convoy.as_deref(), kind.as_deref(), about.as_deref())
                })
            }
        }
        ArtifactSubCommand::Get { reference, output } => {
            // Relative to the crew's shell, not the session's directory the daemon would join.
            let path = output.clone().unwrap_or_else(|| default_output(reference));
            let path = if path.is_absolute() {
                path
            } else {
                match std::env::current_dir() {
                    Ok(cwd) => cwd.join(path),
                    Err(error) => return Some(Err(error.to_string())),
                }
            };
            seated(cli, seat, true).await.and_then(|seat| crew_verbs::artifact_get(&seat, reference, &path))
        }
    };
    let answer = async {
        let call = call?;
        crew_verbs::response(super::verbs::crew_invoke(cli, call.verb, &call.invocation()).await?)
    };
    Some(answer.await)
}

/// `seat` with its project read when `needed`: a call on the crew's project names it.
#[cfg(unix)]
async fn seated(cli: &Cli, seat: &flotilla_client::crew_verbs::Seat, needed: bool) -> Result<flotilla_client::crew_verbs::Seat, String> {
    if needed {
        super::verbs::with_project(cli, seat.clone()).await
    } else {
        Ok(seat.clone())
    }
}

/// Prints an artifact put's or listing's answer.
fn print_answer(answer: Response, format: OutputFormat) -> Result<()> {
    match answer {
        Response::ArtifactPut { address, digest, view_url } => match format {
            OutputFormat::Json => {
                let mut value = serde_json::json!({"address": address, "digest": digest});
                if let Some(url) = view_url {
                    value["view_url"] = url.into();
                }
                println!("{value}");
            }
            OutputFormat::Human => {
                println!("{address}\n{digest}");
                if let Some(url) = view_url {
                    println!("{url}");
                }
            }
        },
        Response::ArtifactList { items } => match format {
            OutputFormat::Json => println!("{}", serde_json::to_string_pretty(&items)?),
            OutputFormat::Human => {
                for item in items {
                    println!(
                        "artifact/{}\t{}\t{}\t{}\t{}\t{}\t{}",
                        item["metadata"]["name"].as_str().unwrap_or("?"),
                        item["spec"]["convoy"].as_str().unwrap_or("?"),
                        item["spec"]["producer"].as_str().unwrap_or("?"),
                        item["spec"]["kind"].as_str().unwrap_or("?"),
                        item["spec"]["subject"].as_str().unwrap_or("?"),
                        item["spec"]["digest"].as_str().unwrap_or("?"),
                        item["view_url"].as_str().unwrap_or(""),
                    );
                }
            }
        },
        other => return Err(color_eyre::eyre::eyre!("the daemon answered {other:?}")),
    }
    Ok(())
}
