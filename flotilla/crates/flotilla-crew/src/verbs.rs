//! The convoy verbs whose effects this crate performs: `convoy.abandon`, `convoy.end`,
//! `convoy.rename` and `convoy.resume`, each a thin wrapper over its crew operation, and `convoy.start` on a project,
//! the start a convoy is admitted by, all presented by `verbs/convoy.yaml`. The verb route runs a
//! verb at its subject's home, and each runs there as that subject's command. The operation
//! decides: its refusal is the subject's `refused` outcome, with its reason.
//!
//! Crews call verbs as themselves (#4967): what a crew did through its command allowlists is a
//! verb here, each declaring how a crew reaches its subject (`crew(...)`), which the route checks
//! before the verb runs. A crew's own seat acts through its convoy (`convoy.stall`,
//! `convoy.promise`, `convoy.submit`, `convoy.retract`, `convoy.handoff`, `artifact.put`,
//! `convoy.artifacts`); a crew reads its project's artifacts (`project.artifacts`,
//! `project.artifact`); the convoy's crew, a crew's card and address book are read through it
//! (`convoy.crew`, `convoy.capabilities`, `convoy.contacts`); and a project's supervisor rules on a
//! stalled seat (`convoy.supervise`) and reads its project (`project.explain`,
//! `project.dispatch_board`, `project.dispatch_queue`, `project.fleet`, `project.stalls`). Each
//! answers with the command's value, as JSON, so a client prints it as it printed the command's.
//!
//! The message verbs (`message.send`, `message.acknowledge`, `message.answer`, #5002) send and
//! take messages as their caller, a crew as itself.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_protocol::{CommandAction, CommandCaller, CommandValue};
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

flotilla_verbs::baked!();

mod crew;
mod message;
mod wait;

pub use message::{answered, sent, MessageCall, MessageSend};
pub use wait::WaitReads;

/// Runs a convoy's command as a caller at the convoy's home, where the verb runs.
#[async_trait]
pub trait ConvoyCommands: Send + Sync {
    /// The value `action` came to, run as `caller` here. `Err` is why it did not run to a value,
    /// such as the daemon stopping.
    async fn run(&self, caller: &CommandCaller, action: CommandAction) -> Result<CommandValue, String>;

    /// What an artifact's put or listing came to, served as `caller` here, as a client's request
    /// for it is. `Err` is its refusal.
    async fn artifact(&self, caller: &CommandCaller, call: ArtifactCall) -> Result<flotilla_protocol::Response, String> {
        let _ = (caller, call);
        Err("no artifacts are served here".into())
    }

    /// The convoys, their artifacts and the artifacts' bodies, read here, for `convoy.wait`.
    async fn wait_reads(&self) -> Result<WaitReads, String> {
        Err("no convoys are read here".into())
    }

    /// What `convoy.wait` on `convoys`, homed at `home`, answers there, called through its front
    /// door for `caller` to wait at most `timeout` whole seconds: each convoy's answer, in no
    /// order. It ends soon after `timeout` whether or not the home answers, and dropping it ends
    /// the wait there. `Err` is why the home gave no answer.
    async fn wait_at(
        &self,
        caller: &CommandCaller,
        home: &str,
        namespace: &str,
        convoys: &[Address],
        timeout: std::time::Duration,
    ) -> Result<Vec<Value>, String> {
        let _ = (caller, namespace, convoys, timeout);
        Err(format!("no way to home {home} is installed"))
    }

    /// What a message verb came to, run as `caller` here (#5002): its answer, or its refusal.
    async fn message(&self, caller: &CommandCaller, call: MessageCall) -> Result<Value, String> {
        let _ = (caller, call);
        Err("no messages are served here".into())
    }
}

/// An artifact's put or listing a seat verb asks for (#4967): the only client requests a verb
/// makes, so the port serves no other.
#[derive(Debug, Clone, PartialEq)]
pub enum ArtifactCall {
    /// Puts the file at `source_path`, read where the calling crew runs.
    Put {
        kind: String,
        subject: String,
        summary: std::collections::BTreeMap<String, Value>,
        media_type: String,
        source_path: std::path::PathBuf,
    },
    /// Lists `convoy`'s artifacts, of `kind` and about `subject` when given.
    List { convoy: String, kind: Option<String>, subject: Option<String> },
    /// Lists the artifacts of the calling crew's project, of `convoy` when given, `kind` and
    /// about `subject` when given. The daemon limits them to the caller's project.
    ListProject { convoy: Option<String>, kind: Option<String>, subject: Option<String> },
    /// Writes the artifact `reference` names to `destination`, where the calling crew runs. The
    /// daemon refuses an artifact outside the caller's project.
    Get { reference: String, destination: std::path::PathBuf },
}

