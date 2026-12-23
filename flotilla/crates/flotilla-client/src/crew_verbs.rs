//! A crew's commands as the verbs it calls (#4967). A crew acts on the daemon only through
//! `POST /verbs/{name}`, as itself: each command `flotilla crew …`, `flotilla convoy …`,
//! `flotilla project …`, `flotilla artifact …`, `flotilla session-log …` or
//! `flotilla message acknowledge|answer` (#5002) ran for it through the
//! crew allowlists is the verb here, on the subject the command named, and the verb's answer reads
//! back as the command's value. Over a forwarded environment socket the daemon cannot read the
//! calling process's environment, so the call states its crew identity in the claims header, as a
//! framed client's Hello did.
use std::collections::BTreeMap;

use flotilla_address::{Address, Kind};
use flotilla_protocol::{
    commands::CrewPromiseOperation,
    verbs::{Invocation, Invoked, Outcome, Status},
    CommandAction, CommandValue, CrewCommandContext, Response, CREW_CLAIMS_HEADER,
};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The calling crew's own seat: its convoy's record name (`FLOTILLA_CONVOY`) and, once read, its
/// convoy's project.
#[derive(Debug, Clone, Default)]
pub struct Seat {
    pub convoy: String,
    pub project: Option<String>,
}

/// One verb call: the verb, its one subject's address and its parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct CrewCall {
    pub verb: &'static str,
    pub subject: String,
    pub params: Map<String, Value>,
}

impl CrewCall {
    fn new(verb: &'static str, subject: String, params: Value) -> Self {
        let Value::Object(params) = params else { unreachable!("parameters are an object") };
        // An unset parameter is left out, as a client leaves out one it was not given.
        let params = params.into_iter().filter(|(_, value)| !value.is_null()).collect();
        Self { verb, subject, params }
    }

    /// This call with a fresh invocation id.
    pub fn invocation(&self) -> Invocation {
        Invocation { invocation: uuid::Uuid::new_v4().to_string(), subjects: vec![self.subject.clone()], params: self.params.clone() }
    }
}

/// Whether `action` names no project where its verb's subject is one, so the crew's own
/// project ([`Seat::project`]) is needed first.
pub fn needs_project(action: &CommandAction) -> bool {
    matches!(
        action,
        CommandAction::QueryDispatchBoard { project: None }
            | CommandAction::QueryDispatchQueue { project: None }
            | CommandAction::QueryFleetList { project: None, .. }
            | CommandAction::QueryCrewStalls { .. }
    )
}

