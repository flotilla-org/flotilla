//! `flotilla verb run`: invokes a native verb on its subjects through `POST /verbs/{name}` on
//! this host's daemon, as an operator, and prints each subject's outcome.
use color_eyre::{eyre::eyre, Result};
use flotilla_cli::cli::args::{Cli, VerbSubCommand};
#[cfg(unix)]
use flotilla_protocol::verbs::{Invoked, Status};
use flotilla_protocol::{output::OutputFormat, verbs::Invocation};

pub(crate) async fn run_verb_command(cli: &Cli, command: VerbSubCommand, format: OutputFormat) -> Result<()> {
    let VerbSubCommand::Run { verb, subjects, invocation, params } = command;
    cli.require_local_daemon("verb run")?;
    let params = flotilla_cli::frontend::verbs::flag_params(&params).map_err(|message| eyre!(message))?;
    let invocation = Invocation { invocation: invocation.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()), subjects, params };
    #[cfg(unix)]
    {
        flotilla_cli::frontend::connection::connect_daemon(cli).await?;
        let socket = cli.socket_path();
        let body = serde_json::to_value(&invocation)?;
        let answer = flotilla_cli::frontend::daemon_http::post_json(&socket, &format!("/verbs/{verb}"), &body, &verb)
            .await
            .map_err(|message| eyre!(message))?;
        let invoked: Invoked = serde_json::from_value(answer).map_err(|error| eyre!("{verb} answer: {error}"))?;
        report(&invoked, format)
    }
    #[cfg(not(unix))]
    {
        let _ = (verb, invocation, format);
        Err(eyre!("verb run reaches the daemon over a local Unix socket, which this platform does not host"))
    }
}

/// Prints each outcome: a done subject's result (a text result as itself), or why it did not run.
/// Any subject not done makes the command fail.
#[cfg(unix)]
fn report(invoked: &Invoked, format: OutputFormat) -> Result<()> {
    if format == OutputFormat::Json {
        println!("{}", serde_json::to_string_pretty(invoked)?);
    }
    let mut unfinished = Vec::new();
    for outcome in &invoked.outcomes {
        match outcome.status {
            Status::Done => {
                if format == OutputFormat::Human {
                    match &outcome.result {
                        Some(serde_json::Value::String(text)) => println!("{text}"),
                        Some(serde_json::Value::Object(result)) if result.get("convoy").is_some_and(serde_json::Value::is_string) => {
                            println!("{}", result["convoy"].as_str().unwrap_or_default());
                        }
                        Some(result) => println!("{}", serde_json::to_string_pretty(result)?),
                        None => println!("{}: done", outcome.subject),
                    }
                }
            }
            Status::NotApplicable => {
                unfinished.push(format!("{}: not applicable: {}", outcome.subject, outcome.condition.as_deref().unwrap_or_default()))
            }
            Status::Refused => unfinished.push(format!("{}: refused: {}", outcome.subject, outcome.reason.as_deref().unwrap_or("refused"))),
            Status::Failed => unfinished.push(format!("{}: failed: {}", outcome.subject, outcome.error.as_deref().unwrap_or("failed"))),
        }
    }
    match unfinished.as_slice() {
        [] => Ok(()),
        _ => Err(eyre!(unfinished.join("\n"))),
    }
}
