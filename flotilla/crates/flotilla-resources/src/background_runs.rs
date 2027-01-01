//! What an agent left running in the background as its turn ended (#6114), as its harness listed it.
//! While the agent's process lives, the harness starts a turn as soon as a run ends, a killed one
//! included, so the list stands until the next turn. It does not say that a run gets anywhere, and
//! nothing says anything of it once the agent has gone. In memory, as all a home observes of its terminals.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use flotilla_protocol::AgentHookEvent;

/// The runs an agent's last turn ended with: one or more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackgroundRuns {
    /// How many, and of what, for a person.
    what: String,
    /// When the turn ended.
    pub since: DateTime<Utc>,
}

impl BackgroundRuns {
    /// What the agent is left with by `event`, a hook of its terminal heard at `now`, where it was left with
    /// `held`. Only the main agent's turns count: a helper is one of the runs.
    pub fn after(held: Option<Self>, event: &AgentHookEvent, now: DateTime<Utc>) -> Option<Self> {
        if event.helper.is_some() {
            return held;
        }
        match event.hook_event.as_deref() {
            Some("Stop") => {
                // A harness that lists nothing does not say that nothing runs; either way none is known.
                let listed = event.background.as_ref().filter(|listed| !listed.is_empty())?;
                Some(Self { what: what(listed.len(), &event.background_kinds), since: now })
            }
            Some("UserPromptSubmit" | "StopFailure" | "Interrupt" | "SessionStart" | "SessionEnd") => None,
            _ => held,
        }
    }

    /// How many runs of what kind, and since when the agent waits for them.
    pub fn counted(&self) -> String {
        format!("{} since {}", self.what, self.since.format("%Y-%m-%d %H:%M UTC"))
    }

    /// What the agent waits for, for a person.
    pub fn describe(&self) -> String {
        format!("its own {}", self.counted())
    }
}

/// `count` runs of `kinds`, in words; kinds the harness gave for some only are not told.
fn what(count: usize, kinds: &[String]) -> String {
    let some = |count: usize, one: &str| format!("{count} {one}{}", if count == 1 { "" } else { "s" });
    let mut of = BTreeMap::<&str, usize>::new();
    for kind in kinds {
        let word = match kind.as_str() {
            "shell" => "shell",
            "monitor" => "watcher",
            "subagent" => "helper agent",
            _ => "other run",
        };
        *of.entry(word).or_default() += 1;
    }
    if kinds.len() != count || of.keys().eq(["other run"].iter()) {
        return some(count, "background run");
    }
    of.into_iter().map(|(word, count)| some(count, word)).collect::<Vec<_>>().join(" and ")
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::{AgentEventType, AgentHarness, AttachableId, HelperAgent};

    use super::*;

    fn hook(name: &str, runs: Option<&[&str]>) -> AgentHookEvent {
        AgentHookEvent::builder()
            .attachable_id(AttachableId::new("crew"))
            .harness(AgentHarness::ClaudeCode)
            .event_type(AgentEventType::NoChange)
            .hook_event(name.into())
            .maybe_background(runs.map(|kinds| (0..kinds.len()).map(|id| id.to_string()).collect()))
            .background_kinds(runs.unwrap_or_default().iter().map(|kind| (*kind).to_owned()).collect())
            .build()
    }

    fn left(event: &AgentHookEvent) -> Option<String> {
        BackgroundRuns::after(None, event, crate::clock::fixed()).map(|runs| runs.what)
    }

    #[test]
    fn a_turns_end_tells_how_many_runs_of_what_kind() {
        for (kinds, what) in [
            (&["shell", "shell"][..], "2 shells"),
            (&["monitor"], "1 watcher"),
            (&["shell", "subagent", "shell"], "1 helper agent and 2 shells"),
            (&["dream"], "1 background run"),
            (&["shell", "dream"], "1 other run and 1 shell"),
        ] {
            assert_eq!(left(&hook("Stop", Some(kinds))).as_deref(), Some(what));
        }
        let mut older = hook("Stop", Some(&["shell", "shell"]));
        older.background_kinds.clear();
        assert_eq!(left(&older).as_deref(), Some("2 background runs"), "an older hook client tells no kinds");
        assert_eq!(left(&hook("Stop", Some(&[]))), None);
        assert_eq!(left(&hook("Stop", None)), None);
    }

    // The list stands over what says nothing of the main agent's turn, and no longer.
    #[test]
    fn a_list_stands_until_the_next_turn() {
        let held = BackgroundRuns::after(None, &hook("Stop", Some(&["shell"])), crate::clock::fixed());
        let after = |event: &AgentHookEvent| BackgroundRuns::after(held.clone(), event, crate::clock::fixed());
        let mut of_helper = hook("PreToolUse", None);
        of_helper.helper = Some(HelperAgent { id: "a".into(), kind: None });
        for event in [hook("Notification", None), hook("statusLine", None), of_helper] {
            assert_eq!(after(&event), held, "{event:?}");
        }
        for name in ["UserPromptSubmit", "Stop", "StopFailure", "Interrupt", "SessionStart", "SessionEnd"] {
            assert_eq!(after(&hook(name, None)), None, "{name}");
        }
    }
}
