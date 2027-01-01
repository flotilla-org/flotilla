//! Commands that are native verbs. [`ask_of`] builds the verb call straight from a command's own
//! arguments: an operator's is invoked through `POST /verbs/{name}` with a fresh invocation id,
//! while a daemon reached over ssh keeps the command route, which it serves. A
//! crew in its vessel calls every command it may run as a verb, as itself (#4967): its crew,
//! convoy, project and artifact commands are posted with its claims. The verb's answer is printed
//! as the command's value.
#[cfg(unix)]
use flotilla_address::{Address, Kind};
use flotilla_client::address_context::convoy_reference;
use flotilla_client::crew_verbs::{Ask, Seat};
#[cfg(unix)]
use flotilla_client::{crew_verbs, DaemonEndpoint};
use flotilla_commands::commands::{
    convoy::{ConvoyResumeArgs, ConvoyVerb},
    crew::CrewRequest,
    project::{ProjectNoun, ProjectVerb},
};
#[cfg(any(unix, test))]
use flotilla_protocol::CommandValue;
use flotilla_protocol::{
    output::OutputFormat,
    verbs::{read_outcome, Invocation},
    CrewCommandContext,
};
#[cfg(unix)]
use flotilla_protocol::{
    table,
    verbs::{unanswered, Invoked},
    versions::Interface,
    PersonInboxItem, PersonInboxResponse,
};
#[cfg(any(unix, test))]
use serde_json::json;
use serde_json::{Map, Value};

#[cfg(unix)]
use super::daemon_http::{request_json, request_lines, Failed, Method};
#[cfg(unix)]
use crate::cli::args::MessageNoun;
use crate::cli::args::{Cli, DomainCommand, MessageVerb, VerbSubCommand};

/// Invokes `verb` with `invocation` through `POST /verbs/{verb}` on the daemon `cli` names.
#[cfg(unix)]
pub async fn invoke(cli: &Cli, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
    invoke_at(&super::connection::answering(cli).await?, verb, invocation).await
}

