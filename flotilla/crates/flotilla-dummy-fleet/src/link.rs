//! How a dummy crew reaches its daemon: as a crew process in its vessel does.
//!
//! A real crew in a Docker vessel runs `flotilla crew …` against the daemon socket mounted at
//! `FLOTILLA_DAEMON_SOCKET`, and Claude Code posts its hooks to `FLOTILLA_HOOK_URL`, which the
//! vessel's agent forwards to the daemon's socket for that environment. A dummy crew has no
//! process inside a container, so it connects to the controller socket the vessel's agent
//! forwards to (the vendor's forward target) for both. A crew on this host itself connects to the
//! daemon socket its launch names, as a host-direct crew's `flotilla` does. The difference is in what the daemon
//! sees: a mounted socket lets it read the calling process's environment for kernel-peer
//! claims, while a forwarded connection carries only the claims the client's Hello states.
//! Here the Hello states the same claims a real crew's `flotilla` reads from its environment.
//!
//! A crew in a vessel calls verbs as itself (#4967): each command opens one connection to the
//! forward and posts its verb there, stating the crew's claims in the claims header, as one
//! `flotilla` invocation in the vessel does. A crew on this host opens one connection, says Hello
//! and sends one request, as one host-direct `flotilla` invocation does. Hook events go as Claude Code sends them: over HTTP when the launch
//! environment carries the hook URL and token, except command-only events, which run
//! `flotilla hook claude-code <event>` over the crew connection.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use flotilla_agent::{ClaudeCodeHookTransport, CLAUDE_CODE_HOOK_TOKEN_ENV, CLAUDE_CODE_HOOK_URL_ENV};
use flotilla_client::{
    crew_verbs::{self, Ask},
    SocketDaemon,
};
use flotilla_daemon_api::daemon::DaemonHandle;
use flotilla_protocol::{commands::CommandValue, verbs::Invoked, versions::Interface, AgentHookTerminalRef, Command, CommandAction};
use flotilla_transport::traffic::{self, Tracked};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use flotilla_agent_connector::Speaker;

use crate::{crew::CrewIdentity, fleet::DummyFleet};

/// How long a crew keeps trying to reach a daemon that does not answer, as across its restart.
const UNREACHABLE_PATIENCE: Duration = Duration::from_secs(120);
/// The longest pause between attempts to reach the daemon.
const UNREACHABLE_BACKOFF: Duration = Duration::from_secs(2);
/// A command whose result takes longer than this is reported to the crew as lost.
const COMMAND_RESULT_TIMEOUT: Duration = Duration::from_secs(120);

/// Where a crew's Claude Code hooks post: the base URL and the bearer token its launch
/// environment carries. The state file keeps no secret, so a crew resumed from it has the URL
/// without the token, and its hooks run as commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CrewHooks {
    pub(crate) url: String,
    #[serde(skip)]
    pub(crate) token: String,
}

impl CrewHooks {
    /// The hook URL and token in a launch environment, when it carries both.
    pub(crate) fn from_environment(environment: &[(String, String)]) -> Option<Self> {
        let get =
            |key: &str| environment.iter().rev().find(|(name, value)| name == key && !value.is_empty()).map(|(_, value)| value.clone());
        Some(Self { url: get(CLAUDE_CODE_HOOK_URL_ENV)?, token: get(CLAUDE_CODE_HOOK_TOKEN_ENV)? })
    }
}

/// What a crew away from its host asks in place of `action`: the verb `flotilla` calls in a vessel.
fn ask_of(action: &CommandAction) -> Result<Option<Ask>, String> {
    Ok(Some(match action {
        CommandAction::CrewPromise { operation, .. } => Ask::promise(operation)?,
        CommandAction::CrewStall { reason, proposed_disposition, message, .. } => Ask::stall(*reason, *proposed_disposition, message),
        CommandAction::CrewHandoff { target, message, carries, reassign, .. } => Ask::handoff(target, message, carries, reassign),
        CommandAction::ConvoyResolveStall { convoy, vessel, role, operation, message, .. } => {
            Ask::resolve_stall(convoy, vessel, role, *operation, message)
        }
        CommandAction::QueryExplainConvoy { name, .. } => Ask::explain(name),
        CommandAction::ConvoyStart { intent } => Ask::start(intent)?,
        CommandAction::ConvoyResume { name, prompt, vessel, role, reopen: false, .. } => {
            Ask::resume(name, prompt, vessel.as_deref(), role.as_deref())
        }
        CommandAction::ConvoyEnd { name, reason, .. } => Ask::end(name, reason.as_deref()),
        _ => return Ok(None),
    }))
}

