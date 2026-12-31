#[path = "support/local.rs"]
mod local;
use drydock::api::ProviderApi;
use drydock::{
    HostConnection, HostSpec, Supervisor, ToolDetector,
    client::{Client, Error, Observer, StatusCache},
    credentials::*,
};
use drydock_protocol::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::watch,
};

fn spec() -> HostSpec {
    HostSpec {
        name: "rust".into(),
        connection: HostConnection::Managed { command: vec![env!("CARGO_BIN_EXE_drydock-host").into()], runtime: None },
        configuration: serde_json::from_value(serde_json::json!({"providers":{"a":{"module":"reference","settings":{}}}})).unwrap(),
        credentials: BTreeMap::from([("a".into(), CredentialReference::Env { name: "PATH".into() })]),
    }
}
// Reference accepts byte-sized RAM and zero disk; vendor modules apply their own limits.
async fn prepare(client: &(impl ProviderApi + ?Sized)) -> Prepared {
    client
        .prepare(
            "a",
            &PrepareRequest {
                platform: None,
                route: None,
                image_pull: None,
                size: drydock_protocol::Size { cpus: 1., memory_bytes: 1024, disk_bytes: None },
                image_digest: "sha256:image".into(),
                tools_digest: "sha256:tools".into(),
            },
        )
        .await
        .unwrap()
}
fn request(prepared: Prepared) -> ProvisionRequest {
    ProvisionRequest {
        caller: None,
        label: "label".into(),
        prepared,
        size: Size { cpus: 1., memory_bytes: 1024, disk_bytes: None },
        egress: EgressRequest::default(),
        ssh_public_key: None,
        mounts: vec![],
        devices: vec![],
        overcommit: None,
    }
}
fn supervisor(path: &std::path::Path) -> Supervisor {
    let mut s = Supervisor::new(path.join("run"), Arc::new(BuiltinCredentials::default()));
    s.refresh_interval = Duration::from_millis(20);
    s
}

// ADR 0070: managed hosts spawn, accept idempotent provision, and expose every
// lifecycle/stream route with typed values. Real reference host, real Unix socket.
#[tokio::test]
async fn typed_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = supervisor(dir.path()).start(spec()).await.unwrap();
    host.ready(Duration::from_secs(5)).await.unwrap();
    let c = &host.client;
    let prepared = prepare(c).await;
    let environment = c.provision("a", &request(prepared.clone())).await.unwrap().into_inner();
    assert_eq!(c.provision("a", &request(prepared)).await.unwrap().into_inner(), environment);
    assert_eq!(c.list("a").await.unwrap(), vec![environment.clone()]);
    assert_eq!(c.inspect("a", &environment.id).await.unwrap(), environment);
    assert!(matches!(c.reach("a", &environment.id).await.unwrap(), Reach::Relay { .. }));
    let mut stream = c.relay("a", &environment.id).await.unwrap();
    stream.write_all(b"hello").await.unwrap();
    let mut bytes = [0; 5];
    stream.read_exact(&mut bytes).await.unwrap();
    assert_eq!(&bytes, b"hello");
    let mut exec = c.exec("a", &environment.id, &ExecRequest { command: vec!["echo".into(), "hello".into()], user: None }).await.unwrap();
    let mut output = String::new();
    exec.read_to_string(&mut output).await.unwrap();
    assert_eq!(output, "hello\n");
    let token = c.suspend("a", &environment.id).await.unwrap();
    c.resume("a", &environment.id, &token).await.unwrap();
    c.export("a", &environment.id).await.unwrap();
    c.quota("a").await.unwrap();
    let period: Period = serde_json::from_value(serde_json::json!({"start":"2026-01-01T00:00:00Z","end":"2026-01-02T00:00:00Z"})).unwrap();
    c.usage("a", &period).await.unwrap();
    c.destroy("a", &environment.id).await.unwrap();
    c.destroy("a", &environment.id).await.unwrap();
    assert!(matches!(c.inspect("a", "missing").await, Err(Error::Protocol(ProtocolError::NotFound { .. }))));
}