/// The verb a crew calls for `action`, on the subject it names; the crew's own convoy where it
/// names none. None for a command no crew verb is.
pub fn crew_call(action: &CommandAction, seat: &Seat) -> Result<Option<CrewCall>, String> {
    let own = || convoy_address(&seat.convoy);
    let project = |named: Option<&String>| -> Result<String, String> {
        let name = named.or(seat.project.as_ref()).ok_or("the crew's project is not known; name it with --project")?;
        Address::project(name).map(|address| address.to_string()).map_err(|error| error.to_string())
    };
    let member = |context: &CrewCommandContext| -> Result<(String, Value), String> {
        let subject = context.convoy.as_deref().map_or_else(own, convoy_address)?;
        Ok((subject, json!({ "vessel_ref": context.vessel_ref, "role": context.role })))
    };
    let call = match action {
        CommandAction::CrewStall { reason, proposed_disposition, message, .. } => {
            CrewCall::new("convoy.stall", own()?, json!({ "reason": reason, "propose": proposed_disposition, "message": message }))
        }
        CommandAction::CrewPromise { operation, .. } => match operation {
            CrewPromiseOperation::Promise { id, kind } => CrewCall::new("convoy.promise", own()?, json!({ "promise": id, "kind": kind })),
            CrewPromiseOperation::Submit { promise, kind, reference, metadata } => CrewCall::new(
                "convoy.submit",
                own()?,
                json!({ "promise": promise, "kind": kind, "reference": reference, "metadata": pairs(metadata)? }),
            ),
            CrewPromiseOperation::Retract { id, reason } => {
                CrewCall::new("convoy.retract", own()?, json!({ "promise": id, "reason": reason }))
            }
        },
        CommandAction::CrewHandoff { target, message, carries, reassign, .. } => CrewCall::new(
            "convoy.handoff",
            own()?,
            json!({
                "target": target,
                "message": message,
                "carries": list(carries.iter().map(ToString::to_string)),
                "reassign": list(reassign.iter().cloned()),
            }),
        ),
        CommandAction::QueryCrewList { context } => {
            let (subject, params) = member(context)?;
            CrewCall::new("convoy.crew", subject, params)
        }
        CommandAction::QueryCrewCapabilities { context } => {
            let (subject, params) = member(context)?;
            CrewCall::new("convoy.capabilities", subject, params)
        }
        CommandAction::QueryMessageContacts { context, title } => {
            let (subject, mut params) = member(context)?;
            params["title"] = json!(title);
            CrewCall::new("convoy.contacts", subject, params)
        }
        CommandAction::QueryExplainConvoy { name, .. } => CrewCall::new("convoy.explain", convoy_address(name)?, json!({})),
        CommandAction::ConvoyRename { name, title, .. } => CrewCall::new("convoy.rename", convoy_address(name)?, json!({ "title": title })),
        CommandAction::ConvoyAbandon { name, reason, .. } => {
            CrewCall::new("convoy.abandon", convoy_address(name)?, json!({ "reason": reason }))
        }
        CommandAction::ConvoyEnd { name, reason, .. } => CrewCall::new("convoy.end", convoy_address(name)?, json!({ "reason": reason })),
        CommandAction::ConvoyResume { name, prompt, vessel, role, reopen: false, .. } => {
            CrewCall::new("convoy.resume", convoy_address(name)?, json!({ "prompt": prompt, "vessel": vessel, "role": role }))
        }
        CommandAction::CrewSupervise { convoy, vessel, role, operation, message, .. } => CrewCall::new(
            "convoy.supervise",
            convoy_address(convoy)?,
            json!({ "vessel": vessel, "role": role, "operation": operation, "message": message }),
        ),
        // A supervisor fails a stalled member's work by its ruling, never an operator's override.
        CommandAction::CrewFail { context, message, .. } => {
            let convoy = context.convoy.as_deref().ok_or("crew fail from a crew names the stalled member's --convoy")?;
            CrewCall::new(
                "convoy.supervise",
                convoy_address(convoy)?,
                json!({ "vessel_ref": context.vessel_ref, "role": context.role, "operation": "fail", "message": message }),
            )
        }
        CommandAction::ConvoyStart { intent } | CommandAction::ConvoyPreview { intent } => {
            let mut whole = serde_json::to_value(intent).map_err(|error| error.to_string())?;
            if let Value::Object(fields) = &mut whole {
                fields.remove("project_ref");
            }
            let verb = if matches!(action, CommandAction::ConvoyStart { .. }) { "convoy.start" } else { "convoy.preview" };
            CrewCall::new(
                verb,
                project(Some(&intent.project_ref))?,
                json!({ "brief": intent.instruction.clone().unwrap_or_default(), "intent": whole }),
            )
        }
        CommandAction::QuerySessionLogs { convoy } => {
            CrewCall::new("convoy.session_logs", convoy.as_deref().map_or_else(own, convoy_address)?, json!({}))
        }
        CommandAction::QuerySessionLog { harness, thread, from, convoy } => CrewCall::new(
            "convoy.session_log",
            convoy.as_deref().map_or_else(own, convoy_address)?,
            json!({ "harness": harness, "thread": thread, "from": from }),
        ),
        CommandAction::QueryExplainProject { name } => CrewCall::new("project.explain", project(Some(name))?, json!({})),
        CommandAction::QueryDispatchBoard { project: named } => {
            CrewCall::new("project.dispatch_board", project(named.as_ref())?, json!({}))
        }
        CommandAction::QueryDispatchQueue { project: named } => {
            CrewCall::new("project.dispatch_queue", project(named.as_ref())?, json!({}))
        }
        CommandAction::QueryFleetList { project: named, convoy, crew_id: None } => {
            CrewCall::new("project.fleet", project(named.as_ref())?, json!({ "convoy": convoy }))
        }
        CommandAction::QueryCrewStalls { full } => CrewCall::new("project.stalls", project(None)?, json!({ "full": full })),
        // A crew takes a message as itself (#5002), named by its address.
        CommandAction::PersonAcknowledge { message, .. } => CrewCall::new("message.acknowledge", message_address(message)?, json!({})),
        CommandAction::PersonAnswer { message, body, .. } => {
            CrewCall::new("message.answer", message_address(message)?, json!({ "text": body }))
        }
        _ => return Ok(None),
    };
    Ok(Some(call))
}

