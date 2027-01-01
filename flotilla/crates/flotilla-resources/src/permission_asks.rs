//! The permission prompts open at a crew's terminal (#6005), as its harness's hooks tell of them. A
//! helper agent's prompt outlives the turn that started the helper, and the hooks of the main agent
//! and of other helpers go on arriving while it waits, so each is held until a hook says that it was
//! answered. In memory, as all a home observes of its terminals.

use flotilla_protocol::{AgentHookEvent, HelperAgent};

use crate::agent_activity::PERMISSION_REQUEST;

/// One permission prompt that waits for a person.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PermissionAsk {
    /// Who asks: a helper agent, or the main agent for none.
    helper: Option<HelperAgent>,
    /// The call's digest, which its other hooks share.
    call: String,
    /// What the call would do.
    what: String,
    /// Whether a turn's end has listed the helper as still running.
    listed: bool,
}

/// The permission prompts open at one terminal, the first asked first: a harness shows one at a time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PermissionAsks(Vec<PermissionAsk>);

impl PermissionAsks {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Who asks for what, for a person: the prompt the terminal shows.
    pub fn describe(&self) -> Option<String> {
        let ask = self.0.first()?;
        let who = match &ask.helper {
            None => "its agent".to_owned(),
            Some(HelperAgent { kind: Some(kind), .. }) => format!("a helper agent ({kind})"),
            Some(HelperAgent { kind: None, .. }) => "a helper agent".to_owned(),
        };
        Some(format!("{who} asks permission for {}", ask.what))
    }

    /// Takes in one hook: a prompt it opens, and those it shows answered or gone. A hook of another
    /// agent, or of another call of the same one, says nothing of a prompt: those run on beside it.
    pub fn observe(&mut self, event: &AgentHookEvent) {
        let helper = event.helper.as_ref().map(|helper| helper.id.as_str());
        let asker = |ask: &PermissionAsk| ask.helper.as_ref().map(|helper| helper.id.clone());
        let of_asker = |ask: &PermissionAsk| asker(ask).as_deref() == helper;
        match (event.hook_event.as_deref(), &event.tool_call) {
            (Some(PERMISSION_REQUEST), Some(call)) => self.0.push(PermissionAsk {
                helper: event.helper.clone(),
                call: call.digest.clone(),
                what: call.asks.clone().unwrap_or_else(|| "a tool call".to_owned()),
                listed: false,
            }),
            // The call ran, so it was allowed.
            (Some("PostToolUse" | "PostToolUseFailure"), Some(call)) => {
                if let Some(answered) = self.0.iter().position(|ask| of_asker(ask) && ask.call == call.digest) {
                    self.0.remove(answered);
                }
            }
            // Every call its agent made at once has resolved, the refused ones among them.
            (Some("PostToolBatch"), _) => self.0.retain(|ask| !of_asker(ask)),
            // The main agent is past every call it made.
            (Some("Stop" | "StopFailure" | "Interrupt" | "UserPromptSubmit"), _) if helper.is_none() => {
                self.0.retain(|ask| ask.helper.is_some());
                if let Some(running) = &event.background {
                    // A helper stopped at its prompt fires no hook of its own: a later turn's end no
                    // longer lists it. One never listed is another helper's, which is not listed
                    // while that one is.
                    self.0.retain_mut(|ask| {
                        let runs = asker(ask).is_some_and(|helper| running.contains(&helper));
                        let gone = !runs && (ask.listed || running.is_empty());
                        ask.listed |= runs;
                        !gone
                    });
                }
            }
            (Some("SessionEnd"), _) => self.0.clear(),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{AgentEventType, AgentHarness, AttachableId, HookToolCall};

    use super::*;

    fn hook(name: &str, helper: Option<&str>, call: Option<&str>, background: Option<&[&str]>) -> AgentHookEvent {
        AgentHookEvent::builder()
            .attachable_id(AttachableId::new("crew"))
            .harness(AgentHarness::ClaudeCode)
            .event_type(AgentEventType::NoChange)
            .hook_event(name.into())
            .maybe_helper(helper.map(|id| HelperAgent { id: id.into(), kind: None }))
            .maybe_tool_call(call.map(|call| HookToolCall { digest: call.into(), asks: Some(call.into()) }))
            .maybe_background(background.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect()))
            .build()
    }

    // A prompt is answered by its own call's hooks and its own agent's, and by no other's.
    #[test]
    fn only_its_own_agent_and_call_answer_a_prompt() {
        let mut asks = PermissionAsks::default();
        asks.observe(&hook("PermissionRequest", Some("a"), Some("rm"), None));
        for beside in [
            hook("PostToolUse", Some("b"), Some("rm"), None),
            hook("PostToolUse", Some("a"), Some("ls"), None),
            hook("PreToolUse", Some("a"), Some("rm"), None),
            hook("PostToolBatch", Some("b"), None, None),
            hook("PostToolBatch", None, None, None),
            hook("Notification", None, None, None),
            hook("UserPromptSubmit", None, None, None),
            hook("Interrupt", None, None, None),
            hook("Stop", None, None, None),
        ] {
            asks.observe(&beside);
            assert_eq!(asks.describe().as_deref(), Some("a helper agent asks permission for rm"), "{beside:?}");
        }
        asks.observe(&hook("PermissionRequest", None, Some("ls"), None));
        asks.observe(&hook("PostToolUse", Some("a"), Some("rm"), None));
        assert_eq!(asks.describe().as_deref(), Some("its agent asks permission for ls"), "the next one shows");
        asks.observe(&hook("Interrupt", None, None, None));
        assert!(asks.is_empty());
    }

    // A turn's end tells of the helpers that still run: one it once listed and no longer does was
    // stopped, and so was every one where it lists none. One it never listed may be a helper's helper.
    #[test]
    fn a_turns_end_tells_which_helpers_were_stopped() {
        for (ends, open) in [
            (&[&["a"][..], &["b"]][..], false),
            (&[&["a"], &["a", "b"]], true),
            (&[&["b"]], true),
            (&[&["b"], &["a"], &["b"]], false),
            (&[&[]], false),
        ] {
            let mut asks = PermissionAsks::default();
            asks.observe(&hook("PermissionRequest", Some("a"), Some("rm"), None));
            ends.iter().for_each(|running| asks.observe(&hook("Stop", None, None, Some(running))));
            assert_eq!(!asks.is_empty(), open, "{ends:?}");
        }
    }
}
