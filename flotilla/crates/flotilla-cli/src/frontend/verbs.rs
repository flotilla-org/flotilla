//! Convoy commands an operator types that are native verbs: `convoy abandon`, `convoy end` and
//! `convoy resume --prompt` invoke `convoy.abandon`, `convoy.end` and `convoy.resume` through
//! `POST /verbs/{name}` on this host's daemon, with a fresh invocation id. A crew, and a daemon on another host, keep the
//! command route, where a crew's supervision scope applies and which a remote daemon serves.
use flotilla_protocol::{
    verbs::{Invocation, Invoked, Outcome, Status},
    CommandAction, CommandValue,
};
use serde_json::{json, Map, Value};

#[cfg(unix)]
use crate::cli::args::Cli;

/// Invokes `verb` with `invocation` through `POST /verbs/{verb}` on this host's daemon, starting
/// the daemon first when it is not running, as the command route would.
#[cfg(unix)]
pub async fn invoke(cli: &Cli, verb: &str, invocation: &Invocation) -> Result<Invoked, String> {
    super::connection::connect_daemon(cli).await.map_err(|error| error.to_string())?;
    let socket = cli.client_paths()?.socket_path;
    let body = serde_json::to_value(invocation).map_err(|error| format!("{verb} invocation: {error}"))?;
    let answer = super::daemon_http::post_json(&socket, &format!("/verbs/{verb}"), &body, verb).await?;
    serde_json::from_value(answer).map_err(|error| format!("{verb} answer: {error}"))
}

/// The verb `action` is, its subject's address and its parameters; none for any other action.
pub fn verb_for(action: &CommandAction) -> Option<(&'static str, String, Map<String, Value>)> {
    let (verb, name, params) = match action {
        CommandAction::ConvoyAbandon { namespace: None, name, reason } => ("convoy.abandon", name, json!({ "reason": reason })),
        CommandAction::ConvoyEnd { namespace: None, name, reason } => ("convoy.end", name, json!({ "reason": reason })),
        CommandAction::ConvoyResume { namespace: None, name, prompt, vessel, role, reopen: false, invocation: None } => {
            ("convoy.resume", name, json!({ "prompt": prompt, "vessel": vessel, "role": role }))
        }
        _ => return None,
    };
    let Value::Object(params) = params else { unreachable!("parameters are an object") };
    Some((verb, convoy_address(name), params))
}

/// A convoy as the CLI names it, `<role>@<project>` or a record name, as its address.
fn convoy_address(name: &str) -> String {
    match name.split_once('@') {
        Some((role, project)) if !project.is_empty() => format!("project:{project}/convoy:{role}"),
        Some((role, _)) => format!("convoy:{role}"),
        None => format!("convoy:{name}"),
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

    // Behaviour: `convoy abandon`, `convoy end` (#4958) and `convoy resume --prompt` are the convoy
    // verbs on the convoy the CLI names; `--reopen`, `--withdraw` and any other command keep the
    // command route.
    #[test]
    fn convoy_abandon_end_and_resume_are_verbs() {
        let abandon = CommandAction::ConvoyAbandon { namespace: None, name: "fix@flotilla".into(), reason: "done".into() };
        let (verb, subject, params) = verb_for(&abandon).expect("a verb");
        assert_eq!(
            (verb, subject.as_str(), Value::Object(params)),
            ("convoy.abandon", "project:flotilla/convoy:fix", json!({"reason": "done"}))
        );
        for reason in [Some("talked out"), None] {
            let end = CommandAction::ConvoyEnd { namespace: None, name: "grill@fleet".into(), reason: reason.map(str::to_owned) };
            let (verb, subject, params) = verb_for(&end).expect("a verb");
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
        let (verb, subject, params) = verb_for(&resume(false)).expect("a verb");
        assert_eq!(
            (verb, subject.as_str(), Value::Object(params)),
            ("convoy.resume", "convoy:convoy-0123", json!({"prompt": "go", "vessel": null, "role": "coder"}))
        );
        assert!(verb_for(&resume(true)).is_none());
        assert!(verb_for(&CommandAction::ConvoyWithdrawPendingBrief { namespace: None, name: "fix".into() }).is_none());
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
            (CommandValue::ConvoyBriefQueued { displaced: None }, "brief queued for turn end"),
        ] {
            let outcome = Outcome::done("convoy:fix".into(), Some(serde_json::to_value(&value).unwrap()));
            let answered = super::value(&resume, Invoked { invocation: "i".into(), outcomes: vec![outcome] });
            assert_eq!(crate::cli::format_command_result(&answered), printed);
        }
    }
}
