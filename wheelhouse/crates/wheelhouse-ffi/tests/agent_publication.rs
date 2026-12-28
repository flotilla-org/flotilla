//! An agent session published through Tender is opened by its publication: the
//! real `fearnought` server, listening where Tender would bind the
//! publication, is watched and posted to through the planned slot. A stand-in
//! for Tender's control API says that the Binding is there.
#![cfg(all(any(unix, windows), feature = "json"))]
use std::ptr;
use std::thread::sleep;
use std::time::{Duration, Instant};

use tender_types::api::BindingEntry;
use tender_types::{paths, BindingState, Fingerprint, Label, PublicationId, Route};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use wheelhouse_ffi::*;

fn text(s: &str) -> Text {
    Text { data: s.as_ptr(), len: s.len() }
}

unsafe fn read(t: Text) -> String {
    String::from_utf8(std::slice::from_raw_parts(t.data, t.len).to_vec()).unwrap()
}

/// Answers each run with an echo of the prompt, the way the test feeder does.
const FEEDER: &str = r#"
import json, sys
def emit(**e):
    print(json.dumps(e), flush=True)
emit(type="Hello", contract=2, capabilities={"input": True, "modes": ["queue"]})
def message(thread, id, role, body):
    emit(type="TextMessageStart", threadId=thread, messageId=id, role=role)
    emit(type="TextMessageContent", threadId=thread, messageId=id, delta=body)
    emit(type="TextMessageEnd", threadId=thread, messageId=id)
emit(type="Hello", threadId="t1", contract=2)
message("t1", "m0", "assistant", "hello from the agent")
for line in sys.stdin:
    control = json.loads(line)
    prompt = [m for m in control["input"]["messages"] if m["role"] == "user"][-1]
    emit(type="RunStarted", threadId="t1", runId="r1")
    message("t1", prompt["id"], "user", prompt["content"])
    message("t1", "echo", "assistant", "echo: " + prompt["content"])
    emit(type="RunFinished", threadId="t1", runId="r1")
    print(json.dumps({"id": control["id"], "result": {}}), flush=True)
"#;

fn threads_served(socket: &std::path::Path) -> String {
    use std::io::{Read, Write};
    #[cfg(unix)]
    let stream = std::os::unix::net::UnixStream::connect(socket);
    // A Binding on Windows is a named pipe, opened as a file.
    #[cfg(windows)]
    let stream = std::fs::OpenOptions::new().read(true).write(true).open(socket);
    let Ok(mut stream) = stream else { return String::new() };
    let _ = stream.write_all(b"GET /threads HTTP/1.0\r\nHost: agent\r\n\r\n");
    // A pipe whose server hangs up reads as broken, not as EOF: keep what came.
    let mut reply = Vec::new();
    let _ = stream.read_to_end(&mut reply);
    String::from_utf8_lossy(&reply).into_owned()
}

/// Answers every request on Tender's control API with the one Binding.
async fn control(path: std::path::PathBuf) {
    let binding = BindingEntry {
        publication: PublicationId::new("vessel/worker", "agent/p1"),
        label: Label("agent-view".into()),
        display: String::new(),
        local_endpoint: std::path::PathBuf::new(),
        state: BindingState::Available { route: Route { instance: Fingerprint("ab12".into()), via: None } },
        protection: None,
        unnamed: None,
    };
    let body = serde_json::to_string(&[binding]).unwrap();
    async fn answer(mut conn: impl AsyncRead + AsyncWrite + Unpin, body: String) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let Ok(byte) = conn.read_u8().await else { return };
            head.push(byte);
        }
        let head =
            format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
        let _ = conn.write_all((head + &body).as_bytes()).await;
        let _ = conn.flush().await;
    }
    #[cfg(unix)]
    {
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        while let Ok((conn, _)) = listener.accept().await {
            tokio::spawn(answer(conn, body.clone()));
        }
    }
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ServerOptions;
        let mut server = ServerOptions::new().first_pipe_instance(true).create(&path).unwrap();
        while server.connect().await.is_ok() {
            let next = ServerOptions::new().create(&path).unwrap();
            tokio::spawn(answer(std::mem::replace(&mut server, next), body.clone()));
        }
    }
}

