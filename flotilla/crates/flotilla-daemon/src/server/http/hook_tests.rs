//! Agent hook routes (#3247): the router with injected callers, and the loopback TCP
//! listener driven by a stand-in for Claude Code's HTTP hook client that enforces its
//! documented request and response contract. No Docker and no other host.

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::Arc,
};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use flotilla_agent::{ClaudeCodeHookTransport, SharedAgentStateStore, CLAUDE_CODE_HOOK_TOKEN_ENV};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_protocol::{AgentHookTerminalRef, AgentStatus, AttachableId, EnvironmentId};
use flotilla_resources::{
    lifecycle_reads::LifecycleReads,
    terminal_records::{TerminalLaunchRequest, TerminalLaunchSource},
    TerminalAttentionState, TerminalBrief,
};
use flotilla_schema::Timestamp;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use super::{
    hooks::{HookKey, HOOK_KEY_FILE},
    tcp::{TOKEN_DIRECTORY, TOKEN_FILE},
    CallerAuth, HookEndpoint, HookLaunch, HttpRouter, ListenAddress, ListenerOrigin, LoginStore, TcpListener,
};
use crate::server::tests::{empty_daemon, launch_of, session_read};
use crate::testkits::engine::engine;
use crate::testkits::engine::run_session;

const NAMESPACE: &str = "flotilla";
const CODER: &str = "terminal-work-coder";
const REVIEWER: &str = "terminal-work-reviewer";
const VESSEL: &str = "env-work";
const VESSEL_CODER: &str = "terminal-vessel-coder";
const OTHER_VESSEL: &str = "env-other";
const OTHER_CODER: &str = "terminal-other-coder";

fn terminal(session_name: &str) -> AgentHookTerminalRef {
    AgentHookTerminalRef { namespace: NAMESPACE.into(), session_name: session_name.into() }
}

fn attachable(session_name: &str) -> AttachableId {
    AttachableId::new(format!("terminal:{NAMESPACE}/{session_name}"))
}

/// A daemon's hook-handling state: a daemon with its engine, running four crew terminals, its
/// resource store, its agent state store, and the router over both.
struct Daemon {
    _tmp: tempfile::TempDir,
    daemon: Arc<InProcessDaemon>,
    sessions: Arc<dyn LifecycleReads>,
    agents: SharedAgentStateStore,
    logins: Arc<LoginStore>,
    hooks: HookEndpoint,
    router: Router,
}

impl Daemon {
    async fn new() -> Self {
        let (tmp, daemon) = empty_daemon().await;
        for session in [CODER, REVIEWER] {
            running_crew_terminal(&daemon, session);
        }
        for (session, environment) in [(VESSEL_CODER, VESSEL), (OTHER_CODER, OTHER_VESSEL)] {
            running_crew_terminal_in(&daemon, session, environment);
        }
        let reads = daemon.resource_reads();
        let sessions = daemon.lifecycle_reads();
        let agents = flotilla_agent::shared_in_memory_agent_state_store();
        let logins = Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start())));
        let hooks = HookEndpoint::with_key(HookKey::generate().expect("hook key"));
        let router = HttpRouter::builder()
            .reads(reads)
            .daemon(Arc::clone(&daemon))
            .agent_state_store(Arc::clone(&agents))
            .logins(Arc::clone(&logins))
            .tcp_origin(ListenerOrigin::default())
            .hooks(hooks.clone())
            .build()
            .into_router();
        Self { _tmp: tmp, daemon, sessions, agents, logins, hooks, router }
    }

    async fn call(&self, caller: CallerAuth, request: Request<Body>) -> StatusCode {
        let mut request = request;
        request.extensions_mut().insert(caller);
        self.router.clone().oneshot(request).await.expect("router is infallible").status()
    }

    async fn hook_caller(&self, name: &str) -> CallerAuth {
        CallerAuth::Hook { terminal: terminal(name), generation: launch_of(&self.daemon, name) }
    }

    async fn attention(&self, session_name: &str) -> Option<TerminalAttentionState> {
        session_read(&self.daemon, session_name)
            .terminal()
            .expect("a terminal")
            .observation
            .attention
            .as_ref()
            .map(|attention| attention.state)
    }

    fn agent(&self, id: &AttachableId) -> Option<(AgentStatus, Option<String>)> {
        let store = self.agents.lock().expect("agent state store");
        store.get(id).map(|entry| (entry.status.clone(), entry.session_id.clone()))
    }

    /// Ends session `session_name`'s launch.
    fn end(&self, session_name: &str) {
        engine(&self.daemon).terminals.release(&launch_of(&self.daemon, session_name));
    }
}

fn running_crew_terminal(daemon: &InProcessDaemon, session_name: &str) {
    running_crew_terminal_in(daemon, session_name, "host-direct");
}

fn running_crew_terminal_in(daemon: &InProcessDaemon, session_name: &str, env_ref: &str) {
    let spec = TerminalLaunchRequest {
        session: session_name.to_string(),
        environment: env_ref.into(),
        vessel: Some("v".into()),
        role: "coder".into(),
        pool: "test".into(),
        cwd: "/workspace".into(),
        env: Default::default(),
        source: TerminalLaunchSource::Agent {
            capability: "code".into(),
            adapter: None,
            model: None,
            brief: TerminalBrief { artifact_digest: None, path: "brief.md".into(), content: "work".into(), copies: Vec::new() },
        },
    };
    run_session(daemon, &spec, &Default::default());
}

/// The JSON Claude Code sends a hook: the documented common input fields and the event's own.
fn hook_input(hook_event_name: &str, session_id: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut input = serde_json::json!({
        "session_id": session_id,
        "transcript_path": format!("/home/crew/.claude/projects/workspace/{session_id}.jsonl"),
        "cwd": "/workspace",
        "permission_mode": "bypassPermissions",
        "hook_event_name": hook_event_name,
    });
    input.as_object_mut().expect("object").extend(extra.as_object().expect("extra fields").clone());
    input
}

