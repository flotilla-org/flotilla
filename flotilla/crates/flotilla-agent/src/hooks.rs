//! Agent hook event parsing and normalization.
//!
//! Each agent harness (Claude Code, Codex, Gemini, etc.) has its own native
//! hook format. This module provides a trait for normalizing native events
//! into a common `AgentHookEvent`, with parsers for Claude Code and Codex.

use flotilla_protocol::{AgentEventType, AgentHarness, HelperAgent, HookToolCall};
// Re-export protocol types used by callers of this module.
pub use flotilla_protocol::{AgentHookEvent, AgentStatus};
use serde::Deserialize;

/// Trait for harness-specific hook event parsing.
pub trait HarnessHookParser {
    /// Parse a native hook event into a normalized event type, session_id, and model.
    /// The attachable_id is resolved externally (from env or allocation).
    fn parse_event(&self, event_type: &str, payload: &[u8]) -> Result<ParsedHookEvent, String>;
}

/// The result of parsing a native hook payload — everything except the attachable_id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHookEvent {
    pub event_type: AgentEventType,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub transcript_path: Option<String>,
    pub native_codex_hook: bool,
    /// The harness's own notice that it stopped the turn on an error (#4906): Claude Code's
    /// `StopFailure`. Absent for every other hook.
    pub stop_notice: Option<String>,
    /// The prompt submitted (#5481): Codex's `UserPromptSubmit`. Absent for every other hook.
    pub prompt: Option<String>,
    /// The last prompt of the turn the hook is of (#6048): Claude Code's `prompt_id`.
    pub prompt_id: Option<String>,
    /// The usage windows the payload reported (#5045): Claude Code's status line input carries
    /// them. Empty for every other hook.
    pub usage: Vec<flotilla_protocol::UsageWindowReport>,
    /// The helper agent the hook is of (#6005); absent on the main agent's.
    pub helper: Option<HelperAgent>,
    /// The tool call the hook is about (#6005), where it names one.
    pub tool_call: Option<HookToolCall>,
    /// What still runs in the background as a turn ends (#6005): Claude Code's `Stop`.
    pub background: Option<Vec<String>>,
    /// What kind of run each of `background` is (#6114), where the harness says.
    pub background_kinds: Vec<String>,
}

// ---------- Claude Code parser ----------

pub struct ClaudeCodeParser;

pub struct CodexParser;

#[derive(Deserialize)]
struct CodexNativePayload {
    session_id: String,
    hook_event_name: String,
    cwd: String,
    model: Option<String>,
    agent_id: Option<String>,
    transcript_path: Option<String>,
    prompt: Option<String>,
}

impl HarnessHookParser for CodexParser {
    fn parse_event(&self, event_type: &str, payload: &[u8]) -> Result<ParsedHookEvent, String> {
        let (native, normalized) = if event_type == "subagent-stop" {
            ("SubagentStop", AgentEventType::NoChange)
        } else {
            CODEX_HOOK_SUBSCRIPTIONS
                .iter()
                .find(|(_, event, _)| *event == event_type)
                .map(|(native, _, normalized)| (*native, normalized.clone()))
                .ok_or_else(|| format!("unknown Codex event type: {event_type}"))?
        };
        let parsed: CodexNativePayload =
            serde_json::from_slice(payload).map_err(|error| format!("failed to parse Codex hook payload: {error}"))?;
        if parsed.session_id.is_empty() || parsed.hook_event_name != native {
            return Err("Codex hook requires a session_id and matching hook_event_name".into());
        }
        // Child tool/prompt hooks carry the parent's session_id. They must
        // not change the parent's lifecycle or acknowledge its held input.
        let event_type = if parsed.agent_id.is_some() { AgentEventType::NoChange } else { normalized };
        Ok(ParsedHookEvent {
            event_type,
            session_id: Some(parsed.session_id),
            model: parsed.model,
            cwd: Some(parsed.cwd),
            transcript_path: parsed.transcript_path,
            native_codex_hook: true,
            stop_notice: None,
            prompt: parsed.prompt.filter(|_| parsed.agent_id.is_none()),
            prompt_id: None,
            usage: Vec::new(),
            helper: None,
            tool_call: None,
            background: None,
            background_kinds: Vec::new(),
        })
    }
}

/// Common fields present in every Claude Code hook stdin payload.
#[derive(Default, Deserialize)]
struct ClaudeCommonPayload {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    prompt_id: Option<String>,
    /// The helper agent the hook is of, and its kind: absent on the main agent's hooks. The
    /// session id is the main agent's either way.
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    agent_type: Option<String>,
}

/// SessionStart-specific fields.
#[derive(Deserialize)]
struct ClaudeSessionStartPayload {
    #[serde(flatten)]
    common: ClaudeCommonPayload,
    #[serde(default)]
    model: Option<String>,
}

/// Notification-specific fields.
#[derive(Deserialize)]
struct ClaudeNotificationPayload {
    #[serde(flatten)]
    common: ClaudeCommonPayload,
    #[serde(default)]
    notification_type: Option<String>,
}

/// StopFailure-specific fields: the error's category, its details and the harness's last
/// message, which for an API error is the notice it showed in place of a reply.
#[derive(Deserialize)]
struct ClaudeStopFailurePayload {
    #[serde(flatten)]
    common: ClaudeCommonPayload,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    error_details: Option<String>,
    #[serde(default)]
    last_assistant_message: Option<String>,
}

impl ClaudeStopFailurePayload {
    /// The notice as the harness wrote it: its last message, else the error's details, else the
    /// error's category. A StopFailure always reports a stopped turn, so it always has one.
    fn notice(&self) -> String {
        let present = |text: &Option<String>| text.as_deref().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned);
        present(&self.last_assistant_message)
            .or_else(|| present(&self.error_details))
            .or_else(|| present(&self.error))
            .unwrap_or_else(|| "the harness stopped its turn on an error".to_owned())
    }
}

impl ParsedHookEvent {
    /// A Claude Code hook that reports `event_type` and only what every hook's payload carries.
    fn claude(event_type: AgentEventType, common: ClaudeCommonPayload) -> Self {
        let kind = common.agent_type.filter(|kind| !kind.is_empty());
        Self {
            event_type,
            session_id: common.session_id,
            model: None,
            cwd: common.cwd,
            transcript_path: None,
            native_codex_hook: false,
            stop_notice: None,
            prompt: None,
            prompt_id: common.prompt_id,
            usage: Vec::new(),
            helper: common.agent_id.map(|id| HelperAgent { id, kind }),
            tool_call: None,
            background: None,
            background_kinds: Vec::new(),
        }
    }
}

/// Claude Code's `payload` for its hook `hook`.
fn claude_payload<'a, T: Deserialize<'a>>(hook: &str, payload: &'a [u8]) -> Result<T, String> {
    serde_json::from_slice(payload).map_err(|error| format!("failed to parse {hook} payload: {error}"))
}

/// The tool-specific fields of a Claude Code hook about one call. `PermissionRequest` names no
/// `tool_use_id`, so the tool and its input are what tell one call's hooks from another's.
#[derive(Deserialize)]
struct ClaudeToolPayload {
    #[serde(flatten)]
    common: ClaudeCommonPayload,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    tool_input: serde_json::Value,
    // Only explicit abort evidence means Interrupted. Older or ordinary failure payloads must
    // remain informational.
    #[serde(default)]
    is_interrupt: bool,
}

impl ClaudeToolPayload {
    /// The call, with what it would do where its permission is `asked`.
    fn call(&self, asked: bool) -> Option<HookToolCall> {
        use sha2::Digest;
        let tool = self.tool_name.as_deref()?;
        let digest = format!("{:x}", sha2::Sha256::digest(format!("{tool}\n{}", self.tool_input)));
        Some(HookToolCall { digest, asks: asked.then(|| self.asks(tool)) })
    }

