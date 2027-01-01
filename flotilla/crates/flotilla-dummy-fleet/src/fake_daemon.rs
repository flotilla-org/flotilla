//! For tests of the crews alone: a daemon stand-in at the socket a dummy vessel's agent forwards
//! to. It speaks the daemon's wire as a crew meets it, one connection per `flotilla` call: a verb
//! posted to `/verbs/{name}` with the crew's claims header, answered with its `Invoked`, as the
//! real route answers a crew (#4967); Claude Code's HTTP hook posts; and a framed Hello then a
//! command hook, the only framed request the environment socket serves a crew. It answers the
//! crew's verbs as the test's script says and records what arrives.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use flotilla_environment::environment::{PrepareOpts, ProvisionOpts};
use flotilla_protocol::{
    commands::{CommandValue, StallProposedDisposition},
    verbs::{Invocation, Invoked, Outcome, Status},
    EnvironmentId, Message, NodeId, Request, Response, CREW_CLAIMS_HEADER,
};
use flotilla_resources::{DockerEnvironmentSpec, EnvironmentSpec};
use serde_json::Value;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::mpsc,
};

use crate::{fleet::DummyFleet, LAST_TURN_MARKER};

/// The hook URL and token the stand-in gives a crew's launch environment.
pub(crate) const HOOK_URL: &str = "http://127.0.0.1:15080/v1/hooks/claude-code";
pub(crate) const HOOK_TOKEN: &str = "hook-token";

/// What the stand-in answers and records.
pub(crate) struct FakeDaemon {
    /// Every submitted change-request reference starts with this.
    pub(crate) reference_prefix: String,
    /// Handoffs to refuse before accepting them.
    pub(crate) handoff_refusals: Mutex<usize>,
    /// The crew commands and publications, in arrival order.
    commands: mpsc::UnboundedSender<String>,
    /// Hook events: an HTTP post's `<event>`, or `command:<native hook>` for a command hook.
    pub(crate) hooks: Mutex<Vec<String>>,
    /// Each connection's crew claims: a framed Hello's, or a verb call's claims header.
    pub(crate) claims: Mutex<Vec<BTreeMap<String, String>>>,
    _directory: tempfile::TempDir,
}