fn hook_post(event: &str, input: &serde_json::Value) -> Request<Body> {
    Request::post(format!("/v1/hooks/claude-code/{event}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(input).expect("hook input")))
        .expect("request")
}

/// How Claude Code treats one HTTP hook's response (code.claude.com/docs/en/hooks,
/// "Response handling").
#[derive(Debug, PartialEq)]
enum HookOutcome {
    /// 2xx with an empty body: exit code 0 with no output.
    Succeeded,
    /// 2xx with a JSON object: the command-hook output schema.
    Output(serde_json::Value),
    /// Any other status or body, or a connection failure.
    NonBlockingError(String),
}

/// Stands in for Claude Code's HTTP hook client, per code.claude.com/docs/en/hooks
/// ("HTTP hook fields", "Request details", "Environment variable interpolation", "Response
/// handling"). It refuses settings Claude Code would refuse: an `http` handler on
/// SessionStart or Setup, a non-http URL, unknown handler fields, or non-string headers.
/// It interpolates `$VAR` and `${VAR}` in header values only for variables the handler
/// lists in `allowedEnvVars` (others become empty), sends `POST` with
/// `Content-Type: application/json` and the hook input as the body, and classifies the
/// response as Claude Code does.
struct ClaudeCode {
    settings: serde_json::Value,
    environment: BTreeMap<String, String>,
}

/// What firing one hook event ran.
#[derive(Debug, Default)]
struct Fired {
    commands: Vec<String>,
    http: Vec<HookOutcome>,
}

impl ClaudeCode {
    const COMMAND_ONLY_EVENTS: &[&str] = &["SessionStart", "Setup"];
    const HTTP_FIELDS: &[&str] = &["type", "url", "headers", "allowedEnvVars", "onFailure", "timeout", "if", "statusMessage", "once"];

    async fn fire(&self, hook_event_name: &str, matcher_value: &str, input: &serde_json::Value) -> Fired {
        assert_eq!(input["hook_event_name"], hook_event_name, "the input names its event");
        let mut fired = Fired::default();
        let groups = self.settings["hooks"][hook_event_name].as_array().cloned().unwrap_or_default();
        for group in groups {
            let matcher = group["matcher"].as_str().unwrap_or_default();
            if !(matcher.is_empty() || matcher == "*" || matcher.split('|').any(|alternative| alternative == matcher_value)) {
                continue;
            }
            for handler in group["hooks"].as_array().expect("hook handlers") {
                match handler["type"].as_str().expect("handler type") {
                    "command" => fired.commands.push(handler["command"].as_str().expect("command").to_owned()),
                    "http" => {
                        assert!(
                            !Self::COMMAND_ONLY_EVENTS.contains(&hook_event_name),
                            "Claude Code accepts only command and mcp_tool hooks on {hook_event_name}"
                        );
                        fired.http.push(self.post(handler, input).await);
                    }
                    other => panic!("unexpected handler type {other}"),
                }
            }
        }
        fired
    }

    async fn post(&self, handler: &serde_json::Value, input: &serde_json::Value) -> HookOutcome {
        let fields = handler.as_object().expect("handler object");
        if let Some(unknown) = fields.keys().find(|field| !Self::HTTP_FIELDS.contains(&field.as_str())) {
            panic!("Claude Code does not know HTTP hook field {unknown}");
        }
        let url = url::Url::parse(handler["url"].as_str().expect("url is required")).expect("absolute URL");
        assert_eq!(url.scheme(), "http", "a loopback hook URL is plain HTTP");
        let allowed: BTreeSet<&str> = handler["allowedEnvVars"]
            .as_array()
            .map(|names| names.iter().map(|name| name.as_str().expect("variable name")).collect())
            .unwrap_or_default();
        let mut headers = Vec::new();
        if let Some(configured) = handler.get("headers") {
            for (name, value) in configured.as_object().expect("headers object") {
                headers.push((name.clone(), self.interpolate(value.as_str().expect("header values are strings"), &allowed)));
            }
        }
        let body = serde_json::to_vec(input).expect("hook input");
        let authority = format!("{}:{}", url.host_str().expect("host"), url.port().expect("explicit port"));
        let mut request = format!("POST {} HTTP/1.1\r\nHost: {authority}\r\nContent-Type: application/json\r\n", url.path());
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()));
        let address: SocketAddr = url.socket_addrs(|| None).expect("resolve")[0];
        let Ok(mut stream) = tokio::net::TcpStream::connect(address).await else {
            return HookOutcome::NonBlockingError("connection failed".into());
        };
        stream.write_all(request.as_bytes()).await.expect("request head");
        stream.write_all(&body).await.expect("request body");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.expect("response");
        let response = String::from_utf8(response).expect("UTF-8 response");
        let (head, body) = response.split_once("\r\n\r\n").expect("response head");
        assert!(!head.to_ascii_lowercase().contains("transfer-encoding: chunked"), "hook replies are not streamed: {head}");
        let status: u16 = head.split(' ').nth(1).and_then(|code| code.parse().ok()).expect("status line");
        if !(200..300).contains(&status) {
            return HookOutcome::NonBlockingError(format!("{status}: {body}"));
        }
        if body.is_empty() {
            return HookOutcome::Succeeded;
        }
        match serde_json::from_str::<serde_json::Value>(body) {
            Ok(output @ serde_json::Value::Object(_)) => HookOutcome::Output(output),
            _ => HookOutcome::NonBlockingError(format!("{status} with a non-JSON body")),
        }
    }

    fn interpolate(&self, value: &str, allowed: &BTreeSet<&str>) -> String {
        let mut out = String::new();
        let mut rest = value;
        while let Some(start) = rest.find('$') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            let (name, remainder) = if let Some(braced) = after.strip_prefix('{') {
                let end = braced.find('}').expect("closed ${...}");
                (&braced[..end], &braced[end + 1..])
            } else {
                let end = after.find(|character: char| !(character.is_ascii_alphanumeric() || character == '_')).unwrap_or(after.len());
                (&after[..end], &after[end..])
            };
            if allowed.contains(name) {
                out.push_str(self.environment.get(name).map(String::as_str).unwrap_or_default());
            }
            rest = remainder;
        }
        out.push_str(rest);
        out
    }
}

