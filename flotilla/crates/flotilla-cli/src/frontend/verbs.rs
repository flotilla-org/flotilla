//! Commands that are native verbs. An operator's command that [`verb_for`] names is invoked through
//! `POST /verbs/{name}` on this host's daemon, with a fresh invocation id; a daemon on another host
//! keeps the command route, which it serves. A crew in its vessel calls every command it may run as a verb, as itself (#4967): its
//! crew, convoy, project and artifact commands are each the verb [`crew_verbs`] names, posted
//! with its claims, and the verb's answer is printed as the command's value.
#[cfg(unix)]
use flotilla_address::{Address, Kind};
#[cfg(unix)]
use flotilla_client::crew_verbs;
use flotilla_client::crew_verbs::{convoy_address, Seat};
#[cfg(unix)]
use flotilla_protocol::{table, PersonInboxItem, PersonInboxResponse};
use flotilla_protocol::{
    verbs::{Invocation, Invoked, Outcome, Status},
    CommandAction, CommandValue,
};
use serde_json::{json, Map, Value};

use crate::cli::args::{Cli, VerbSubCommand};

/// Invokes `verb` with `invocation` through `POST /verbs/{verb}` on this host's daemon, starting
/// the daemon first when it is not running, as the command route would.
#[cfg(unix)]
pub async fn invoke(cli: &Cli, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
    super::connection::connect_daemon(cli).await.map_err(|error| error.to_string())?;
    invoke_at(&cli.client_paths()?.socket_path, verb, invocation).await
}

/// Invokes `verb` with `invocation` on the daemon at `socket`.
#[cfg(unix)]
async fn invoke_at(socket: &std::path::Path, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
    let body = serde_json::to_value(invocation).map_err(|error| format!("{verb} invocation: {error}"))?;
    let answer = super::daemon_http::post_json(socket, &format!("/verbs/{verb}"), &body, verb).await?;
    serde_json::from_value(answer).map_err(|error| format!("{verb} answer: {error}"))
}

/// The crew this CLI runs as in its vessel, which calls verbs as itself: a crew role and convoy,
/// and the daemon reached through its environment's socket. None for an operator, and for a crew
/// on this host whose launch names no daemon socket.
pub fn crew_seat() -> Option<Seat> {
    let var = |key: &str| std::env::var(key).ok().filter(|value| !value.trim().is_empty());
    var("FLOTILLA_CREW_ROLE")?;
    let convoy = var("FLOTILLA_CONVOY")?;
    let in_environment = var("FLOTILLA_CONTAINED_HOST_DAEMON").is_some() || var("FLOTILLA_DAEMON_SOCKET").is_some();
    in_environment.then_some(Seat { convoy, project: None })
}

/// This process's crew claims, stated with each call: the daemon cannot read a forwarded
/// caller's environment.
#[cfg(unix)]
fn claims() -> std::collections::BTreeMap<String, String> {
    flotilla_protocol::crew_claims_from(|key| std::env::var(key).ok())
}

#[cfg(unix)]
async fn crew_stream(cli: &Cli) -> Result<tokio::net::UnixStream, String> {
    let socket = cli.client_paths()?.socket_path;
    tokio::net::UnixStream::connect(&socket).await.map_err(|error| format!("could not reach the daemon at {}: {error}", socket.display()))
}

/// Invokes `verb` as `invocation`, as the crew, on its environment's daemon.
#[cfg(unix)]
pub async fn crew_invoke(cli: &Cli, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
    crew_verbs::post(crew_stream(cli).await?, verb, invocation, &claims()).await
}

/// The verbs the daemon serves, as this CLI's caller: the crew's, in a vessel.
#[cfg(unix)]
pub async fn listing(cli: &Cli) -> Result<Value, String> {
    if crew_seat().is_some() {
        return crew_verbs::verbs(crew_stream(cli).await?, &claims()).await;
    }
    super::connection::connect_daemon(cli).await.map_err(|error| error.to_string())?;
    let socket = cli.client_paths()?.socket_path;
    super::daemon_http::request_json(&socket, super::daemon_http::Method::GET, "/verbs", "verb list").await
}