// The injected detector reports absent node/uv without ever trying to spawn.
struct Missing;
#[async_trait::async_trait]
impl ToolDetector for Missing {
    async fn available(&self, _: &str) -> bool {
        false
    }
}
#[tokio::test]
async fn missing_runtime_is_not_ready() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = supervisor(dir.path());
    s.detector = Arc::new(Missing);
    for runtime in ["node", "uv"] {
        let mut spec = spec();
        spec.name = runtime.into();
        if let HostConnection::Managed { runtime: tool, .. } = &mut spec.connection {
            *tool = Some(runtime.into());
        }
        let mut host = s.start(spec).await.unwrap();
        let start = tokio::time::Instant::now();
        assert!(matches!(host.ready(Duration::from_millis(100)).await, Err(Error::ReadinessTimeout(Readiness::MissingTool { .. }))));
        assert!(start.elapsed() >= Duration::from_millis(100));
        assert!(matches!(host.status.borrow().readiness, Readiness::MissingTool { .. }));
    }
}

// A host that fails says why, with its settings and credentials masked, and is started again until it
// answers. The host is a script until it is fixed, then the real one.
#[cfg(unix)]
#[tokio::test]
async fn a_failing_host_says_why_and_is_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    std::fs::write(&token, "swordfish-credential\n").unwrap();
    let mut spec = spec();
    spec.configuration = serde_json::from_value(
        serde_json::json!({"providers":{"a":{"module":"reference","settings":{"mode": "resumable", "region": "secret-region"}}}}),
    )
    .unwrap();
    spec.credentials = BTreeMap::from([("a".into(), CredentialReference::File { path: token.clone(), json_field: None })]);
    if let HostConnection::Managed { command, .. } = &mut spec.connection {
        let script = r#"[ -e "$1/fixed" ] && shift && exec "$@"
            echo "no such region secret-region for $(cat "$1/token")" >&2; exit 3"#;
        *command = ["sh", "-c", script, "host", dir.path().to_str().unwrap(), env!("CARGO_BIN_EXE_drydock-host")].map(Into::into).into();
    }
    let mut host = supervisor(dir.path()).start(spec).await.unwrap();
    let failed =
        Readiness::Unknown { reason: "host exited with exit status: 3; restarting: no such region <REDACTED> for <REDACTED>".into() };
    tokio::time::timeout(Duration::from_secs(5), host.status.wait_for(|status| status.readiness == failed)).await.unwrap().unwrap();
    std::fs::write(dir.path().join("fixed"), "").unwrap();
    tokio::time::timeout(Duration::from_secs(10), host.status.wait_for(|status| status.generation == 1)).await.unwrap().unwrap();
}