/// The loopback listener serving a daemon's router, bound beneath `state_dir`.
struct Listening {
    port: u16,
    hooks: HookEndpoint,
    file_token: String,
    serving: tokio::task::JoinHandle<std::io::Result<()>>,
}

/// Claude Code as the runtime launches it in `session_name`: the settings overlay and
/// launch environment `launch` gives that session.
fn claude_code_launched(launch: HookLaunch, session_name: &str) -> ClaudeCode {
    let environment = [
        (flotilla_agent::CLAUDE_CODE_HOOK_URL_ENV.to_owned(), launch.base_url.clone()),
        (CLAUDE_CODE_HOOK_TOKEN_ENV.to_owned(), launch.token),
        ("FLOTILLA_NAMESPACE".to_owned(), NAMESPACE.to_owned()),
        ("FLOTILLA_TERMINAL_SESSION".to_owned(), session_name.to_owned()),
        ("CLAUDE_CODE_OAUTH_TOKEN".to_owned(), "never-sent".to_owned()),
    ];
    let launch_environment = environment.to_vec();
    let settings = flotilla_agent::claude_code_hook_settings_over(ClaudeCodeHookTransport::from_environment(&launch_environment));
    ClaudeCode { settings, environment: environment.into_iter().collect() }
}

impl Listening {
    async fn start(daemon: &Daemon, state_dir: &Path) -> Self {
        let listen = ListenAddress::resolve_with("127.0.0.1:0", |_, _| async { Ok(Vec::new()) }).await.expect("listen address");
        let hooks = HookEndpoint::load(state_dir).expect("hook key");
        let key = hooks.key().cloned().expect("loaded key");
        let listener = TcpListener::bind(&listen, state_dir, Arc::clone(&daemon.logins), key).await.expect("bind loopback listener");
        let port = listener.local_addr().expect("bound address").port();
        hooks.set_origin(listener.origin());
        let file_token = std::fs::read_to_string(state_dir.join(TOKEN_DIRECTORY).join(TOKEN_FILE)).expect("token file");
        let serving = tokio::spawn(listener.serve(daemon.router.clone(), std::future::pending()));
        Self { port, hooks, file_token, serving }
    }

    /// Claude Code as a host-direct crew in `session_name` runs it: the settings overlay and
    /// launch environment the runtime gives that session.
    async fn claude_code(&self, sessions: &dyn LifecycleReads, session_name: &str) -> ClaudeCode {
        let launch = self.hooks.claude_code_launch(sessions, NAMESPACE, session_name).await.expect("listener is bound");
        assert_eq!(launch.base_url, format!("http://127.0.0.1:{}/v1/hooks/claude-code", self.port));
        claude_code_launched(launch, session_name)
    }

    async fn post(&self, path: &str, authorization: Option<&str>) -> u16 {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", self.port)).await.expect("connect");
        let body = serde_json::to_vec(&hook_input("Stop", "session-1", serde_json::json!({}))).expect("body");
        let mut request = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n", self.port);
        if let Some(authorization) = authorization {
            request.push_str(&format!("Authorization: {authorization}\r\n"));
        }
        request.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()));
        stream.write_all(request.as_bytes()).await.expect("request");
        stream.write_all(&body).await.expect("body");
        let mut response = String::new();
        stream.read_to_string(&mut response).await.expect("response");
        response.split(' ').nth(1).and_then(|code| code.parse().ok()).unwrap_or_else(|| panic!("status line: {response}"))
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

