//! A crew's commands as the verbs it calls (#4967). A crew acts on the daemon only through
//! `POST /verbs/{name}`, as itself: each command `flotilla crew …`, `flotilla convoy …`,
//! `flotilla project …`, `flotilla artifact …`, `flotilla session-log …` or
//! `flotilla message acknowledge|answer` (#5002) ran for it through the
//! crew allowlists is an [`Ask`] here, built from the command's own arguments, and the verb's
//! answer reads back as the value the command prints. An operator's `flotilla` asks the same way. Over a forwarded environment socket the daemon cannot read the
//! calling process's environment, so the call states its crew identity in the claims header, as a
//! framed client's Hello did.
use std::collections::BTreeMap;

use flotilla_address::{Address, Kind, Reference};
use flotilla_protocol::{
    commands::CrewPromiseOperation,
    verbs::{read_outcome, unanswered, Invocation, Invoked, Status, PROMISE_VERDICT, RULING, SUPERVISE},
    versions::{self, Interface, HEADER},
    CommandValue, ConvoyStartIntent, CrewCommandContext, CrewSupervisionAction, Response, SessionCall, SessionOpen, SessionOpened,
    StallProposedDisposition, StallReason, CREW_CLAIMS_HEADER, SESSION_HEADER, SESSION_STREAM_PATH,
};
use rigging_old_names::Was;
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
        Self { verb, subject, params: given(params) }
    }

    /// This call with a fresh invocation id.
    pub fn invocation(&self) -> Invocation {
        Invocation { invocation: uuid::Uuid::new_v4().to_string(), subjects: vec![self.subject.clone()], params: self.params.clone() }
    }
}

/// `params` without those left unset, as a client leaves out one it was not given.
fn given(params: Value) -> Map<String, Value> {
    let Value::Object(params) = params else { unreachable!("parameters are an object") };
    params.into_iter().filter(|(_, value)| !value.is_null()).collect()
}

/// What a command asks of the daemon: a verb, its subject as the caller names it, its parameters
/// and how its answer reads. One constructor per verb takes that verb's own arguments.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub verb: &'static str,
    subject: Subject,
    params: Map<String, Value>,
    answer: Answer,
    /// What the verb, and its parameters, were called before, by their names now.
    was: &'static [(&'static str, Was)],
}

/// The subject of an [`Ask`]; the caller's own where it names none.
#[derive(Debug, Clone, PartialEq)]
enum Subject {
    Convoy(Option<String>),
    Project(Option<String>),
    Message(String),
}

/// How a done verb's result reads as the value its command prints.
#[derive(Debug, Clone, PartialEq)]
enum Answer {
    /// The value itself; `Ok` when it answers nothing.
    Value,
    Abandoned(String),
    Started,
    Previewed,
    /// `convoy.explain` answers the explanation itself, as the tables' verb does.
    Explained,
}

impl Ask {
    fn new(verb: &'static str, subject: Subject, params: Value) -> Self {
        Self { verb, subject, params: given(params), answer: Answer::Value, was: &[] }
    }

    fn answering(self, answer: Answer) -> Self {
        Self { answer, ..self }
    }

    fn resolving(convoy: &str, params: Value) -> Self {
        Self { was: &[("convoy.resolve_stall", SUPERVISE)], ..Self::convoy("convoy.resolve_stall", convoy, params) }
    }

    /// Whether a daemon older than this client may know this ask by other names.
    pub fn renamed(&self) -> bool {
        !self.was.is_empty()
    }

    /// This ask by the names a daemon that speaks `version` of `interface` knows.
    pub fn spoken_to(mut self, interface: Interface, version: u32) -> Self {
        for (now, was) in self.was.iter().filter(|(_, was)| was.needed_by(interface.name(), version)) {
            if self.verb == *now {
                self.verb = was.name;
            } else if let Some(value) = self.params.remove(*now) {
                self.params.insert(was.name.to_owned(), value);
            }
        }
        self
    }