// Killing the real Rust host forces the supervisor to restart it. Observation
// retains its old cursor and receives the marked gap snapshot after restart.
// The harness is Unix's: a `sh` wrapper records the PID, and SIGKILL kills it.
#[cfg(unix)]
#[tokio::test]
async fn restart_resumes_observe_as_gap() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("pid");
    let mut spec = spec();
    // Process boundary wrapper records the child PID, then execs the reference host.
    if let HostConnection::Managed { command, .. } = &mut spec.connection {
        *command = vec![
            "sh".into(),
            "-c".into(),
            "echo $$ > \"$1\"; shift; exec \"$@\"".into(),
            "host-wrapper".into(),
            pid_file.to_string_lossy().into_owned(),
            env!("CARGO_BIN_EXE_drydock-host").into(),
        ];
    }
    let mut host = supervisor(dir.path()).start(spec).await.unwrap();
    let initial = host.ready(Duration::from_secs(5)).await.unwrap();
    let mut observer = Observer::new(host.client.clone(), None);
    let record = tokio::time::timeout(Duration::from_secs(3), observer.next()).await.unwrap().unwrap();
    assert!(matches!(record, ObserveRecord::Snapshot { .. }));
    let cursor = observer.cursor().unwrap().to_owned();
    let pid: i32 = tokio::fs::read_to_string(&pid_file).await.unwrap().trim().parse().unwrap();
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            host.status.changed().await.unwrap();
            let status = host.status.borrow().clone();
            if status.generation > initial.generation && matches!(status.readiness, Readiness::Ready) {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(observer.cursor(), Some(cursor.as_str()));
    let record = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(record) = observer.next().await {
                break record;
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(record, ObserveRecord::Snapshot { .. }));
    let new_pid: i32 = tokio::fs::read_to_string(&pid_file).await.unwrap().trim().parse().unwrap();
    assert_ne!(pid, new_pid);
    drop(host);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if unsafe { libc::kill(new_pid, 0) } != 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

// HTTP boundary stand-in: capture call count and return chosen protocol responses.
struct Http {
    calls: Mutex<Vec<String>>,
    version: &'static str,
}
#[async_trait::async_trait]
impl rigging_http_client::HttpClient for Http {
    async fn execute(
        &self,
        request: reqwest::Request,
        _: &rigging_http_client::ChannelLabel,
    ) -> Result<http::Response<bytes::Bytes>, String> {
        self.calls.lock().unwrap().push(request.url().path().to_owned());
        let body = if request.url().path().ends_with("hello") {
            serde_json::json!({"protocol_version":self.version,"host_version":"test","modules":[],"providers":[]}).to_string()
        } else {
            "[]".into()
        };
        Ok(http::Response::new(bytes::Bytes::from(body)))
    }
}
// Version refusal is a client error, so configuration cannot silently proceed.
#[tokio::test]
async fn version_mismatch_refused() {
    let http = Arc::new(Http { calls: Mutex::new(vec![]), version: "future" });
    let client = Client::local("/unused").unwrap().with_http(http.clone());
    assert!(matches!(client.hello().await, Err(Error::VersionMismatch)));
    assert_eq!(http.calls.lock().unwrap().len(), 1);
}

/// A server that declares `limits` and answers a prepare or a list only after `takes`, behind a
/// transport that, as the one to a URL, allows a request that states no limit 30 s.
struct Slow {
    limits: serde_json::Value,
    takes: Duration,
}
#[async_trait::async_trait]
impl rigging_http_client::HttpClient for Slow {
    async fn execute(
        &self,
        request: reqwest::Request,
        _: &rigging_http_client::ChannelLabel,
    ) -> Result<http::Response<bytes::Bytes>, String> {
        let transport = request.timeout().copied().unwrap_or(Duration::from_secs(30));
        let answered = async |body| match tokio::time::timeout(transport, tokio::time::sleep(self.takes)).await {
            Ok(()) => Ok(body),
            Err(_) => Err("the transport's limit".to_owned()),
        };
        let body = match request.url().path().rsplit('/').next().unwrap() {
            "a" => {
                let mut declaration = serde_json::json!({"provider":"a","module":"memory","capabilities":{"workspace_root":"/","suspend_resume":false,"export":false,"egress":{"routes":[],"model":{"shapes":[],"enforced":"none","mutable_while_running":false}},"fallback_runner":false,"bootstrap":"bake","usage":false,"quota":false},"readiness":{"status":"ready"},"rate_limits":[],"ports":{"exec":false,"suspend_resume":false,"export":false,"usage":false,"quota":false}});
                if !self.limits.is_null() {
                    declaration["time_limits"] = self.limits.clone();
                }
                declaration
            }
            "prepare" => answered(
                serde_json::json!({"provider":"a","id":"i","platform":{"os":"linux","architecture":"amd64"},"image_digest":"i","tools_digest":"t"}),
            )
            .await?,
            _ => answered(serde_json::json!([])).await?,
        };
        Ok(http::Response::new(bytes::Bytes::from(body.to_string())))
    }
}
// #5666: a client waits for a long operation as long as the server says it may take, and for a
// call that only reads as long as ever. A server too old to say has the time it always kept.
#[tokio::test(start_paused = true)]
async fn a_client_waits_as_long_as_the_operation_may_take() {
    let request: PrepareRequest =
        serde_json::from_value(serde_json::json!({"image_digest":"i","tools_digest":"t","size":{"cpus":1.0,"memory_bytes":1024}})).unwrap();
    let declared = serde_json::json!([{"operation":"prepare","seconds":930}]);
    for (limits, waits) in [(serde_json::Value::Null, 630), (declared, 960)] {
        for (takes, own, answered) in [(waits - 1, None, Ok(())), (waits + 1, None, Err(waits)), (10, Some(5), Err(5))] {
            let slow = Slow { limits: limits.clone(), takes: Duration::from_secs(takes) };
            let mut client = Client::local("/unused").unwrap().with_http(Arc::new(slow));
            if let Some(own) = own {
                client = client.with_request_timeout(Duration::from_secs(own));
            }
            match (client.prepare("a", &request).await, answered) {
                (Ok(_), Ok(())) => {}
                (Err(Error::Timeout(waited)), Err(expected)) => assert_eq!(waited, Duration::from_secs(expected)),
                (result, expected) => panic!("{result:?}, not {expected:?}"),
            }
        }
        let slow = Slow { limits, takes: Duration::from_secs(31) };
        let client = Client::local("/unused").unwrap().with_http(Arc::new(slow));
        assert!(matches!(client.list("a").await, Err(Error::Timeout(waited)) if waited == Duration::from_secs(30)));
    }
}

// The rate-limit cache must coalesce concurrent reads and allow another call
// exactly at the declared boundary. This uses the real host over a Unix socket.
#[tokio::test]
async fn cache_honours_declared_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = spec();
    spec.configuration
        .providers
        .get_mut("a")
        .unwrap()
        .settings
        .insert("rate_limits".into(), serde_json::json!([{"operation":"inspect","requests":1,"period_seconds":1}]));
    let mut host = supervisor(dir.path()).start(spec).await.unwrap();
    let status = host.ready(Duration::from_secs(5)).await.unwrap();
    assert_eq!(status.providers[0].rate_limits[0].requests, 1);
    let environment = host.client.provision("a", &request(prepare(&host.client).await)).await.unwrap().into_inner();
    let cache = Arc::new(StatusCache::new(host.client.clone(), &status.providers));
    assert!(matches!(cache.inspect("a", &environment.id).await.unwrap().state, Observation::Running));
    host.client.suspend("a", &environment.id).await.unwrap();
    let (a, b) = tokio::join!(cache.inspect("a", &environment.id), cache.inspect("a", &environment.id));
    assert!(matches!(a.unwrap().state, Observation::Running));
    assert!(matches!(b.unwrap().state, Observation::Running));
    // Distinct IDs share the provider's inspect budget, so a cache miss cannot
    // bypass the declared limit. The client returns its typed local refusal.
    assert!(matches!(cache.inspect("a", "another-id").await, Err(Error::RateLimited)));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(matches!(cache.inspect("a", &environment.id).await.unwrap().state, Observation::Stopped { .. }));
}