// A host-direct Claude Code crew delivers its hooks over HTTP and its state updates as the
// command hooks updated it: prompts and tools mark it working, Stop idle, a permission
// prompt needs input, and SessionEnd retires its agent. SessionStart stays a command, and
// no variable outside allowedEnvVars (the OAuth token) leaves the session.
#[tokio::test]
async fn host_direct_claude_code_hooks_update_their_terminal_over_http() {
    let daemon = Daemon::new().await;
    let state = tempfile::tempdir().expect("state dir");
    let tcp = Listening::start(&daemon, state.path()).await;
    let claude = tcp.claude_code(daemon.sessions.as_ref(), CODER).await;
    let coder = attachable(CODER);

    let start = claude.fire("SessionStart", "startup", &hook_input("SessionStart", "s-1", serde_json::json!({"source": "startup"}))).await;
    assert_eq!(start.commands, ["flotilla hook claude-code session-start"]);
    assert!(start.http.is_empty());

    let prompt = hook_input("UserPromptSubmit", "s-1", serde_json::json!({"prompt": "fix the bug"}));
    assert_eq!(claude.fire("UserPromptSubmit", "", &prompt).await.http, [HookOutcome::Succeeded]);
    assert_eq!(daemon.attention(CODER).await, Some(TerminalAttentionState::Working));
    assert_eq!(daemon.agent(&coder), Some((AgentStatus::Active, Some("s-1".into()))));

    let tool =
        hook_input("PreToolUse", "s-1", serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_use_id": "t-1"}));
    assert_eq!(claude.fire("PreToolUse", "Bash", &tool).await.http, [HookOutcome::Succeeded]);

    let stop = hook_input("Stop", "s-1", serde_json::json!({"stop_hook_active": false, "last_assistant_message": "done"}));
    assert_eq!(claude.fire("Stop", "", &stop).await.http, [HookOutcome::Succeeded]);
    assert_eq!(daemon.attention(CODER).await, Some(TerminalAttentionState::Idle));
    assert_eq!(daemon.agent(&coder).map(|(status, _)| status), Some(AgentStatus::Idle));

    let permission = hook_input(
        "Notification",
        "s-1",
        serde_json::json!({"message": "Claude needs your permission to use Bash", "notification_type": "permission_prompt"}),
    );
    assert_eq!(claude.fire("Notification", "permission_prompt", &permission).await.http, [HookOutcome::Succeeded]);
    assert_eq!(daemon.attention(CODER).await, Some(TerminalAttentionState::NeedsInput));
    let idle = hook_input("Notification", "s-1", serde_json::json!({"message": "waiting", "notification_type": "idle_prompt"}));
    assert!(claude.fire("Notification", "idle_prompt", &idle).await.http.is_empty(), "unsubscribed notifications post nothing");

    assert_eq!(daemon.attention(REVIEWER).await, None, "another terminal is untouched");

    let end = hook_input("SessionEnd", "s-1", serde_json::json!({"reason": "other"}));
    assert_eq!(claude.fire("SessionEnd", "other", &end).await.http, [HookOutcome::Succeeded]);
    assert_eq!(daemon.agent(&coder), None);
}

// Router level, with each caller injected as its listener would attach it: a hook token's
// terminal decides which session the POST updates, whatever native session ID the body
// names, so one crew cannot alias another's agent. The user's own callers post as
// `flotilla hook` does outside a managed terminal. An environment caller without a hook
// token, browser sessions and anonymous callers are refused, and a hook token reaches
// nothing but the hook routes.
#[tokio::test]
async fn hook_posts_reach_the_session_their_caller_authenticates() {
    let daemon = Daemon::new().await;
    let reviewer_stop = hook_input("Stop", "reviewer-session", serde_json::json!({"stop_hook_active": false}));
    assert_eq!(daemon.call(daemon.hook_caller(REVIEWER).await, hook_post("user-prompt-submit", &reviewer_stop)).await, StatusCode::OK);
    assert_eq!(daemon.attention(REVIEWER).await, Some(TerminalAttentionState::Working));

    // The coder's token, with the reviewer's native session ID in the body.
    assert_eq!(daemon.call(daemon.hook_caller(CODER).await, hook_post("stop", &reviewer_stop)).await, StatusCode::OK);
    assert_eq!(daemon.attention(CODER).await, Some(TerminalAttentionState::Idle));
    assert_eq!(daemon.attention(REVIEWER).await, Some(TerminalAttentionState::Working), "the reviewer is not aliased");
    assert_eq!(daemon.agent(&attachable(REVIEWER)).map(|(status, _)| status), Some(AgentStatus::Active));
    assert_eq!(daemon.agent(&attachable(CODER)).map(|(status, _)| status), Some(AgentStatus::Idle));

    let unmanaged = hook_input("Stop", "unmanaged-session", serde_json::json!({}));
    for caller in [CallerAuth::Socket(None), CallerAuth::Bearer] {
        assert_eq!(daemon.call(caller, hook_post("stop", &unmanaged)).await, StatusCode::OK);
    }
    let unmanaged_agent = {
        let store = daemon.agents.lock().expect("agent state store");
        let id = store.lookup_by_session_id("unmanaged-session").expect("unmanaged agent recorded once").clone();
        store.get(&id).map(|entry| entry.status.clone())
    };
    assert_eq!(unmanaged_agent, Some(AgentStatus::Idle));

    let environment = CallerAuth::Environment { environment: EnvironmentId::new("env-work"), peer: None };
    let session = daemon.logins.mint_code().ok().and_then(|code| daemon.logins.redeem(&code.code).ok().flatten()).expect("session").0;
    for (caller, status) in [
        (environment, StatusCode::UNAUTHORIZED),
        (CallerAuth::Session(session), StatusCode::FORBIDDEN),
        (CallerAuth::Anonymous, StatusCode::UNAUTHORIZED),
    ] {
        assert_eq!(daemon.call(caller.clone(), hook_post("stop", &unmanaged)).await, status, "{caller:?}");
    }

    let hook = daemon.hook_caller(CODER).await;
    assert_eq!(daemon.call(hook.clone(), Request::get("/v1/hello").body(Body::empty()).expect("request")).await, StatusCode::FORBIDDEN);
    let resources = Request::get("/apis/flotilla.work/v1/namespaces/flotilla/convoys").body(Body::empty()).expect("request");
    assert_eq!(daemon.call(hook.clone(), resources).await, StatusCode::FORBIDDEN);
    let login = Request::get("/login?code=anything").body(Body::empty()).expect("request");
    assert_eq!(daemon.call(hook, login).await, StatusCode::NOT_FOUND);
}

// Claude Code 2.1.354's own hooks, as `record-session-hooks.py` recorded them, one crew launch for
// each run (#5473): the next launch continues the last thread the crew really ran. A launch stopped
// before it loaded the thread it was resuming reports only a SessionEnd, whose id names no session
// and has no transcript, and leaves the crew's thread as it was; one that moved to a new thread, as
// a clear does, hands that one on.
#[tokio::test]
async fn a_relaunch_continues_the_last_thread_its_crew_really_ran() {
    let recorded = include_str!("../../../../flotilla-agent/tests/fixtures/claude-code-2.1.354/session-hooks.json");
    let recorded: serde_json::Value = serde_json::from_str(recorded).expect("the recording");
    let id = |hook: &serde_json::Value| hook["hook"]["session_id"].as_str().expect("a session id").to_owned();
    let hooks_of = |run: &serde_json::Value| run["hooks"].as_array().expect("hooks").clone();
    for scenario in ["resumed_then_exited", "cleared_then_killed", "resumed_then_killed_while_starting"] {
        let daemon = Daemon::new().await;
        let primitives = daemon.daemon.message_primitives();
        let runs = recorded["scenarios"][scenario].as_array().expect("a recorded scenario");
        for (number, run) in runs.iter().enumerate() {
            if number > 0 {
                daemon.end(CODER);
                running_crew_terminal(&daemon.daemon, CODER);
            }
            let launch = launch_of(&daemon.daemon, CODER);
            primitives.sessions().ensure(&launch, agent_session_request(), Timestamp(0)).expect("the launch's AgentSession");
            for hook in hooks_of(run) {
                let input = &hook["hook"];
                let name = input["hook_event_name"].as_str().expect("an event");
                let route = match name {
                    "SessionStart" => "session-start",
                    "UserPromptSubmit" => "user-prompt-submit",
                    "Stop" => "stop",
                    "SessionEnd" => "session-end",
                    other => panic!("no route for {other}"),
                };
                let posted = daemon.call(daemon.hook_caller(CODER).await, hook_post(route, input)).await;
                assert!(posted.is_success(), "{scenario}: {name}: {posted}");
            }
        }
        // The last session the recording shows with a transcript.
        let last = runs.iter().flat_map(hooks_of).rfind(|hook| hook["transcript"] == true).map(|hook| id(&hook));
        daemon.end(CODER);
        running_crew_terminal(&daemon.daemon, CODER);
        let next = launch_of(&daemon.daemon, CODER);
        let continued = primitives.sessions().earlier_thread(&next, "claude-code").expect("read");
        assert_eq!(continued.map(|earlier| earlier.thread), last, "{scenario}: what {next} continues");
    }
}

// A hook route takes Claude Code's JSON body for a known event: another media type is 415
// and an unknown event or malformed body is 400, so Claude Code reports a non-blocking error.
#[tokio::test]
async fn hook_routes_take_json_for_known_events() {
    let daemon = Daemon::new().await;
    let hook = daemon.hook_caller(CODER).await;
    let input = hook_input("Stop", "s-1", serde_json::json!({}));
    let text =
        Request::post("/v1/hooks/claude-code/stop").header(header::CONTENT_TYPE, "text/plain").body(Body::from("{}")).expect("request");
    assert_eq!(daemon.call(hook.clone(), text).await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(daemon.call(hook.clone(), hook_post("teleport", &input)).await, StatusCode::BAD_REQUEST);
    let malformed = Request::post("/v1/hooks/claude-code/stop")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("["))
        .expect("request");
    assert_eq!(daemon.call(hook.clone(), malformed).await, StatusCode::BAD_REQUEST);
    let charset = Request::post("/v1/hooks/claude-code/stop")
        .header(header::CONTENT_TYPE, "application/json; charset=utf-8")
        .body(Body::from(serde_json::to_vec(&input).expect("input")))
        .expect("request");
    assert_eq!(daemon.call(hook, charset).await, StatusCode::OK);
}

// Over loopback TCP a hook POST needs a hook token for its terminal or the file token. A
// missing token, a token whose terminal was changed, a token signed by another key or a
// hook token presented anywhere but a hook route is 401. The hook key is private and
// outlives a restart, which replaces the file token, so running crews keep delivering.
#[tokio::test]
async fn hook_tokens_are_bound_to_their_terminal_and_survive_restarts() {
    let daemon = Daemon::new().await;
    let state = tempfile::tempdir().expect("state dir");
    let first = Listening::start(&daemon, state.path()).await;
    let token = first.hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await.expect("endpoint").token;
    let stop = "/v1/hooks/claude-code/stop";
    assert_eq!(first.post(stop, Some(&format!("Bearer {token}"))).await, 200);
    assert_eq!(first.post(stop, Some(&format!("Bearer {}", first.file_token))).await, 200, "the user's file token");
    assert_eq!(first.post(stop, None).await, 401, "no token");

    let mut parts: Vec<&str> = token.split('.').collect();
    let reviewer = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, REVIEWER);
    parts[2] = &reviewer;
    assert_eq!(first.post(stop, Some(&format!("Bearer {}", parts.join(".")))).await, 401, "terminal changed under the signature");
    let elsewhere = tempfile::tempdir().expect("other key");
    let foreign = HookKey::load_or_create(elsewhere.path()).expect("other key").mint(&terminal(CODER), "foreign-generation");
    assert_eq!(first.post(stop, Some(&format!("Bearer {foreign}"))).await, 401, "signed by another key");
    assert_eq!(first.post(stop, Some(&format!("Bearer {token}x"))).await, 401, "tampered signature");
    assert_eq!(first.post("/v1/hello", Some(&format!("Bearer {token}"))).await, 401, "hook token off the hook routes");

    let key = state.path().join(TOKEN_DIRECTORY).join(HOOK_KEY_FILE);
    assert_eq!(std::fs::metadata(&key).expect("hook key").permissions().mode() & 0o777, 0o600);
    let file_token = first.file_token.clone();
    drop(first);
    let restarted = Listening::start(&daemon, state.path()).await;
    assert_ne!(restarted.file_token, file_token, "the file token is replaced at each start");
    assert_eq!(restarted.post(stop, Some(&format!("Bearer {token}"))).await, 200, "a running crew's token still verifies");
    assert_eq!(restarted.hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await.expect("endpoint").token, token);
}