impl FakeDaemon {
    /// A stand-in serving the vessel `environment` the fleet's container vendor realises, whose
    /// agent forwards the daemon endpoint to it, and the receiver of the commands it records.
    pub(crate) async fn serve(
        fleet: &DummyFleet,
        environment: &str,
        reference_prefix: &str,
        handoff_refusals: usize,
    ) -> (Arc<Self>, mpsc::UnboundedReceiver<String>) {
        let directory = tempfile::tempdir().expect("socket directory");
        let socket = directory.path().join("daemon.sock");
        let listener = UnixListener::bind(&socket).expect("bind");
        let (commands, recorded) = mpsc::unbounded_channel();
        let daemon = Arc::new(Self {
            reference_prefix: reference_prefix.into(),
            handoff_refusals: Mutex::new(handoff_refusals),
            commands,
            hooks: Mutex::default(),
            claims: Mutex::default(),
            _directory: directory,
        });
        realise_vessel(fleet, environment, &socket).await;
        let serving = Arc::downgrade(&daemon);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Some(daemon) = serving.upgrade() else { return };
                tokio::spawn(async move { daemon.connection(stream).await });
            }
        });
        (daemon, recorded)
    }

    async fn connection(self: Arc<Self>, mut stream: UnixStream) {
        let mut preface = [0u8; 5];
        if stream.read_exact(&mut preface).await.is_err() {
            return;
        }
        if &preface == b"POST " {
            return self.http(stream, preface).await;
        }
        let session = flotilla_transport::message::unix_message_session_with_prefix(stream, preface.to_vec());
        let Ok(Some(Message::Hello { display_name, crew_claims, .. })) = session.read().await else { return };
        self.claims.lock().expect("claims").push(crew_claims);
        let hello = Message::Hello {
            protocol_version: flotilla_protocol::versions::Interface::Vessel.range().current,
            oldest_version: Some(flotilla_protocol::versions::Interface::Vessel.range().oldest),
            node_id: NodeId::new("fake-daemon"),
            display_name,
            session_id: uuid::Uuid::new_v4(),
            connection_role: Some(flotilla_protocol::ConnectionRole::Client),
            agent: None,
            crew_claims: BTreeMap::new(),
        };
        if session.write(hello).await.is_err() {
            return;
        }
        while let Ok(Some(Message::Request { id, request })) = session.read().await {
            let reply = match request {
                Request::AgentHook { event } => {
                    self.hooks.lock().expect("hooks").push(format!("command:{}", event.hook_event.unwrap_or_default()));
                    vec![Message::ok_response(id, Response::AgentHook)]
                }
                // The environment socket serves a crew only its hooks framed; it calls verbs.
                other => panic!("a crew's framed request other than a hook is refused, as the daemon refuses it: {other:?}"),
            };
            for message in reply {
                if session.write(message).await.is_err() {
                    return;
                }
            }
        }
    }

    /// What the crew's call of `verb` on `subject` with `params` came to, as the daemon's verb
    /// route answers it: a command's error is the subject's refusal, anything else is done.
    fn verb(&self, verb: &str, subject: &str, params: &serde_json::Map<String, Value>) -> Outcome {
        let text = |name: &str| params.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        let done = |result: Value| Outcome {
            subject: subject.to_owned(),
            status: Status::Done,
            condition: None,
            reason: None,
            error: None,
            result: Some(result),
        };
        let ok = || done(serde_json::to_value(CommandValue::Ok).expect("a command value"));
        let refused = |reason: &str| Outcome {
            subject: subject.to_owned(),
            status: Status::Refused,
            condition: None,
            reason: Some(reason.to_owned()),
            error: None,
            result: None,
        };
        let (entry, outcome) = match verb {
            "convoy.submit" if text("kind") == "decision-ledger" => ("submit-ledger".to_string(), ok()),
            "convoy.submit" => {
                let reference = text("reference");
                assert!(reference.starts_with(&self.reference_prefix), "{reference}");
                ("submit".to_string(), ok())
            }
            "convoy.handoff" => {
                let mut refusals = self.handoff_refusals.lock().expect("refusals");
                if *refusals > 0 {
                    *refusals -= 1;
                    ("handoff-refused".to_string(), refused("resource conflict"))
                } else {
                    let last = if text("message").contains(LAST_TURN_MARKER) { "!" } else { "" };
                    (format!("handoff:{}{last}", text("target")), ok())
                }
            }
            "convoy.stall" => {
                let fail = serde_json::to_value(StallProposedDisposition::Fail).expect("a disposition");
                let proposal = if params.get("propose") == Some(&fail) { "fail" } else { "resume" };
                (format!("stall:{proposal}"), ok())
            }
            "convoy.resolve_stall" if text("operation") == "resume" => {
                // The scripts name a convoy by its record name, whose address is `convoy:<name>`.
                let convoy = subject.rsplit('/').next().and_then(|segment| segment.strip_prefix("convoy:")).unwrap_or(subject);
                (format!("resume:{convoy}/{}/{}", text("vessel"), text("role")), ok())
            }
            "artifact.put" => {
                assert_eq!(text("kind"), "decision-ledger");
                let response = Response::ArtifactPut { address: "artifact/ledger".into(), digest: "digest".into(), view_url: None };
                ("ledger".to_string(), done(serde_json::to_value(response).expect("a response")))
            }
            "convoy.explain" => return refused("the stand-in explains nothing"),
            other => panic!("dummy crews call only their seat's verbs, not {other} {params:?}"),
        };
        self.commands.send(entry).expect("test listens");
        outcome
    }

    /// One HTTP request: a crew's verb call, answered with its `Invoked`, or a Claude Code hook
    /// post, authorised by the launch's token and answered with no content.
    async fn http(&self, mut stream: UnixStream, preface: [u8; 5]) {
        let mut request = preface.to_vec();
        let mut buffer = [0u8; 4096];
        let head_end = loop {
            if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                break end;
            }
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(read) => request.extend_from_slice(&buffer[..read]),
            }
        };
        let head = String::from_utf8_lossy(&request[..head_end]).to_string();
        let header = |name: &str| {
            head.lines().skip(1).find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_owned())
            })
        };
        let length = header("content-length").and_then(|length| length.parse::<usize>().ok()).unwrap_or_default();
        while request.len() < head_end + 4 + length {
            match stream.read(&mut buffer).await {
                Ok(0) | Err(_) => return,
                Ok(read) => request.extend_from_slice(&buffer[..read]),
            }
        }
        let body = &request[head_end + 4..];
        let path = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
        if let Some(verb) = path.strip_prefix("/verbs/") {
            let claims = header(CREW_CLAIMS_HEADER).unwrap_or_else(|| panic!("a crew's verb call states its claims: {head}"));
            let claims: BTreeMap<String, String> = serde_json::from_str(&claims).expect("the claims header is a JSON object");
            self.claims.lock().expect("claims").push(claims);
            let invocation: Invocation = serde_json::from_slice(body).expect("a verb invocation");
            let outcomes = invocation.subjects.iter().map(|subject| self.verb(verb, subject, &invocation.params)).collect();
            let answer =
                serde_json::to_vec(&Invoked { invocation: invocation.invocation, outcomes, renamed: Vec::new() }).expect("an answer");
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                answer.len()
            );
            let _ = stream.write_all(head.as_bytes()).await;
            let _ = stream.write_all(&answer).await;
            return;
        }
        let event = path.strip_prefix("/v1/hooks/claude-code/").unwrap_or_else(|| panic!("hook path {path}"));
        assert!(head.contains(&format!("Authorization: Bearer {HOOK_TOKEN}")), "{head}");
        let body: serde_json::Value = serde_json::from_slice(body).expect("a JSON hook payload");
        assert!(body["session_id"].is_string() && body["cwd"].is_string(), "{body}");
        self.hooks.lock().expect("hooks").push(event.to_string());
        let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").await;
    }
}