impl From<ArtifactCall> for flotilla_protocol::Request {
    fn from(call: ArtifactCall) -> Self {
        match call {
            ArtifactCall::Put { kind, subject, summary, media_type, source_path } => {
                Self::ArtifactPut { kind, subject, summary, media_type, source_path }
            }
            ArtifactCall::List { convoy, kind, subject } => Self::ArtifactList { convoy: Some(convoy), kind, subject },
            ArtifactCall::ListProject { convoy, kind, subject } => Self::ArtifactList { convoy, kind, subject },
            ArtifactCall::Get { reference, destination } => Self::ArtifactGet { reference, destination_path: destination },
        }
    }
}

/// Registers this crate's verbs, each over `commands`, with their presentation.
pub fn register_verbs(registry: &mut VerbRegistry, commands: Arc<dyn ConvoyCommands>) -> Result<(), Duplicate> {
    registry.register(AbandonConvoy { commands: Arc::clone(&commands) })?;
    registry.register(EndConvoy { commands: Arc::clone(&commands) })?;
    registry.register(RenameConvoy { commands: Arc::clone(&commands) })?;
    registry.register(ResumeConvoy { commands: Arc::clone(&commands) })?;
    registry.register(StartConvoy { commands: Arc::clone(&commands) })?;
    registry.register(PreviewConvoy { commands: Arc::clone(&commands) })?;
    registry.register(wait::WaitConvoys { commands: Arc::clone(&commands) })?;
    crew::register(registry, Arc::clone(&commands))?;
    message::register(registry, commands)?;
    registry.present(flotilla_verbs::presentations(VERBS))
}

/// Archives the convoy's work best-effort and tears the convoy down. Abandoning an abandoned
/// convoy changes nothing.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.abandon", subject = "convoy", effect = "destructive", idempotent, crew(started, supervised))]
struct Abandon {
    /// Why the convoy is abandoned.
    #[param(text)]
    reason: String,
}

/// Ends the convoy as delivered: Landed with disposition `ended`, not Abandoned (#4958). An
/// operator's end retracts the promises still open, each with the reason; the convoy's own crew
/// ends it only once nothing it cannot retract is open. A repeat of the invocation, or ending an
/// ended convoy, changes nothing.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.end", subject = "convoy", effect = "destructive", invocation, idempotent, crew(own, supervised))]
struct End {
    /// Why the convoy ends; recorded on each promise the end retracts.
    #[param(text)]
    reason: Option<String>,
}

struct EndConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

#[async_trait]
impl NativeVerb for EndConvoy {
    type Params = End;

    async fn run(&self, call: Call<'_>, params: &End) -> Result<Option<Value>, Failure> {
        let (namespace, name) = convoy(&call)?;
        let action = CommandAction::ConvoyEnd { namespace, name, reason: params.reason.clone() };
        answer(self.commands.run(call.caller, action).await).map(|_| None)
    }
}

/// Gives the convoy a title, or removes it with an empty one (#4959). Its name and address never
/// change, so a message sent before still reaches it. Renaming to the title it has changes
/// nothing.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.rename", subject = "convoy", effect = "write", idempotent, crew(own, supervised))]
struct Rename {
    /// The new title; empty removes it.
    title: String,
}

struct RenameConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

/// Sends the convoy's crew a prompt. The message is named from the invocation, so a repeat of
/// the invocation is the message already sent: the crew receives it once.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.resume", subject = "convoy", effect = "write", invocation, crew(started, supervised))]
struct Resume {
    #[param(text)]
    prompt: String,
    /// The crew role; inferred when exactly one active or completed crew member matches.
    role: Option<String>,
    /// The vessel, as its address or its name in the convoy; inferred when exactly one active or
    /// completed crew member matches.
    #[param(subject = "vessel")]
    vessel: Option<String>,
}