    /// What the call would do, in a line of bounded length: the tool, and the input that says it best.
    fn asks(&self, tool: &str) -> String {
        const ASKS_CHARS: usize = 200;
        let said = ["command", "file_path", "url", "query", "description"].iter().find_map(|field| self.tool_input.get(field)?.as_str());
        let said = said.or_else(|| self.tool_input.pointer("/questions/0/question")?.as_str()).unwrap_or_default();
        let said = said.split(|c: char| c.is_whitespace() || c.is_control()).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
        match said.char_indices().nth(ASKS_CHARS) {
            Some((end, _)) => format!("{tool}: {}…", &said[..end]),
            None if said.is_empty() => tool.to_owned(),
            None => format!("{tool}: {said}"),
        }
    }
}

/// Stop-specific fields.
#[derive(Deserialize)]
struct ClaudeStopPayload {
    #[serde(flatten)]
    common: ClaudeCommonPayload,
    /// What still runs in the background; a helper's id is its `agent_id`.
    #[serde(default)]
    background_tasks: Option<Vec<ClaudeBackgroundTask>>,
}

#[derive(Deserialize)]
struct ClaudeBackgroundTask {
    id: String,
    /// `shell`, `monitor` (a watcher) or `subagent` (CLAUDE_CODE_VERIFIED 2.1.354).
    #[serde(rename = "type")]
    kind: Option<String>,
}

impl HarnessHookParser for ClaudeCodeParser {
    fn parse_event(&self, event_type: &str, payload: &[u8]) -> Result<ParsedHookEvent, String> {
        match event_type {
            "session-start" => {
                let parsed: ClaudeSessionStartPayload = claude_payload("SessionStart", payload)?;
                Ok(ParsedHookEvent { model: parsed.model, ..ParsedHookEvent::claude(AgentEventType::Started, parsed.common) })
            }
            "session-end" => Ok(ParsedHookEvent::claude(AgentEventType::Ended, claude_payload("SessionEnd", payload)?)),
            "user-prompt-submit" => Ok(ParsedHookEvent::claude(AgentEventType::Active, claude_payload("UserPromptSubmit", payload)?)),
            "pre-tool-use" | "post-tool-use" | "post-tool-use-failure" | "permission-request" => {
                let parsed: ClaudeToolPayload = claude_payload("tool hook", payload)?;
                let asked = event_type == "permission-request";
                let reports = match event_type {
                    // Claude Code is about to show the prompt; `Notification` follows some six
                    // seconds later, and names no agent (CLAUDE_CODE_VERIFIED 2.1.354).
                    "permission-request" => AgentEventType::WaitingForPermission,
                    "post-tool-use-failure" if parsed.is_interrupt => AgentEventType::Interrupted,
                    "post-tool-use-failure" => AgentEventType::NoChange,
                    _ => AgentEventType::ToolActive,
                };
                Ok(ParsedHookEvent { tool_call: parsed.call(asked), ..ParsedHookEvent::claude(reports, parsed.common) })
            }
            // Every call of one model message has resolved, the refused ones among them: the only
            // hook a refused helper's call fires (CLAUDE_CODE_VERIFIED 2.1.354).
            "post-tool-batch" => Ok(ParsedHookEvent::claude(AgentEventType::NoChange, claude_payload("PostToolBatch", payload)?)),
            // A person ended the main agent's turn, as by refusing its call with Esc: no Stop
            // follows (CLAUDE_CODE_VERIFIED 2.1.354).
            "interrupt" => Ok(ParsedHookEvent::claude(AgentEventType::Interrupted, claude_payload("Interrupt", payload)?)),
            "stop" => {
                let parsed: ClaudeStopPayload = claude_payload("Stop", payload)?;
                let tasks = parsed.background_tasks.as_deref();
                let background = tasks.map(|tasks| tasks.iter().map(|task| task.id.clone()).collect());
                let background_kinds = tasks.unwrap_or_default().iter().filter_map(|task| task.kind.clone()).collect();
                Ok(ParsedHookEvent { background, background_kinds, ..ParsedHookEvent::claude(AgentEventType::Idle, parsed.common) })
            }
            "stop-failure" => {
                // Claude Code fires StopFailure in place of Stop when a turn ends on an API error
                // (CLAUDE_CODE_VERIFIED 2.1.354, as at 2.1.337): the turn has stopped, so the agent is idle, and
                // `last_assistant_message` is the notice the harness showed, such as a usage
                // limit's "You've hit your weekly limit · resets Dec 20, 6pm (UTC)".
                let parsed: ClaudeStopFailurePayload = claude_payload("StopFailure", payload)?;
                let stop_notice = Some(parsed.notice());
                Ok(ParsedHookEvent { stop_notice, ..ParsedHookEvent::claude(AgentEventType::Idle, parsed.common) })
            }
            "notification" => {
                let parsed: ClaudeNotificationPayload = claude_payload("Notification", payload)?;
                let event_type = if matches!(
                    parsed.notification_type.as_deref(),
                    Some("permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input")
                ) {
                    AgentEventType::WaitingForPermission
                } else {
                    AgentEventType::NoChange
                };
                Ok(ParsedHookEvent::claude(event_type, parsed.common))
            }
            CLAUDE_CODE_STATUS_LINE_EVENT => {
                // The status line's input (#5045): not a hook, and no change to the agent's
                // activity; only the usage windows it carries are read.
                let input: serde_json::Value = claude_payload("status line", payload)?;
                let usage = crate::usage::claude_code_status_line_usage(&input);
                Ok(ParsedHookEvent { usage, ..ParsedHookEvent::claude(AgentEventType::NoChange, ClaudeCommonPayload::default()) })
            }
            other => Err(format!("unknown Claude Code event type: {other}")),
        }
    }
}

/// The Claude Code hook events Flotilla subscribes to: the native hook name, the
/// matcher that narrows it, and the `flotilla hook claude-code <event>` argument
/// it dispatches to.
///
/// This table lives next to [`ClaudeCodeParser`] on purpose. It is the only
/// producer of Flotilla's hook configuration — both the `flotilla hooks install`
/// CLI and the managed-crew adapter render from it — so a subscription can never
/// drift away from the parser arm that has to handle it. The
/// `every_subscription_has_a_parser_arm` test enforces that.
const CLAUDE_CODE_HOOK_SUBSCRIPTIONS: &[ClaudeCodeHookSubscription] = &[
    ClaudeCodeHookSubscription { hook: "SessionStart", matcher: "", event: "session-start" },
    ClaudeCodeHookSubscription { hook: "SessionEnd", matcher: "", event: "session-end" },
    ClaudeCodeHookSubscription { hook: "UserPromptSubmit", matcher: "", event: "user-prompt-submit" },
    ClaudeCodeHookSubscription { hook: "PreToolUse", matcher: "", event: "pre-tool-use" },
    ClaudeCodeHookSubscription { hook: "PostToolUse", matcher: "", event: "post-tool-use" },
    ClaudeCodeHookSubscription { hook: "PostToolUseFailure", matcher: "", event: "post-tool-use-failure" },
    ClaudeCodeHookSubscription { hook: "PermissionRequest", matcher: "", event: "permission-request" },
    ClaudeCodeHookSubscription { hook: "PostToolBatch", matcher: "", event: "post-tool-batch" },
    ClaudeCodeHookSubscription { hook: "Interrupt", matcher: "", event: "interrupt" },
    ClaudeCodeHookSubscription { hook: "Stop", matcher: "", event: "stop" },
    ClaudeCodeHookSubscription { hook: "StopFailure", matcher: "", event: "stop-failure" },
    ClaudeCodeHookSubscription { hook: "Notification", matcher: "permission_prompt", event: "notification" },
    ClaudeCodeHookSubscription { hook: "Notification", matcher: "elicitation_dialog", event: "notification" },
    ClaudeCodeHookSubscription { hook: "Notification", matcher: "elicitation_url_dialog", event: "notification" },
    ClaudeCodeHookSubscription { hook: "Notification", matcher: "agent_needs_input", event: "notification" },
];

struct ClaudeCodeHookSubscription {
    hook: &'static str,
    matcher: &'static str,
    event: &'static str,
}