    fn own(verb: &'static str, params: Value) -> Self {
        Self::new(verb, Subject::Convoy(None), params)
    }

    fn convoy(verb: &'static str, convoy: impl Into<String>, params: Value) -> Self {
        Self::new(verb, Subject::Convoy(Some(convoy.into())), params)
    }

    fn project(verb: &'static str, project: Option<String>, params: Value) -> Self {
        Self::new(verb, Subject::Project(project), params)
    }

    pub fn stall(reason: StallReason, propose: Option<StallProposedDisposition>, message: &str) -> Self {
        Self::own("convoy.stall", json!({ "reason": reason, "propose": propose, "message": message }))
    }

    pub fn promise(operation: &CrewPromiseOperation) -> Result<Self, String> {
        Ok(match operation {
            CrewPromiseOperation::Promise { id, kind } => Self::own("convoy.promise", json!({ "promise": id, "kind": kind })),
            CrewPromiseOperation::Submit { promise, kind, reference, metadata } => Self::own(
                "convoy.submit",
                json!({ "promise": promise, "kind": kind, "reference": reference, "metadata": pairs(metadata)? }),
            ),
            CrewPromiseOperation::Retract { id, reason } => Self::own("convoy.retract", json!({ "promise": id, "reason": reason })),
        })
    }

    pub fn handoff(target: &str, message: &str, carries: &[Reference], reassign: &[String]) -> Self {
        let carries = list(carries.iter().map(ToString::to_string));
        let reassign = list(reassign.iter().cloned());
        Self::own("convoy.handoff", json!({ "target": target, "message": message, "carries": carries, "reassign": reassign }))
    }

    /// A read about the crew member `context` names, the caller's own where it names none.
    fn member(verb: &'static str, context: &CrewCommandContext, title: Option<&str>) -> Self {
        let params = json!({ "vessel_ref": context.vessel_ref, "role": context.role, "title": title });
        Self::new(verb, Subject::Convoy(context.convoy.clone()), params)
    }

    pub fn crew(context: &CrewCommandContext) -> Self {
        Self::member("convoy.crew", context, None)
    }

    pub fn capabilities(context: &CrewCommandContext) -> Self {
        Self::member("convoy.capabilities", context, None)
    }

    pub fn contacts(context: &CrewCommandContext, title: Option<&str>) -> Self {
        Self::member("convoy.contacts", context, title)
    }

    pub fn explain(convoy: &str) -> Self {
        Self::convoy("convoy.explain", convoy, json!({})).answering(Answer::Explained)
    }

    pub fn rename(convoy: &str, title: &str) -> Self {
        Self::convoy("convoy.rename", convoy, json!({ "title": title }))
    }

    pub fn abandon(convoy: &str, reason: &str) -> Self {
        Self::convoy("convoy.abandon", convoy, json!({ "reason": reason })).answering(Answer::Abandoned(convoy.to_owned()))
    }

    pub fn end(convoy: &str, reason: Option<&str>) -> Self {
        Self::convoy("convoy.end", convoy, json!({ "reason": reason }))
    }

    pub fn resume(convoy: &str, prompt: &str, vessel: Option<&str>, role: Option<&str>) -> Self {
        Self::convoy("convoy.resume", convoy, json!({ "prompt": prompt, "vessel": vessel, "role": role }))
    }

    pub fn resolve_stall(convoy: &str, vessel: &str, role: &str, operation: CrewSupervisionAction, message: &str) -> Self {
        let params = json!({ "vessel": vessel, "role": role, "operation": operation, "message": message });
        Self::resolving(convoy, params)
    }

    /// Fails a stalled member's work by its supervisor's ruling, never an operator's override.
    pub fn fail(context: &CrewCommandContext, message: &str) -> Result<Self, String> {
        let convoy = context.convoy.as_deref().ok_or("crew fail from a crew names the stalled member's --convoy")?;
        let params = json!({
            "vessel_ref": context.vessel_ref, "role": context.role, "operation": CrewSupervisionAction::Fail, "message": message,
        });
        Ok(Self::resolving(convoy, params))
    }