/// `artifact put` as the crew's verb on its own convoy; the file is read where the crew runs.
pub fn artifact_put(
    seat: &Seat,
    kind: &str,
    about: &str,
    summary: &BTreeMap<String, Value>,
    media_type: &str,
    path: &std::path::Path,
) -> Result<CrewCall, String> {
    let summary = summary
        .iter()
        .map(|(key, value)| match value {
            Value::String(text) => format!("{key}={text}"),
            other => format!("{key}={other}"),
        })
        .collect::<Vec<_>>();
    Ok(CrewCall::new(
        "artifact.put",
        convoy_address(&seat.convoy)?,
        json!({
            "kind": kind,
            "about": (!about.is_empty()).then_some(about),
            "summary": list(summary),
            "media_type": media_type,
            "path": path.to_string_lossy(),
        }),
    ))
}

/// `artifact list` as the crew's verb on its own convoy.
pub fn artifact_list(seat: &Seat, kind: Option<&str>, about: Option<&str>) -> Result<CrewCall, String> {
    Ok(CrewCall::new("convoy.artifacts", convoy_address(&seat.convoy)?, json!({ "kind": kind, "about": about })))
}

/// `artifact list` over the crew's project, of one of its convoys when named (`project` is the
/// crew's own, [`Seat::project`] when `None`).
pub fn project_artifacts(
    seat: &Seat,
    project: Option<&str>,
    convoy: Option<&str>,
    kind: Option<&str>,
    about: Option<&str>,
) -> Result<CrewCall, String> {
    Ok(CrewCall::new("project.artifacts", project_address(seat, project)?, json!({ "convoy": convoy, "kind": kind, "about": about })))
}

/// `artifact get` of an artifact of the crew's project, written to `path` where the crew runs.
pub fn artifact_get(seat: &Seat, reference: &str, path: &std::path::Path) -> Result<CrewCall, String> {
    Ok(CrewCall::new("project.artifact", project_address(seat, None)?, json!({ "reference": reference, "path": path.to_string_lossy() })))
}

fn project_address(seat: &Seat, named: Option<&str>) -> Result<String, String> {
    let name = named.or(seat.project.as_deref()).ok_or("the crew's project is not known; name it with --project")?;
    Address::project(name).map(|address| address.to_string()).map_err(|error| error.to_string())
}

/// The response a verb answering with one (an artifact's) answered.
pub fn response(invoked: Invoked) -> Result<Response, String> {
    let result = done(invoked)?.ok_or("the daemon answered with no response")?;
    serde_json::from_value(result).map_err(|error| format!("the daemon's answer is not a response: {error}"))
}