/// One crew's way to its daemon: the environment it runs in and who it is.
pub(crate) struct CrewLink<'a> {
    pub(crate) fleet: &'a DummyFleet,
    pub(crate) environment: &'a str,
    pub(crate) identity: &'a CrewIdentity,
    pub(crate) cwd: &'a str,
    /// The stable key of the command being sent, kept across its retries.
    pub(crate) request_key: Option<&'a str>,
}

impl CrewLink<'_> {
    /// Send `action` as `flotilla crew …` does, and return its value.
    pub(crate) async fn execute(&self, action: CommandAction) -> Result<CommandValue, String> {
        if !self.fleet.on_host(self.environment) {
            if let Some(ask) = ask_of(&action)? {
                return Ok(ask.value(self.call(&ask.from(&self.seat())?).await?));
            }
        }
        let client = self.connect().await?;
        let command = Command::builder().action(action).build();
        if command.action.is_query() {
            return client.execute_query(command, uuid::Uuid::new_v4()).await;
        }
        let execute = client.execute_keyed(command, self.request_key.map(str::to_owned));
        tokio::time::timeout(COMMAND_RESULT_TIMEOUT, flotilla_client::wait_for_execution(&*client, execute, |_| {}))
            .await
            .map_err(|_| "the command's result was lost".to_string())?
    }

    /// Publish a decision ledger as `flotilla artifact put` does: the file is written where the
    /// crew runs and the daemon reads it from there.
    pub(crate) async fn put_ledger(&self, body: &str) -> Result<String, String> {
        self.put_markdown("decision-ledger", "", body).await
    }

    /// Put a Markdown artifact of `kind` about `about` as `flotilla artifact put` does, answering
    /// with the address it prints.
    pub(crate) async fn put_markdown(&self, kind: &str, about: &str, body: &str) -> Result<String, String> {
        let runner = self.fleet.vendor.runner(self.environment).ok_or_else(|| format!("environment {} is gone", self.environment))?;
        let path = PathBuf::from(format!("/tmp/flotilla-dummy-{}-{kind}.md", self.identity.role));
        runner.write_file(&path, body).await?;
        if !self.fleet.on_host(self.environment) {
            let call = crew_verbs::artifact_put(&self.seat(), kind, about, &BTreeMap::new(), "text/markdown", &path)?;
            return match crew_verbs::response(self.call(&call).await?)? {
                flotilla_protocol::Response::ArtifactPut { address, .. } => Ok(address),
                other => Err(format!("artifact put answered {other:?}")),
            };
        }
        let client = self.connect().await?;
        let (address, _, _) = client.artifact_put(kind.into(), about.into(), BTreeMap::new(), "text/markdown".into(), path).await?;
        Ok(address)
    }

    /// Appends Claude Code's transcript line for hook `event` to the crew's session log, under the
    /// home its environment gives Claude Code: in its vendor's backing, or, in an environment no
    /// vendor made, on this host.
    pub(crate) async fn transcribe(&self, event: &str) -> Result<(), String> {
        let session = self.identity.harness_session_id();
        self.append_transcript(serde_json::json!({ "type": event, "sessionId": session, "cwd": self.cwd })).await
    }

    /// Appends a turn's line as Claude Code 2.1.337 writes one: a prompt the crew was given as a
    /// `user` line whose content is its text, what it said back as an `assistant` line of one
    /// text block.
    pub(crate) async fn transcribe_turn(&self, speaker: Speaker, text: &str, queued_at: Option<i64>) -> Result<(), String> {
        let session = self.identity.harness_session_id();
        let timestamp = flotilla_resources::clock::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut line = match speaker {
            Speaker::User => serde_json::json!({
                "type": "user", "sessionId": session, "cwd": self.cwd, "timestamp": timestamp,
                "message": { "role": "user", "content": text },
            }),
            Speaker::Assistant => serde_json::json!({
                "type": "assistant", "sessionId": session, "cwd": self.cwd, "timestamp": timestamp,
                "message": { "role": "assistant", "content": [{ "type": "text", "text": text }] },
            }),
        };
        if let Some(queued_at) = queued_at {
            line["promptSource"] = "queued".into();
            line["sentAtMs"] = queued_at.into();
        }
        self.append_transcript(line).await
    }

    /// Appends the line Claude Code writes as it queues a prompt behind one whose hooks still run,
    /// which has no text: when it says that was.
    pub(crate) async fn transcribe_queued(&self) -> Result<i64, String> {
        let now = flotilla_resources::clock::now();
        let timestamp = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let session = self.identity.harness_session_id();
        let line = serde_json::json!({ "type": "queue-operation", "operation": "enqueue", "timestamp": timestamp, "sessionId": session });
        self.append_transcript(line).await?;
        Ok(now.timestamp_millis())
    }

    async fn append_transcript(&self, line: serde_json::Value) -> Result<(), String> {
        let Some(home) = &self.identity.home else { return Ok(()) };
        let session = self.identity.harness_session_id();
        // Claude Code names a project's directory from its working directory.
        let project: String = self.cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let path = Path::new(home).join("projects").join(project).join(format!("{session}.jsonl"));
        let line = format!("{line}\n");
        if !self.fleet.on_host(self.environment) {
            return match self.fleet.vendor.append(self.environment, &path, &line) {
                true => Ok(()),
                false => Err(format!("environment {} is gone", self.environment)),
            };
        }
        let directory = path.parent().expect("a project directory");
        tokio::fs::create_dir_all(directory).await.map_err(|error| format!("create {}: {error}", directory.display()))?;
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await
            .map_err(|error| format!("open {}: {error}", path.display()))?;
        tokio::io::AsyncWriteExt::write_all(&mut file, line.as_bytes()).await.map_err(|error| format!("write {}: {error}", path.display()))
    }

    /// Deliver Claude Code's hook `event`, as Claude Code does for the crew's session, with the
    /// event's own `fields` beside the common ones.
    pub(crate) async fn hook_with(&self, event: &str, fields: serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
        let Some(session_name) = &self.identity.session else { return Ok(()) };
        let mut payload = serde_json::json!({ "session_id": self.identity.harness_session_id(), "cwd": self.cwd });
        payload.as_object_mut().expect("a payload object").extend(fields);
        let payload = payload.to_string();
        let environment = self.identity.hooks.iter().flat_map(|hooks| hooks.environment()).collect::<Vec<_>>();
        match (ClaudeCodeHookTransport::from_environment(&environment), &self.identity.hooks) {
            (transport, Some(hooks)) if transport.posts(event) => {
                let stream = self.patiently(|socket| async move { connect(&socket).await }).await?;
                post_hook(stream, hooks, event, payload.as_bytes()).await
            }
            _ => {
                let terminal = AgentHookTerminalRef { namespace: self.identity.namespace.clone(), session_name: session_name.clone() };
                let event = flotilla_agent::hook_event("claude-code", event, payload.as_bytes(), Some(terminal), None)?;
                self.connect().await?.send_agent_hook(event).await
            }
        }
    }

    /// The crew's own seat, as its verbs name it.
    fn seat(&self) -> crew_verbs::Seat {
        crew_verbs::Seat { convoy: self.identity.convoy.clone(), project: None }
    }

    /// Calls `call` as the crew, keyed by the command's stable key across its retries; while the
    /// daemon does not answer, the crew tries again to reach it.
    async fn call(&self, call: &crew_verbs::CrewCall) -> Result<Invoked, String> {
        let claims = flotilla_protocol::crew_claims_from(|key| self.identity.claim(key));
        let mut invocation = call.invocation();
        if let Some(key) = self.request_key {
            invocation.invocation = key.to_owned();
        }
        let stream = self.patiently(|socket| async move { connect(&socket).await }).await?;
        tokio::time::timeout(COMMAND_RESULT_TIMEOUT, crew_verbs::post(stream, call.verb, &invocation, &claims))
            .await
            .map_err(|_| "the command's result was lost".to_string())?
    }

    /// A connection to the daemon, as the crew's identity; while the daemon does not answer,
    /// the crew tries again.
    async fn connect(&self) -> Result<Arc<SocketDaemon>, String> {
        let claims = flotilla_protocol::crew_claims_from(|key| self.identity.claim(key));
        let interface = if self.fleet.on_host(self.environment) { Interface::ClientSocket } else { Interface::Vessel };
        self.patiently(|socket| {
            let claims = claims.clone();
            async move { SocketDaemon::connect_with_crew_claims(&socket, interface, claims).await }
        })
        .await
    }

    async fn patiently<T, F: std::future::Future<Output = Result<T, String>>>(&self, attempt: impl Fn(PathBuf) -> F) -> Result<T, String> {
        let deadline = tokio::time::Instant::now() + UNREACHABLE_PATIENCE;
        let mut backoff = Duration::from_millis(50);
        loop {
            let socket = match self.fleet.on_host(self.environment) {
                true => self.identity.daemon_socket.as_ref().map(PathBuf::from),
                false => self.fleet.vendor.forward_target(self.environment),
            };
            let error = match socket {
                Some(socket) => match attempt(socket).await {
                    Ok(done) => return Ok(done),
                    Err(error) => error,
                },
                None if self.fleet.on_host(self.environment) => "the crew's launch names no daemon socket".to_owned(),
                None => format!("environment {} forwards no daemon endpoint", self.environment),
            };
            if tokio::time::Instant::now() >= deadline {
                return Err(error);
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(UNREACHABLE_BACKOFF);
        }
    }
}