/// The `flotilla hook claude-code <event>` argument Flotilla's status line command passes
/// (#5045). Claude Code runs the status line on its own triggers, not as a hook, so it is no
/// subscription; it is recorded under the native name [`CLAUDE_CODE_STATUS_LINE`].
pub const CLAUDE_CODE_STATUS_LINE_EVENT: &str = "status-line";
/// The settings key, and the cause recorded, for Claude Code's status line.
pub const CLAUDE_CODE_STATUS_LINE: &str = "statusLine";

/// Marks a hook command as Flotilla's, so installers can recognise entries they
/// own without re-parsing the command line.
pub const CLAUDE_CODE_HOOK_COMMAND_PREFIX: &str = "flotilla hook claude-code";

/// The environment variable carrying a session's hook credential to Claude Code's HTTP
/// hooks. Claude Code interpolates only the variables a hook lists in `allowedEnvVars`,
/// and refuses to interpolate variables it treats as its own credentials, so the name is
/// Flotilla's own.
pub const CLAUDE_CODE_HOOK_TOKEN_ENV: &str = "FLOTILLA_HOOK_TOKEN";
/// The environment variable naming the base URL of flotillad's Claude Code hook routes on
/// its loopback listener; each event posts to `<base>/<event>`.
pub const CLAUDE_CODE_HOOK_URL_ENV: &str = "FLOTILLA_HOOK_URL";

/// Claude Code hook events that accept only `command` and `mcp_tool` hooks.
const CLAUDE_CODE_COMMAND_ONLY_HOOKS: &[&str] = &["SessionStart", "Setup"];

/// How a Claude Code session delivers Flotilla's hook events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeCodeHookTransport<'a> {
    /// One `flotilla hook claude-code <event>` process per event.
    Command,
    /// HTTP POSTs to flotillad's hook routes under this base URL, authenticated by
    /// [`CLAUDE_CODE_HOOK_TOKEN_ENV`]. Events that do not support HTTP hooks stay commands.
    Http { base_url: &'a str },
}

impl<'a> ClaudeCodeHookTransport<'a> {
    /// HTTP when a launch environment carries both the hook URL and the hook token;
    /// otherwise commands.
    pub fn from_environment(environment: &'a [(String, String)]) -> Self {
        let value = |name: &str| environment.iter().find(|(key, value)| key == name && !value.is_empty()).map(|(_, value)| value.as_str());
        match (value(CLAUDE_CODE_HOOK_URL_ENV), value(CLAUDE_CODE_HOOK_TOKEN_ENV)) {
            (Some(base_url), Some(_)) => Self::Http { base_url },
            _ => Self::Command,
        }
    }

    /// Whether Claude Code posts `event` (a `flotilla hook claude-code <event>` argument) to
    /// the HTTP route under this transport; otherwise it runs the hook command.
    pub fn posts(self, event: &str) -> bool {
        matches!(self, Self::Http { .. })
            && CLAUDE_CODE_HOOK_SUBSCRIPTIONS
                .iter()
                .find(|subscription| subscription.event == event)
                .is_some_and(|subscription| !CLAUDE_CODE_COMMAND_ONLY_HOOKS.contains(&subscription.hook))
    }

    fn handler(self, subscription: &ClaudeCodeHookSubscription) -> serde_json::Value {
        match self {
            Self::Http { base_url } if !CLAUDE_CODE_COMMAND_ONLY_HOOKS.contains(&subscription.hook) => serde_json::json!({
                "type": "http",
                "url": format!("{}/{}", base_url.trim_end_matches('/'), subscription.event),
                "headers": { "Authorization": format!("Bearer ${CLAUDE_CODE_HOOK_TOKEN_ENV}") },
                "allowedEnvVars": [CLAUDE_CODE_HOOK_TOKEN_ENV],
            }),
            _ => serde_json::json!({ "type": "command", "command": format!("{CLAUDE_CODE_HOOK_COMMAND_PREFIX} {}", subscription.event) }),
        }
    }
}

/// The `hooks` object Flotilla installs into Claude Code settings.
pub fn claude_code_hook_entries() -> serde_json::Value {
    claude_code_hook_entries_over(ClaudeCodeHookTransport::Command)
}

/// The `hooks` object for a transport.
pub fn claude_code_hook_entries_over(transport: ClaudeCodeHookTransport<'_>) -> serde_json::Value {
    let mut entries = serde_json::Map::new();
    for subscription in CLAUDE_CODE_HOOK_SUBSCRIPTIONS {
        entries
            .entry(subscription.hook.to_string())
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
            .expect("hook entries are arrays")
            .push(serde_json::json!({ "matcher": subscription.matcher, "hooks": [transport.handler(subscription)] }));
    }
    serde_json::Value::Object(entries)
}

/// A complete Claude Code settings document carrying only Flotilla's hooks.
///
/// Managed crew sessions load this through `claude --settings <path>`, which
/// layers on top of the user's own settings for one invocation instead of
/// mutating them.
pub fn claude_code_hook_settings() -> serde_json::Value {
    claude_code_hook_settings_over(ClaudeCodeHookTransport::Command)
}

/// [`claude_code_hook_settings`] for a transport.
///
/// It also sets the session's status line to Flotilla's command, which hands Claude Code's
/// status line input to the daemon for the usage windows it carries (#5045). A status line is
/// always a command, whatever the hooks' transport: Claude Code offers no other kind.
pub fn claude_code_hook_settings_over(transport: ClaudeCodeHookTransport<'_>) -> serde_json::Value {
    serde_json::json!({
        "hooks": claude_code_hook_entries_over(transport),
        CLAUDE_CODE_STATUS_LINE: {
            "type": "command",
            "command": format!("{CLAUDE_CODE_HOOK_COMMAND_PREFIX} {CLAUDE_CODE_STATUS_LINE_EVENT}"),
        },
    })
}

/// Look up the parser for a given harness name.
pub fn parser_for_harness(harness: &str) -> Result<(AgentHarness, Box<dyn HarnessHookParser>), String> {
    match harness {
        "claude-code" => Ok((AgentHarness::ClaudeCode, Box::new(ClaudeCodeParser))),
        "codex" => Ok((AgentHarness::Codex, Box::new(CodexParser))),
        other => Err(format!("unknown harness: {other}")),
    }
}

/// The name [`parser_for_harness`] reads `harness`'s hooks by, for a harness whose hooks it reads.
pub fn hook_harness_name(harness: &AgentHarness) -> Option<&'static str> {
    match harness {
        AgentHarness::ClaudeCode => Some("claude-code"),
        AgentHarness::Codex => Some("codex"),
        AgentHarness::Gemini | AgentHarness::OpenCode => None,
    }
}

/// One native hook event as Flotilla records it, built the same way wherever it arrives:
/// `flotilla hook <harness> <event>` with its stdin, an HTTP hook route with its body, or a
/// dummy crew's scripted hooks. `harness`'s parser reads `payload`; a managed `terminal` names
/// the agent, otherwise `explicit_id` or a fresh attachable does.
pub fn hook_event(
    harness: &str,
    event: &str,
    payload: &[u8],
    terminal: Option<flotilla_protocol::AgentHookTerminalRef>,
    explicit_id: Option<&str>,
) -> Result<AgentHookEvent, String> {
    let (harness, parser) = parser_for_harness(harness)?;
    let parsed = parser.parse_event(event, payload)?;
    let attachable_id = crate::attachable::terminal_hook_id(explicit_id, terminal.as_ref());
    let cause = hook_event_name(&harness, event).map(str::to_owned);
    Ok(AgentHookEvent::builder()
        .attachable_id(attachable_id)
        .harness(harness)
        .maybe_hook_event(cause)
        .event_type(parsed.event_type)
        .maybe_session_id(parsed.session_id)
        .maybe_model(parsed.model)
        .maybe_cwd(parsed.cwd)
        .maybe_transcript_path(parsed.transcript_path)
        .native_codex_hook(parsed.native_codex_hook)
        .maybe_stop_notice(parsed.stop_notice)
        .maybe_prompt(parsed.prompt)
        .maybe_prompt_id(parsed.prompt_id)
        .usage(parsed.usage)
        .maybe_helper(parsed.helper)
        .maybe_tool_call(parsed.tool_call)
        .maybe_background(parsed.background)
        .background_kinds(parsed.background_kinds)
        .maybe_terminal(terminal)
        .build())
}