    pub fn settle_promise(convoy: &str, promise: &str, keep: bool, reason: &str) -> Self {
        let outcome = if keep { "keep" } else { "retract" };
        let params = json!({ "promise": promise, "outcome": outcome, "reason": reason });
        let was = &[("convoy.settle_promise", PROMISE_VERDICT), ("outcome", RULING)];
        Self { was, ..Self::convoy("convoy.settle_promise", convoy, params) }
    }

    pub fn start(intent: &ConvoyStartIntent) -> Result<Self, String> {
        Ok(Self::admission("convoy.start", intent)?.answering(Answer::Started))
    }

    pub fn preview(intent: &ConvoyStartIntent) -> Result<Self, String> {
        Ok(Self::admission("convoy.preview", intent)?.answering(Answer::Previewed))
    }

    /// `verb` on `intent`'s project, with the whole intent but the project its subject names.
    fn admission(verb: &'static str, intent: &ConvoyStartIntent) -> Result<Self, String> {
        let mut whole = serde_json::to_value(intent).map_err(|error| error.to_string())?;
        if let Value::Object(fields) = &mut whole {
            fields.remove("project_ref");
        }
        let brief = intent.instruction.as_deref().unwrap_or_default();
        Ok(Self::project(verb, Some(intent.project_ref.clone()), json!({ "brief": brief, "intent": whole })))
    }

    pub fn session_logs(convoy: Option<String>) -> Self {
        Self::new("convoy.session_logs", Subject::Convoy(convoy), json!({}))
    }

    pub fn session_log(convoy: Option<String>, harness: &str, thread: &str, from: Option<&str>) -> Self {
        Self::new("convoy.session_log", Subject::Convoy(convoy), json!({ "harness": harness, "thread": thread, "from": from }))
    }

    pub fn explain_project(name: &str) -> Self {
        Self::project("project.explain", Some(name.to_owned()), json!({}))
    }

    pub fn fleet(project: Option<String>, convoy: Option<&str>) -> Self {
        Self::project("project.fleet", project, json!({ "convoy": convoy }))
    }

    /// Every project's convoys, asked on the caller's own.
    pub fn every_convoy() -> Self {
        Self::project("project.convoys", None, json!({}))
    }

    pub fn stalls(full: bool) -> Self {
        Self::project("project.stalls", None, json!({ "full": full }))
    }

    /// Takes a message, named by its address, as the caller (#5002).
    pub fn acknowledge(message: &str) -> Self {
        Self::new("message.acknowledge", Subject::Message(message.to_owned()), json!({}))
    }

    pub fn answer(message: &str, text: &str) -> Self {
        Self::new("message.answer", Subject::Message(message.to_owned()), json!({ "text": text }))
    }

    /// Whether this ask is about the caller's project, which its seat must then name.
    pub fn needs_project(&self) -> bool {
        self.subject == Subject::Project(None)
    }

    /// The message this ask is about, as its caller named it.
    pub fn message_mut(&mut self) -> Option<&mut String> {
        match &mut self.subject {
            Subject::Message(message) => Some(message),
            _ => None,
        }
    }

    /// The call this ask is, from `seat`, whose convoy and project an unnamed subject is.
    pub fn from(&self, seat: &Seat) -> Result<CrewCall, String> {
        let subject = match &self.subject {
            Subject::Convoy(named) => convoy_address(named.as_deref().unwrap_or(&seat.convoy))?,
            Subject::Project(named) => project_address(seat, named.as_deref())?,
            Subject::Message(message) => message_address(message)?,
        };
        Ok(CrewCall { verb: self.verb, subject, params: self.params.clone() })
    }