// Without a TCP listener there is no host-direct hook endpoint, and those launches keep
// command hooks.
#[tokio::test]
async fn no_listener_means_no_host_direct_hook_endpoint() {
    let daemon = Daemon::new().await;
    let state = tempfile::tempdir().expect("state dir");
    let hooks = HookEndpoint::load(state.path()).expect("hook key");
    assert_eq!(hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await, None);
}

// The hook URL is fixed into each crew's settings at launch, so only a listener with a
// fixed port serves hooks: a port-0 listener binds elsewhere at the next start, and its
// launches keep command hooks rather than post to a dead port.
#[tokio::test]
async fn only_a_fixed_listen_port_serves_hooks() {
    let daemon = Daemon::new().await;
    let state = tempfile::tempdir().expect("state directory");
    let logins = Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start())));
    let ephemeral = ListenAddress::resolve_with("127.0.0.1:0", |_, _| async { Ok(Vec::new()) }).await.expect("listen address");
    let hooks = HookEndpoint::load(state.path()).expect("hook key");
    let key = hooks.key().cloned().expect("loaded key");
    let listener = TcpListener::bind(&ephemeral, state.path(), Arc::clone(&logins), key.clone()).await.expect("bind port 0");
    hooks.publish(&listener);
    assert_eq!(hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await, None, "port 0 keeps command hooks");
    drop(listener);

    // A probed free port can be taken before the listener binds it; probe again if so.
    let mut attempts = 0;
    let (port, listener) = loop {
        let port = std::net::TcpListener::bind("127.0.0.1:0").and_then(|probe| probe.local_addr()).expect("free port").port();
        let fixed =
            ListenAddress::resolve_with(&format!("127.0.0.1:{port}"), |_, _| async { Ok(Vec::new()) }).await.expect("listen address");
        match TcpListener::bind(&fixed, state.path(), Arc::clone(&logins), key.clone()).await {
            Ok(listener) => break (port, listener),
            Err(_) if attempts < 5 => attempts += 1,
            Err(error) => panic!("bind fixed port: {error}"),
        }
    };
    let hooks = HookEndpoint::load(state.path()).expect("hook key");
    hooks.publish(&listener);
    let launch = hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await.expect("a fixed port serves hooks");
    assert_eq!(launch.base_url, format!("http://127.0.0.1:{port}/v1/hooks/claude-code"));
}