/// The one outcome as `action`'s value: `done` as what was done, anything else as an error
/// naming why.
pub fn value_of(action: &CommandAction, invoked: Invoked) -> CommandValue {
    let result = match done(invoked) {
        Ok(result) => result,
        Err(message) => return CommandValue::Error { message },
    };
    match action {
        CommandAction::ConvoyAbandon { name, .. } => CommandValue::ConvoyAbandoned { name: name.clone() },
        CommandAction::ConvoyStart { .. } => {
            let result = result.unwrap_or_default();
            let Some(name) = result["name"].as_str() else {
                return CommandValue::Error { message: "the start's answer names no convoy".into() };
            };
            CommandValue::ConvoyStarted {
                name: name.to_owned(),
                warnings: serde_json::from_value(result["warnings"].clone()).unwrap_or_default(),
                naming: serde_json::from_value(result["naming"].clone()).ok().flatten(),
            }
        }
        CommandAction::ConvoyPreview { .. } => CommandValue::ConvoyPreviewed { preview: result.unwrap_or_default() },
        // `convoy.explain` answers the explanation itself, as the tables' verb does.
        CommandAction::QueryExplainConvoy { .. } => match result.map(serde_json::from_value) {
            Some(Ok(explanation)) => CommandValue::ConvoyExplanation(Box::new(explanation)),
            Some(Err(error)) => CommandValue::Error { message: format!("the explanation: {error}") },
            None => CommandValue::Error { message: "the explanation is empty".into() },
        },
        _ => result.and_then(|result| serde_json::from_value(result).ok()).unwrap_or(CommandValue::Ok),
    }
}

/// The result of the one outcome, when it is done; else why not.
fn done(invoked: Invoked) -> Result<Option<Value>, String> {
    let Some(Outcome { status, condition, reason, error, result, .. }) = invoked.outcomes.into_iter().next() else {
        return Err("the daemon answered with no outcome".into());
    };
    match status {
        Status::Done => Ok(result),
        Status::NotApplicable => Err(format!("not applicable: `{}` does not hold", condition.unwrap_or_default())),
        Status::Refused => Err(reason.unwrap_or_else(|| "refused".into())),
        Status::Failed => Err(error.unwrap_or_else(|| "failed".into())),
    }
}

/// A message as a crew names it: its address under the inbox that received it.
fn message_address(message: &str) -> Result<String, String> {
    match message.parse::<Address>() {
        Ok(address) if address.kind() == Kind::Message => Ok(address.to_string()),
        _ => Err(format!("message `{message}`: a crew names a message by its address, `<inbox>/message:<id>`")),
    }
}

/// A convoy as a crew names it, `<role>@<project>` or a record name, as its address.
pub fn convoy_address(name: &str) -> Result<String, String> {
    let address = match name.split_once('@') {
        Some((role, project)) if !project.is_empty() => Address::project(project).and_then(|project| project.child(Kind::Convoy, role)),
        Some((role, _)) => Address::root(Kind::Convoy, role),
        None => Address::root(Kind::Convoy, name),
    };
    address.map(|address| address.to_string()).map_err(|error| format!("convoy `{name}`: {error}"))
}

/// A comma-separated list parameter; none when empty.
fn list(entries: impl IntoIterator<Item = String>) -> Value {
    let entries = entries.into_iter().collect::<Vec<_>>();
    if entries.is_empty() {
        Value::Null
    } else {
        Value::String(entries.join(","))
    }
}

/// `key=value` pairs, comma-separated; a key or value holding a comma or `=` cannot be said so.
fn pairs(metadata: &BTreeMap<String, String>) -> Result<Value, String> {
    if let Some((key, value)) = metadata.iter().find(|(key, value)| key.contains([',', '=']) || value.contains(',')) {
        return Err(format!("metadata `{key}={value}` holds a comma or `=`, which a verb parameter cannot carry"));
    }
    Ok(list(metadata.iter().map(|(key, value)| format!("{key}={value}"))))
}