/// Native command input schema: openai/codex [`crate::adapter::CODEX_VERIFIED`],
/// codex-rs/hooks/src/schema.rs. SubagentStop is deliberately not subscribed:
/// its session_id belongs to the parent, whose turn is still running. It is
/// still parsed as NoChange in case an external configuration subscribes it.
const CODEX_HOOK_SUBSCRIPTIONS: &[(&str, &str, AgentEventType)] = &[
    ("SessionStart", "session-start", AgentEventType::Started),
    ("SessionEnd", "session-end", AgentEventType::Ended),
    ("UserPromptSubmit", "user-prompt-submit", AgentEventType::Active),
    ("PreToolUse", "pre-tool-use", AgentEventType::ToolActive),
    ("PostToolUse", "post-tool-use", AgentEventType::ToolActive),
    ("Stop", "stop", AgentEventType::Idle),
    ("Interrupt", "interrupt", AgentEventType::Interrupted),
];

/// Invocation overrides that wire Flotilla's native hooks.
pub fn codex_hook_overrides() -> Vec<String> {
    let mut overrides = vec!["features.hooks=true".into()];
    for (native, event, _) in CODEX_HOOK_SUBSCRIPTIONS {
        overrides.push(format!("hooks.{native}=[{{hooks=[{{type=\"command\",command=\"flotilla hook codex {event}\"}}]}}]"));
    }
    // Codex splits CLI override paths on dots without unquoting components.
    // Put path-bearing keys inside an inline table rather than the dotted path.
    // CODEX_VERIFIED codex-rs/hooks/src/engine/discovery.rs:
    // config_toml_source_path(SessionFlags) and synthetic_layer_path define this.
    let source = if cfg!(windows) { r"C:\<session-flags>\config.toml" } else { "/<session-flags>/config.toml" };
    let states = CODEX_HOOK_SUBSCRIPTIONS
        .iter()
        .map(|(native, event, _)| {
            let key = codex_hook_state_key(source, event, 0);
            format!("{key:?}={{enabled=true,trusted_hash={:?}}}", codex_hook_hash(native, event))
        })
        .collect::<Vec<_>>()
        .join(",");
    overrides.push(format!("hooks.state={{{states}}}"));
    overrides
}

// Codex sources at the CODEX_VERIFIED release tag:
// codex-rs/hooks/src/engine/discovery.rs normalize_command_hook: SessionEnd and Interrupt
// default to 1s; all others 600s. hook_hash fingerprints the event label and normalized
// matcher group, not source/index.
// codex-rs/protocol/src/hooks.rs HookHandlerConfig::Command defaults async=false and all
// optional fields to None. Our matcher and optional fields are absent; TOML serialization
// omits None fields.
// codex-rs/config/src/fingerprint.rs version_for_toml hashes sorted-key JSON with SHA-256.
fn codex_hook_hash(native: &str, event: &str) -> String {
    use sha2::{Digest, Sha256};
    let identity = serde_json::json!({
        "event_name": event.replace('-', "_"),
        "hooks": [{"type": "command", "command": format!("flotilla hook codex {event}"),
            "timeout": if matches!(native, "SessionEnd" | "Interrupt") { 1 } else { 600 }, "async": false}],
    });
    format!("sha256:{:x}", Sha256::digest(serde_json::to_vec(&identity).expect("hook identity")))
}

fn codex_hook_state_key(source: &str, event: &str, group: usize) -> String {
    format!("{source}:{}:{group}:0", event.replace('-', "_"))
}

/// Install/remove only Flotilla's handlers, preserving other native hooks.
pub fn update_codex_hooks(document: &mut toml_edit::DocumentMut, install: bool, source: &std::path::Path) -> Result<(), String> {
    use toml_edit::{Array, InlineTable, Item, Value};
    if install {
        if document.get("hooks").is_none() {
            document["hooks"] = Item::Table(toml_edit::Table::new());
        }
        if document.get("features").is_none() {
            document["features"] = Item::Table(toml_edit::Table::new());
        }
        let features = document["features"].as_table_like_mut().ok_or("Codex features must be a table")?;
        features.insert("hooks", toml_edit::value(true));
    }
    let Some(hooks) = document.get_mut("hooks") else { return Ok(()) };
    let hooks = hooks.as_table_like_mut().ok_or("Codex hooks must be a table")?;
    // Codex discovery uses the configured User file path verbatim, not its
    // canonical symlink target. Keep that spelling for trust identity.
    // Clear only our matching trust records; matcher indices are kept stable.
    if let Some(state) = hooks.get_mut("state") {
        let state = state.as_table_like_mut().ok_or("Codex hook state must be a table")?;
        let owned = state
            .iter()
            .filter(|(key, value)| {
                CODEX_HOOK_SUBSCRIPTIONS.iter().any(|(native, event, _)| {
                    key.starts_with(&format!("{}:{}:", source.display(), event.replace('-', "_")))
                        && value.get("trusted_hash").and_then(Item::as_str) == Some(codex_hook_hash(native, event).as_str())
                })
            })
            .map(|(key, _)| key.to_string())
            .collect::<Vec<_>>();
        for key in owned {
            state.remove(&key);
        }
    }
    let mut states = Vec::new();
    for (native, event, _) in CODEX_HOOK_SUBSCRIPTIONS {
        if !install && hooks.get(native).is_none() {
            continue;
        }
        if hooks.get(native).is_none() {
            hooks.insert(native, toml_edit::value(Array::new()));
        }
        let event_item = hooks.get_mut(native).expect("event");
        event_item.make_value();
        let groups = event_item.as_array_mut().ok_or("Codex hook event must be an array")?;
        for group in groups.iter_mut() {
            let group = group.as_inline_table_mut().ok_or("Codex hook matcher must be a table")?;
            if let Some(handlers) = group.get_mut("hooks") {
                let handlers = handlers.as_array_mut().ok_or("Codex hook handlers must be an array")?;
                handlers.retain(|handler| {
                    !handler.as_inline_table().and_then(|h| h.get("command")).and_then(Value::as_str).is_some_and(|command| {
                        command
                            .strip_prefix("flotilla hook codex ")
                            .is_some_and(|event| CODEX_HOOK_SUBSCRIPTIONS.iter().any(|(_, known, _)| *known == event))
                    })
                });
            }
        }
        // Keep matcher positions stable: Codex's trust keys include their indices.
        let reusable = groups
            .iter()
            .position(|group| group.as_inline_table().and_then(|g| g.get("hooks")).and_then(Value::as_array).is_some_and(Array::is_empty));
        if install {
            states.push((
                codex_hook_state_key(&source.display().to_string(), event, reusable.unwrap_or(groups.len())),
                codex_hook_hash(native, event),
            ));
            let mut handler = InlineTable::new();
            handler.insert("type", "command".into());
            handler.insert("command", format!("flotilla hook codex {event}").into());
            let mut handlers = Array::new();
            handlers.push(handler);
            let mut group = InlineTable::new();
            group.insert("hooks", handlers.into());
            if let Some(index) = reusable {
                groups.replace(index, group);
            } else {
                groups.push(group);
            }
        }
    }
    if install {
        if hooks.get("state").is_none() {
            hooks.insert("state", Item::Table(toml_edit::Table::new()));
        }
        let state = hooks.get_mut("state").expect("state").as_table_like_mut().ok_or("Codex hook state must be a table")?;
        for (key, hash) in states {
            let mut trust = InlineTable::new();
            trust.insert("enabled", true.into());
            trust.insert("trusted_hash", hash.into());
            state.insert(&key, toml_edit::value(trust));
        }
    }
    Ok(())
}

/// The native hook name for the configured command/HTTP event argument.
/// Configuration and cause attribution share the subscription tables.
pub fn hook_event_name(harness: &AgentHarness, event: &str) -> Option<&'static str> {
    match harness {
        AgentHarness::ClaudeCode => CLAUDE_CODE_HOOK_SUBSCRIPTIONS
            .iter()
            .find(|s| s.event == event)
            .map(|s| s.hook)
            .or_else(|| (event == CLAUDE_CODE_STATUS_LINE_EVENT).then_some(CLAUDE_CODE_STATUS_LINE)),
        AgentHarness::Codex => CODEX_HOOK_SUBSCRIPTIONS.iter().find(|(_, e, _)| *e == event).map(|(native, _, _)| *native),
        _ => None,
    }
}