/// `seat` with its convoy's project, as its own crew list reads it.
#[cfg(unix)]
pub(super) async fn with_project(cli: &Cli, mut seat: Seat) -> Result<Seat, String> {
    let action = CommandAction::QueryCrewList { context: Default::default() };
    let call = crew_verbs::crew_call(&action, &seat)?.expect("the crew list is a verb");
    match crew_verbs::value_of(&action, crew_invoke(cli, call.verb, &call.invocation()).await?) {
        CommandValue::CrewList(list) => {
            seat.project = list.project.map(|project| project.name);
            Ok(seat)
        }
        CommandValue::Error { message } => Err(message),
        _ => Err("the crew list did not answer".into()),
    }
}

/// `action` as the verb the crew calls, its answer read back as the command's value; None when
/// `action` is no crew verb.
#[cfg(unix)]
pub async fn crew_command(cli: &Cli, action: &CommandAction, seat: Seat) -> Result<Option<CommandValue>, String> {
    let seat = if crew_verbs::needs_project(action) { with_project(cli, seat).await? } else { seat };
    let Some(call) = crew_verbs::crew_call(action, &seat)? else { return Ok(None) };
    let invoked = crew_invoke(cli, call.verb, &call.invocation()).await?;
    Ok(Some(crew_verbs::value_of(action, invoked)))
}