/// Invokes `verb` with `invocation` on `daemon`.
#[cfg(unix)]
async fn invoke_at(daemon: &DaemonEndpoint, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
    let body = serde_json::to_value(invocation).map_err(|error| format!("{verb} invocation: {error}"))?;
    let answer = super::daemon_http::post_json(daemon, &format!("/verbs/{verb}"), &body, verb).await.map_err(|failed| match failed {
        Failed::Unanswered(why) => unanswered(verb, &invocation.invocation, &why),
        failed => failed.into(),
    })?;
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
pub(super) fn claims() -> std::collections::BTreeMap<String, String> {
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
    let daemon = super::connection::answering(cli).await?;
    request_json(&daemon, Method::GET, "/verbs", "verb list").await
}

/// `seat` with its convoy's project, as its own crew list reads it.
#[cfg(unix)]
pub(super) async fn with_project(cli: &Cli, mut seat: Seat) -> Result<Seat, String> {
    let ask = Ask::crew(&Default::default());
    let call = ask.from(&seat)?;
    seat.project = crew_verbs::crew_project(ask.value(crew_invoke(cli, call.verb, &call.invocation()).await?))?;
    Ok(seat)
}

/// What the daemon answers the crew in `seat` that asks `ask`.
#[cfg(unix)]
pub async fn crew_ask(cli: &Cli, ask: &Ask, seat: Seat) -> Result<CommandValue, String> {
    let seat = if ask.needs_project() { with_project(cli, seat).await? } else { seat };
    let call = ask.from(&seat)?;
    Ok(ask.value(crew_invoke(cli, call.verb, &call.invocation()).await?))
}

/// The verb `command` asks for, of a crew in its vessel or, with `crew` false, of an operator on
/// a daemon that serves verbs; none for a command only the command route serves. The outer error is
/// arguments that do not fit together, the inner one a subject no address names.
pub fn ask_of(command: &DomainCommand, crew: bool) -> Result<Option<Result<Ask, String>>, String> {
    let named = |name: &str, ask: &dyn Fn(&str) -> Ask| convoy_reference(name).map(|name| ask(&name));
    Ok(Some(match command {
        DomainCommand::Convoy(noun) => {
            noun.check()?;
            match &noun.verb {
                ConvoyVerb::Abandon(args) => named(&args.name, &|name| Ask::abandon(name, &args.reason)),
                ConvoyVerb::End(args) => named(&args.name, &|name| Ask::end(name, args.reason.as_deref())),
                ConvoyVerb::Resume(ConvoyResumeArgs { name, prompt: Some(prompt), vessel, role, reopen: false, .. }) => {
                    named(name, &|name| Ask::resume(name, prompt, vessel.as_deref(), role.as_deref()))
                }
                ConvoyVerb::Promise(promise) if !crew => {
                    let convoy = noun.subject.as_deref().ok_or("convoy name is required before `promise`")?;
                    let (keep, reason) = promise.verb.outcome();
                    named(convoy, &|convoy| Ask::settle_promise(convoy, &promise.subject, keep, reason))
                }
                ConvoyVerb::Rename(args) if crew => named(&args.name, &|name| Ask::rename(name, &args.title)),
                ConvoyVerb::Explain(args) if crew => named(args.convoy(noun.subject.as_ref())?, &Ask::explain),
                ConvoyVerb::List if crew => Ok(Ask::every_convoy()),
                ConvoyVerb::Start(args) if crew => Ask::start(&args.as_ref().clone().intent()?),
                ConvoyVerb::Preview(args) if crew => Ask::preview(&args.start.clone().intent()?),
                ConvoyVerb::Create(args) if crew && args.adopted_checkout.is_none() => {
                    let name = noun.subject.clone().ok_or("convoy role is required before `create`")?;
                    Ask::start(&args.clone().intent(name))
                }
                _ => return Ok(None),
            }
        }
        DomainCommand::Crew(noun) => match noun.as_ref().clone().request(std::env::var("FLOTILLA_CREW_ID").ok())? {
            CrewRequest::Supervise { namespace, convoy, vessel, role, operation, message, actor_crew_id }
                if crew || (namespace.is_none() && actor_crew_id.is_none()) =>
            {
                named(&convoy, &|convoy| Ask::resolve_stall(convoy, &vessel, &role, operation, &message))
            }
            _ if !crew => return Ok(None),
            CrewRequest::Promise { operation, .. } => Ask::promise(&operation),
            CrewRequest::Stalls { full } => Ok(Ask::stalls(full)),
            CrewRequest::Capabilities { context } => Ok(Ask::capabilities(&context)),
            CrewRequest::List { context } => Ok(Ask::crew(&context)),
            CrewRequest::Fail { context, message, .. } => Ask::fail(&context, &message),
            CrewRequest::Stall { reason, proposed_disposition, message, .. } => Ok(Ask::stall(reason, proposed_disposition, &message)),
            CrewRequest::Handoff { target, message, carries, reassign, .. } => Ok(Ask::handoff(&target, &message, &carries, &reassign)),
            CrewRequest::Supervise { .. } | CrewRequest::Complete { .. } => return Ok(None),
        },
        DomainCommand::Message(noun) => match &noun.verb {
            MessageVerb::Contacts { convoy, vessel, role, title, .. } if crew => {
                let context = CrewCommandContext::builder()
                    .maybe_convoy(convoy.clone())
                    .maybe_vessel_ref(vessel.clone())
                    .maybe_role(role.clone())
                    .build();
                Ok(Ask::contacts(&context, title.as_deref()))
            }
            MessageVerb::Acknowledge { message, namespace } if crew || namespace.is_none() => Ok(Ask::acknowledge(message)),
            MessageVerb::Answer { message, body, namespace } if crew || namespace.is_none() => Ok(Ask::answer(message, body)),
            _ => return Ok(None),
        },
        DomainCommand::Project(ProjectNoun { verb: ProjectVerb::Explain { name } }) if crew => Ok(Ask::explain_project(name)),
        _ => return Ok(None),
    }))
}

/// Runs `command` as the verb it is, or lists the operator's inbox from its table, and prints
/// the answer. False when the command route serves it.
#[cfg(unix)]
pub async fn run_domain_command(cli: &Cli, command: &DomainCommand, format: OutputFormat) -> color_eyre::Result<bool> {
    use color_eyre::eyre::Report;
    let answer = if let Some(seat) = crew_seat() {
        let Some(ask) = ask_of(command, true).map_err(Report::msg)? else { return Ok(false) };
        super::connection::connect_daemon(cli).await?;
        match ask {
            Ok(ask) => crew_ask(cli, &ask, seat).await,
            Err(message) => Err(message),
        }
    } else {
        let verbs_served = cli.daemon_endpoint().map_err(Report::msg)?.http().is_some();
        let crew_role = std::env::var("FLOTILLA_CREW_ROLE").ok();
        let environment_socket = std::env::var_os("FLOTILLA_DAEMON_SOCKET").is_some();
        if !operator_calls_verbs(verbs_served, crew_role.as_deref(), environment_socket) {
            return Ok(false);
        }
        if let DomainCommand::Message(MessageNoun { verb: MessageVerb::Inbox { namespace: None } }) = command {
            person_inbox(cli).await.map(|inbox| CommandValue::PersonInbox(Box::new(inbox)))
        } else {
            let Some(ask) = ask_of(command, false).map_err(Report::msg)? else { return Ok(false) };
            match ask {
                Ok(ask) => operator_ask(cli, ask).await,
                Err(message) => Err(message),
            }
        }
    };
    print_answer(answer, format);
    Ok(true)
}

/// Prints `answer`; one that is an error, or reports a failure, ends the process with its status.
#[cfg(unix)]
pub fn print_answer(answer: Result<CommandValue, String>, format: OutputFormat) {
    let value = match answer {
        Ok(CommandValue::Error { message }) | Err(message) => super::resource::exit_command_error(message, format),
        Ok(value) => value,
    };
    match format {
        OutputFormat::Human => print!("{}", crate::cli::format_command_result(&value)),
        OutputFormat::Json => println!("{}", flotilla_protocol::output::json_pretty(&value)),
    }
    if let Some(code) = crate::cli::exit_status(&value) {
        std::process::exit(code);
    }
}

/// What the daemon answers the operator that asks `ask`, who may name a message by its
/// record name, as `message inbox` lists it.
#[cfg(unix)]
async fn operator_ask(cli: &Cli, mut ask: Ask) -> Result<CommandValue, String> {
    if let Some(message) = ask.message_mut() {
        if !message.parse::<Address>().is_ok_and(|address| address.kind() == Kind::Message) {
            *message = address_among(&person_inbox(cli).await?.items, message)?;
        }
    }
    if ask.renamed() {
        let daemon = super::connection::answering(cli).await?;
        let versions = request_json(&daemon, Method::GET, "/v1/hello", "the daemon's versions").await?;
        let theirs = versions["versions"][Interface::ClientSocket.name()]["current"].as_u64().ok_or("the daemon states no version")?;
        ask = ask.spoken_to(Interface::ClientSocket, u32::try_from(theirs).unwrap_or(u32::MAX));
    }
    let call = ask.from(&Seat::default())?;
    Ok(ask.value(invoke(cli, call.verb, &call.invocation()).await?))
}

/// The messages waiting on this CLI's person, as the `inbox` table lists them.
#[cfg(unix)]
pub async fn person_inbox(cli: &Cli) -> Result<PersonInboxResponse, String> {
    inbox_at(&super::connection::answering(cli).await?).await
}

/// The waiting rows of the `inbox` table that `daemon` serves its caller.
#[cfg(unix)]
async fn inbox_at(daemon: &DaemonEndpoint) -> Result<PersonInboxResponse, String> {
    let root = request_json(daemon, Method::GET, "/", "the daemon's root document").await?;
    let person = root["person"].as_str().ok_or("the daemon names no person for this caller")?;
    let waiting = format!("to == {} && state == \"waiting\"", json!(person));
    let url = reqwest::Url::parse_with_params("http://flotilla.local/tables/inbox/rows", [("where", waiting.as_str()), ("limit", "10000")])
        .map_err(|error| error.to_string())?;
    let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
    let mut items = Vec::new();
    for message in request_lines(daemon, Method::GET, &path, "the inbox").await? {
        match serde_json::from_value(message).map_err(|error| format!("the inbox: {error}"))? {
            table::Message::Rows { rows, .. } => items.extend(rows.iter().filter_map(PersonInboxItem::of_row)),
            table::Message::Resync { reason } => return Err(format!("the inbox: {reason}")),
            _ => {}
        }
    }
    Ok(PersonInboxResponse { items })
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

/// Whether this CLI invokes verbs: an operator's, on a daemon that serves it them (`verbs_served`),
/// which one reached over ssh does not.
pub fn operator_calls_verbs(verbs_served: bool, crew_role: Option<&str>, environment_socket: bool) -> bool {
    verbs_served && crew_role.is_none_or(|role| role.trim().is_empty()) && !environment_socket
}

/// Gives each of `params`, text as typed, the type the verb declares in `declared`, its `params` as
/// the daemon lists them. A parameter the verb does not declare stays text, for the daemon to
/// refuse.
#[cfg(any(unix, test))]
fn typed(params: Map<String, Value>, declared: &Value) -> Result<Map<String, Value>, String> {
    let declared = |name: &str| declared.as_array()?.iter().find(|param| param["name"] == name)?["type"].as_str();
    params
        .into_iter()
        .map(|(name, value)| {
            let Some(text) = value.as_str() else { return Ok((name, value)) };
            let unfit = |wanted: &str| format!("`--{name}`: `{text}` is not {wanted}");
            let value = match declared(&name) {
                Some("integer") => text
                    .parse::<i64>()
                    .map(Value::from)
                    .or_else(|_| text.parse::<u64>().map(Value::from))
                    .map_err(|_| unfit("an integer"))?,
                Some("number") => {
                    text.parse().ok().and_then(serde_json::Number::from_f64).map(Value::Number).ok_or_else(|| unfit("a number"))?
                }
                Some("bool") => text.parse::<bool>().map(Value::from).map_err(|_| unfit("`true` or `false`"))?,
                // No text is no value, which leaves the parameter unset.
                Some("json") if text.trim().is_empty() => Value::Null,
                Some("json") => serde_json::from_str(text).map_err(|error| format!("{}: {error}", unfit("JSON")))?,
                _ => value,
            };
            Ok((name, value))
        })
        .collect()
}

/// `params` as `verb` declares them, by the daemon's own listing.
#[cfg(unix)]
async fn typed_for(cli: &Cli, verb: &str, params: Map<String, Value>) -> Result<Map<String, Value>, String> {
    if params.is_empty() {
        return Ok(params);
    }
    let listing = listing(cli).await?;
    let declared = listing["verbs"].as_array().into_iter().flatten().find(|listed| listed["name"] == verb);
    typed(params, declared.map_or(&Value::Null, |verb| &verb["params"]))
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

/// `flotilla verb run` and `flotilla verb list`: a verb invoked on its subjects through
/// `POST /verbs/{name}`, each subject's outcome printed, or the verbs the daemon serves; as an
/// operator, or as the crew in its vessel.
pub async fn run_verb_command(cli: &Cli, command: VerbSubCommand, format: OutputFormat) -> color_eyre::Result<()> {
    use color_eyre::eyre::eyre;
    let crew = crew_seat().is_some();
    match command {
        VerbSubCommand::Run { verb, subjects, invocation, params } => {
            let params = flag_params(&params).map_err(|message| eyre!(message))?;
            #[cfg(unix)]
            let params = typed_for(cli, &verb, params).await.map_err(|message| eyre!(message))?;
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
fn print_listing(listing: &Value, format: OutputFormat) -> color_eyre::Result<()> {
    if format == OutputFormat::Json {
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
fn report(invoked: &Invoked, format: OutputFormat) -> color_eyre::Result<()> {
    if format == OutputFormat::Json {
        println!("{}", serde_json::to_string_pretty(invoked)?);
    }
    let mut unfinished = Vec::new();
    for outcome in &invoked.outcomes {
        match read_outcome(outcome) {
            Ok(_) if format == OutputFormat::Json => {}
            Ok(Some(Value::String(text))) => println!("{text}"),
            Ok(Some(Value::Object(result))) if result.get("convoy").is_some_and(Value::is_string) => {
                println!("{}", result["convoy"].as_str().unwrap_or_default());
            }
            Ok(Some(result)) => println!("{}", serde_json::to_string_pretty(result)?),
            Ok(None) => println!("{}: done", outcome.subject),
            Err(not_done) => unfinished.push(format!("{}: {not_done}", outcome.subject)),
        }
    }
    // Beside the results, which a script may read.
    invoked.renamed.iter().for_each(|renamed| eprintln!("note: {renamed}"));
    match unfinished.as_slice() {
        [] => Ok(()),
        _ => Err(color_eyre::eyre::eyre!(unfinished.join("\n"))),
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use flotilla_protocol::verbs::{Invoked, Outcome};

    use super::*;
    use crate::cli::args::SubCommand;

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

    // Behaviour: each value is sent as the type its parameter declares, and one that does not fit is
    // refused by name; text, and what the verb does not declare, goes as typed.
    #[test]
    fn verb_run_values_take_their_declared_types() {
        let declared = json!([
            {"name": "count", "type": "integer"},
            {"name": "weight", "type": "number"},
            {"name": "hold", "type": "bool"},
            {"name": "intent", "type": "json"},
            {"name": "row", "type": "string"},
        ]);
        let given = |name: &str, text: &str| {
            typed(Map::from_iter([(name.to_owned(), json!(text))]), &declared).map(|mut params| params[name].take())
        };
        for (name, text, value) in [
            ("count", "-7", json!(-7)),
            ("count", "18446744073709551615", json!(u64::MAX)),
            ("weight", "1", json!(1.0)),
            ("hold", "true", json!(true)),
            ("intent", r#"{"a": [1]}"#, json!({"a": [1]})),
            ("intent", "", Value::Null),
            ("row", "1", json!("1")),
            ("other", "1", json!("1")),
        ] {
            assert_eq!(given(name, text), Ok(value), "{name}={text}");
        }
        for (name, text) in [("count", "1.5"), ("weight", "abc"), ("weight", "inf"), ("hold", "yes"), ("intent", "{")] {
            let refused = given(name, text).expect_err(text);
            assert!(refused.starts_with(&format!("`--{name}`: `{text}` is not ")), "{refused}");
        }
    }

    // Behaviour: `message inbox` lists the rows of the `inbox` table that wait on the person, and
    // `message acknowledge` and `message answer` take the record name it lists for the row's address.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn message_inbox_is_the_inbox_tables_waiting_rows() {
        use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
        use flotilla_protocol::CommandAction;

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
        let listed = inbox_at(&DaemonEndpoint::Local(socket)).await.expect("the inbox").items;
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
        use flotilla_daemon_testkit::daemon::TestDaemon;
        use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};

        let daemon = TestDaemon::builder().agent("stall_rate = 1.0").start().await;
        let sockets = tempfile::Builder::new().prefix("cn-").tempdir_in("/tmp").expect("socket directory");
        let socket = sockets.path().join("d.sock");
        let _serving = daemon.serve_socket(&socket);
        let abandon = async |name: &str| {
            let mut cli = Cli::try_parse_from(["flotilla", "convoy", "abandon", name, "--reason", "done"]).expect("parses");
            let Some(SubCommand::Domain(command)) = cli.command.take() else { panic!("a convoy command") };
            let ask = ask_of(&command, false)?.expect("a verb")?;
            let call = ask.from(&Seat::default())?;
            invoke_at(&DaemonEndpoint::Local(socket.clone()), call.verb, &call.invocation()).await.map(|invoked| ask.value(invoked))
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

    /// The call `line` makes, in the seat of convoy `own#1` of project `p` when a crew types it.
    fn called(line: &[&str], crew: bool) -> Option<(&'static str, String, Value)> {
        let mut cli = Cli::try_parse_from([&["flotilla"], line].concat()).unwrap_or_else(|error| panic!("{line:?}: {error}"));
        let Some(SubCommand::Domain(command)) = cli.command.take() else { panic!("{line:?} is no domain command") };
        let seat = Seat { convoy: "own#1".into(), project: Some("p".into()) };
        let ask = ask_of(&command, crew).unwrap_or_else(|error| panic!("{line:?}: {error}"))?;
        let call = ask.and_then(|ask| ask.from(&seat)).unwrap_or_else(|error| panic!("{line:?}: {error}"));
        Some((call.verb, call.subject, Value::Object(call.params)))
    }

    // Behaviour: a command is the verb it names, with its own arguments as the parameters, on the
    // convoy it names. An operator's verbs are the convoy's endings, prompts, settled promises and resolved stalls, and the
    // message receipts; `--reopen`, `--withdraw` and any other command keep the command route.
    #[test]
    fn commands_are_verbs_with_their_own_arguments() {
        for (line, verb, subject, params) in [
            (&["convoy", "abandon", "fix@p", "--reason", "done"][..], "convoy.abandon", "project:p/convoy:fix", json!({"reason": "done"})),
            (&["convoy", "end", "grill@fleet"], "convoy.end", "project:fleet/convoy:grill", json!({})),
            (&["convoy", "end", "grill", "--reason", "talked out"], "convoy.end", "convoy:grill", json!({"reason": "talked out"})),
            (
                &["convoy", "resume", "convoy-0123", "--prompt", "go", "--role", "coder"],
                "convoy.resume",
                "convoy:convoy-0123",
                json!({"prompt": "go", "role": "coder"}),
            ),
        ] {
            for crew in [false, true] {
                assert_eq!(called(line, crew), Some((verb, subject.into(), params.clone())), "{line:?} crew {crew}");
            }
        }
        let settle = ["convoy", "fix", "promise", "report", "retract", "--reason", "moot"];
        let settled = json!({"promise": "report", "outcome": "retract", "reason": "moot"});
        assert_eq!(called(&settle, false), Some(("convoy.settle_promise", "convoy:fix".into(), settled)));
        let answer = ["message", "answer", "fleet:lab/role:operator/message:m", "yes"];
        assert_eq!(called(&answer, false), Some(("message.answer", "fleet:lab/role:operator/message:m".into(), json!({"text": "yes"}))));
        for line in [
            &["convoy", "resume", "fix", "--prompt", "go", "--reopen"][..],
            &["convoy", "resume", "fix", "--withdraw"],
            &["convoy", "link", "fix", "p#1"],
            &["crew", "complete", "--force"],
        ] {
            assert_eq!((called(line, false), called(line, true)), (None, None), "{line:?}");
        }
        for line in [&["convoy", "rename", "fix", "t"][..], &["convoy", "start", "--project", "p"], &["crew", "list"]] {
            assert_eq!(called(line, false), None, "{line:?} is an operator's command");
        }
        assert!(operator_calls_verbs(true, None, false));
        assert!(!operator_calls_verbs(true, Some("governor"), false));
        assert!(!operator_calls_verbs(true, None, true));
        assert!(!operator_calls_verbs(false, None, false));
    }

    // Behaviour (#4967): a crew's commands are verbs on its own convoy and project where they name
    // none, and its failure of another crew's member is a supervisor's ruling.
    #[test]
    fn a_crews_commands_are_verbs_on_its_own_seat() {
        let own = "convoy:own%231";
        for (line, verb, subject, params) in [
            (&["crew", "list"][..], "convoy.crew", own, json!({})),
            (&["crew", "capabilities", "--convoy", "c", "--role", "coder"], "convoy.capabilities", "convoy:c", json!({"role": "coder"})),
            (&["crew", "stalls", "--full"], "project.stalls", "project:p", json!({"full": true})),
            (
                &["crew", "stall", "--reason", "scope", "--propose", "reduce-scope", "--message", "big"],
                "convoy.stall",
                own,
                json!({"reason": "scope", "propose": "reduce-scope", "message": "big"}),
            ),
            (
                &["crew", "submit", "--kind", "pr", "--reference", "u", "--metadata", r#"{"a":"1","b":"2"}"#],
                "convoy.submit",
                own,
                json!({"kind": "pr", "reference": "u", "metadata": "a=1,b=2"}),
            ),
            (
                &["crew", "@reviewer", "handoff", "--message", "look"],
                "convoy.handoff",
                own,
                json!({"target": "reviewer", "message": "look"}),
            ),
            (
                &["crew", "--convoy", "c", "--vessel", "work", "--role", "coder", "supervise", "resume", "--message", "go"],
                "convoy.resolve_stall",
                "convoy:c",
                json!({"vessel": "work", "role": "coder", "operation": "resume", "message": "go"}),
            ),
            (
                &["crew", "fail", "--message", "no", "--convoy", "c", "--vessel-ref", "c-work", "--role", "coder"],
                "convoy.resolve_stall",
                "convoy:c",
                json!({"vessel_ref": "c-work", "role": "coder", "operation": "fail", "message": "no"}),
            ),
            (&["message", "contacts", "--title", "t"], "convoy.contacts", own, json!({"title": "t"})),
            (&["convoy", "rename", "own#1", "t"], "convoy.rename", own, json!({"title": "t"})),
            (&["convoy", "explain", "c"], "convoy.explain", "convoy:c", json!({})),
            (&["convoy", "list"], "project.convoys", "project:p", json!({})),
            (&["project", "explain", "q"], "project.explain", "project:q", json!({})),
        ] {
            assert_eq!(called(line, true), Some((verb, subject.into(), params)), "{line:?}");
        }
        for (verb, line) in [
            ("convoy.start", &["convoy", "start", "--project", "q", "--name", "n", "--instruction", "do"][..]),
            ("convoy.preview", &["convoy", "preview", "--project", "q", "--name", "n", "--instruction", "do"]),
        ] {
            let (called, subject, params) = called(line, true).expect("a verb");
            assert_eq!(
                (called, subject.as_str(), &params["brief"], &params["intent"]["name"]),
                (verb, "project:q", &json!("do"), &json!("n"))
            );
            assert!(params["intent"].get("project_ref").is_none(), "the subject names the project");
        }
        let (created, _, params) = called(&["convoy", "n", "create", "--template", "w", "--project", "q"], true).expect("a verb");
        assert_eq!((created, &params["intent"]["workflow_ref"]), ("convoy.start", &json!("w")));
    }

    // Behaviour (#4760): a done resume prints what became of the prompt, delivered or queued, as
    // its command did before it was a verb.
    #[test]
    fn a_resume_prints_whether_its_prompt_was_delivered_or_queued() {
        for (value, printed) in [
            (CommandValue::ConvoyBriefDelivered { displaced: None }, "brief delivered now"),
            (CommandValue::ConvoyBriefQueued { displaced: None, waiting: None }, "brief queued for turn end"),
        ] {
            let outcome = Outcome::done("convoy:fix".into(), Some(serde_json::to_value(&value).unwrap()));
            let answered =
                Ask::resume("fix", "go", None, None).value(Invoked { invocation: "i".into(), outcomes: vec![outcome], renamed: vec![] });
            assert_eq!(crate::cli::format_command_result(&answered), printed);
        }
    }
}