impl CrewHooks {
    fn environment(&self) -> [(String, String); 2] {
        [(CLAUDE_CODE_HOOK_URL_ENV.into(), self.url.clone()), (CLAUDE_CODE_HOOK_TOKEN_ENV.into(), self.token.clone())]
    }
}

/// A connection to `socket`, its traffic counted as the runtime's work, as a crew's daemon
/// connection's is.
async fn connect(socket: &Path) -> Result<Tracked<tokio::net::UnixStream>, String> {
    traffic::connect_unix(socket).await.map_err(|error| format!("connect {}: {error}", socket.display()))
}

/// POST one hook event to `<url>/<event>` over `stream`, a connection to the vessel's forward, as
/// Claude Code's HTTP hook does, and require a success status.
async fn post_hook(mut stream: Tracked<tokio::net::UnixStream>, hooks: &CrewHooks, event: &str, body: &[u8]) -> Result<(), String> {
    let (authority, path) = split_url(&hooks.url)?;
    let head = format!(
        "POST {}/{event} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        path.trim_end_matches('/'),
        hooks.token,
        body.len()
    );
    let exchange = async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body).await?;
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await?;
        Ok::<_, std::io::Error>(response)
    };
    let response = tokio::time::timeout(COMMAND_RESULT_TIMEOUT, exchange)
        .await
        .map_err(|_| format!("hook {event} had no response"))?
        .map_err(|error| format!("hook {event}: {error}"))?;
    let status = String::from_utf8_lossy(&response).split_whitespace().nth(1).and_then(|code| code.parse::<u16>().ok());
    match status {
        Some(status) if (200..300).contains(&status) => Ok(()),
        Some(status) => Err(format!("hook {event} answered HTTP {status}")),
        None => Err(format!("hook {event} had no HTTP status")),
    }
}

/// The authority and path of an `http://` URL.
fn split_url(url: &str) -> Result<(&str, &str), String> {
    let rest = url.strip_prefix("http://").ok_or_else(|| format!("hook URL {url} is not http"))?;
    Ok(rest.find('/').map_or((rest, "/"), |at| rest.split_at(at)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_url_splits_into_authority_and_path() {
        assert_eq!(split_url("http://127.0.0.1:15080/v1/hooks/claude-code"), Ok(("127.0.0.1:15080", "/v1/hooks/claude-code")));
        assert_eq!(split_url("http://127.0.0.1:15080"), Ok(("127.0.0.1:15080", "/")));
        assert!(split_url("https://example").is_err());
    }
}