/// Starts a convoy in the project from a brief (#4968). Every pin is optional: without them the
/// project's default workflow is admitted, its agent drawn by the dispatch weights, placed over
/// owned hosts and given an account by the usual draw. The start is keyed by the invocation, so a repeat of
/// it admits no second convoy and answers with the first. It answers once the convoy is admitted,
/// before its vessels are placed.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.start", subject = "project", effect = "write", invocation, result = "convoy", crew(project, supervised))]
struct Start {
    /// What the crew is to do.
    #[param(text)]
    brief: String,
    /// The convoy's name in the project; generated from the brief without one.
    name: Option<String>,
    /// The workflow template; the project's default unless given here or in `intent`.
    workflow: Option<String>,
    /// The agent: `[capability=]harness[:model|shape]...`, e.g. `claude-code:opus`, or a model
    /// alone, `[capability=]:model`.
    agent: Option<String>,
    /// Capability needs, comma-separated, e.g. `container-runtime`.
    needs: Option<String>,
    /// A fulfilment kind pinned for the convoy's vessels.
    placement: Option<String>,
    /// Promises added to the workflow's, comma-separated `kind:label[@vessel/role]`, e.g. `pr:change`.
    promises: Option<String>,
    /// Account pins, comma-separated `role=credential`.
    account: Option<String>,
    /// Features added to the model draw, comma-separated.
    features: Option<String>,
    /// What people call the convoy; without one, the brief cut short (#4962).
    title: Option<String>,
    /// Which session shapes the draw keeps; without one, the dispatch weights' default.
    #[param(options("cli", "agent-view", "any"))]
    surface: Option<String>,
    /// The whole start, as the command's intent (#4967): its issues, change request, branch,
    /// inputs and the rest the parameters above do not say. The parameters given above replace
    /// its fields; its project is the subject and its key the invocation.
    intent: Option<Value>,
}

/// The entries of a comma-separated list parameter, trimmed, without empty ones.
fn entries(list: &Option<String>) -> impl Iterator<Item = &str> {
    list.as_deref().unwrap_or_default().split(',').map(str::trim).filter(|entry| !entry.is_empty())
}

/// A text parameter's value, unless it is unset or blank.
fn given(text: &Option<String>) -> Option<String> {
    text.clone().filter(|text| !text.trim().is_empty())
}

impl Start {
    /// The start this asks for in `project`, keyed by `invocation`; a malformed pin is refused.
    fn intent(&self, project: &str, invocation: &str) -> Result<flotilla_protocol::ConvoyStartIntent, Failure> {
        let refused = |what: &str, error: String| Failure::Refused(format!("{what}: {error}"));
        let mut intent = match &self.intent {
            Some(Value::Object(fields)) => {
                let mut fields = fields.clone();
                fields.insert("project_ref".into(), Value::String(project.to_owned()));
                serde_json::from_value(Value::Object(fields)).map_err(|error| refused("intent", error.to_string()))?
            }
            Some(_) => return Err(Failure::Refused("intent: a start's intent is a JSON object".into())),
            None => flotilla_protocol::ConvoyStartIntent::builder().project_ref(project.to_owned()).build(),
        };
        // The subject and the call decide where, by whom and under which key it starts.
        intent.project_ref = project.to_owned();
        intent.namespace = None;
        intent.started_by = None;
        intent.invocation = Some(invocation.to_owned());
        intent.auto_attach = flotilla_protocol::ConvoyAutoAttach::Never;
        if !self.brief.trim().is_empty() {
            intent.instruction = Some(self.brief.clone());
        }
        if let Some(name) = given(&self.name) {
            intent.name = Some(name);
        }
        intent.workflow_ref = given(&self.workflow).or(intent.workflow_ref);
        if let Some(agent) = given(&self.agent) {
            intent.agent_overrides = vec![agent.parse().map_err(|error| refused("agent", error))?];
        }
        if self.needs.is_some() {
            intent.needs = entries(&self.needs).map(str::to_owned).collect();
        }
        if let Some(placement) = given(&self.placement) {
            intent.placement_policy = Some(placement);
        }
        if self.promises.is_some() {
            intent.promises =
                entries(&self.promises).map(str::parse).collect::<Result<_, _>>().map_err(|error| refused("promises", error))?;
        }
        if self.account.is_some() {
            intent.account_pins = entries(&self.account)
                .map(|pin| match pin.split_once('=') {
                    Some((role, credential)) if !role.is_empty() && !credential.is_empty() => Ok((role.to_owned(), credential.to_owned())),
                    _ => Err(refused("account", format!("`{pin}` is not role=credential"))),
                })
                .collect::<Result<_, _>>()?;
        }
        if self.features.is_some() {
            intent.features = entries(&self.features).map(str::to_owned).collect();
        }
        if let Some(title) = given(&self.title) {
            intent.title = Some(title);
        }
        if let Some(surface) = given(&self.surface) {
            intent.surface = Some(surface);
        }
        Ok(intent)
    }
}

struct StartConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

#[async_trait]
impl NativeVerb for StartConvoy {
    type Params = Start;