/// Realise `environment` with the fleet's container vendor, and have its agent forward the
/// vessel's daemon endpoint to `socket`, as the daemon asks when it places a crew there.
async fn realise_vessel(fleet: &DummyFleet, environment: &str, socket: &Path) {
    use flotilla_discovery_api::Factory;
    let vendor = &fleet.vendor.factories[0];
    let config_dir = tempfile::tempdir().expect("config directory");
    let config = flotilla_config::ConfigStore::with_base(config_dir.path().to_path_buf());
    let runner: Arc<dyn flotilla_provider_runtime::CommandRunner> =
        Arc::new(flotilla_environment::environment::dummy::DummyCommandRunner::default());
    let root = flotilla_paths::path_context::ExecutionEnvironmentPath::new("/");
    let provider =
        vendor.probe(&flotilla_discovery_api::EnvironmentBag::new(), &config, &root, runner).await.expect("the container vendor");
    let spec = EnvironmentSpec {
        cloud_sandbox: None,
        provider_address: None,
        host_direct: None,
        docker: Some(DockerEnvironmentSpec {
            host_ref: "host".into(),
            image: "dummy/crew:latest".into(),
            image_build_ref: None,
            declared_agent_adapters: Default::default(),
            required_agent_adapters: Default::default(),
            pull_policy: Default::default(),
            mounts: Vec::new(),
            env: Default::default(),
            devices: Vec::new(),
        }),
    };
    // A vessel the previous process's fleet realised is adopted; otherwise it is realised now.
    let id = EnvironmentId::new(environment);
    let handle = match provider.inspect(&id).await.expect("inspect") {
        Some(handle) => handle,
        None => {
            let prepared = provider.prepare(&spec, &PrepareOpts::default()).await.expect("prepare");
            provider.provision(id, &prepared, ProvisionOpts::default()).await.expect("provision")
        }
    };
    handle.agent().forward_controller_socket(Path::new("/run/flotilla.sock"), None, socket).await.expect("forward");
    assert_eq!(fleet.vendor.forward_target(environment), Some(PathBuf::from(socket)));
}