/// A verb, its subject's address and its parameters.
type VerbCall = (&'static str, String, Map<String, Value>);

/// The verb `action` is; none for any other action. A convoy no address can name is an error.
pub fn verb_for(action: &CommandAction) -> Result<Option<VerbCall>, String> {
    let (verb, name, params) = match action {
        CommandAction::ConvoyAbandon { namespace: None, name, reason } => ("convoy.abandon", name, json!({ "reason": reason })),
        CommandAction::ConvoyEnd { namespace: None, name, reason } => ("convoy.end", name, json!({ "reason": reason })),
        CommandAction::ConvoyResume { namespace: None, name, prompt, vessel, role, reopen: false, invocation: None } => {
            ("convoy.resume", name, json!({ "prompt": prompt, "vessel": vessel, "role": role }))
        }
        CommandAction::CrewSupervise { namespace: None, convoy, vessel, role, operation, message, actor_crew_id: None } => {
            ("convoy.supervise", convoy, json!({ "vessel": vessel, "role": role, "operation": operation, "message": message }))
        }
        CommandAction::ConvoyPromiseVerdict { convoy, promise, keep, reason } => {
            let ruling = if *keep { "keep" } else { "retract" };
            ("convoy.promise_verdict", convoy, json!({ "promise": promise, "ruling": ruling, "reason": reason }))
        }
        CommandAction::PersonAcknowledge { namespace: None, message } => {
            return Ok(Some(("message.acknowledge", message.clone(), Map::new())));
        }
        CommandAction::PersonAnswer { namespace: None, message, body } => {
            return Ok(Some(("message.answer", message.clone(), Map::from_iter([("text".into(), json!(body))]))));
        }
        _ => return Ok(None),
    };
    let Value::Object(params) = params else { unreachable!("parameters are an object") };
    Ok(Some((verb, convoy_address(name)?, params)))
}

/// The messages waiting on this CLI's person, as the `inbox` table lists them.
#[cfg(unix)]
pub async fn person_inbox(cli: &Cli) -> Result<PersonInboxResponse, String> {
    super::connection::connect_daemon(cli).await.map_err(|error| error.to_string())?;
    inbox_at(&cli.client_paths()?.socket_path).await
}

/// The waiting rows of the `inbox` table that the daemon at `socket` serves its caller.
#[cfg(unix)]
async fn inbox_at(socket: &std::path::Path) -> Result<PersonInboxResponse, String> {
    use super::daemon_http::{request_json, request_lines, Method};
    let root = request_json(socket, Method::GET, "/", "the daemon's root document").await?;
    let person = root["person"].as_str().ok_or("the daemon names no person for this caller")?;
    let waiting = format!("to == {} && state == \"waiting\"", json!(person));
    let url = reqwest::Url::parse_with_params("http://flotilla.local/tables/inbox/rows", [("where", waiting.as_str()), ("limit", "10000")])
        .map_err(|error| error.to_string())?;
    let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
    let mut items = Vec::new();
    for message in request_lines(socket, Method::GET, &path, "the inbox").await? {
        match serde_json::from_value(message).map_err(|error| format!("the inbox: {error}"))? {
            table::Message::Rows { rows, .. } => items.extend(rows.iter().filter_map(PersonInboxItem::of_row)),
            table::Message::Resync { reason } => return Err(format!("the inbox: {reason}")),
            _ => {}
        }
    }
    Ok(PersonInboxResponse { items })
}

/// Replaces the message `action` names by its record name, as `message inbox` lists it, with its
/// address.
#[cfg(unix)]
pub async fn complete_message(cli: &Cli, action: &mut CommandAction) -> Result<(), String> {
    let (CommandAction::PersonAcknowledge { namespace: None, message } | CommandAction::PersonAnswer { namespace: None, message, .. }) =
        action
    else {
        return Ok(());
    };
    if message.parse::<Address>().is_ok_and(|address| address.kind() == Kind::Message) {
        return Ok(());
    }
    *message = address_among(&person_inbox(cli).await?.items, message)?;
    Ok(())
}

/// The address of the one of `waiting` whose record name is `message`.
#[cfg(unix)]
fn address_among(waiting: &[PersonInboxItem], message: &str) -> Result<String, String> {
    let mut named = waiting.iter().filter(|item| item.message == message);
    match (named.next(), named.next()) {
        (Some(item), None) => Ok(format!("{}/message:{}", item.inbox, item.message)),
        (None, _) => Err(format!("no message `{message}` waits for you; name one that no longer waits by its address")),
        (Some(_), Some(_)) => Err(format!("message `{message}` waits in more than one inbox; name it by its address")),
    }
}

/// Whether this CLI invokes verbs: an operator's, on this host's daemon.
pub fn operator_on_this_host(remote: bool, crew_role: Option<&str>, environment_socket: bool) -> bool {
    !remote && crew_role.is_none_or(|role| role.trim().is_empty()) && !environment_socket
}

/// The parameters `flotilla verb run` was given, each `--name value` or `--name=value`, as text;
/// a dash in a name is an underscore, as a verb's parameter names are spelled.
pub fn flag_params(flags: &[String]) -> Result<Map<String, Value>, String> {
    let mut params = Map::new();
    let mut flags = flags.iter();
    while let Some(flag) = flags.next() {
        let Some(named) = flag.strip_prefix("--").filter(|named| !named.is_empty()) else {
            return Err(format!("`{flag}` is not a `--name value` parameter"));
        };
        let (name, value) = match named.split_once('=') {
            Some((name, value)) => (name, value.to_owned()),
            None => (named, flags.next().ok_or_else(|| format!("`--{named}` has no value"))?.clone()),
        };
        if params.insert(name.replace('-', "_"), Value::String(value)).is_some() {
            return Err(format!("`--{name}` is given twice"));
        }
    }
    Ok(params)
}

/// The invocation of `verb` on `subject`, with a fresh id.
pub fn invocation(subject: String, params: Map<String, Value>) -> Invocation {
    Invocation { invocation: uuid::Uuid::new_v4().to_string(), subjects: vec![subject], params }
}

/// The one outcome as a command's value: `done` as what was done, anything else as an error
/// naming why. A resume's result is the command's value, saying whether the prompt was delivered
/// or queued.
pub fn value(action: &CommandAction, invoked: Invoked) -> CommandValue {
    let Some(Outcome { status, condition, reason, error, result, .. }) = invoked.outcomes.into_iter().next() else {
        return CommandValue::Error { message: "the daemon answered with no outcome".into() };
    };
    match status {
        Status::Done => match action {
            CommandAction::ConvoyAbandon { name, .. } => CommandValue::ConvoyAbandoned { name: name.clone() },
            _ => result.and_then(|result| serde_json::from_value(result).ok()).unwrap_or(CommandValue::Ok),
        },
        Status::NotApplicable => {
            CommandValue::Error { message: format!("not applicable: `{}` does not hold", condition.unwrap_or_default()) }
        }
        Status::Refused => CommandValue::Error { message: reason.unwrap_or_else(|| "refused".into()) },
        Status::Failed => CommandValue::Error { message: error.unwrap_or_else(|| "failed".into()) },
    }
}

/// `flotilla verb run` and `flotilla verb list`: a verb invoked on its subjects through
/// `POST /verbs/{name}`, each subject's outcome printed, or the verbs the daemon serves; as an
/// operator on this host's daemon, or as the crew in its vessel.
pub async fn run_verb_command(
    cli: &Cli,
    command: VerbSubCommand,
    format: flotilla_protocol::output::OutputFormat,
) -> color_eyre::Result<()> {
    use color_eyre::eyre::eyre;
    let crew = crew_seat().is_some();
    if !crew {
        cli.require_local_daemon("verb")?;
    }
    match command {
        VerbSubCommand::Run { verb, subjects, invocation, params } => {
            let params = flag_params(&params).map_err(|message| eyre!(message))?;
            let invocation = Invocation { invocation: invocation.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()), subjects, params };
            #[cfg(unix)]
            {
                let invoked = if crew { crew_invoke(cli, &verb, &invocation).await } else { invoke(cli, &verb, &invocation).await };
                report(&invoked.map_err(|message| eyre!(message))?, format)
            }
            #[cfg(not(unix))]
            {
                let _ = (verb, invocation, format);
                Err(eyre!("verb run reaches the daemon over a local Unix socket, which this platform does not host"))
            }
        }
        VerbSubCommand::List => {
            #[cfg(unix)]
            {
                let listing = listing(cli).await.map_err(|message| eyre!(message))?;
                print_listing(&listing, format)
            }
            #[cfg(not(unix))]
            {
                let _ = format;
                Err(eyre!("verb list reaches the daemon over a local Unix socket, which this platform does not host"))
            }
        }
    }
}

