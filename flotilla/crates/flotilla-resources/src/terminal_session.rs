use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// The session of `role` in vessel launch `vessel`: the name its launches are of.
pub fn terminal_session_name(vessel: &str, role: &str) -> String {
    format!("terminal-{vessel}-{role}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalBrief {
    pub path: String,
    pub content: String,
    /// Pinned body digest for a brief written at convoy admission. Older
    /// terminal sessions retain their inline content for one fleet roll.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_digest: Option<String>,
    /// Additional checkout roots that receive the same durable brief. The
    /// session cwd still receives the canonical launch copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub copies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalCrewContext {
    pub namespace: String,
    pub convoy: String,
    /// The Vessel resource name.
    pub vessel_ref: String,
}

/// What keeps an agent that otherwise looks idle from taking a turn (#3460).
/// Attention is `Unobservable` or `NeedsInput` so delivery still refuses; this names why,
/// and the operator command that recovers it. Flotilla never clears the
/// composer itself: text there may be a person's draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScreenObstruction {
    /// The composer holds `chars` characters nobody submitted. `reply` keeps
    /// the text only when it is shaped like a terminal's answer to a query
    /// whose escape prefix was consumed (for example `6;24;9t`, the reply to
    /// CSI 16t). A person's draft is never copied out of the terminal: these
    /// surfaces replicate and are read more widely than the terminal is.
    ComposerText {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply: Option<String>,
        chars: usize,
    },
    /// The transcript is scrolled back ("Back to bottom"); the live composer
    /// is not where the screen classifier can read it.
    ScrolledBack,
    /// Codex is waiting for an operator to review hook trust.
    HookReview,
}

impl ScreenObstruction {
    /// The key that recovers the session, or None when an operator must review it.
    pub fn recovery_key(&self) -> Option<&'static str> {
        match self {
            Self::ComposerText { .. } => Some("C-u"),
            Self::ScrolledBack => Some("Escape"),
            Self::HookReview => None,
        }
    }

    /// The exact command, run inside the crew's environment.
    pub fn recovery_command(&self, session: &str) -> Option<String> {
        self.recovery_key().map(|key| format!("cleat send-keys {session} {key}"))
    }

    /// The attention label: the condition first, then how to recover it.
    pub fn describe(&self, session: &str) -> String {
        let command = self.recovery_command(session).unwrap_or_default();
        match self {
            Self::ComposerText { reply: Some(reply), .. } => format!(
                "idle, composer holds unsent text `{reply}` that looks like a stray terminal reply; \
                 clear it with `{command}` inside the crew's environment"
            ),
            Self::ComposerText { reply: None, chars } => format!(
                "idle, composer holds {chars} characters of unsent text; if nobody is drafting there, \
                 clear it with `{command}` inside the crew's environment"
            ),
            Self::ScrolledBack => {
                format!("idle, transcript scrolled back; return it to the bottom with `{command}` inside the crew's environment")
            }
            Self::HookReview => "needs input, Codex hook trust review; attach to the crew and review the hooks before continuing".into(),
        }
    }
}

/// The turns offered a session in a row that its terminal refused untyped (#4795): a refusal sends
/// nothing, so the turn waits and is offered again, and a screen that never lets one through would
/// otherwise keep its messages waiting with nothing said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryRefusals {
    /// When the first refusal in the row was seen.
    pub since: DateTime<Utc>,
    /// How many offers in the row were refused.
    pub attempts: u32,
    /// Why the last one was refused.
    pub reason: String,
}

impl DeliveryRefusals {
    /// Refusals in a row past which the crew needs a person: at the delivery's backoff (one second
    /// doubling to thirty) this is about three minutes of offers.
    pub const ATTENTION_AFTER: u32 = 10;

    /// One more refusal at `at` for `reason`, after `previous`.
    pub fn after(previous: Option<&Self>, at: DateTime<Utc>, reason: &str) -> Self {
        Self {
            since: previous.map_or(at, |previous| previous.since),
            attempts: previous.map_or(0, |previous| previous.attempts).saturating_add(1),
            reason: reason.to_owned(),
        }
    }

    /// Whether so many offers were refused in a row that a person must look at the terminal.
    pub fn need_attention(&self) -> bool {
        self.attempts >= Self::ATTENTION_AFTER
    }