    /// The one outcome as the value the command prints: `done` as what was done, anything else as
    /// an error naming why.
    pub fn value(&self, invoked: Invoked) -> CommandValue {
        done(invoked).and_then(|result| self.answer.read(result)).unwrap_or_else(|message| CommandValue::Error { message })
    }
}

impl Answer {
    fn read(&self, result: Option<Value>) -> Result<CommandValue, String> {
        Ok(match self {
            Self::Value => result.and_then(|result| serde_json::from_value(result).ok()).unwrap_or(CommandValue::Ok),
            Self::Abandoned(name) => CommandValue::ConvoyAbandoned { name: name.clone() },
            Self::Started => {
                let result = result.unwrap_or_default();
                CommandValue::ConvoyStarted {
                    name: result["name"].as_str().ok_or("the start's answer names no convoy")?.to_owned(),
                    warnings: serde_json::from_value(result["warnings"].clone()).unwrap_or_default(),
                    naming: serde_json::from_value(result["naming"].clone()).ok().flatten(),
                }
            }
            Self::Previewed => CommandValue::ConvoyPreviewed { preview: result.unwrap_or_default() },
            Self::Explained => {
                let explanation = serde_json::from_value(result.ok_or("the explanation is empty")?);
                CommandValue::ConvoyExplanation(Box::new(explanation.map_err(|error| format!("the explanation: {error}"))?))
            }
        })
    }
}

/// The caller's convoy's project, as its crew list ([`Ask::crew`] on its own convoy) answered it.
pub fn crew_project(crew: CommandValue) -> Result<Option<String>, String> {
    match crew {
        CommandValue::CrewList(list) => Ok(list.project.map(|project| project.name)),
        CommandValue::Error { message } => Err(message),
        _ => Err("the crew list did not answer".into()),
    }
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

/// The result of the one outcome, when it is done; else why not, in the daemon's own words.
fn done(invoked: Invoked) -> Result<Option<Value>, String> {
    let outcome = invoked.outcomes.first().ok_or("the daemon answered with no outcome")?;
    read_outcome(outcome).map(|result| result.cloned()).map_err(|not_done| match outcome.status {
        Status::NotApplicable => not_done.to_string(),
        _ => not_done.why,
    })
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
    post_as(stream, verb, invocation, claims, None).await
}

/// [`post`], as `session`, whose stream ([`open_session`]) is open.
pub async fn post_as<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    verb: &str,
    invocation: &Invocation,
    claims: &BTreeMap<String, String>,
    session: Option<&SessionCall>,
) -> Result<Invoked, String> {
    asked(stream, verb, invocation, claims, session).await.map_err(|failed| match failed {
        Failed::Unanswered(why) => unanswered(verb, &invocation.invocation, &why),
        failed => failed.into(),
    })
}

/// [`post_as`], whose failure says whether the daemon answered.
pub async fn asked<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    verb: &str,
    invocation: &Invocation,
    claims: &BTreeMap<String, String>,
    session: Option<&SessionCall>,
) -> Result<Invoked, Failed> {
    let body = serde_json::to_vec(invocation).map_err(|error| format!("{verb} invocation: {error}"))?;
    let call = Call { method: "POST", path: &format!("/verbs/{verb}"), body, claims, session };
    let answer = exchange(stream, call, verb).await?;
    let mut answer = serde_json::from_slice(&answer).map_err(|error| format!("{verb} answer: {error}"))?;
    untag_integers(&mut answer);
    Ok(serde_json::from_value(answer).map_err(|error| format!("{verb} answer: {error}"))?)
}

/// Reads back the integers the daemon's JSON writes as `{"u64": "…"}` or `{"i64": "…"}`, those
/// beyond ±(2^53 − 1), as the numbers they are.
fn untag_integers(value: &mut Value) {
    match value {
        Value::Object(values) => {
            let tagged = values.iter().next().filter(|_| values.len() == 1).and_then(|(tag, number)| match tag.as_str() {
                "u64" => number.as_str()?.parse::<u64>().ok().map(Value::from),
                "i64" => number.as_str()?.parse::<i64>().ok().map(Value::from),
                _ => None,
            });
            match tagged {
                Some(number) => *value = number,
                None => values.values_mut().for_each(untag_integers),
            }
        }
        Value::Array(values) => values.iter_mut().for_each(untag_integers),
        _ => {}
    }
}