#[cfg(unix)]
/// Prints the verbs: as JSON whole, or one line a verb (its name, effect, what a crew reaches with
/// it, and its parameters, an optional one in brackets).
fn print_listing(listing: &Value, format: flotilla_protocol::output::OutputFormat) -> color_eyre::Result<()> {
    if format == flotilla_protocol::output::OutputFormat::Json {
        println!("{}", serde_json::to_string_pretty(listing)?);
        return Ok(());
    }
    for verb in listing["verbs"].as_array().into_iter().flatten() {
        let params = verb["params"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|param| {
                let name = param["name"].as_str().unwrap_or("?");
                if param["required"].as_bool().unwrap_or(false) {
                    format!("--{name}")
                } else {
                    format!("[--{name}]")
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        let crew = verb["crew"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(",");
        let crew = if crew.is_empty() { "-".to_owned() } else { crew };
        println!("{}\t{}\tcrew:{crew}\t{params}", verb["name"].as_str().unwrap_or("?"), verb["effect"].as_str().unwrap_or("?"));
    }
    Ok(())
}

/// Prints each outcome: a done subject's result (a text result as itself), or why it did not run.
/// Any subject not done makes the command fail.
#[cfg(unix)]
fn report(invoked: &Invoked, format: flotilla_protocol::output::OutputFormat) -> color_eyre::Result<()> {
    use flotilla_protocol::output::OutputFormat;
    if format == OutputFormat::Json {
        println!("{}", serde_json::to_string_pretty(invoked)?);
    }
    let mut unfinished = Vec::new();
    for outcome in &invoked.outcomes {
        match outcome.status {
            Status::Done => {
                if format == OutputFormat::Human {
                    match &outcome.result {
                        Some(Value::String(text)) => println!("{text}"),
                        Some(Value::Object(result)) if result.get("convoy").is_some_and(Value::is_string) => {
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
        _ => Err(color_eyre::eyre::eyre!(unfinished.join("\n"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: `verb run`'s trailing flags are the verb's text parameters, in either spelling,
    // a dash in a name read as an underscore; a bare word, a missing value or a repeat is refused.
    #[test]
    fn verb_run_flags_are_text_parameters() {
        let flags = |text: &[&str]| flag_params(&text.iter().map(|flag| (*flag).to_owned()).collect::<Vec<_>>());
        assert_eq!(
            flags(&["--brief", "find X; report file:line", "--needs=container-runtime", "--max-items", "-1"]),
            Ok(Map::from_iter([
                ("brief".into(), json!("find X; report file:line")),
                ("needs".into(), json!("container-runtime")),
                ("max_items".into(), json!("-1")),
            ]))
        );
        assert!(flags(&["brief"]).is_err());
        assert!(flags(&["--brief"]).is_err());
        assert!(flags(&["--brief", "a", "--brief=b"]).is_err());
    }

    // Behaviour: `message inbox` lists the rows of the `inbox` table that wait on the person, and
    // `message acknowledge` and `message answer` take the record name it lists for the row's address.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn message_inbox_is_the_inbox_tables_waiting_rows() {
        use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
        use flotilla_protocol::CommandValue;

        let daemon = TestDaemon::builder().start().await;
        for (name, expectation) in [("which", "reply"), ("done", "nothing")] {
            let document = json!({
                "apiVersion": "flotilla.work/v1",
                "kind": "Message",
                "metadata": { "name": name, "namespace": NAMESPACE },
                "spec": {
                    "sender": "project:p/convoy:c/role:coder",
                    "inbox": "fleet:lab/role:operator",
                    "relation": "peer",
                    "body": name,
                    "expectation": { "kind": expectation },
                },
            });
            let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
            assert!(!matches!(applied, CommandValue::Error { .. }), "{name}: {applied:?}");
        }
        let sockets = tempfile::Builder::new().prefix("mi-").tempdir_in("/tmp").expect("socket directory");
        let socket = sockets.path().join("d.sock");
        let _serving = daemon.serve_socket(&socket);

        let rows = daemon.rows("inbox", r#"to == "operator" && state == "waiting""#).await;
        let listed = inbox_at(&socket).await.expect("the inbox").items;
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(listed, rows.iter().filter_map(PersonInboxItem::of_row).collect::<Vec<_>>());

        assert_eq!(rows[0]["address"], json!(address_among(&listed, &listed[0].message).expect("its address")));
        assert!(address_among(&listed, "another").is_err());
    }

    // Behaviour: an operator's convoy verb reaches the convoy it names, whatever characters the name
    // holds: a launch's record name (`<name>#<n>`), as `convoy list` prints it, ends that convoy, and
    // a name no convoy has is answered as unknown, not refused as a malformed address (#5269).
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn an_operator_names_a_convoy_holding_any_character() {
        use clap::Parser;
        use flotilla_daemon_testkit::daemon::TestDaemon;
        use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};

        let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
        let sockets = tempfile::Builder::new().prefix("cn-").tempdir_in("/tmp").expect("socket directory");
        let socket = sockets.path().join("d.sock");
        let _serving = daemon.serve_socket(&socket);
        let abandon = async |name: &str| {
            let mut cli = Cli::try_parse_from(["flotilla", "convoy", "abandon", name, "--reason", "done"]).expect("parses");
            let Some(crate::cli::args::SubCommand::Domain(command)) = cli.command.take() else { panic!("a convoy command") };
            let flotilla_commands::Resolved::NeedsContext { mut command, .. } = command.resolve().expect("resolves") else {
                panic!("a convoy command")
            };
            super::super::targets::complete_command_convoy(&mut command)?;
            let (verb, subject, params) = verb_for(&command.action).expect("an address").expect("a verb");
            invoke_at(&socket, verb, &invocation(subject, params)).await.map(|invoked| value(&command.action, invoked))
        };
        let launch = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
        assert!(launch.contains('#'), "{launch}");
        assert_eq!(abandon(&launch).await, Ok(CommandValue::ConvoyAbandoned { name: launch.clone() }));
        for name in ["100% done", "fix: the thing", "a#b", "a b@fleet"] {
            let answered = abandon(name).await;
            assert!(
                matches!(&answered, Ok(CommandValue::Error { message }) if message.starts_with("no convoy at")),
                "{name}: {answered:?}"
            );
        }
    }

    // Behaviour: `convoy abandon`, `convoy end` (#4958) and `convoy resume --prompt` are the convoy
    // verbs on the convoy the CLI names; `--reopen`, `--withdraw` and any other command keep the
    // command route.
    #[test]
    fn convoy_abandon_end_and_resume_are_verbs() {
        let abandon = CommandAction::ConvoyAbandon { namespace: None, name: "fix@flotilla".into(), reason: "done".into() };
        let (verb, subject, params) = verb_for(&abandon).expect("an address").expect("a verb");
        assert_eq!(
            (verb, subject.as_str(), Value::Object(params)),
            ("convoy.abandon", "project:flotilla/convoy:fix", json!({"reason": "done"}))
        );
        for reason in [Some("talked out"), None] {
            let end = CommandAction::ConvoyEnd { namespace: None, name: "grill@fleet".into(), reason: reason.map(str::to_owned) };
            let (verb, subject, params) = verb_for(&end).expect("an address").expect("a verb");
            assert_eq!(
                (verb, subject.as_str(), Value::Object(params)),
                ("convoy.end", "project:fleet/convoy:grill", json!({"reason": reason}))
            );
        }
        let resume = |reopen| CommandAction::ConvoyResume {
            namespace: None,
            name: "convoy-0123".into(),
            prompt: "go".into(),
            vessel: None,
            role: Some("coder".into()),
            reopen,
            invocation: None,
        };
        let (verb, subject, params) = verb_for(&resume(false)).expect("an address").expect("a verb");
        assert_eq!(
            (verb, subject.as_str(), Value::Object(params)),
            ("convoy.resume", "convoy:convoy-0123", json!({"prompt": "go", "vessel": null, "role": "coder"}))
        );
        assert!(verb_for(&resume(true)).unwrap().is_none());
        assert!(verb_for(&CommandAction::ConvoyWithdrawPendingBrief { namespace: None, name: "fix".into() }).unwrap().is_none());
        let verdict =
            CommandAction::ConvoyPromiseVerdict { convoy: "fix".into(), promise: "report".into(), keep: false, reason: "moot".into() };
        let (verb, subject, params) = verb_for(&verdict).expect("an address").expect("a verb");
        assert_eq!(
            (verb, subject.as_str(), Value::Object(params)),
            ("convoy.promise_verdict", "convoy:fix", json!({"promise": "report", "ruling": "retract", "reason": "moot"}))
        );
        assert!(operator_on_this_host(false, None, false));
        assert!(!operator_on_this_host(false, Some("governor"), false));
        assert!(!operator_on_this_host(false, None, true));
        assert!(!operator_on_this_host(true, None, false));
    }

    // Behaviour (#4760): a done resume prints what became of the prompt, delivered or queued, as
    // its command did before it was a verb.
    #[test]
    fn a_resume_prints_whether_its_prompt_was_delivered_or_queued() {
        let resume = CommandAction::ConvoyResume {
            namespace: None,
            name: "fix".into(),
            prompt: "go".into(),
            vessel: None,
            role: None,
            reopen: false,
            invocation: None,
        };
        for (value, printed) in [
            (CommandValue::ConvoyBriefDelivered { displaced: None }, "brief delivered now"),
            (CommandValue::ConvoyBriefQueued { displaced: None, waiting: None }, "brief queued for turn end"),
        ] {
            let outcome = Outcome::done("convoy:fix".into(), Some(serde_json::to_value(&value).unwrap()));
            let answered = super::value(&resume, Invoked { invocation: "i".into(), outcomes: vec![outcome] });
            assert_eq!(crate::cli::format_command_result(&answered), printed);
        }
    }
}