    /// Why its crew needs a person, the same however many more turns are refused.
    pub fn evidence(&self, terminal: Option<&str>) -> String {
        self.describe_turns("every turn offered", terminal)
    }

    /// Why the session's messages wait, and, where it runs in terminal `terminal`, what a person can
    /// do about it.
    pub fn describe(&self, terminal: Option<&str>) -> String {
        self.describe_turns(&format!("{} turn{} in a row", self.attempts, if self.attempts == 1 { "" } else { "s" }), terminal)
    }

    fn describe_turns(&self, turns: &str, terminal: Option<&str>) -> String {
        let turns = format!("{turns} since {}", self.since.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        let reason = &self.reason;
        match terminal {
            Some(session) => format!(
                "its terminal refused {turns}, sending nothing: {reason}; something on the screen keeps the composer from reading empty (a survey, a dialog or \
                 unsent text): attach with `cleat attach {session}` and clear it"
            ),
            // A turn whose answer was lost may have been given to it.
            None => format!("its agent refused or did not answer {turns}: {reason}"),
        }
    }
}

/// Whether composer text has the shape of a terminal's reply to a query
/// after its `ESC [` prefix was consumed: optional `?`/`>`/`[`, numeric
/// parameters separated by `;`, and one final letter or `~`. Typed prose
/// essentially never has this shape.
pub fn looks_like_terminal_reply(text: &str) -> bool {
    let text = text.trim();
    let text = text.strip_prefix('[').unwrap_or(text);
    let text = text.strip_prefix(['?', '>']).unwrap_or(text);
    let Some(last) = text.chars().last() else { return false };
    let params = &text[..text.len() - last.len_utf8()];
    (last.is_ascii_alphabetic() || last == '~')
        && params.split(';').all(|param| !param.is_empty() && param.chars().all(|c| c.is_ascii_digit()))
        && params.contains(|c: char| c.is_ascii_digit())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAttentionState {
    Working,
    NeedsInput,
    Idle,
    Unobservable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalAttentionSource {
    Hook,
    Screen,
}

impl TerminalAttentionSource {
    /// Delay before a stall judge trusts an idle observation from this source.
    pub const fn idle_debounce(self) -> chrono::Duration {
        match self {
            Self::Hook => chrono::Duration::zero(),
            Self::Screen => chrono::Duration::seconds(5),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalOccupancy {
    Occupied,
    Vacant,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalAttention {
    pub state: TerminalAttentionState,
    pub as_of: DateTime<Utc>,
    pub source: TerminalAttentionSource,
}

impl TerminalAttention {
    // Replica refreshes run every 30 seconds. Leave room for observation
    // persistence, replication, and a delayed refresh before expiring it.
    pub const FRESH_FOR: chrono::Duration = chrono::Duration::seconds(120);
    pub const DEBOUNCE_FOR: chrono::Duration = chrono::Duration::seconds(5);

    pub fn is_stale_at(&self, now: DateTime<Utc>) -> bool {
        self.state != TerminalAttentionState::Unobservable && now.signed_duration_since(self.as_of) >= Self::FRESH_FOR
    }

    /// Whether persisting `incoming` would add information. Hook observations
    /// take precedence while fresh; identical observations are rate-limited.
    /// A hook is stamped as it arrives, so of two at one instant the later to
    /// arrive is the newer: a turn can start in the instant the last one ended.
    /// A screen is stamped before it is read, and adds nothing to its instant.
    pub fn should_replace_with(&self, incoming: &Self) -> bool {
        let newer = match incoming.source {
            TerminalAttentionSource::Hook => incoming.as_of >= self.as_of,
            TerminalAttentionSource::Screen => incoming.as_of > self.as_of,
        };
        if !newer {
            return false;
        }
        if self.source == TerminalAttentionSource::Hook
            && incoming.source == TerminalAttentionSource::Screen
            && !(self.state == TerminalAttentionState::Idle && incoming.state == TerminalAttentionState::Working)
            && self.state != TerminalAttentionState::Unobservable
            && !self.is_stale_at(incoming.as_of)
        {
            return false;
        }
        self.state != incoming.state
            || self.source != incoming.source
            || incoming.as_of.signed_duration_since(self.as_of) >= Self::DEBOUNCE_FOR
    }
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;
    use crate::{crew_sessions::sample, terminal_records::TerminalObservation};
    use flotilla_protocol::LifecycleReading;

    // #3460: replies to terminal queries whose `ESC [` prefix was consumed are
    // recognised; prose, placeholders and bare numbers are not.
    #[hegel::test]
    fn terminal_replies_are_recognised_and_prose_is_not(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(4));
        let params: Vec<String> = (0..count).map(|_| tc.draw(gs::integers::<u32>().min_value(0).max_value(9999)).to_string()).collect();
        let finals = ['t', 'R', 'c', 'n', '~', 'u'];
        let last = finals[tc.draw(gs::integers::<usize>().min_value(0).max_value(finals.len() - 1))];
        let prefix = ["", "[", "?", "[?", ">"][tc.draw(gs::integers::<usize>().min_value(0).max_value(4))];
        let reply = format!("{prefix}{}{last}", params.join(";"));
        assert!(looks_like_terminal_reply(&reply), "{reply}");
        for prose in ["", "t", "6;24;9", "fix the 2 tests", "Ask Codex to do anything", "6;;9t", "6;24;9tt", "1. Yes", "a;b;ct"] {
            assert!(!looks_like_terminal_reply(prose), "{prose}");
        }
    }

    // #3460: a screen read records or clears the obstruction even when the
    // attention it accompanies is unchanged; a read without a screen keeps it.
    // The obstruction names an idle crew only under screen Unobservable.
    #[test]
    fn screen_reads_record_the_idle_obstruction() {
        let at = Utc.timestamp_opt(100, 0).single().expect("time");
        let unobservable =
            TerminalAttention { state: TerminalAttentionState::Unobservable, as_of: at, source: TerminalAttentionSource::Screen };
        let stray = ScreenObstruction::ComposerText { reply: Some("6;24;9t".into()), chars: 7 };
        let mut observation = TerminalObservation::default();
        let mut observe = |obstruction| {
            observation.observe(Some(unobservable.clone()), obstruction, TerminalOccupancy::Vacant);
            let mut session = sample(LifecycleReading::Ready { identity: "pool-1".into() });
            session.observation = observation.clone();
            session
        };
        let session = observe(Some(Some(stray.clone())));
        assert_eq!(session.observation.idle_obstruction(), Some(&stray));
        let mut session = observe(None);
        assert_eq!(session.observation.screen_obstruction.as_ref(), Some(&stray), "no screen read keeps it");
        assert_eq!(session.attention(None), Some(flotilla_protocol::CrewAttention::IdleComposerText));
        let described = stray.describe("crew-session");
        assert!(described.starts_with("idle, composer holds unsent text `6;24;9t` that looks like a stray terminal reply"), "{described}");
        assert!(described.contains("`cleat send-keys crew-session C-u`"), "{described}");
        assert!(ScreenObstruction::ScrolledBack.describe("crew-session").contains("`cleat send-keys crew-session Escape`"));
        let draft = ScreenObstruction::ComposerText { reply: None, chars: 26 }.describe("crew-session");
        assert!(draft.starts_with("idle, composer holds 26 characters of unsent text; if nobody is drafting there"), "{draft}");
        // Hook evidence of a working agent hides the stale screen obstruction.
        session.observation.attention =
            Some(TerminalAttention { state: TerminalAttentionState::Working, as_of: at, source: TerminalAttentionSource::Hook });
        assert_eq!(session.observation.idle_obstruction(), None);
        let session = observe(Some(None));
        assert_eq!(session.observation.idle_obstruction(), None, "a clear screen read clears it");
        assert_eq!(session.attention(None), None, "nothing obstructs and no agent has reported");
    }

    // Hook review is visible as NeedsInput; stale obstructions are hidden after
    // a different attention reading. The serialized variant must round-trip.
    #[test]
    fn hook_review_obstruction_follows_screen_attention() {
        let at = Utc.timestamp_opt(100, 0).single().expect("time");
        let obstruction = ScreenObstruction::HookReview;
        assert_eq!(serde_json::from_str::<ScreenObstruction>(&serde_json::to_string(&obstruction).unwrap()).unwrap(), obstruction);
        let mut status = TerminalObservation {
            attention: Some(TerminalAttention {
                state: TerminalAttentionState::NeedsInput,
                as_of: at,
                source: TerminalAttentionSource::Screen,
            }),
            screen_obstruction: Some(obstruction.clone()),
            ..Default::default()
        };
        assert_eq!(status.attention_obstruction(), Some(&obstruction));
        assert!(obstruction.describe("crew-session").contains("Codex hook trust review"));
        assert_eq!(obstruction.recovery_command("crew-session"), None, "trust requires operator review");
        status.attention.as_mut().unwrap().source = TerminalAttentionSource::Hook;
        assert_eq!(status.attention_obstruction(), None);
        status.attention.as_mut().unwrap().source = TerminalAttentionSource::Screen;
        status.attention.as_mut().unwrap().state = TerminalAttentionState::Idle;
        assert_eq!(status.attention_obstruction(), None);
    }

    fn attention(state: TerminalAttentionState, source: TerminalAttentionSource, second: u32) -> TerminalAttention {
        let base = Utc.with_ymd_and_hms(2026, 7, 22, 12, 0, 0).single().expect("valid timestamp");
        TerminalAttention { state, source, as_of: base + chrono::Duration::seconds(i64::from(second)) }
    }

    #[test]
    fn fresh_hook_observation_wins_over_screen_fallback() {
        let hook = attention(TerminalAttentionState::NeedsInput, TerminalAttentionSource::Hook, 0);
        let screen = attention(TerminalAttentionState::Working, TerminalAttentionSource::Screen, 10);

        assert!(!hook.should_replace_with(&screen));
    }

    // #5356: a turn's end and the next turn's start can carry one instant.
    #[test]
    fn of_two_hooks_at_one_instant_the_later_to_arrive_stands() {
        use TerminalAttentionSource::{Hook, Screen};
        use TerminalAttentionState::{Idle, Working};
        let idle = attention(Idle, Hook, 1);
        assert!(idle.should_replace_with(&attention(Working, Hook, 1)));
        assert!(!idle.should_replace_with(&attention(Idle, Hook, 1)), "the same again adds nothing");
        assert!(!idle.should_replace_with(&attention(Working, Hook, 0)), "an earlier hook is older");
        assert!(!idle.should_replace_with(&attention(Working, Screen, 1)), "a screen read may have begun before the hook");
    }

    #[test]
    fn screen_activity_resumes_a_hook_idle_session() {
        let hook = attention(TerminalAttentionState::Idle, TerminalAttentionSource::Hook, 0);
        let screen = attention(TerminalAttentionState::Working, TerminalAttentionSource::Screen, 1);
        assert!(hook.should_replace_with(&screen));
        assert_eq!(hook.source.idle_debounce(), chrono::Duration::zero());
    }

    #[test]
    fn screen_idle_needs_short_debounce() {
        assert_eq!(TerminalAttentionSource::Screen.idle_debounce(), chrono::Duration::seconds(5));
    }

    #[test]
    fn stale_hook_observation_yields_to_screen_fallback() {
        let hook = attention(TerminalAttentionState::Working, TerminalAttentionSource::Hook, 0);
        let expiry_second = u32::try_from(TerminalAttention::FRESH_FOR.num_seconds()).expect("freshness fits test timestamp");
        let screen = attention(TerminalAttentionState::Idle, TerminalAttentionSource::Screen, expiry_second);

        assert!(hook.should_replace_with(&screen));
    }

    #[test]
    fn unobservable_hook_observation_yields_to_screen_fallback() {
        let hook = attention(TerminalAttentionState::Unobservable, TerminalAttentionSource::Hook, 30);
        let screen = attention(TerminalAttentionState::Working, TerminalAttentionSource::Screen, 31);

        assert!(hook.should_replace_with(&screen));
    }

    #[test]
    fn identical_observations_are_debounced() {
        let first = attention(TerminalAttentionState::Working, TerminalAttentionSource::Hook, 0);
        let too_soon = attention(TerminalAttentionState::Working, TerminalAttentionSource::Hook, 1);
        let refresh = attention(TerminalAttentionState::Working, TerminalAttentionSource::Hook, 5);

        assert!(!first.should_replace_with(&too_soon));
        assert!(first.should_replace_with(&refresh));
    }
}
