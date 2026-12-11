//! The convoy verbs whose effects this crate performs: `convoy.abandon` and `convoy.resume`, each
//! a thin wrapper over its crew operation, presented by `verbs/convoy.yaml`. Each runs as the
//! convoy's command, routed to its home as the CLI's command is, so a convoy homed elsewhere is
//! abandoned or resumed there. The operation decides: its refusal is the subject's `refused`
//! outcome, with its reason.
use std::sync::Arc;

use async_trait::async_trait;
use flotilla_address::{Address, Kind};
use flotilla_protocol::{CommandAction, CommandCaller, CommandValue};
use flotilla_verbs::{Call, Duplicate, Failure, NativeVerb, Verb, VerbRegistry};
use serde_json::Value;

flotilla_verbs::baked!();

/// Runs a convoy's command as a caller, wherever the convoy is homed.
#[async_trait]
pub trait ConvoyCommands: Send + Sync {
    /// The value `action` came to, run as `caller` at its convoy's home. `Err` is why it did
    /// not run to a value: the home was not reached, or the daemon stopped.
    async fn run(&self, caller: &CommandCaller, action: CommandAction) -> Result<CommandValue, String>;
}

/// Registers this crate's verbs, each over `commands`, with their presentation.
pub fn register_verbs(registry: &mut VerbRegistry, commands: Arc<dyn ConvoyCommands>) -> Result<(), Duplicate> {
    registry.register(AbandonConvoy { commands: Arc::clone(&commands) })?;
    registry.register(ResumeConvoy { commands })?;
    registry.present(flotilla_verbs::presentations(VERBS))
}

/// Archives the convoy's work best-effort and tears the convoy down. Abandoning an abandoned
/// convoy changes nothing.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.abandon", subject = "convoy", effect = "destructive", idempotent)]
struct Abandon {
    /// Why the convoy is abandoned.
    #[param(text)]
    reason: String,
}

/// Sends the convoy's crew a prompt. The message is named from the invocation, so a repeat of
/// the invocation is the message already sent: the crew receives it once.
#[derive(Verb, serde::Deserialize)]
#[verb(name = "convoy.resume", subject = "convoy", effect = "write", invocation)]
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

struct AbandonConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

struct ResumeConvoy {
    commands: Arc<dyn ConvoyCommands>,
}

/// The convoy's namespace and record name, from its row.
fn convoy(call: &Call<'_>) -> Result<(Option<String>, String), Failure> {
    let [subject] = call.subjects else { return Err(Failure::Failed("a convoy verb runs on one convoy at a time".into())) };
    let name = subject.row.get("metadata.name").and_then(Value::as_str).ok_or("the convoy row has no name")?;
    let namespace = subject.row.get("metadata.namespace").and_then(Value::as_str).map(str::to_owned);
    Ok((namespace, name.to_owned()))
}

/// A command's value as the verb's answer: the operation's own error is its refusal, and any
/// other value is `done`. Abandon answers with nothing more, so a repeat of the invocation reads
/// as the first did; resume answers with the value, which says whether the prompt was delivered
/// or queued.
fn answer(value: Result<CommandValue, String>) -> Result<CommandValue, Failure> {
    match value.map_err(Failure::Failed)? {
        CommandValue::Error { message } => Err(Failure::Refused(message)),
        unreached @ (CommandValue::Unreached { .. } | CommandValue::Unanswered { .. }) => {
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
}