/// When the limit a harness's stop notice names resets, as the notice states it (#4906): Claude
/// Code's usage-limit notice ends `resets <time>`, with `<time>` written as its client formats a
/// reset (CLAUDE_CODE_VERIFIED 2.1.354, as at 2.1.337): `6pm (UTC)` or `6:30pm (UTC)` within a day of `now`,
/// otherwise `Dec 20, 6pm (UTC)`, with the year only when it is not `now`'s.
///
/// Read from the notice, never derived: a notice with no reset time, or one stated in a zone other
/// than UTC, which this build cannot place without a zone database, resets at no known time.
pub fn stop_notice_resets_at(
    notice: &str,
    now: flotilla_protocol::result_set::Timestamp,
) -> Option<flotilla_protocol::result_set::Timestamp> {
    const DAY: i64 = 86_400;
    let (_, after) = notice.rsplit_once("resets ")?;
    let stated = after.split(" \u{b7} ").next()?.trim();
    let (when, zone) = stated.strip_suffix(')')?.rsplit_once(" (")?;
    if zone != "UTC" {
        return None;
    }
    let mut parts = when.split(", ").collect::<Vec<_>>();
    let clock = parts.pop()?;
    let (clock, afternoon) = match (clock.strip_suffix("am"), clock.strip_suffix("pm")) {
        (Some(clock), _) => (clock, false),
        (_, Some(clock)) => (clock, true),
        _ => return None,
    };
    let (hour, minute) = match clock.split_once(':') {
        Some((hour, minute)) => (hour.parse::<i64>().ok()?, minute.parse::<i64>().ok()?),
        None => (clock.parse::<i64>().ok()?, 0),
    };
    if !(1..=12).contains(&hour) || !(0..60).contains(&minute) {
        return None;
    }
    let time = (hour % 12 + if afternoon { 12 } else { 0 }) * 3_600 + minute * 60;
    let now_seconds = now.timestamp();
    let today = now_seconds.div_euclid(DAY);
    let day = match parts.as_slice() {
        // Within a day: the next such time after `now`.
        [] => {
            let at = today * DAY + time;
            return flotilla_protocol::result_set::Timestamp::from_timestamp(if at <= now_seconds { at + DAY } else { at }, 0);
        }
        [date] => civil_day(date, civil_year(today))?,
        [date, year] => civil_day(date, year.parse().ok()?)?,
        _ => return None,
    };
    flotilla_protocol::result_set::Timestamp::from_timestamp(day * DAY + time, 0)
}

/// The days since 1970-01-01 of `Dec 20` in `year`.
fn civil_day(date: &str, year: i64) -> Option<i64> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let (month, day) = date.split_once(' ')?;
    let month = i64::try_from(MONTHS.iter().position(|name| *name == month)? + 1).ok()?;
    let day = day.parse::<i64>().ok().filter(|day| (1..=31).contains(day))?;
    // Days from the civil date (H. Hinnant's algorithm), on the proleptic Gregorian calendar.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let of_cycle = of_era * 365 + of_era / 4 - of_era / 100 + of_year;
    Some(era * 146_097 + of_cycle - 719_468)
}

/// The civil year of day `days` since 1970-01-01.
fn civil_year(days: i64) -> i64 {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days - era * 146_097;
    let of_cycle = (of_era - of_era / 1_460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * of_cycle + of_cycle / 4 - of_cycle / 100);
    let month_index = (5 * of_year + 2) / 153;
    of_cycle + era * 400 + i64::from(month_index >= 10)
}

#[cfg(test)]
mod tests {
    use flotilla_protocol::AttachableId;

    use super::*;