unsafe fn conversation_until(watch: *mut WheelhouseAgentWatch, rich: *mut WheelhouseRichText, subscription: u64, wanted: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        wheelhouse_agent_watch_pump(watch, rich, subscription, ptr::null_mut());
        let mut out = Bytes { data: ptr::null_mut(), len: 0 };
        assert_eq!(wheelhouse_rich_text_copy_all(rich, &mut out, ptr::null_mut()), 1);
        let shown = String::from_utf8(std::slice::from_raw_parts(out.data, out.len).to_vec()).unwrap();
        wheelhouse_bytes_free(out);
        if shown.contains(wanted) {
            return;
        }
        assert!(Instant::now() < deadline, "no {wanted:?} in {shown:?}");
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_published_agent_session_is_watched_and_answered_by_its_publication() {
    // Under /tmp, not the per-user temp directory: a Binding's socket path must fit sun_path. The root is
    // process-wide, so this stays the only test in the file. On Windows the Binding is a pipe named for this
    // account, whatever the root.
    #[cfg(unix)]
    let root = std::path::PathBuf::from(format!("/tmp/wh-pub-{}", std::process::id()));
    #[cfg(windows)]
    let root = std::env::temp_dir().join(format!("wh-pub-{}", std::process::id()));
    struct Removed(std::path::PathBuf);
    impl Drop for Removed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
    let _root = Removed(root.clone());
    std::env::set_var("TENDER_ROOT", &root);
    let runtime = paths::runtime_dir_from_env().unwrap();
    let binding = paths::binding_path(&runtime, &PublicationId::new("vessel/worker", "agent/p1"));
    #[cfg(unix)]
    {
        std::fs::create_dir_all(binding.parent().unwrap()).unwrap();
        for dir in [&runtime, binding.parent().unwrap()] {
            std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        }
    }
    let python = if cfg!(windows) { "python" } else { "python3" };
    let server = {
        let (binding, tender) = (binding.clone(), paths::control_socket(&runtime));
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
            runtime.spawn(control(tender));
            runtime.block_on(fearnought::serve(
                &binding,
                None,
                fearnought::Options::default(),
                vec![vec![python.into(), "-c".into(), FEEDER.into()]],
                || {},
                std::future::pending(),
            ))
        })
    };
    // Opening a pipe to see that it exists would take one of its instances.
    let deadline = Instant::now() + Duration::from_secs(10);
    while cfg!(unix) && !binding.exists() {
        assert!(Instant::now() < deadline, "the server didn't listen at {binding:?}");
        assert!(!server.is_finished(), "the server stopped: {:?}", server.join());
        sleep(Duration::from_millis(20));
    }

    // A watch of a thread the server doesn't serve yet is refused for good, so it waits for the feeder's first events.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !threads_served(&binding).contains("\"t1\"") {
        assert!(Instant::now() < deadline, "the feeder's thread t1 never appeared");
        assert!(!server.is_finished(), "the server stopped: {:?}", server.join());
        sleep(Duration::from_millis(20));
    }

    unsafe {
        let config = format!("{}\nworkspace kind=\"vessel\"\n", include_str!("../../wheelhouse-core/tests/fixtures/abbreviation.kdl"));
        let mut error = ptr::null_mut();
        let h = wheelhouse_create(config.as_ptr(), config.len(), &mut error);
        assert!(!h.is_null());
        let fact = |key: &str, value: &str| format!(r#""{key}":{{"value":{{"type":"text","value":"{value}"}}}}"#);
        let slot = |field: &str, value: &str| fact(&format!("layout.slot.conversation.{field}"), value);
        let set = [
            fact("flotilla.vessel", "worker"),
            fact("display.label", "worker"),
            fact("layout.version", "1"),
            r#""layout.slots":{"value":{"type":"string-list","value":["conversation"]}}"#.to_owned(),
            slot("state", "ready"),
            slot("target", "agent@1"),
            slot("kind", "agent-session"),
            slot("scope", "vessel/worker"),
            slot("name", "agent/p1"),
            slot("label", "agent-view"),
            slot("thread", "t1"),
        ]
        .join(",");
        let patch = format!(
            r#"{{"type":"metadata-patch","target":{{"kind":"entity","value":{{"kind":"vessel","id":"worker"}}}},"source_id":"test","set":{{{set}}},"unset":[]}}"#
        );
        assert_eq!(wheelhouse_apply_patch_json(h, 0, text("sub-1"), text(&patch), &mut error), 1);
        let snapshot = wheelhouse_snapshot_acquire(h, &mut error);
        let mut node = std::mem::MaybeUninit::uninit();
        assert_eq!(wheelhouse_snapshot_node(snapshot, 1, node.as_mut_ptr()), 1);
        assert_eq!(wheelhouse_dispatch(h, snapshot, node.assume_init().activate, &mut error), 1);
        wheelhouse_snapshot_release(snapshot);
        let effects = wheelhouse_effects_take(h, &mut error);
        let mut effect = std::mem::MaybeUninit::<EffectView>::uninit();
        assert_eq!(wheelhouse_effects_get(effects, 0, effect.as_mut_ptr()), 1);
        let request = effect.assume_init().request_id;
        wheelhouse_effects_release(effects);
        let id = wheelhouse_core::WorkspaceId::from_bytes([7; 16]);
        assert_eq!(wheelhouse_complete(h, request, WHEELHOUSE_COMPLETE_MATERIALIZE, id.into(), text(""), &mut error), 1);
        let workspace = WorkspaceInput { id: id.into(), position: 0, name: text("worker"), selected: 1 };
        assert_eq!(wheelhouse_observe(h, &workspace, 1, ptr::null(), 0, &mut error), 1);

        let plan = wheelhouse_slot_plan(h, id.into(), text("conversation"), text(""), &mut error);
        assert!(!plan.is_null());
        let recipe = &(*plan).recipe;
        assert_eq!(recipe.content, WHEELHOUSE_SLOT_AGENT_SESSION);
        let endpoint = read(recipe.endpoint);
        assert_eq!(endpoint, "vessel/worker:agent/p1");
        let thread = read(recipe.agent_thread);
        let transport = read(recipe.agent_transport);
        assert_eq!(transport, "tender");
        wheelhouse_slot_plan_free(plan);

        let watch = wheelhouse_agent_watch_open(text(&transport), text(""), text(&endpoint), text(&thread), None, &mut error);
        assert!(!watch.is_null());
        let rich = wheelhouse_rich_text_watch_conversation(&mut error);
        let mut subscription = 0;
        assert_eq!(wheelhouse_rich_text_subscribe(rich, &mut subscription, &mut error), 1);
        conversation_until(watch, rich, subscription, "hello from the agent");

        let body = r#"{"messages":[{"id":"u1","role":"user","content":"ping"}]}"#;
        let path = format!("/threads/{thread}/run");
        let ticket = wheelhouse_agent_input_post(text(&transport), text(""), text(&endpoint), text(&path), text(body), &mut error);
        assert_ne!(ticket, 0);
        conversation_until(watch, rich, subscription, "echo: ping");
        wheelhouse_agent_input_forget(ticket);

        wheelhouse_rich_text_free(rich);
        wheelhouse_agent_watch_free(watch);
        wheelhouse_destroy(h);
    }
}