// Explicit generated space: zero through three calls/window, one through four
// seconds, and operation sequences across expiration, cached reads, and misses.
// After each step the shared provider budget must hold, including zero limits.
#[hegel::test]
fn cache_budget_sequences(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let requests = tc.draw(gs::integers::<u32>().min_value(0).max_value(3));
    let seconds = tc.draw(gs::integers::<u64>().min_value(1).max_value(4));
    let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(8));
    let advances: Vec<_> = (0..count).map(|_| tc.draw(gs::integers::<u64>().min_value(0).max_value(4))).collect();
    tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap().block_on(async {
        let http = Arc::new(Http { calls: Mutex::new(vec![]), version: "1" });
        let client = Client::local("/unused").unwrap().with_http(http.clone());
        let mut declaration: ProviderDeclaration = serde_json::from_value(serde_json::json!({"provider":"a","module":"memory","capabilities":{"workspace_root":"/","suspend_resume":false,"export":false,"egress":{"routes":[],"model":{"shapes":[],"enforced":"none","mutable_while_running":false}},"fallback_runner":false,"bootstrap":"bake","usage":false,"quota":false},"readiness":{"status":"ready"},"rate_limits":[],"ports":{"exec":false,"suspend_resume":false,"export":false,"usage":false,"quota":false},"ways_in":[{"way":"poll","interval_ms":10}]})).unwrap();
        declaration.rate_limits = vec![RateLimit { operation:"list".into(), requests, period_seconds:seconds }];
        let cache = StatusCache::new(client, &[declaration]);
        let mut calls = Vec::new(); let mut now = 0;
        for advance in advances {
            tokio::time::advance(Duration::from_secs(advance)).await; now += advance;
            let before = http.calls.lock().unwrap().len();
            let result = cache.list("a").await;
            if requests == 0 { assert!(matches!(result, Err(Error::RateLimited))); } else { assert!(result.is_ok()); }
            if http.calls.lock().unwrap().len() != before { calls.push(now); }
            // A duplicate read at the same instant must consume no new attempt.
            let after_first = http.calls.lock().unwrap().len();
            let duplicate = cache.list("a").await;
            if requests == 0 { assert!(matches!(duplicate, Err(Error::RateLimited))); } else { assert!(duplicate.is_ok()); }
            assert_eq!(http.calls.lock().unwrap().len(), after_first);
            assert!(calls.iter().filter(|at| now - **at < seconds).count() <= requests as usize);
        }
    });
}