// Concurrent creators of the hook key all end up holding the one key that landed on disk,
// so none of them mints tokens the next start refuses.
#[test]
fn concurrent_hook_key_creation_agrees_on_one_key() {
    let directory = tempfile::tempdir().expect("key directory");
    let terminal = terminal(CODER);
    let tokens: Vec<String> = std::thread::scope(|scope| {
        let creators: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| HookKey::load_or_create(directory.path()).expect("hook key").mint(&terminal, "generation")))
            .collect();
        creators.into_iter().map(|creator| creator.join().expect("creator")).collect()
    });
    let reloaded = HookKey::load_or_create(directory.path()).expect("reload").mint(&terminal, "generation");
    assert!(tokens.iter().all(|token| token == &reloaded), "every creator holds the published key");
    let leftovers: Vec<_> = std::fs::read_dir(directory.path()).expect("list").map(|entry| entry.expect("entry").file_name()).collect();
    assert_eq!(leftovers, [std::ffi::OsString::from(HOOK_KEY_FILE)], "no staged files remain");
}

// A token belongs to one launch, even when the session's name is reused by its next launch.
#[tokio::test]
async fn recreated_terminal_refuses_old_hook_token() {
    let daemon = Daemon::new().await;
    let state = tempfile::tempdir().expect("state");
    let listener = Listening::start(&daemon, state.path()).await;
    let old = listener.hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await.expect("launch");
    let route = "/v1/hooks/claude-code/stop";
    assert_eq!(listener.post(route, Some(&format!("Bearer {}", old.token))).await, 200);
    daemon.end(CODER);
    assert_eq!(listener.post(route, Some(&format!("Bearer {}", old.token))).await, 401);
    // The session's next launch is a new generation.
    running_crew_terminal(&daemon.daemon, CODER);
    assert_eq!(listener.post(route, Some(&format!("Bearer {}", old.token))).await, 401);
    assert_eq!(daemon.attention(CODER).await, None);
    let fresh = listener.hooks.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, CODER).await.expect("new launch");
    assert_eq!(listener.post(route, Some(&format!("Bearer {}", fresh.token))).await, 200);
}

// Internal processing failures are logged and returned as a generic 500 body.
// Glue: poisoning the real store lock exercises the handler's error delegation.
#[tokio::test]
async fn hook_internal_error_is_not_returned() {
    let daemon = Daemon::new().await;
    let agents = Arc::clone(&daemon.agents);
    let _ = std::thread::spawn(move || {
        let _guard = agents.lock().expect("store");
        panic!("private failure detail");
    })
    .join();
    let mut request = hook_post("stop", &hook_input("Stop", "s", serde_json::json!({})));
    request.extensions_mut().insert(CallerAuth::Bearer);
    let response = daemon.router.oneshot(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.expect("body");
    let json: serde_json::Value = serde_json::from_slice(&body).expect("json");
    assert_eq!(json, serde_json::json!({"message": "failed to process agent hook event"}));
    assert!(!String::from_utf8_lossy(&body).contains("lock poisoned"));
}

// The MAC binds every identity component, including the creation generation; changing
// any component invalidates it. Pure token logic needs no daemon or socket harness.
#[hegel::test]
fn hook_mac_binds_generation(tc: hegel::TestCase) {
    use hegel::generators as gs;
    // Covers empty, short and long identity components, including separator characters.
    let length = tc.draw(gs::integers::<usize>().min_value(0).max_value(128));
    let generation = tc.draw(gs::integers::<u64>());
    let terminal = AgentHookTerminalRef { namespace: "n.".repeat(length), session_name: "s/".repeat(length) };
    let key = HookKey::load_or_create(tempfile::tempdir().expect("key dir").path()).expect("key");
    let token = key.mint(&terminal, &generation.to_string());
    if length == 0 {
        assert!(key.verify(&token).is_none(), "empty terminal identities are refused");
    } else {
        assert_eq!(key.verify(&token), Some((terminal.clone(), generation.to_string())));
        let mut parts: Vec<String> = token.split('.').map(str::to_owned).collect();
        for index in 1..=4 {
            let original = parts[index].clone();
            parts[index] = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, "changed");
            assert!(key.verify(&parts.join(".")).is_none(), "component {index} is authenticated");
            parts[index] = original;
        }
    }
}