    #[test]
    fn claude_session_start_parses_model_and_session_id() {
        let payload = serde_json::json!({
            "session_id": "sess-abc",
            "cwd": "/home/dev/project",
            "model": "claude-opus-4-6",
            "source": "startup"
        });
        let parser = ClaudeCodeParser;
        let result = parser.parse_event("session-start", payload.to_string().as_bytes()).unwrap();

        assert_eq!(result.event_type, AgentEventType::Started);
        assert_eq!(result.session_id.as_deref(), Some("sess-abc"));
        assert_eq!(result.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(result.cwd.as_deref(), Some("/home/dev/project"));
    }

    #[test]
    fn claude_session_end_parses() {
        let payload = serde_json::json!({ "session_id": "sess-abc", "cwd": "/home/dev" });
        let parser = ClaudeCodeParser;
        let result = parser.parse_event("session-end", payload.to_string().as_bytes()).unwrap();

        assert_eq!(result.event_type, AgentEventType::Ended);
        assert_eq!(result.session_id.as_deref(), Some("sess-abc"));
        assert!(result.model.is_none());
    }

    #[test]
    fn claude_user_prompt_submit_maps_to_active() {
        let payload = serde_json::json!({ "session_id": "sess-abc", "prompt": "fix the bug" });
        let parser = ClaudeCodeParser;
        let result = parser.parse_event("user-prompt-submit", payload.to_string().as_bytes()).unwrap();

        assert_eq!(result.event_type, AgentEventType::Active);
    }

    #[test]
    fn claude_tool_hooks_report_activity() {
        let payload = serde_json::json!({ "session_id": "sess-abc", "tool_name": "Bash" });
        for event in ["pre-tool-use", "post-tool-use"] {
            let result = ClaudeCodeParser.parse_event(event, payload.to_string().as_bytes()).expect("tool hook");
            assert_eq!(result.event_type, AgentEventType::ToolActive);
        }
    }

    #[test]
    fn claude_stop_maps_to_idle() {
        let payload = serde_json::json!({ "session_id": "sess-abc", "stop_hook_active": true });
        let parser = ClaudeCodeParser;
        let result = parser.parse_event("stop", payload.to_string().as_bytes()).unwrap();

        assert_eq!(result.event_type, AgentEventType::Idle);
    }

    #[test]
    fn claude_notification_permission_prompt_maps_to_waiting() {
        let payload = serde_json::json!({
            "session_id": "sess-abc",
            "notification_type": "permission_prompt",
            "message": "Claude needs permission"
        });
        let parser = ClaudeCodeParser;
        let result = parser.parse_event("notification", payload.to_string().as_bytes()).unwrap();

        assert_eq!(result.event_type, AgentEventType::WaitingForPermission);
    }

    #[test]
    fn claude_question_prompt_maps_to_waiting() {
        let payload = serde_json::json!({ "notification_type": "elicitation_dialog", "session_id": "sess-abc" });
        let parsed = ClaudeCodeParser.parse_event("notification", payload.to_string().as_bytes()).expect("question notification");
        assert_eq!(parsed.event_type, AgentEventType::WaitingForPermission);
    }

    #[test]
    fn claude_notification_non_permission_maps_to_no_change() {
        let payload = serde_json::json!({
            "session_id": "sess-abc",
            "notification_type": "idle_prompt"
        });
        let parser = ClaudeCodeParser;
        let result = parser.parse_event("notification", payload.to_string().as_bytes()).unwrap();

        assert_eq!(result.event_type, AgentEventType::NoChange);
    }

    #[test]
    fn claude_unknown_event_type_errors() {
        let parser = ClaudeCodeParser;
        assert!(parser.parse_event("unknown-event", b"{}").is_err());
    }

    #[test]
    fn event_type_to_status_mappings() {
        assert_eq!(AgentEventType::Started.to_status(), Some(AgentStatus::Idle));
        assert_eq!(AgentEventType::Ended.to_status(), None);
        assert_eq!(AgentEventType::Active.to_status(), Some(AgentStatus::Active));
        assert_eq!(AgentEventType::Idle.to_status(), Some(AgentStatus::Idle));
        assert_eq!(AgentEventType::WaitingForPermission.to_status(), Some(AgentStatus::WaitingForPermission));
        assert_eq!(AgentEventType::NoChange.to_status(), None);
    }

    #[test]
    fn every_subscription_has_a_parser_arm() {
        let parser = ClaudeCodeParser;
        let payload = serde_json::json!({ "session_id": "sess-abc" }).to_string();
        for subscription in CLAUDE_CODE_HOOK_SUBSCRIPTIONS {
            parser
                .parse_event(subscription.event, payload.as_bytes())
                .unwrap_or_else(|err| panic!("subscription `{}` has no parser arm: {err}", subscription.hook));
        }
    }

    // What a person is told a call asks is one line of bounded length, and the hooks of one call
    // share its digest, which is all that ties a prompt to its answer.
    #[test]
    fn a_permission_request_says_what_is_asked_and_shares_its_calls_digest() {
        let parsed = |event: &str, input: serde_json::Value| {
            let payload = serde_json::json!({ "session_id": "s", "agent_id": "a1", "agent_type": "general-purpose", "tool_name": "Bash", "tool_input": input });
            ClaudeCodeParser.parse_event(event, payload.to_string().as_bytes()).expect("a tool hook")
        };
        let input = serde_json::json!({ "command": "rm -rf \\\n  build\u{7}", "description": "Clean" });
        let asked = parsed("permission-request", input.clone());
        assert_eq!(asked.event_type, AgentEventType::WaitingForPermission);
        assert_eq!(asked.helper, Some(HelperAgent { id: "a1".into(), kind: Some("general-purpose".into()) }));
        let call = asked.tool_call.expect("its call");
        assert_eq!(call.asks.as_deref(), Some("Bash: rm -rf \\ build"));
        let done = parsed("post-tool-use", input).tool_call.expect("its call");
        assert_eq!((done.digest, done.asks), (call.digest, None));

        let long = parsed("permission-request", serde_json::json!({ "command": "é".repeat(500) })).tool_call.expect("its call");
        assert_eq!(long.asks.expect("asks").chars().count(), "Bash: ".len() + 201);
        let question = serde_json::json!({ "questions": [{ "question": "Which file?" }] });
        assert_eq!(parsed("permission-request", question).tool_call.expect("its call").asks.as_deref(), Some("Bash: Which file?"));
        assert_eq!(parsed("permission-request", serde_json::json!({})).tool_call.expect("its call").asks.as_deref(), Some("Bash"));
    }

    #[test]
    fn hook_settings_dispatch_every_subscription_through_the_flotilla_cli() {
        let settings = claude_code_hook_settings();
        let hooks = settings["hooks"].as_object().expect("hooks object");

        assert_eq!(hooks.len(), 12);
        for subscription in CLAUDE_CODE_HOOK_SUBSCRIPTIONS {
            let entry = hooks[subscription.hook]
                .as_array()
                .expect("hook entries")
                .iter()
                .find(|entry| entry["matcher"] == subscription.matcher)
                .expect("subscription entry");
            assert_eq!(entry["matcher"], subscription.matcher);
            assert_eq!(entry["hooks"][0]["type"], "command");
            assert_eq!(entry["hooks"][0]["command"], format!("flotilla hook claude-code {}", subscription.event));
        }
        // The permission prompt is what turns a stalled crew into visible
        // attention rather than a healthy-looking phase.
        assert_eq!(hooks["Notification"][0]["matcher"], "permission_prompt");
        assert_eq!(hooks["Notification"][1]["matcher"], "elicitation_dialog");
    }

    // A managed crew's status line (#5045) is Flotilla's command under either hook transport,
    // since Claude Code runs a status line only as a command, and the event it names hands the
    // daemon the usage windows Claude Code's status line input carries, under the native name the
    // daemon recognises as a status line.
    #[test]
    fn the_status_line_is_a_flotilla_command_that_carries_the_usage_windows() {
        let input = include_str!("../tests/fixtures/claude-code-2.1.337/status-line-after-reply.json");
        for transport in
            [ClaudeCodeHookTransport::Command, ClaudeCodeHookTransport::Http { base_url: "http://127.0.0.1:7878/v1/hooks/claude-code" }]
        {
            let settings = claude_code_hook_settings_over(transport);
            let status_line = &settings[CLAUDE_CODE_STATUS_LINE];
            assert_eq!(status_line["type"], "command", "{transport:?}");
            let command = status_line["command"].as_str().expect("a command");
            let event = command.strip_prefix(CLAUDE_CODE_HOOK_COMMAND_PREFIX).expect("Flotilla's hook command").trim();
            let parsed = hook_event("claude-code", event, input.as_bytes(), None, Some("crew")).expect("the event parses");
            assert_eq!(parsed.hook_event.as_deref(), Some(CLAUDE_CODE_STATUS_LINE));
            assert_eq!(parsed.event_type, AgentEventType::NoChange, "a status line changes no activity");
            assert_eq!(parsed.usage, crate::usage::claude_code_status_line_usage(&serde_json::from_str(input).expect("JSON")));
            assert!(!parsed.usage.is_empty());
        }
    }

    // Every event that supports HTTP hooks posts to its route with the hook token;
    // SessionStart (and Setup, should Flotilla ever subscribe it) accepts only command
    // and mcp_tool hooks, so it stays a command (code.claude.com/docs/en/hooks, "HTTP hook fields").
    #[test]
    fn http_hook_settings_post_each_event_with_the_flotilla_token() {
        let settings =
            claude_code_hook_settings_over(ClaudeCodeHookTransport::Http { base_url: "http://127.0.0.1:7878/v1/hooks/claude-code/" });
        let hooks = settings["hooks"].as_object().expect("hooks object");
        assert_eq!(hooks.len(), 12);
        for subscription in CLAUDE_CODE_HOOK_SUBSCRIPTIONS {
            let entry = hooks[subscription.hook]
                .as_array()
                .expect("hook entries")
                .iter()
                .find(|entry| entry["matcher"] == subscription.matcher)
                .expect("subscription entry");
            let handler = &entry["hooks"][0];
            if subscription.hook == "SessionStart" {
                assert_eq!(handler["type"], "command");
                assert_eq!(handler["command"], "flotilla hook claude-code session-start");
                continue;
            }
            assert_eq!(
                handler,
                &serde_json::json!({
                    "type": "http",
                    "url": format!("http://127.0.0.1:7878/v1/hooks/claude-code/{}", subscription.event),
                    "headers": { "Authorization": "Bearer $FLOTILLA_HOOK_TOKEN" },
                    "allowedEnvVars": ["FLOTILLA_HOOK_TOKEN"],
                })
            );
        }
    }

    // A launch environment selects HTTP only with both the URL and the token.
    #[test]
    fn hook_transport_needs_both_the_url_and_the_token() {
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let url = pair(CLAUDE_CODE_HOOK_URL_ENV, "http://127.0.0.1:1/v1/hooks/claude-code");
        let token = pair(CLAUDE_CODE_HOOK_TOKEN_ENV, "secret");
        assert_eq!(
            ClaudeCodeHookTransport::from_environment(&[url.clone(), token.clone()]),
            ClaudeCodeHookTransport::Http { base_url: "http://127.0.0.1:1/v1/hooks/claude-code" }
        );
        for environment in [vec![url.clone()], vec![token.clone()], vec![url, pair(CLAUDE_CODE_HOOK_TOKEN_ENV, "")], Vec::new()] {
            assert_eq!(ClaudeCodeHookTransport::from_environment(&environment), ClaudeCodeHookTransport::Command, "{environment:?}");
        }
    }

    // Claude reports abort evidence separately from ordinary tool failures.
    // Generate both flags and absence: a failed command alone is not an interrupt.
    #[hegel::test]
    fn claude_failure_observes_only_explicit_interrupts(tc: hegel::TestCase) {
        let interrupted = tc.draw(hegel::generators::booleans());
        let mut payload = serde_json::json!({"session_id":"s", "error":"failure", "is_interrupt": interrupted});
        let parsed = ClaudeCodeParser.parse_event("post-tool-use-failure", &serde_json::to_vec(&payload).unwrap()).unwrap();
        assert_eq!(parsed.event_type, if interrupted { AgentEventType::Interrupted } else { AgentEventType::NoChange });
        payload.as_object_mut().unwrap().remove("is_interrupt");
        assert_eq!(
            ClaudeCodeParser.parse_event("post-tool-use-failure", &serde_json::to_vec(&payload).unwrap()).unwrap().event_type,
            AgentEventType::NoChange
        );
    }

    // Real command input shapes from openai/codex CODEX_VERIFIED schema.rs:
    // SessionStart has no turn_id; transcript paths are nullable. Generate every
    // lifecycle, both model/transcript presence states, and parent/child tools.
    #[hegel::test]
    fn native_codex_payloads_preserve_identity_and_isolate_subagents(tc: hegel::TestCase) {
        use hegel::generators as gs;
        for (native, event, expected) in CODEX_HOOK_SUBSCRIPTIONS {
            let mut payload = serde_json::json!({
                "session_id": "session-1", "cwd": "/tmp", "hook_event_name": native,
                "transcript_path": null, "permission_mode": "default",
            });
            if tc.draw(gs::booleans()) {
                payload["model"] = "gpt-test".into();
            }
            if tc.draw(gs::booleans()) {
                payload["transcript_path"] = "/tmp/transcript.jsonl".into();
            }
            match *native {
                "SessionStart" => payload["source"] = "startup".into(),
                "SessionEnd" => payload["reason"] = "other".into(),
                _ => payload["turn_id"] = "turn-1".into(),
            }
            match *native {
                "UserPromptSubmit" => payload["prompt"] = "fix the bug".into(),
                "PreToolUse" | "PostToolUse" => {
                    payload["tool_name"] = "Bash".into();
                    payload["tool_input"] = serde_json::json!({"command": "echo hello"});
                    payload["tool_use_id"] = "tool-1".into();
                    if *native == "PostToolUse" {
                        payload["tool_response"] = serde_json::json!({"output": "hello"});
                    }
                }
                "Stop" => {
                    payload["stop_hook_active"] = false.into();
                    payload["last_assistant_message"] = serde_json::Value::Null;
                }
                _ => {}
            }
            let child = matches!(*native, "UserPromptSubmit" | "PreToolUse" | "PostToolUse") && tc.draw(gs::booleans());
            if child {
                payload["agent_id"] = "agent-1".into();
                payload["agent_type"] = "worker".into();
            }
            let parsed = CodexParser.parse_event(event, &serde_json::to_vec(&payload).unwrap()).unwrap();
            assert_eq!(parsed.event_type, if child { AgentEventType::NoChange } else { expected.clone() });
            assert_eq!(parsed.session_id.as_deref(), Some("session-1"));
            assert_eq!(parsed.model.as_deref(), payload["model"].as_str());
            assert_eq!(parsed.transcript_path.as_deref(), payload["transcript_path"].as_str());
            assert_eq!(parsed.prompt.as_deref(), payload["prompt"].as_str().filter(|_| !child));
            assert!(parsed.native_codex_hook);
            payload["session_id"] = "".into();
            assert!(CodexParser.parse_event(event, &serde_json::to_vec(&payload).unwrap()).is_err());
        }
        let child_stop = br#"{"session_id":"parent","turn_id":"turn-1","cwd":"/tmp","hook_event_name":"SubagentStop","agent_id":"agent-1","agent_type":"worker","transcript_path":null,"agent_transcript_path":"/tmp/child.jsonl","permission_mode":"default","stop_hook_active":false,"last_assistant_message":null}"#;
        assert_eq!(CodexParser.parse_event("subagent-stop", child_stop).unwrap().event_type, AgentEventType::NoChange);
        // The native event name alone must prevent parent Idle even when
        // optional subagent metadata is absent in a future/partial payload.
        let mut no_agent_metadata: serde_json::Value = serde_json::from_slice(child_stop).unwrap();
        no_agent_metadata.as_object_mut().unwrap().remove("agent_id");
        assert_eq!(
            CodexParser.parse_event("subagent-stop", &serde_json::to_vec(&no_agent_metadata).unwrap()).unwrap().event_type,
            AgentEventType::NoChange
        );
        assert!(CodexParser.parse_event("stop", child_stop).is_err());
        assert!(CodexParser.parse_event("stop", b"not json").is_err());
        assert!(CodexParser.parse_event("stop", br#"{"hook_event_name":"Stop","cwd":"/tmp"}"#).is_err());
    }

    // Recorded via hooks/list on the pinned codex-cli, with isolated CODEX_HOME
    // and our session overrides. No model/host work ran.
    #[test]
    fn codex_trust_overrides_match_first_party_discovery() {
        let recorded: serde_json::Value = serde_json::from_str(include_str!("fixtures/codex-hooks-list.json")).unwrap();
        assert_eq!(recorded["codex"], crate::adapter::CODEX_VERIFIED, "recorded by the verified Codex");
        let state_override = codex_hook_overrides().pop().unwrap();
        let document = state_override.parse::<toml_edit::DocumentMut>().unwrap();
        let hooks = recorded["response"]["data"][0]["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), CODEX_HOOK_SUBSCRIPTIONS.len(), "record every subscribed event");
        // Exhaust the subscription space: a new event must have a first-party record.
        for (native, event, _) in CODEX_HOOK_SUBSCRIPTIONS {
            let command = format!("flotilla hook codex {event}");
            let hook = hooks
                .iter()
                .find(|hook| hook["command"].as_str() == Some(command.as_str()))
                .unwrap_or_else(|| panic!("missing Codex trust record for {native}"));
            assert_eq!(Some(codex_hook_hash(native, event).as_str()), hook["currentHash"].as_str(), "{native}");
            // The recording is Linux; only the synthetic source path differs
            // on Windows. Handler identities and trust hashes are portable.
            let key = hook["key"].as_str().unwrap();
            let key = if cfg!(windows) {
                key.replace("/<session-flags>/config.toml", r"C:\<session-flags>\config.toml")
            } else {
                key.to_string()
            };
            assert_eq!(hook["trustStatus"], "trusted");
            assert_eq!(document["hooks"]["state"][&key]["trusted_hash"].as_str(), hook["currentHash"].as_str());
            assert_eq!(document["hooks"]["state"][&key]["enabled"].as_bool(), Some(true));
        }
    }

    // Configuration glue: both supported TOML spellings preserve unrelated
    // commands, remain idempotent, and trust only ours.
    #[test]
    fn native_codex_install_preserves_user_hooks() {
        for custom in [
            "[hooks]\nStop = [{hooks=[{type=\"command\",command=\"custom\"}]}]\n",
            "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ntype=\"command\"\ncommand=\"custom\"\n",
        ] {
            let source = format!("# user config\nmodel=\"gpt-test\"\n{custom}");
            let mut document = source.parse::<toml_edit::DocumentMut>().unwrap();
            let path = std::path::Path::new("/home/user/.codex/config.toml");
            update_codex_hooks(&mut document, true, path).unwrap();
            let first = document.to_string();
            update_codex_hooks(&mut document, true, path).unwrap();
            assert_eq!(document.to_string(), first);
            assert_eq!(document["hooks"]["Stop"].as_array().unwrap().len(), 2);
            assert!(first.contains("trusted_hash"));
            update_codex_hooks(&mut document, false, path).unwrap();
            let removed = document.to_string();
            assert!(removed.contains("custom"));
            assert!(!removed.contains("flotilla hook codex "));
            assert!(removed.contains("# user config"));
            assert_eq!(document["model"].as_str(), Some("gpt-test"));
        }
    }

    #[test]
    fn parser_for_harness_claude_code() {
        let (harness, _parser) = parser_for_harness("claude-code").unwrap();
        assert_eq!(harness, AgentHarness::ClaudeCode);
    }

    #[test]
    fn parser_for_harness_unknown_errors() {
        assert!(parser_for_harness("unknown-agent").is_err());
    }

    #[test]
    fn agent_hook_event_serde_roundtrip() {
        let event = AgentHookEvent::builder()
            .attachable_id(AttachableId::new("att-123"))
            .harness(AgentHarness::ClaudeCode)
            .event_type(AgentEventType::Active)
            .session_id("sess-abc".to_string())
            .model("opus-4".to_string())
            .cwd("/home/dev".to_string())
            .terminal(flotilla_protocol::AgentHookTerminalRef { namespace: "flotilla".into(), session_name: "terminal-demo-coder".into() })
            .build();
        let json = serde_json::to_string(&event).expect("serialize");
        let decoded: AgentHookEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, event);
    }

    /// StopFailure payloads recorded from Claude Code against a stand-in Messages API that refused
    /// each request with a usage limit (`429`, `anthropic-ratelimit-unified-status: rejected`), with
    /// the hook's stdin saved as it arrived; only the local paths are masked
    /// (`tests/fixtures/record-stop-failure.py`). Each subscription limit resets more than a day
    /// after the recording at 18:00 UTC (`weekly`) or later that day (`today`); `apikey` is an
    /// API-key session's refusal, which states no reset. Each row is the recording's time, its
    /// payload, the notice and the reset it states.
    const RECORDED_AT: &str = "2026-12-19T13:12:00Z";
    const STOP_FAILURES: [(&str, &str, &str, Option<&str>); 6] = [
        // 2.1.337, recorded at 2026-12-19 13:1x UTC.
        (
            RECORDED_AT,
            include_str!("../tests/fixtures/claude-code-2.1.337/stop-failure-weekly.json"),
            "You've hit your weekly limit \u{b7} resets Dec 21, 6pm (UTC)",
            Some("2026-12-21T18:00:00Z"),
        ),
        (
            RECORDED_AT,
            include_str!("../tests/fixtures/claude-code-2.1.337/stop-failure-today.json"),
            "You've hit your weekly limit \u{b7} resets 6:30pm (UTC)",
            Some("2026-12-19T18:30:00Z"),
        ),
        (
            RECORDED_AT,
            include_str!("../tests/fixtures/claude-code-2.1.337/stop-failure-apikey.json"),
            "API Error: Request rejected (429) \u{b7} This request would exceed your account's rate limit. Please try again later.",
            None,
        ),
        // 2.1.354 (CLAUDE_CODE_VERIFIED), recorded at 2026-12-21 21:52 UTC.
        (
            "2026-12-21T21:52:27Z",
            include_str!("../tests/fixtures/claude-code-2.1.354/stop-failure-weekly.json"),
            "You've hit your weekly limit \u{b7} resets Dec 23, 6pm (UTC)",
            Some("2026-12-23T18:00:00Z"),
        ),
        (
            "2026-12-21T21:52:27Z",
            include_str!("../tests/fixtures/claude-code-2.1.354/stop-failure-today.json"),
            "You've hit your weekly limit \u{b7} resets 11:30pm (UTC)",
            Some("2026-12-21T23:30:00Z"),
        ),
        (
            "2026-12-21T21:52:27Z",
            include_str!("../tests/fixtures/claude-code-2.1.354/stop-failure-apikey.json"),
            "API Error: Request rejected (429) \u{b7} This request would exceed your account's rate limit. Please try again later.",
            None,
        ),
    ];

    fn at(text: &str) -> flotilla_protocol::result_set::Timestamp {
        text.parse().expect("timestamp")
    }

    // Behaviour (#4906): a recorded StopFailure is a stopped turn, idle, carrying the notice the
    // harness showed verbatim and its native event name as the cause; its reset time is the one the
    // notice states, and a notice that states none resets at no known time.
    #[test]
    fn a_recorded_stop_failure_reports_the_harness_notice_and_its_reset() {
        for (recorded_at, payload, notice, resets) in STOP_FAILURES {
            let parsed = ClaudeCodeParser.parse_event("stop-failure", payload.as_bytes()).expect("parse");
            assert_eq!(parsed.event_type, AgentEventType::Idle);
            assert_eq!(parsed.cwd.as_deref(), Some("/work"));
            assert!(parsed.session_id.is_some());
            assert_eq!(parsed.stop_notice.as_deref(), Some(notice));
            assert_eq!(stop_notice_resets_at(notice, at(recorded_at)), resets.map(at), "{notice}");

            let event = hook_event("claude-code", "stop-failure", payload.as_bytes(), None, Some("explicit")).expect("event");
            assert_eq!(event.hook_event.as_deref(), Some("StopFailure"));
            assert_eq!(event.event_type, AgentEventType::Idle);
            assert_eq!(event.stop_notice.as_deref(), Some(notice));
        }
        // Every other hook carries no notice.
        let stop = ClaudeCodeParser.parse_event("stop", br#"{"session_id":"s","cwd":"/work"}"#).expect("stop");
        assert_eq!(stop.stop_notice, None);
    }

    // A StopFailure with no message falls back to its details, then its category: it always reports
    // the turn stopped.
    #[test]
    fn a_stop_failure_without_a_message_names_its_error() {
        let parse = |payload: &str| ClaudeCodeParser.parse_event("stop-failure", payload.as_bytes()).expect("parse").stop_notice;
        assert_eq!(parse(r#"{"error":"overloaded","error_details":"Overloaded"}"#).as_deref(), Some("Overloaded"));
        assert_eq!(parse(r#"{"error":"server_error","last_assistant_message":"  "}"#).as_deref(), Some("server_error"));
        assert_eq!(parse(r#"{}"#).as_deref(), Some("the harness stopped its turn on an error"));
    }

    /// A reset time as Claude Code 2.1.337 writes it, and 2.1.354 as recorded, in UTC (its `tj` formatter): the clock alone
    /// within a day, otherwise the month and day, with the year when it is not `now`'s; minutes only
    /// when not on the hour.
    fn claude_reset(reset: chrono::DateTime<chrono::Utc>, now: chrono::DateTime<chrono::Utc>) -> String {
        use chrono::{Datelike, Timelike};
        let hour = match reset.hour() % 12 {
            0 => 12,
            hour => hour,
        };
        let clock = match reset.minute() {
            0 => format!("{hour}{}", if reset.hour() < 12 { "am" } else { "pm" }),
            minute => format!("{hour}:{minute:02}{}", if reset.hour() < 12 { "am" } else { "pm" }),
        };
        if reset.signed_duration_since(now) > chrono::Duration::hours(24) {
            let year = if reset.year() == now.year() { String::new() } else { format!(" {},", reset.year()) };
            format!("{} {},{year} {clock} (UTC)", reset.format("%b"), reset.day())
        } else {
            format!("{clock} (UTC)")
        }
    }

    // Property (#4906): whatever minute in the coming year a limit resets at, the notice Claude Code
    // writes for it reads back as that minute, across month, year and leap-day edges.
    #[hegel::test]
    fn a_notice_reads_back_the_reset_it_states(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let now =
            at("2023-01-01T00:00:00Z") + chrono::Duration::seconds(tc.draw(gs::integers::<i64>().min_value(0).max_value(8 * 365 * 86_400)));
        let reset = now + chrono::Duration::minutes(tc.draw(gs::integers::<i64>().min_value(1).max_value(366 * 24 * 60)));
        let reset = reset - chrono::Duration::seconds(reset.timestamp().rem_euclid(60));
        if reset <= now {
            return;
        }
        let limit = tc.draw(gs::sampled_from(vec!["weekly limit", "session limit", "Opus limit"]));
        let notice = format!("You've hit your {limit} \u{b7} resets {}", claude_reset(reset, now));
        assert_eq!(stop_notice_resets_at(&notice, now), Some(reset), "{notice} at {now}");
    }

    // A notice in a zone this build cannot place, or with no reset, resets at no known time.
    #[test]
    fn a_reset_in_another_zone_is_not_guessed() {
        let now = at(RECORDED_AT);
        assert_eq!(stop_notice_resets_at("You've hit your weekly limit \u{b7} resets Dec 21, 6pm (Europe/London)", now), None);
        assert_eq!(
            stop_notice_resets_at("You've hit your weekly limit \u{b7} resets Dec 21, 6pm (Etc/UTC)", now),
            None,
            "only the zone Claude Code was seen to print"
        );
        assert_eq!(stop_notice_resets_at("You've hit your weekly limit", now), None);
        assert_eq!(stop_notice_resets_at("You've hit your weekly limit \u{b7} resets soon", now), None);
    }
}