struct Rotating {
    value: Mutex<Option<Credential>>,
    changes: watch::Sender<u64>,
}
#[async_trait::async_trait]
impl CredentialSource for Rotating {
    async fn resolve(&self, _: &CredentialReference) -> Result<Credential, CredentialError> {
        self.value.lock().unwrap().clone().ok_or(CredentialError)
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }
}
// A temporarily unavailable or expired credential makes the host not ready;
// rotation refreshes it without reconfiguring and losing the reference's state.
#[tokio::test]
async fn credential_rotation_preserves_live_state() {
    let dir = tempfile::tempdir().unwrap();
    let (changes, _) = watch::channel(0);
    let source = Arc::new(Rotating { value: Mutex::new(Some(Credential { value: Secret::new("first"), expires_at: None })), changes });
    let mut s = supervisor(dir.path());
    s.credentials = source.clone();
    let mut host = s.start(spec()).await.unwrap();
    host.ready(Duration::from_secs(5)).await.unwrap();
    let environment = host.client.provision("a", &request(prepare(&host.client).await)).await.unwrap().into_inner();
    *source.value.lock().unwrap() = Some(Credential { value: Secret::new("expired"), expires_at: Some(std::time::SystemTime::UNIX_EPOCH) });
    source.changes.send_replace(1);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            host.status.changed().await.unwrap();
            if matches!(host.instances().get("a"), Some(Readiness::MissingCredential { .. })) {
                break;
            }
        }
    })
    .await
    .unwrap();
    *source.value.lock().unwrap() = Some(Credential { value: Secret::new("second"), expires_at: None });
    source.changes.send_replace(2);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            host.status.changed().await.unwrap();
            if matches!(host.instances().get("a"), Some(Readiness::Ready)) {
                break;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(host.client.inspect("a", &environment.id).await.unwrap(), environment);
}

// An external reference host has independent lifetime: dropping the client-side
// handle must not terminate or replace its server, which still serves its providers.
#[tokio::test]
async fn external_host_is_not_supervised() {
    let dir = local::private_dir();
    let socket = local::endpoint(dir.path(), "external");
    let server_socket = socket.clone();
    let server = tokio::spawn(async move {
        local::serve_host(drydock_host::Host::new(drydock_host::reference::registry()), server_socket, std::future::pending())
            .await
            .unwrap()
    });
    let mut spec = spec();
    spec.connection = HostConnection::ExternalUnix { path: socket.clone() };
    let mut host = supervisor(dir.path()).start(spec).await.unwrap();
    host.ready(Duration::from_secs(5)).await.unwrap();
    let environment = host.client.provision("a", &request(prepare(&host.client).await)).await.unwrap().into_inner();
    drop(host);
    let raw_client = Client::local(socket).unwrap().credentialed(Some(Secret::new("snapshot")));
    assert_eq!(raw_client.inspect("a", &environment.id).await.unwrap(), environment);
    assert!(!server.is_finished());
    server.abort();
}