    async fn run(&self, call: Call<'_>, params: &Start) -> Result<Option<Value>, Failure> {
        let [subject] = call.subjects else { return Err(Failure::Failed("a convoy starts in one project at a time".into())) };
        let project = subject.address.name();
        let intent = params.intent(project, call.invocation)?;
        let action = CommandAction::ConvoyStart { intent: Box::new(intent) };
        match answer(self.commands.run(call.caller, action).await)? {
            CommandValue::ConvoyStarted { name, naming, warnings } => {
                // `name` is the convoy's `<role>@<project>`; the answer is its address.
                let role = name.split_once('@').map_or(name.as_str(), |(role, _)| role);
                let convoy = subject.address.child(Kind::Convoy, role).map_err(|error| Failure::Failed(error.to_string()))?;
                Ok(Some(serde_json::json!({ "convoy": convoy.to_string(), "name": name, "naming": naming, "warnings": warnings })))
            }
            other => Err(Failure::Failed(format!("a start answered with {}", serde_json::to_string(&other).unwrap_or_default()))),
        }
    }
}

/// What a start in the project with the same parameters would use, where each value comes from,
/// and what it would refuse, admitting nothing. It reads no forge, asks no model and draws
/// nothing: a draw is answered with its odds.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.preview", subject = "project", effect = "read", idempotent, result = "convoy", crew(project, supervised))]
struct Preview {
    /// What the crew is to do.
    #[param(text)]
    brief: Option<String>,
    /// The convoy's name in the project.
    name: Option<String>,
    /// The workflow template; the project's default unless given here or in `intent`.
    workflow: Option<String>,
    /// The agent: `[capability=]harness[:model|shape]...`, or a model alone, `[capability=]:model`.
    agent: Option<String>,
    /// Capability needs, comma-separated.
    needs: Option<String>,
    /// A fulfilment kind pinned for the convoy's vessels.
    placement: Option<String>,
    /// Promises added to the workflow's, comma-separated `kind:label[@vessel/role]`.
    promises: Option<String>,
    /// Account pins, comma-separated `role=credential`.
    account: Option<String>,
    /// Features added to the model draw, comma-separated.
    features: Option<String>,
    /// What people call the convoy.
    title: Option<String>,
    /// Which session shapes the draw keeps.
    #[param(options("cli", "agent-view", "any"))]
    surface: Option<String>,
    /// The whole start, as `convoy.start` takes it.
    intent: Option<Value>,
}

struct PreviewConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

#[async_trait]
impl NativeVerb for PreviewConvoy {
    type Params = Preview;

    async fn run(&self, call: Call<'_>, params: &Preview) -> Result<Option<Value>, Failure> {
        let [subject] = call.subjects else { return Err(Failure::Failed("a preview is of a start in one project".into())) };
        let start = Start {
            brief: params.brief.clone().unwrap_or_default(),
            name: params.name.clone(),
            workflow: params.workflow.clone(),
            agent: params.agent.clone(),
            needs: params.needs.clone(),
            placement: params.placement.clone(),
            promises: params.promises.clone(),
            account: params.account.clone(),
            features: params.features.clone(),
            title: params.title.clone(),
            surface: params.surface.clone(),
            intent: params.intent.clone(),
        };
        let mut intent = start.intent(subject.address.name(), call.invocation)?;
        intent.invocation = None;
        match answer(self.commands.run(call.caller, CommandAction::ConvoyPreview { intent: Box::new(intent) }).await)? {
            CommandValue::ConvoyPreviewed { preview } => Ok(Some(preview)),
            other => Err(Failure::Failed(format!("a preview answered with {}", serde_json::to_string(&other).unwrap_or_default()))),
        }
    }
}

struct AbandonConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

struct ResumeConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

/// The convoy's namespace and record name, from its row.
pub(crate) fn convoy(call: &Call<'_>) -> Result<(Option<String>, String), Failure> {
    let [subject] = call.subjects else { return Err(Failure::Failed("a convoy verb runs on one convoy at a time".into())) };
    let name = subject.row.get("metadata.name").and_then(Value::as_str).ok_or("the convoy row has no name")?;
    let namespace = subject.row.get("metadata.namespace").and_then(Value::as_str).map(str::to_owned);
    Ok((namespace, name.to_owned()))
}