/// Posts `invocation` of `verb` to the daemon over `stream`, a connection to its socket, stating
/// `claims` (the crew's identity variables), and reads its answer. A refusal is an error naming
/// the verb, its status and the daemon's message.
pub async fn post<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    verb: &str,
    invocation: &Invocation,
    claims: &BTreeMap<String, String>,
) -> Result<Invoked, String> {
    let body = serde_json::to_vec(invocation).map_err(|error| format!("{verb} invocation: {error}"))?;
    let answer = request(stream, "POST", &format!("/verbs/{verb}"), Some(body), claims, verb).await?;
    serde_json::from_value(answer).map_err(|error| format!("{verb} answer: {error}"))
}

/// The verbs the daemon over `stream` serves to the caller `claims` name: `GET /verbs`.
pub async fn verbs<S: AsyncRead + AsyncWrite + Unpin>(stream: S, claims: &BTreeMap<String, String>) -> Result<Value, String> {
    request(stream, "GET", "/verbs", None, claims, "verb list").await
}

/// The JSON values the daemon over `stream` answers `GET path` with, to the caller `claims` name:
/// a document is one, a table's row messages one each. A refusal names `what` was asked for.
pub async fn read<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    path: &str,
    claims: &BTreeMap<String, String>,
    what: &str,
) -> Result<Vec<Value>, String> {
    let body = exchange(stream, "GET", path, None, claims, what).await?;
    serde_json::Deserializer::from_slice(&body).into_iter().collect::<Result<_, _>>().map_err(|error| format!("{what} answer: {error}"))
}

/// [`exchange`], its answer one JSON value.
async fn request<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    method: &str,
    path: &str,
    body: Option<Vec<u8>>,
    claims: &BTreeMap<String, String>,
    what: &str,
) -> Result<Value, String> {
    let body = exchange(stream, method, path, body, claims, what).await?;
    serde_json::from_slice(&body).map_err(|error| format!("{what} answer: {error}"))
}