// Glue: a bound endpoint cannot mint an instance token for a missing session;
// the launch retains command hooks and reports the lookup failure in the daemon log.
#[tokio::test]
async fn missing_terminal_keeps_command_hooks() {
    let daemon = Daemon::new().await;
    let endpoint = HookEndpoint::listening_at("http://127.0.0.1:7878");
    assert_eq!(endpoint.claude_code_launch(daemon.sessions.as_ref(), NAMESPACE, "missing").await, None);
}

fn hook_post_with(event: &str, input: &serde_json::Value, token: &str) -> Request<Body> {
    let mut request = hook_post(event, input);
    request.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {token}").parse().expect("header value"));
    request
}

/// Each request one vessel's environment socket served: the caller its accept loop
/// attached, its headers and its path.
type Seen = Arc<std::sync::Mutex<Vec<(Option<CallerAuth>, axum::http::HeaderMap, String)>>>;

/// One Docker vessel's agent forward to flotillad: the vessel's forwarded environment
/// socket, served the daemon's router as the accept loop serves it, and a real drydock
/// agent and client, with only their link in memory, whose outward forward listens on
/// loopback TCP and reaches that socket.
struct ForwardedVessel {
    tcp: SocketAddr,
    seen: Seen,
    _client: drydock_agent::Client,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    _directory: tempfile::TempDir,
}

impl ForwardedVessel {
    async fn start(daemon: &Daemon, environment: &str) -> Self {
        let directory = tempfile::Builder::new().prefix("fvf-").tempdir_in("/tmp").expect("socket directory");
        let socket = directory.path().join("flotilla.sock");
        let listener = tokio::net::UnixListener::bind(&socket).expect("environment socket");
        let seen = Seen::default();
        let recorded = Arc::clone(&seen);
        let router =
            daemon.router.clone().layer(axum::middleware::from_fn(move |request: axum::extract::Request, next: axum::middleware::Next| {
                let caller = match request.extensions().get::<rigging_http_serve::Caller<CallerAuth>>() {
                    Some(rigging_http_serve::Caller::Custom(caller)) => Some(caller.clone()),
                    _ => None,
                };
                recorded.lock().expect("seen").push((caller, request.headers().clone(), request.uri().path().to_owned()));
                next.run(request)
            }));
        let bound = EnvironmentId::new(environment);
        let serving = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (router, environment) = (router.clone(), bound.clone());
                tokio::spawn(async move {
                    let first = stream.read_u8().await.expect("preface");
                    assert!(super::is_http_preface(first), "the forward carries HTTP");
                    let caller = move |_| CallerAuth::Environment { environment, peer: None };
                    let _ = super::serve_sniffed(stream, first, router, caller, std::future::pending()).await;
                });
            }
        });
        let (dialer, listener) = drydock_transport::memory();
        let executable = directory.path().join("agent");
        let agent = tokio::spawn(async move {
            let _ = drydock_agent::Agent::new(listener, "vessel agent".into(), executable).run().await;
        });
        let link = dialer.connect().await.expect("agent link");
        let client = drydock_agent::Client::connect(link, "vessel agent").await.expect("agent hello");
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").and_then(|probe| probe.local_addr()).expect("free port");
        let forward =
            drydock_agent::OutwardForward { id: "flotillad".into(), unix: directory.path().join("guest.sock"), tcp: Some(tcp), user: None };
        client.put_outward_forward(forward, drydock_agent::Endpoint::Unix(socket)).await.expect("outward forward");
        Self { tcp, seen, _client: client, tasks: vec![serving, agent], _directory: directory }
    }

    async fn launch(&self, daemon: &Daemon, session_name: &str) -> HookLaunch {
        daemon
            .hooks
            .vessel_claude_code_launch(&format!("http://{}", self.tcp), daemon.sessions.as_ref(), NAMESPACE, session_name)
            .await
            .expect("launch")
    }

    fn seen(&self) -> Vec<(Option<CallerAuth>, axum::http::HeaderMap, String)> {
        self.seen.lock().expect("seen").clone()
    }
}

impl Drop for ForwardedVessel {
    fn drop(&mut self) {
        self.tasks.iter().for_each(tokio::task::JoinHandle::abort);
    }
}

// Router level, with the caller injected as a vessel's environment socket attaches it: a
// hook POST needs the hook token of a live terminal in that vessel. A missing, forged,
// foreign-key, tampered, deleted, other vessel's or host-direct terminal's token is 401,
// and the token reaches nothing beyond what the vessel already reaches.
#[tokio::test]
async fn vessel_hook_posts_need_a_live_token_for_a_terminal_in_that_vessel() {
    let daemon = Daemon::new().await;
    let vessel = CallerAuth::Environment { environment: EnvironmentId::new(VESSEL), peer: None };
    let launch = |session_name: &'static str| {
        let daemon = &daemon;
        async move {
            daemon
                .hooks
                .vessel_claude_code_launch("http://127.0.0.1:15080", daemon.sessions.as_ref(), NAMESPACE, session_name)
                .await
                .expect("launch")
        }
    };
    let token = launch(VESSEL_CODER).await.token;
    let stop = hook_input("Stop", "vessel-session", serde_json::json!({"stop_hook_active": false}));
    assert_eq!(daemon.call(vessel.clone(), hook_post_with("stop", &stop, &token)).await, StatusCode::OK);
    assert_eq!(daemon.attention(VESSEL_CODER).await, Some(TerminalAttentionState::Idle));
    assert_eq!(daemon.agent(&attachable(VESSEL_CODER)).map(|(status, _)| status), Some(AgentStatus::Idle));

    let generation = launch_of(&daemon.daemon, VESSEL_CODER);
    let foreign = HookKey::generate().expect("other key").mint(&terminal(VESSEL_CODER), &generation);
    let mut parts: Vec<&str> = token.split('.').collect();
    let other = base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, OTHER_CODER);
    parts[2] = &other;
    let forged = parts.join(".");
    for (label, request) in [
        ("no token", hook_post("stop", &stop)),
        ("forged terminal", hook_post_with("stop", &stop, &forged)),
        ("another key", hook_post_with("stop", &stop, &foreign)),
        ("tampered signature", hook_post_with("stop", &stop, &format!("{token}x"))),
        ("another vessel's terminal", hook_post_with("stop", &stop, &launch(OTHER_CODER).await.token)),
        ("a host-direct terminal", hook_post_with("stop", &stop, &launch(CODER).await.token)),
    ] {
        assert_eq!(daemon.call(vessel.clone(), request).await, StatusCode::UNAUTHORIZED, "{label}");
    }
    assert_eq!(daemon.attention(OTHER_CODER).await, None);
    assert_eq!(daemon.attention(CODER).await, None);

    let resources = Request::get("/apis/flotilla.work/v1/namespaces/flotilla/convoys")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .expect("request");
    assert_eq!(daemon.call(vessel.clone(), resources).await, StatusCode::FORBIDDEN);

    daemon.end(VESSEL_CODER);
    assert_eq!(daemon.call(vessel, hook_post_with("stop", &stop, &token)).await, StatusCode::UNAUTHORIZED, "ended terminal");
}