// HTTP host boundary stand-in changes only the protocol version. The supervisor
// must report each configured instance's mismatch without configuring the server.
#[tokio::test]
async fn supervisor_version_mismatch_does_not_send_configuration() {
    use axum::{
        Json, Router,
        routing::{get, put},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    let calls = Arc::new(AtomicUsize::new(0));
    let called = calls.clone();
    let router = Router::new()
        .route(
            "/v1/hello",
            get(|| async { Json(serde_json::json!({"protocol_version":"future","host_version":"test","providers":[],"modules":[]})) }),
        )
        .route(
            "/v1/config",
            put(move || {
                let calls = called.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    axum::http::StatusCode::NO_CONTENT
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let dir = tempfile::tempdir().unwrap();
    let token_file = dir.path().join("token");
    std::fs::write(&token_file, "bearer").unwrap();
    // Unix refuses a token file others may read; Windows keeps it in a private profile.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut spec = spec();
    spec.connection = HostConnection::External { url: format!("http://{address}"), token_file };
    let mut host = supervisor(dir.path()).start(spec).await.unwrap();
    assert!(matches!(host.ready(Duration::from_secs(3)).await, Err(Error::VersionMismatch)));
    assert!(matches!(host.instances().get("a"), Some(Readiness::VersionMismatch { .. })));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    server.abort();
}

// Duplicate ownership and unsafe names fail before any socket is stolen.
#[tokio::test]
async fn managed_socket_has_one_owner() {
    let dir = tempfile::tempdir().unwrap();
    let s = supervisor(dir.path());
    let mut host = s.start(spec()).await.unwrap();
    host.ready(Duration::from_secs(5)).await.unwrap();
    assert!(matches!(s.start(spec()).await, Err(Error::InvalidRequest(_))));
    for name in ["", "../elsewhere", "a/b"] {
        let mut spec = spec();
        spec.name = name.into();
        assert!(matches!(s.start(spec).await, Err(Error::InvalidRequest(_))));
    }
    assert!(host.client.hello().await.is_ok());
}

// Built-ins cover raw, JSON-object and JSON-field file values, missing/invalid fields and files,
// environment reads, and the unsupported embedder port, without exposing values.
#[tokio::test]
async fn builtin_credential_resolution_and_redaction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("secret");
    let source = BuiltinCredentials::default();
    std::fs::write(&path, "secret-value\n").unwrap();
    let raw = CredentialReference::File { path: path.clone(), json_field: None };
    let resolved = source.resolve(&raw).await.unwrap();
    assert_eq!(resolved.value.expose(), "secret-value");
    assert!(!format!("{resolved:?}").contains("secret-value"));
    std::fs::write(&path, r#"{"token":"second-value"}"#).unwrap();
    let json = CredentialReference::File { path: path.clone(), json_field: Some("token".into()) };
    assert_eq!(source.resolve(&json).await.unwrap().value.expose(), "second-value");
    // A whole JSON object file is the value, compacted so it fits in a header.
    std::fs::write(&path, "{\n  \"bearer_token\": \"third-value\"\n}\n").unwrap();
    assert_eq!(source.resolve(&raw).await.unwrap().value.expose(), r#"{"bearer_token":"third-value"}"#);
    for content in ["{bad-json-secret", "{}", r#"{"token":123}"#, r#"{"token":""}"#] {
        std::fs::write(&path, content).unwrap();
        let error = source.resolve(&json).await.unwrap_err();
        assert_eq!(error.to_string(), "credential unavailable");
    }
    std::fs::remove_file(&path).unwrap();
    assert!(source.resolve(&raw).await.is_err());
    assert!(source.resolve(&CredentialReference::Env { name: "PATH".into() }).await.is_ok());
    assert!(source.resolve(&CredentialReference::Env { name: "DRYDOCK_MISSING_CREDENTIAL_TEST".into() }).await.is_err());
    assert!(source.resolve(&CredentialReference::Embedder { reference: "owned-by-embedder".into() }).await.is_err());
}

// Repeated connection refusal during restart must be paced, even when no stream
// was ever established. Paused time measures the public observer's retry path.
#[tokio::test(start_paused = true)]
async fn observer_failed_connect_is_paced() {
    let dir = tempfile::tempdir().unwrap();
    let mut observer = Observer::new(Client::local(dir.path().join("absent.sock")).unwrap(), None);
    assert!(observer.next().await.is_err());
    for millis in [100, 200, 400, 800, 1600, 3200, 5000, 5000] {
        let start = tokio::time::Instant::now();
        assert!(observer.next().await.is_err());
        assert_eq!(start.elapsed(), Duration::from_millis(millis), "connect retries must back off and cap at five seconds");
    }
}

// External bearer inputs are validated on the opened descriptor: owner-readable
// modes work; symlinks, public modes, special files and malformed values fail.
// Modes, symlinks and FIFOs are Unix's: Windows applies none of these checks.
#[cfg(unix)]
#[tokio::test]
async fn external_token_file_validation() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    let with_token = |path| {
        let mut spec = spec();
        spec.connection = HostConnection::External { url: "http://127.0.0.1:9".into(), token_file: path };
        spec
    };
    let s = supervisor(dir.path());
    for mode in [0o400, 0o600] {
        std::fs::write(&token, "valid-token\r\n").unwrap();
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(mode)).unwrap();
        let host = s.start(with_token(token.clone())).await.unwrap();
        drop(host);
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    for mode in [0o000, 0o444, 0o644, 0o660, 0o1600] {
        std::fs::set_permissions(&token, std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(matches!(s.start(with_token(token.clone())).await, Err(Error::InvalidRequest(_))));
    }
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    for content in ["".to_owned(), " \n".into(), "token ".into(), "tok\nen".into(), "x".repeat(65537)] {
        std::fs::write(&token, content).unwrap();
        assert!(matches!(s.start(with_token(token.clone())).await, Err(Error::InvalidRequest(_))));
    }
    std::fs::write(&token, "valid").unwrap();
    let link = dir.path().join("link");
    symlink(&token, &link).unwrap();
    assert!(matches!(s.start(with_token(link)).await, Err(Error::InvalidRequest(_))));
    assert!(matches!(s.start(with_token(dir.path().to_path_buf())).await, Err(Error::InvalidRequest(_))));
    let fifo = dir.path().join("fifo");
    let raw = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
    assert!(tokio::time::timeout(Duration::from_secs(1), s.start(with_token(fifo))).await.unwrap().is_err());
}

// A runtime installed while ready() is waiting should allow initialization,
// rather than causing a terminal generic transport error on the first poll.
#[tokio::test]
async fn ready_waits_for_runtime_recovery() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Detector(Arc<AtomicBool>);
    #[async_trait::async_trait]
    impl ToolDetector for Detector {
        async fn available(&self, _: &str) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let available = Arc::new(AtomicBool::new(false));
    let mut s = supervisor(dir.path());
    s.detector = Arc::new(Detector(available.clone()));
    let mut spec = spec();
    if let HostConnection::Managed { runtime, .. } = &mut spec.connection {
        *runtime = Some("node".into());
    }
    let mut host = s.start(spec).await.unwrap();
    let install = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        available.store(true, Ordering::SeqCst);
    });
    host.ready(Duration::from_secs(3)).await.unwrap();
    install.await.unwrap();
}

// HTTP execution boundary stand-in holds provider a's network call open. A read
// from b must complete independently while identical reads still coalesce for a.
#[tokio::test]
async fn cache_does_not_block_other_providers() {
    struct Slow {
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    #[async_trait::async_trait]
    impl rigging_http_client::HttpClient for Slow {
        async fn execute(
            &self,
            request: reqwest::Request,
            _: &rigging_http_client::ChannelLabel,
        ) -> Result<http::Response<bytes::Bytes>, String> {
            if request.url().path().contains("/a/") {
                self.entered.notify_one();
                self.release.notified().await;
            }
            Ok(http::Response::new(bytes::Bytes::from_static(b"[]")))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut host = supervisor(dir.path()).start(spec()).await.unwrap();
    let status = host.ready(Duration::from_secs(3)).await.unwrap();
    let mut declarations = status.providers;
    let mut b = declarations[0].clone();
    b.provider = "b".into();
    declarations.push(b);
    let http = Arc::new(Slow { entered: tokio::sync::Notify::new(), release: tokio::sync::Notify::new() });
    let cache = Arc::new(StatusCache::new(Client::local("/unused").unwrap().with_http(http.clone()), &declarations));
    let reader = cache.clone();
    let a = tokio::spawn(async move { reader.list("a").await });
    http.entered.notified().await;
    assert!(tokio::time::timeout(Duration::from_millis(100), cache.list("b")).await.unwrap().unwrap().is_empty());
    http.release.notify_one();
    assert!(a.await.unwrap().unwrap().is_empty());
}

// Protocol v2 marks unavailable providers in a snapshot. The typed observer
// preserves those markers so absence is never mistaken for authoritative loss.
#[tokio::test]
async fn typed_observer_preserves_partial_snapshot_markers() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = spec();
    // No credential source is configured for this provider.
    let missing = spec.configuration.providers["a"].clone();
    spec.configuration.providers.insert("unavailable".into(), missing);
    let mut host = supervisor(dir.path()).start(spec).await.unwrap();
    host.ready(Duration::from_secs(5)).await.unwrap();
    let mut observer = Observer::new(host.client.clone(), None);
    let record = tokio::time::timeout(Duration::from_secs(3), observer.next()).await.unwrap().unwrap();
    match record {
        ObserveRecord::Snapshot { unavailable_providers, .. } => {
            assert!(matches!(unavailable_providers.get("unavailable"), Some(ProtocolError::Unavailable { .. })));
            assert!(!unavailable_providers.contains_key("a"));
        }
        other => panic!("expected marked gap snapshot, got {other:?}"),
    }
}

// Reference preparation keys only on digests: accepting another size leaves the
// prepared identity unchanged, and provision uses its own requested size.
#[tokio::test]
async fn reference_preparation_ignores_size() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = supervisor(dir.path()).start(spec()).await.unwrap();
    host.ready(Duration::from_secs(5)).await.unwrap();
    let mut preparation = PrepareRequest {
        platform: None,
        route: None,
        image_pull: None,
        image_digest: "image".into(),
        tools_digest: "tools".into(),
        size: Size { cpus: 1., memory_bytes: 0, disk_bytes: None },
    };
    let first = host.client.prepare("a", &preparation).await.unwrap();
    preparation.size = Size { cpus: 4., memory_bytes: u64::MAX, disk_bytes: Some(u64::MAX) };
    let second = host.client.prepare("a", &preparation).await.unwrap();
    assert_eq!(first, second);
    let mut provision = request(first);
    provision.size = preparation.size.clone();
    let row = host.client.provision("a", &provision).await.unwrap().into_inner();
    assert_eq!(row.granted_size, Some(preparation.size));
}

// Glue: the CLI uses the client's Display; provider diagnostics must survive it.
#[test]
fn operator_error_includes_provider_diagnostic() {
    let error = Error::Protocol(ProtocolError::Internal {
        reason: "provider daytona operation provision HTTP 400".into(),
        provider_error: "Cannot specify Sandbox resources when using a snapshot".into(),
    });
    let text = error.to_string();
    for expected in ["internal", "daytona", "provision", "400", "Cannot specify Sandbox resources"] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
}