/// Sends `method path` with `body` over `stream`, stating `claims`, and reads its answer's body.
/// A refusal is an error naming `what` was asked for, its status and the daemon's message.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    method: &str,
    path: &str,
    body: Option<Vec<u8>>,
    claims: &BTreeMap<String, String>,
    what: &str,
) -> Result<Vec<u8>, String> {
    let claims = serde_json::to_string(claims).map_err(|error| format!("crew claims: {error}"))?;
    let body = body.unwrap_or_default();
    let content_type = if body.is_empty() { "" } else { "Content-Type: application/json\r\n" };
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/json\r\n{content_type}\
         {CREW_CLAIMS_HEADER}: {claims}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut response = Vec::new();
    let exchange = async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(&body).await?;
        stream.flush().await?;
        stream.read_to_end(&mut response).await
    };
    exchange.await.map_err(|error| format!("{what}: {error}"))?;
    let (status, body) = http_response(&response).ok_or_else(|| format!("{what}: the daemon's answer is not HTTP"))?;
    if !(200..300).contains(&status) {
        // The router's refusal is `{code, message}`; its code says what kind, as `unauthorized`.
        let refusal = serde_json::from_slice::<Value>(&body).ok();
        let code = refusal.as_ref().and_then(|body| body["code"].as_str()).map_or_else(String::new, |code| format!(" {code}"));
        let message = refusal
            .as_ref()
            .and_then(|body| body["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(&body).trim().to_owned());
        return Err(format!("daemon refused {what} ({status}{code}): {message}"));
    }
    Ok(body)
}

/// The status and body of an HTTP/1.1 response read whole, its body de-chunked when chunked.
fn http_response(response: &[u8]) -> Option<(u16, Vec<u8>)> {
    let split = response.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&response[..split]).ok()?;
    let body = &response[split + 4..];
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    let chunked = head.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding") && value.trim().eq_ignore_ascii_case("chunked")
        })
    });
    if !chunked {
        return Some((status, body.to_vec()));
    }
    let mut whole = Vec::new();
    let mut rest = body;
    loop {
        let line = rest.windows(2).position(|window| window == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&rest[..line]).ok()?.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line + 2..];
        if size == 0 {
            return Some((status, whole));
        }
        whole.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seat() -> Seat {
        Seat { convoy: "convoy-abc#1".into(), project: Some("flotilla".into()) }
    }

    // Behaviour: each command a crew ran through its allowlists is a verb on the subject it
    // names, the crew's own convoy where it names none; its unset parameters are left out.
    #[test]
    fn crew_commands_are_verbs_on_their_subjects() {
        let own = convoy_address("convoy-abc#1").unwrap();
        assert_eq!(own, "convoy:convoy-abc%231");
        let context = CrewCommandContext::default();
        let stall = CommandAction::CrewStall {
            context: context.clone(),
            reason: flotilla_protocol::StallReason::Decision,
            proposed_disposition: None,
            message: "which?".into(),
        };
        assert_eq!(
            crew_call(&stall, &seat()).unwrap(),
            Some(CrewCall::new("convoy.stall", own.clone(), json!({"reason": "decision", "message": "which?"})))
        );
        let submit = CommandAction::CrewPromise {
            context: context.clone(),
            operation: CrewPromiseOperation::Submit {
                promise: None,
                kind: "pr".into(),
                reference: "https://example/pr/1".into(),
                metadata: BTreeMap::from([("a".into(), "1".into()), ("b".into(), "2".into())]),
            },
        };
        let call = crew_call(&submit, &seat()).unwrap().unwrap();
        assert_eq!((call.verb, call.params["metadata"].clone()), ("convoy.submit", json!("a=1,b=2")));
        let abandon = CommandAction::ConvoyAbandon { namespace: None, name: "fix@other".into(), reason: "done".into() };
        assert_eq!(crew_call(&abandon, &seat()).unwrap().unwrap().subject, "project:other/convoy:fix");
        let end = CommandAction::ConvoyEnd { namespace: None, name: "convoy-abc#1".into(), reason: None };
        assert_eq!(crew_call(&end, &seat()).unwrap(), Some(CrewCall::new("convoy.end", own.clone(), json!({}))));
        let stalls = CommandAction::QueryCrewStalls { full: true };
        assert!(needs_project(&stalls));
        assert_eq!(crew_call(&stalls, &seat()).unwrap().unwrap().subject, "project:flotilla");
        assert!(crew_call(&stalls, &Seat { project: None, ..seat() }).is_err());
        let fail = CommandAction::CrewFail {
            context: CrewCommandContext {
                convoy: Some("target".into()),
                vessel_ref: Some("target-work".into()),
                role: Some("coder".into()),
                ..Default::default()
            },
            message: "no".into(),
            force: false,
        };
        let call = crew_call(&fail, &seat()).unwrap().unwrap();
        assert_eq!(
            (call.verb, call.params["operation"].clone(), call.subject.as_str()),
            ("convoy.supervise", json!("fail"), "convoy:target")
        );
        assert!(crew_call(&CommandAction::Refresh { repo: None }, &seat()).unwrap().is_none());
        // A crew takes a message by its address (#5002); a bare record name is not one.
        let message = "project:flotilla/convoy:convoy-abc%231/role:coder/message:message-1";
        let answer = CommandAction::PersonAnswer { namespace: None, message: message.into(), body: "done".into() };
        assert_eq!(crew_call(&answer, &seat()).unwrap(), Some(CrewCall::new("message.answer", message.into(), json!({"text": "done"}))));
        let acknowledge = CommandAction::PersonAcknowledge { namespace: None, message: "message-1".into() };
        assert!(crew_call(&acknowledge, &seat()).unwrap_err().contains("by its address"));
    }

    // Behaviour: an answer reads whole, its body de-chunked when the daemon chunks it.
    #[test]
    fn an_http_answer_reads_plain_or_chunked() {
        assert_eq!(http_response(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}"), Some((200, b"{}".to_vec())));
        let chunked = b"HTTP/1.1 403 Forbidden\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(http_response(chunked), Some((403, b"abcde".to_vec())));
        assert_eq!(http_response(b"garbage"), None);
    }
}