/// Opens the stream an agent flotilla did not start is known to the daemon over `stream` by
/// (#5323): what it was answered with, and the stream, which holds the session attached until it
/// is dropped and ends when the daemon does.
pub async fn open_session<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    open: &SessionOpen,
    claims: &BTreeMap<String, String>,
) -> Result<(SessionOpened, S), Failed> {
    const WHAT: &str = "the session";
    let body = serde_json::to_vec(open).map_err(|error| format!("{WHAT}: {error}"))?;
    let request = Call { method: "POST", path: SESSION_STREAM_PATH, body, claims, session: None }.bytes()?;
    let broken = |error: std::io::Error| Failed::Unanswered(format!("{WHAT}: {error}"));
    stream.write_all(&request).await.map_err(broken)?;
    stream.flush().await.map_err(broken)?;
    let mut response = Vec::new();
    loop {
        // Its answer is one line, its body otherwise endless; a refusal's body ends instead.
        if let Some((status, body)) = http_response_so_far(&response) {
            if (200..300).contains(&status) {
                if let Some(end) = body.iter().position(|byte| *byte == b'\n') {
                    let opened = serde_json::from_slice(&body[..end]).map_err(|error| format!("{WHAT} answer: {error}"))?;
                    return Ok((opened, stream));
                }
            }
        }
        if stream.read_buf(&mut response).await.map_err(broken)? == 0 {
            if http_response(&response).is_some() {
                accepted(&response, WHAT)?;
            }
            return Err(Failed::Unanswered(format!("{WHAT}: the daemon closed its stream unanswered")));
        }
    }
}

/// The verbs the daemon over `stream` serves to the caller `claims` name: `GET /verbs`.
pub async fn verbs<S: AsyncRead + AsyncWrite + Unpin>(stream: S, claims: &BTreeMap<String, String>) -> Result<Value, String> {
    let call = Call { method: "GET", path: "/verbs", body: Vec::new(), claims, session: None };
    serde_json::from_slice(&exchange(stream, call, "verb list").await?).map_err(|error| format!("verb list answer: {error}"))
}

/// The JSON values the daemon over `stream` answers `GET path` with, to the caller `claims` name:
/// a document is one, a table's row messages one each. A refusal names `what` was asked for.
pub async fn read<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    path: &str,
    claims: &BTreeMap<String, String>,
    what: &str,
) -> Result<Vec<Value>, String> {
    let body = exchange(stream, Call { method: "GET", path, body: Vec::new(), claims, session: None }, what).await?;
    serde_json::Deserializer::from_slice(&body).into_iter().collect::<Result<_, _>>().map_err(|error| format!("{what} answer: {error}"))
}

/// One HTTP call to a daemon, stating the caller's `claims` and, once it has one, its `session`.
struct Call<'a> {
    method: &'a str,
    path: &'a str,
    body: Vec<u8>,
    claims: &'a BTreeMap<String, String>,
    session: Option<&'a SessionCall>,
}

impl Call<'_> {
    fn bytes(&self) -> Result<Vec<u8>, String> {
        let Self { method, path, body, claims, session } = self;
        let claims = serde_json::to_string(claims).map_err(|error| format!("crew claims: {error}"))?;
        let content_type = if body.is_empty() { "" } else { "Content-Type: application/json\r\n" };
        let session = match session {
            Some(session) => {
                let session = serde_json::to_string(session).map_err(|error| format!("the caller's session: {error}"))?;
                format!("{SESSION_HEADER}: {session}\r\n")
            }
            None => String::new(),
        };
        let head = format!(
            "{method} {path} HTTP/1.1\r\nHost: flotilla.local\r\nAccept: application/json\r\n{content_type}\
             {HEADER}: {}\r\n{CREW_CLAIMS_HEADER}: {claims}\r\n{session}Content-Length: {}\r\nConnection: close\r\n\r\n",
            versions::ranges(),
            body.len()
        );
        Ok([head.as_bytes(), body].concat())
    }
}