// A Claude Code crew in a Docker vessel posts its hooks to the agent's loopback forward,
// and the stream reaches that vessel's environment socket with every header unchanged:
// its terminal's state updates as over host-direct HTTP. A command request crosses the
// same forward unchanged as that vessel. The same settings aimed at another vessel's
// forward arrive as that vessel and are refused.
#[tokio::test]
async fn vessel_hooks_and_commands_cross_the_agent_forward_unchanged() {
    let daemon = Daemon::new().await;
    let work = ForwardedVessel::start(&daemon, VESSEL).await;
    let other = ForwardedVessel::start(&daemon, OTHER_VESSEL).await;
    let launch = work.launch(&daemon, VESSEL_CODER).await;
    assert_eq!(launch.base_url, format!("http://{}/v1/hooks/claude-code", work.tcp));
    let token = launch.token.clone();
    let claude = claude_code_launched(launch, VESSEL_CODER);

    let start = claude.fire("SessionStart", "startup", &hook_input("SessionStart", "v-1", serde_json::json!({"source": "startup"}))).await;
    assert_eq!(start.commands, ["flotilla hook claude-code session-start"], "SessionStart stays a command in the cut-down CLI");
    let prompt = hook_input("UserPromptSubmit", "v-1", serde_json::json!({"prompt": "fix the bug"}));
    assert_eq!(claude.fire("UserPromptSubmit", "", &prompt).await.http, [HookOutcome::Succeeded]);
    assert_eq!(daemon.attention(VESSEL_CODER).await, Some(TerminalAttentionState::Working));
    let stop = hook_input("Stop", "v-1", serde_json::json!({"stop_hook_active": false}));
    assert_eq!(claude.fire("Stop", "", &stop).await.http, [HookOutcome::Succeeded]);
    assert_eq!(daemon.attention(VESSEL_CODER).await, Some(TerminalAttentionState::Idle));
    let (caller, headers, path) = work.seen().pop().expect("the hook reached the vessel's socket");
    assert_eq!(caller, Some(CallerAuth::Environment { environment: EnvironmentId::new(VESSEL), peer: None }));
    assert_eq!(path, "/v1/hooks/claude-code/stop");
    assert_eq!(headers.get(header::AUTHORIZATION).expect("authorization"), &format!("Bearer {token}"));
    assert_eq!(headers.get(header::HOST).expect("host"), &work.tcp.to_string());

    let mut command = tokio::net::TcpStream::connect(work.tcp).await.expect("connect");
    let request = format!(
        "GET /v1/status HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer opaque\r\nX-Flotilla-Probe: kept\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        work.tcp
    );
    command.write_all(request.as_bytes()).await.expect("request");
    let mut response = Vec::new();
    command.read_to_end(&mut response).await.expect("response");
    assert!(response.starts_with(b"HTTP/1.1 "), "the router answered through the forward");
    let (caller, headers, path) = work.seen().pop().expect("the command reached the vessel's socket");
    assert_eq!(
        (caller, path.as_str()),
        (Some(CallerAuth::Environment { environment: EnvironmentId::new(VESSEL), peer: None }), "/v1/status")
    );
    let forwarded: Vec<(String, String)> =
        headers.iter().map(|(name, value)| (name.as_str().to_owned(), value.to_str().expect("ASCII").to_owned())).collect();
    let sent = [
        ("host", work.tcp.to_string()),
        ("authorization", "Bearer opaque".into()),
        ("x-flotilla-probe", "kept".into()),
        ("accept", "application/json".into()),
        ("connection", "close".into()),
    ];
    assert_eq!(forwarded, sent.map(|(name, value)| (name.to_owned(), value)));

    let misdirected = HookLaunch { base_url: format!("http://{}/v1/hooks/claude-code", other.tcp), token };
    let misdirected = claude_code_launched(misdirected, VESSEL_CODER);
    let outcomes = misdirected.fire("Stop", "", &stop).await.http;
    let [HookOutcome::NonBlockingError(refused)] = outcomes.as_slice() else {
        panic!("another vessel's forward refuses this vessel's token: {outcomes:?}");
    };
    assert!(refused.starts_with("401"), "{refused}");
    let (caller, _, _) = other.seen().pop().expect("the hook reached the other vessel's socket");
    assert_eq!(caller, Some(CallerAuth::Environment { environment: EnvironmentId::new(OTHER_VESSEL), peer: None }));
    assert_eq!(daemon.attention(OTHER_CODER).await, None);
}