/// A command's value as the verb's answer: the operation's own error is its refusal, and any
/// other value is `done`. Abandon answers with nothing more, so a repeat of the invocation reads
/// as the first did; resume answers with the value, which says whether the prompt was delivered
/// or queued.
pub(crate) fn answer(value: Result<CommandValue, String>) -> Result<CommandValue, Failure> {
    match value.map_err(Failure::Failed)? {
        CommandValue::Error { message } => Err(Failure::Refused(message)),
        unreached @ CommandValue::Unreached { .. } => {
            Err(Failure::Failed(serde_json::to_string(&unreached).unwrap_or_else(|_| "the convoy's home did not answer".into())))
        }
        value => Ok(value),
    }
}

/// The name, in `convoy`, of the vessel `text` names: its address, or a lenient name resolved
/// under the convoy. A name that resolves to no vessel of the convoy is the subject's refusal.
fn vessel_name(convoy: &Address, text: &str) -> Result<String, Failure> {
    let refused = |reason: String| Failure::Refused(format!("vessel `{text}`: {reason}"));
    let address = flotilla_address::resolve(text, &flotilla_address::BuiltinForges)
        .or_else(|_| convoy.child(Kind::Vessel, text.trim()))
        .map_err(|error| refused(error.to_string()))?;
    if address.kind() != Kind::Vessel {
        return Err(refused(format!("`{address}` is not a vessel")));
    }
    if address.parent().as_ref() != Some(convoy) {
        return Err(refused(format!("`{address}` is not a vessel of `{convoy}`")));
    }
    Ok(address.name().to_owned())
}

#[async_trait]
impl NativeVerb for AbandonConvoy {
    type Params = Abandon;

    async fn run(&self, call: Call<'_>, params: &Abandon) -> Result<Option<Value>, Failure> {
        let (namespace, name) = convoy(&call)?;
        let action = CommandAction::ConvoyAbandon { namespace, name, reason: params.reason.clone() };
        answer(self.commands.run(call.caller, action).await).map(|_| None)
    }
}

#[async_trait]
impl NativeVerb for RenameConvoy {
    type Params = Rename;

    async fn run(&self, call: Call<'_>, params: &Rename) -> Result<Option<Value>, Failure> {
        let (namespace, name) = convoy(&call)?;
        let action = CommandAction::ConvoyRename { namespace, name, title: params.title.clone() };
        answer(self.commands.run(call.caller, action).await).map(|_| None)
    }
}

#[async_trait]
impl NativeVerb for ResumeConvoy {
    type Params = Resume;

    async fn run(&self, call: Call<'_>, params: &Resume) -> Result<Option<Value>, Failure> {
        let (namespace, name) = convoy(&call)?;
        let vessel = params.vessel.as_deref().map(|text| vessel_name(&call.subjects[0].address, text)).transpose()?;
        let action = CommandAction::ConvoyResume {
            namespace,
            name,
            prompt: params.prompt.clone(),
            vessel,
            role: params.role.clone(),
            reopen: false,
            invocation: Some(call.invocation.to_owned()),
        };
        let value = answer(self.commands.run(call.caller, action).await)?;
        serde_json::to_value(value).map(Some).map_err(|error| Failure::Failed(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Behaviour: the operation's own error is the subject's refusal, with its reason; a home that
    // did not answer is a failure; any other value is `done`.
    #[test]
    fn a_commands_value_answers_the_verb() {
        let refused = answer(Ok(CommandValue::Error { message: "convoy `fix` is not yours".into() }));
        assert_eq!(refused, Err(Failure::Refused("convoy `fix` is not yours".into())));
        assert!(matches!(answer(Err("the daemon stopped".into())), Err(Failure::Failed(_))));
        let abandoned = CommandValue::ConvoyAbandoned { name: "fix".into() };
        assert_eq!(answer(Ok(abandoned.clone())), Ok(abandoned));
    }

    fn start(title: Option<&str>, surface: Option<&str>) -> Start {
        Start {
            brief: "Talk over the picker".into(),
            name: None,
            workflow: None,
            agent: None,
            needs: None,
            placement: None,
            promises: None,
            account: None,
            features: None,
            title: title.map(Into::into),
            surface: surface.map(Into::into),
            intent: None,
        }
    }

    // Behaviour: a start's title and surface reach the intent as given; blank ones are left out,
    // so admission's own defaults apply (#4962).
    #[test]
    fn a_starts_title_and_surface_reach_its_intent() {
        let given = start(Some("Picker chat"), Some("agent-view")).intent("flotilla", "inv-1").expect("an intent");
        assert_eq!((given.title.as_deref(), given.surface.as_deref()), (Some("Picker chat"), Some("agent-view")));
        let blank = start(Some("  "), Some("")).intent("flotilla", "inv-2").expect("an intent");
        assert_eq!((blank.title, blank.surface), (None, None));
    }
}