/// Why a call has no answer to read.
#[derive(Debug)]
pub enum Failed {
    /// It was not sent whole: the daemon did nothing.
    Unsent(String),
    /// The daemon answered with this status and did nothing.
    Refused { status: u16, message: String },
    /// It was sent, and its answer did not come: the daemon may have done what it asked.
    Unanswered(String),
    /// What was to be sent, or what was answered, does not read.
    Unreadable(String),
}

impl From<String> for Failed {
    fn from(reason: String) -> Self {
        Self::Unreadable(reason)
    }
}

impl From<Failed> for String {
    fn from(failed: Failed) -> Self {
        match failed {
            Failed::Unsent(reason) | Failed::Unanswered(reason) | Failed::Unreadable(reason) => reason,
            Failed::Refused { message, .. } => message,
        }
    }
}

/// Sends `call` over `stream` and reads its answer's body. A refusal is an error naming `what` was
/// asked for, its status and the daemon's message.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(mut stream: S, call: Call<'_>, what: &str) -> Result<Vec<u8>, Failed> {
    let request = call.bytes()?;
    stream.write_all(&request).await.map_err(|error| Failed::Unsent(format!("{what}: {error}")))?;
    let mut response = Vec::new();
    let read = async {
        stream.flush().await?;
        stream.read_to_end(&mut response).await
    };
    read.await.map_err(|error| Failed::Unanswered(error.to_string()))?;
    if http_response(&response).is_none() {
        return Err(Failed::Unanswered("the daemon closed the connection".into()));
    }
    accepted(&response, what)
}

/// The body of a whole response, or, refused, an error naming `what`.
fn accepted(response: &[u8], what: &str) -> Result<Vec<u8>, Failed> {
    let (status, body) = http_response(response).ok_or_else(|| format!("{what}: the daemon's answer is not HTTP"))?;
    if !(200..300).contains(&status) {
        // The router's refusal is `{code, message}`; its code says what kind, as `unauthorized`.
        let refusal = serde_json::from_slice::<Value>(&body).ok();
        let code = refusal.as_ref().and_then(|body| body["code"].as_str()).map_or_else(String::new, |code| format!(" {code}"));
        let message = refusal
            .as_ref()
            .and_then(|body| body["message"].as_str().map(str::to_owned))
            .unwrap_or_else(|| String::from_utf8_lossy(&body).trim().to_owned());
        return Err(Failed::Refused { status, message: format!("daemon refused {what} ({status}{code}): {message}") });
    }
    Ok(body)
}

/// The status and body of an HTTP/1.1 response read whole, its body de-chunked when chunked.
fn http_response(response: &[u8]) -> Option<(u16, Vec<u8>)> {
    parsed(response).and_then(|(status, body, whole)| whole.then_some((status, body)))
}

/// The status of a response still arriving, and its body so far.
fn http_response_so_far(response: &[u8]) -> Option<(u16, Vec<u8>)> {
    parsed(response).map(|(status, body, _)| (status, body))
}

/// The status and body of the HTTP/1.1 response `response` begins, its body de-chunked when
/// chunked as far as whole chunks go, and whether that is all of it: a body that neither is
/// chunked nor has a length says nothing of its end. None before the end of its head.
fn parsed(response: &[u8]) -> Option<(u16, Vec<u8>, bool)> {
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
        let length = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim().eq_ignore_ascii_case("content-length").then(|| value.trim().parse::<usize>().ok())?
        });
        return Some((status, body.to_vec(), length.is_none_or(|length| body.len() >= length)));
    }
    let mut dechunked = Vec::new();
    let mut rest = body;
    let whole = loop {
        match next_chunk(rest) {
            Some(([], _)) => break true,
            Some((chunk, after)) => {
                dechunked.extend_from_slice(chunk);
                rest = after;
            }
            None => break false,
        }
    };
    Some((status, dechunked, whole))
}

/// The chunk `body` begins with, and what follows it; the last chunk is empty. None before its end.
fn next_chunk(body: &[u8]) -> Option<(&[u8], &[u8])> {
    let line = body.windows(2).position(|window| window == b"\r\n")?;
    let size = usize::from_str_radix(std::str::from_utf8(&body[..line]).ok()?.split(';').next()?.trim(), 16).ok()?;
    let rest = &body[line + 2..];
    if size == 0 {
        return Some((&[], rest));
    }
    Some((rest.get(..size)?, rest.get(size + 2..)?))
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::verbs::Outcome;

    use super::*;

    // Behaviour (#6004): a daemon from before a verb and its parameter were renamed is asked by the
    // names it knows, and one from after by the names they have now.
    #[test]
    fn an_older_daemon_is_asked_by_the_names_it_knows() {
        let asked = |version| {
            let ask = Ask::settle_promise("fix", "report", true, "given").spoken_to(Interface::ClientSocket, version);
            (ask.verb, ask.params.contains_key("ruling"), ask.params.contains_key("outcome"))
        };
        assert_eq!(asked(24), ("convoy.promise_verdict", true, false));
        assert_eq!(asked(25), ("convoy.settle_promise", false, true));
    }

    fn seat() -> Seat {
        Seat { convoy: "convoy-abc#1".into(), project: Some("flotilla".into()) }
    }

    // Behaviour: an ask is a verb on the subject it names, the crew's own convoy or project where
    // it names none; its unset parameters are left out.
    #[test]
    fn asks_are_verbs_on_their_subjects() {
        let call = |ask: Ask| ask.from(&seat()).unwrap();
        let own = convoy_address("convoy-abc#1").unwrap();
        assert_eq!(own, "convoy:convoy-abc%231");
        let stall = call(Ask::stall(StallReason::Decision, None, "which?"));
        assert_eq!(stall, CrewCall::new("convoy.stall", own.clone(), json!({"reason": "decision", "message": "which?"})));
        let submit = |metadata: &[(&str, &str)]| {
            Ask::promise(&CrewPromiseOperation::Submit {
                promise: None,
                kind: "pr".into(),
                reference: "https://example/pr/1".into(),
                metadata: metadata.iter().map(|(key, value)| ((*key).into(), (*value).into())).collect(),
            })
        };
        assert_eq!(call(submit(&[("a", "1"), ("b", "2")]).unwrap()).params["metadata"], json!("a=1,b=2"));
        assert!(submit(&[("a", "1,2")]).is_err(), "a comma cannot be said in a list parameter");
        assert_eq!(call(Ask::abandon("fix@other", "done")).subject, "project:other/convoy:fix");
        assert_eq!(call(Ask::end("convoy-abc#1", None)), CrewCall::new("convoy.end", own, json!({})));
        let stalls = Ask::stalls(true);
        assert!(stalls.needs_project());
        assert!(stalls.from(&Seat { project: None, ..seat() }).is_err());
        assert_eq!(call(stalls).subject, "project:flotilla");
        let context = CrewCommandContext {
            convoy: Some("target".into()),
            vessel_ref: Some("target-work".into()),
            role: Some("coder".into()),
            ..Default::default()
        };
        let fail = json!({"vessel_ref": "target-work", "role": "coder", "operation": "fail", "message": "no"});
        assert_eq!(call(Ask::fail(&context, "no").unwrap()), CrewCall::new("convoy.resolve_stall", "convoy:target".into(), fail));
        assert!(Ask::fail(&CrewCommandContext::default(), "no").is_err());
        // A crew takes a message by its address (#5002); a bare record name is not one.
        let message = "project:flotilla/convoy:convoy-abc%231/role:coder/message:message-1";
        assert_eq!(call(Ask::answer(message, "done")), CrewCall::new("message.answer", message.into(), json!({"text": "done"})));
        assert!(Ask::acknowledge("message-1").from(&seat()).unwrap_err().contains("by its address"));
    }

    // Behaviour: one reader says what became of an outcome: its result when done, else its
    // condition, reason or error, or only its status where the daemon gave none.
    #[test]
    fn an_outcome_reads_as_its_result_or_why_not() {
        let outcome = |status: &str, field: &str, text: Value| -> Outcome {
            serde_json::from_value(json!({"subject": "convoy:a", "status": status, field: text})).unwrap()
        };
        let one =
            |outcome: Outcome| Ask::rename("a", "t").value(Invoked { invocation: "i".into(), outcomes: vec![outcome], renamed: vec![] });
        let error = |message: &str| CommandValue::Error { message: message.into() };
        let done = outcome("done", "result", json!("r"));
        assert_eq!(read_outcome(&done), Ok(Some(&json!("r"))));
        for (given, read, value) in [
            (
                outcome("not_applicable", "condition", json!("open")),
                "not applicable: `open` does not hold",
                "not applicable: `open` does not hold",
            ),
            (outcome("refused", "reason", json!("not yours")), "refused: not yours", "not yours"),
            (outcome("failed", "error", json!("lost")), "failed: lost", "lost"),
            (outcome("refused", "reason", Value::Null), "refused: refused", "refused"),
        ] {
            assert_eq!(read_outcome(&given).unwrap_err().to_string(), read);
            assert_eq!(one(given), error(value));
        }
        assert_eq!(
            Ask::rename("a", "t").value(Invoked { invocation: "i".into(), outcomes: vec![], renamed: vec![] }),
            error("the daemon answered with no outcome")
        );
    }

    // Behaviour (#5558): a verb's answer reads as the daemon said it, whatever integers it holds:
    // the daemon's JSON writes those beyond ±(2^53 − 1), such as the seed `convoy explain` shows,
    // as tagged strings. The peer stands in for the daemon's socket, writing as its encoder does.
    #[tokio::test]
    async fn an_answers_wide_integers_read_as_numbers() {
        let explained = json!({
            "seeds": [0, (1_u64 << 53) - 1, 1_u64 << 53, u64::MAX, -(1_i64 << 53), i64::MIN],
            "look_alikes": [{"u64": "seven"}, {"u64": 7}, {"u64": "7", "of": "two"}],
        });
        let outcome = json!({"subject": "convoy:a", "status": "done", "result": explained});
        let mut said = json!({"invocation": "one", "outcomes": [outcome]});
        rigging_http_wire::json_safe_integers(&mut said);
        let (client, mut daemon) = tokio::io::duplex(1 << 16);
        let answer = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{said}", said.to_string().len());
        daemon.write_all(answer.as_bytes()).await.unwrap();
        daemon.shutdown().await.unwrap();
        let invocation = serde_json::from_value(json!({"invocation": "one", "subjects": ["convoy:a"]})).unwrap();
        let invoked = post(client, "convoy.explain", &invocation, &BTreeMap::new()).await.unwrap();
        assert_eq!(done(invoked).unwrap(), Some(explained));
    }

    // Behaviour: an answer reads whole, its body de-chunked when the daemon chunks it.
    #[test]
    fn an_http_answer_reads_plain_or_chunked() {
        assert_eq!(http_response(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}"), Some((200, b"{}".to_vec())));
        let chunked = b"HTTP/1.1 403 Forbidden\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(http_response(chunked), Some((403, b"abcde".to_vec())));
        assert_eq!(http_response(b"HTTP/1.1 200 OK\r\ncontent-length: 9\r\n\r\n{}"), None, "cut short");
        assert_eq!(http_response(b"garbage"), None);
    }
}
