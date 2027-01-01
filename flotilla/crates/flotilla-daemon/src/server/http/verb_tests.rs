//! The verb route through the router (#4197): the `verbs` table lists native verbs, and
//! `POST /verbs/{name}` re-checks, runs once per subject, passes the invocation id into the effect
//! and traces the invocation.
use flotilla_engine_messages_testkit::agent_session_request;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

use async_trait::async_trait;
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use flotilla_address::{Address, Kind};
use flotilla_client::DaemonEndpoint;
use flotilla_core::in_process::{sides_heard::Side, InProcessDaemon};
use flotilla_engine_store::watch::EngineWatch;
use flotilla_protocol::{
    table::{Message, Row},
    versions::{VersionRange, HEADER},
    By, CallerProcess, CommandCaller, EnvironmentId,
};
use flotilla_resources::{convoy_reads, ConvoySpec};
use flotilla_schema::{Kind as SchemaKind, Table};
use flotilla_state_machines::{
    machines::convoy::{Convoy as StateConvoy, ConvoyLabel},
    Resource,
};
use flotilla_tracing::{SdkTracerProvider, TracerProvider as _};
use flotilla_verbs::{
    serve::{INVOCATION_LIMIT, SUBJECT_LIMIT},
    Call, Failure, NativeVerb, Picks, Presentation, Verb, VerbRegistry,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tower::ServiceExt;
use tracing_subscriber::layer::SubscriberExt;

use super::{auth::PeerEvidence, CallerAuth, HttpRouter, ListenerOrigin, LoginStore};
use crate::server::{
    caller::PeerCredential,
    tables::Held,
    tests::{convoys_table, empty_daemon},
    verbs::{self, catalog::Subjects, invoke::FIELD_LIMIT},
};
use crate::testkits::engine::{admit_convoy, engine};

#[path = "../../../../../tests/support/span_exporter.rs"]
mod span_exporter;
use span_exporter::InMemorySpanExporter;

/// A write verb that counts its runs and answers with its parameter. Its effect marks each
/// subject once per invocation id, so a repeat runs again and changes nothing. It is declared and
/// registered as a crate outside the daemon declares one, through `flotilla_verbs` alone.
#[derive(Verb, Deserialize)]
#[verb(name = "convoy.touch", subject = "convoy", effect = "write", invocation, crew(own))]
struct Touch {
    #[param(text)]
    note: Option<String>,
}

struct Counted {
    runs: Arc<AtomicUsize>,
    touched: Arc<Mutex<BTreeSet<(String, String)>>>,
    /// The caller of each run, as the handler saw it.
    callers: Arc<Mutex<Vec<CommandCaller>>>,
}

#[async_trait]
impl NativeVerb for Counted {
    type Params = Touch;

    async fn run(&self, call: Call<'_>, params: &Touch) -> Result<Option<Value>, Failure> {
        let _span = tracing::info_span!("convoy.touch.effect").entered();
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.callers.lock().unwrap().push(call.caller.clone());
        let mut touched = self.touched.lock().unwrap();
        touched.extend(call.subjects.iter().map(|subject| (subject.address.to_string(), call.invocation.to_owned())));
        Ok(Some(json!({"subjects": call.subjects.len(), "note": params.note})))
    }
}

/// A read verb that answers nothing.
#[derive(Verb, Deserialize)]
#[verb(name = "convoy.look", subject = "convoy", effect = "read")]
struct Look {}

struct Looked;

#[async_trait]
impl NativeVerb for Looked {
    type Params = Look;

    async fn run(&self, _call: Call<'_>, _params: &Look) -> Result<Option<Value>, Failure> {
        Ok(None)
    }
}

/// A read verb that waits for a change that never comes, reporting its start and its end.
#[derive(Verb, Deserialize)]
#[verb(name = "convoy.hold", subject = "convoy", effect = "read")]
struct Hold {}

struct Holding(tokio::sync::mpsc::UnboundedSender<&'static str>);

#[async_trait]
impl NativeVerb for Holding {
    type Params = Hold;

    async fn run(&self, _call: Call<'_>, _params: &Hold) -> Result<Option<Value>, Failure> {
        struct Ended(tokio::sync::mpsc::UnboundedSender<&'static str>);
        impl Drop for Ended {
            fn drop(&mut self) {
                let _ = self.0.send("ended");
            }
        }
        let _ended = Ended(self.0.clone());
        let _ = self.0.send("started");
        std::future::pending().await
    }
}

/// Convoy rows by address, with the `convoys` table's columns.
struct Rows(BTreeMap<String, Row>);

#[async_trait]
impl Subjects for Rows {
    fn table(&self, kind: flotilla_verbs::Kind<'static>) -> Option<Table> {
        (kind == Kind::Convoy.token()).then(convoys_table)
    }

    async fn held(&self, _namespace: &str, address: &Address) -> Result<Held, String> {
        Ok(self.0.get(address.as_str()).cloned().map_or(Held::Nowhere, Held::Here))
    }
}

const RUNNING: &str = "project:flotilla/convoy:running";
const OTHER: &str = "project:flotilla/convoy:other";
const LANDED: &str = "project:flotilla/convoy:landed";

struct Fixture {
    router: Router,
    runs: Arc<AtomicUsize>,
    touched: Arc<Mutex<BTreeSet<(String, String)>>>,
    callers: Arc<Mutex<Vec<CommandCaller>>>,
    _dir: tempfile::TempDir,
}

/// The route over test verbs and rows; the daemon serves only caller resolution.
async fn fixture() -> Fixture {
    fixture_with(|_| ()).await
}

/// [`fixture`], with the verbs `register` adds.
async fn fixture_with(register: impl FnOnce(&mut VerbRegistry)) -> Fixture {
    let (dir, daemon) = super::super::tests::empty_daemon().await;
    let runs = Arc::new(AtomicUsize::new(0));
    let touched = Arc::new(Mutex::new(BTreeSet::new()));
    let callers = Arc::new(Mutex::new(Vec::new()));
    let rows = [(RUNNING, "Running"), (OTHER, "Running"), (LANDED, "Landed")]
        .map(|(address, phase)| (address.to_owned(), Row::from([("status.phase".into(), json!(phase))])));
    let subjects = Arc::new(Rows(rows.into()));
    let presentation = Presentation {
        label: Some("Touch convoy".into()),
        picks: Picks::Each,
        when: vec![".status.phase != Landed".into()],
        ..Presentation::new("convoy.touch")
    };
    let mut registry = VerbRegistry::new();
    let counted = Counted { runs: Arc::clone(&runs), touched: Arc::clone(&touched), callers: Arc::clone(&callers) };
    registry.register(counted).unwrap();
    registry.register(Looked).unwrap();
    register(&mut registry);
    registry.present([presentation]).unwrap();
    let verbs = verbs::serve(registry, subjects, Arc::new(verbs::AllowAll), Arc::new(verbs::commands::NoHomes));
    let router = HttpRouter::builder()
        .reads(flotilla_read_surface::ResourceReads::new())
        .daemon(Arc::clone(&daemon))
        .logins(Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()))))
        .verbs(Arc::new(verbs))
        .build()
        .into_router();
    Fixture { router, runs, touched, callers, _dir: dir }
}

async fn send(router: &Router, caller: CallerAuth, method: &str, path: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    send_with(router, caller, None, method, path, body).await
}

/// A request from `caller`, with `evidence` standing in for its socket peer's own.
async fn send_with(
    router: &Router,
    caller: CallerAuth,
    evidence: Option<Arc<PeerEvidence>>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    request.extensions_mut().insert(caller);
    if let Some(evidence) = evidence {
        request.extensions_mut().insert(evidence);
    }
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    (status, to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap().to_vec())
}

async fn invoke(router: &Router, caller: CallerAuth, verb: &str, body: Value) -> (StatusCode, Value) {
    let (status, bytes) = send(router, caller, "POST", &format!("/verbs/{verb}"), Some(body)).await;
    (status, serde_json::from_slice(&bytes).unwrap())
}

/// A crew agent on the main socket: a host-direct process whose environment names its crew.
fn crew_on_the_main_socket() -> (CallerAuth, Arc<PeerEvidence>) {
    let claims = [
        ("FLOTILLA_NAMESPACE", "flotilla"),
        ("FLOTILLA_CONVOY", "convoy-1"),
        ("FLOTILLA_VESSEL", "work"),
        ("FLOTILLA_CREW_ROLE", "coder"),
        ("FLOTILLA_CREW_ID", "crew-1"),
    ];
    let evidence = PeerEvidence {
        caller: CommandCaller { by: By::NotKnown, process: Some(CallerProcess::builder().pid(42).uid(501).build()), ..Default::default() },
        claims: claims.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect(),
        mounts: None,
    };
    (CallerAuth::Socket(Some(PeerCredential::from_kernel(501, Some(42)))), Arc::new(evidence))
}

async fn rows(router: &Router, path: &str) -> Vec<Row> {
    let (status, bytes) = send(router, CallerAuth::Bearer, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .filter_map(|line| match serde_json::from_slice(line).unwrap() {
            Message::Rows { rows, .. } => Some(rows),
            _ => None,
        })
        .flatten()
        .collect()
}

// A trusted host reads the tables through the front door but is refused the verbs: the refusal
// names the host.
#[tokio::test]
async fn a_host_caller_reads_the_tables_and_is_refused_a_verb() {
    let Fixture { router, runs, .. } = fixture().await;
    let host = || CallerAuth::Host(flotilla_protocol::CallerHost { name: "there".into(), instance: "there-instance".into() });
    for path in ["/tables", "/tables/verbs", "/tables/verbs/rows"] {
        let (status, _) = send(&router, host(), "GET", path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
    }
    let (status, refused) = invoke(&router, host(), "convoy.touch", json!({"invocation": "x", "subjects": [RUNNING]})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(refused["message"], "this route is not available to host:there");
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

// Behaviour (#4197): a native verb appears in `verbs` with its declaration and presentation, and
// its parameters in `verbs_params`, keyed by verb and name; `where`, `sort` and `limit` apply to
// the derived rows as to any table's.
#[tokio::test]
async fn the_verbs_table_lists_native_verbs_and_their_parameters() {
    let Fixture { router, .. } = fixture().await;
    let verbs = rows(&router, "/tables/verbs/rows").await;
    let names = |rows: &[Row]| rows.iter().map(|row| row["name"].clone()).collect::<Vec<_>>();
    assert_eq!(names(&verbs), [json!("convoy.look"), json!("convoy.touch")], "sorted by name by default");
    let verb = &verbs[1];
    assert_eq!(verb["name"], "convoy.touch");
    assert_eq!(verb["subject"], "convoy");
    assert_eq!(verb["label"], "Touch convoy");
    assert_eq!(verb["effect"], "write");
    assert_eq!(verb["picks"], "each");
    assert_eq!(verb["when"], json!([".status.phase != Landed"]));
    assert_eq!(verb["reads"], json!(["status.phase"]));
    assert_eq!(verb["source"], "builtin");
    assert_eq!(verb["broken"], Value::Null);
    let params = rows(&router, "/tables/verbs_params/rows").await;
    assert_eq!(params.len(), 1);
    assert_eq!((&params[0]["verb"], &params[0]["name"], &params[0]["type"]), (&json!("convoy.touch"), &json!("note"), &json!("text")));
    assert_eq!(params[0]["required"], false);
    assert_eq!(names(&rows(&router, "/tables/verbs/rows?where=effect%20%3D%3D%20%22read%22").await), [json!("convoy.look")]);
    assert_eq!(names(&rows(&router, "/tables/verbs/rows?sort=-name").await), [json!("convoy.touch"), json!("convoy.look")]);
    let paged = rows(&router, "/tables/verbs/rows?sort=-effect&limit=1").await;
    assert_eq!(names(&paged), [json!("convoy.touch")], "write sorts after read, so first descending");
    let (status, listed) = send(&router, CallerAuth::Bearer, "GET", "/tables", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Value = serde_json::from_slice(&listed).unwrap();
    assert!(listed["kinds"].as_array().unwrap().contains(&json!({"kind": "Verb", "root": "verbs", "tables": ["verbs", "verbs_params"]})));
    let (status, description) = send(&router, CallerAuth::Bearer, "GET", "/tables/verbs_params", None).await;
    assert_eq!(status, StatusCode::OK);
    let description: Value = serde_json::from_slice(&description).unwrap();
    assert_eq!(description["foreignKeys"], json!([{"fields": ["verb"], "reference": {"resource": "verbs", "fields": ["name"]}}]));
}

// Behaviour (#4182 rulings 4 and 6): under `picks: each` the verb runs once per subject and
// answers an outcome for each, in the order given.
#[tokio::test]
async fn each_runs_once_per_subject() {
    let Fixture { router, runs, .. } = fixture().await;
    let (status, body) = invoke(
        &router,
        CallerAuth::Bearer,
        "convoy.touch",
        json!({"invocation": "a", "subjects": [OTHER, RUNNING], "params": {"note": "hi"}}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"invocation": "a", "outcomes": [
            {"subject": OTHER, "status": "done", "result": {"subjects": 1, "note": "hi"}},
            {"subject": RUNNING, "status": "done", "result": {"subjects": 1, "note": "hi"}},
        ]})
    );
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

// Behaviour (#33 in rigging): the route takes the stack's wire rules by signature. A CBOR
// invocation gets the same answer as its JSON twin, in CBOR when asked; an unacceptable Accept
// is 406 and another media type 415, before anything runs; and a caller not acting as the user
// is refused before the body is read.
#[tokio::test]
async fn the_route_negotiates_and_refuses_callers_before_reading_the_body() {
    let Fixture { router, runs, .. } = fixture().await;
    let invocation = json!({"invocation": "w", "subjects": [RUNNING], "params": {"note": "hi"}});
    let (status, expected) = invoke(&router, CallerAuth::Bearer, "convoy.touch", invocation.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let post = |content_type: &str, accept: &str, body: Body| {
        let mut request =
            Request::post("/verbs/convoy.touch").header("content-type", content_type).header("accept", accept).body(body).unwrap();
        request.extensions_mut().insert(CallerAuth::Bearer);
        router.clone().oneshot(request)
    };
    let cbor = flotilla_cbor::to_vec(&invocation, &rigging_http_wire::LIMITS).unwrap();
    let response = post("application/cbor", "application/cbor", Body::from(cbor.clone())).await.unwrap();
    assert_eq!((response.status(), &response.headers()["content-type"]), (StatusCode::OK, &"application/cbor".parse().unwrap()));
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    assert_eq!(flotilla_cbor::from_slice::<Value>(&bytes, &rigging_http_wire::LIMITS).unwrap(), expected);
    assert_eq!(runs.load(Ordering::SeqCst), 2);

    let response = post("application/cbor", "text/html", Body::from(cbor.clone())).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
    let response = post("text/plain", "application/json", Body::from(invocation.to_string())).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(runs.load(Ordering::SeqCst), 2, "a refused request runs nothing");
    // A body with no Content-Type is read as JSON, as the command routes always have.
    let mut request = Request::post("/verbs/convoy.touch").body(Body::from(invocation.to_string())).unwrap();
    request.extensions_mut().insert(CallerAuth::Bearer);
    assert_eq!(router.clone().oneshot(request).await.unwrap().status(), StatusCode::OK);
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    // A body that is not an invocation is the wire's 400, under the status-named code.
    let response = post("application/json", "application/json", Body::from("{")).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let refused: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap();
    assert_eq!(refused["code"], "bad_request");
    assert_eq!(runs.load(Ordering::SeqCst), 3);

    // An oversized declared length that would be 413 for the user: an anonymous caller is 401,
    // and the body is never polled.
    let body = Body::from_stream(futures::stream::once(async {
        panic!("a refused caller's body must not be read");
        #[allow(unreachable_code)]
        Ok::<_, std::io::Error>(axum::body::Bytes::new())
    }));
    let mut request = Request::post("/verbs/convoy.touch").header("content-length", 2 << 20).body(body).unwrap();
    request.extensions_mut().insert(CallerAuth::Anonymous);
    assert_eq!(router.clone().oneshot(request).await.unwrap().status(), StatusCode::UNAUTHORIZED);

    // Accept is checked before the caller, as on the command and table routes: an environment
    // with an unacceptable Accept is 406, and with an acceptable one 403.
    let environment = CallerAuth::Environment { environment: flotilla_protocol::EnvironmentId::new("env"), peer: None };
    for (accept, status) in [("text/html", StatusCode::NOT_ACCEPTABLE), ("application/json", StatusCode::FORBIDDEN)] {
        let mut request = Request::post("/verbs/convoy.touch").header("accept", accept).body(Body::from(invocation.to_string())).unwrap();
        request.extensions_mut().insert(environment.clone());
        assert_eq!(router.clone().oneshot(request).await.unwrap().status(), status, "{accept}");
    }
}

// Behaviour (#4182 ruling 7): the route keeps no record of past invocations. A repeated
// invocation id of a write verb runs again, and the id in its effect leaves the subject as one
// run would.
#[tokio::test]
async fn a_repeated_invocation_leaves_the_subject_as_one_run_would() {
    let Fixture { router, runs, touched, .. } = fixture().await;
    let request = json!({"invocation": "once", "subjects": [RUNNING]});
    let (status, first) = invoke(&router, CallerAuth::Bearer, "convoy.touch", request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let after_one = touched.lock().unwrap().clone();
    let (status, again) = invoke(&router, CallerAuth::Bearer, "convoy.touch", request).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(first, again);
    assert_eq!(runs.load(Ordering::SeqCst), 2, "the route does not answer repeats itself");
    assert_eq!(*touched.lock().unwrap(), after_one);
    assert_eq!(after_one, BTreeSet::from([(RUNNING.to_owned(), "once".to_owned())]));
}

// Behaviour (#4182 ruling 3): the route re-checks `when` against the subject's current row and
// answers `not_applicable` with the failing condition, without running the verb.
#[tokio::test]
async fn a_failing_when_answers_not_applicable_with_the_condition() {
    let Fixture { router, runs, .. } = fixture().await;
    let (status, body) = invoke(&router, CallerAuth::Bearer, "convoy.touch", json!({"invocation": "n", "subjects": [LANDED]})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["outcomes"], json!([{"subject": LANDED, "status": "not_applicable", "condition": ".status.phase != Landed"}]));
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

fn attribute(span: &opentelemetry_sdk::trace::SpanData, key: &str) -> Option<String> {
    span.attributes.iter().find(|attribute| attribute.key.as_str() == key).map(|attribute| attribute.value.as_str().into_owned())
}

// Behaviour (#6004): a caller of a verb or a table is known by the versions it states: a vessel by its
// own interface's, and as stating none when it does not; a program of the host by the client's. A
// browser, and a program of the host that states none, are no part of the fleet. Other paths tell nothing.
#[tokio::test]
async fn who_calls_a_verb_is_known_by_the_versions_it_states() {
    let (_temp, daemon) = empty_daemon().await;
    let logins = Arc::new(LoginStore::new(daemon.clock_for_scenarios()));
    let router = HttpRouter::for_daemon(Arc::clone(&daemon), logins, ListenerOrigin::default()).into_router();
    let environment = |name: &str| CallerAuth::Environment { environment: EnvironmentId::new(name), peer: None };
    let calls = [
        (environment("stated"), "/verbs", Some("client=23-25, vessel=23-24")),
        (environment("unstated"), "/tables", None),
        (CallerAuth::Socket(None), "/tables/convoys", Some("client=23-25, vessel=23-24")),
        (CallerAuth::Socket(None), "/verbs", None),
        (environment("elsewhere"), "/v1/status", None),
    ];
    for (caller, path, versions) in calls {
        let mut request = Request::get(path);
        if let Some(versions) = versions {
            request = request.header(HEADER, versions);
        }
        let mut request = request.body(Body::empty()).unwrap();
        request.extensions_mut().insert(caller);
        router.clone().oneshot(request).await.unwrap();
    }
    let heard: Vec<_> = daemon.sides_heard().all().into_iter().map(|(side, heard)| (side, heard.speaks)).collect();
    assert_eq!(
        heard,
        [
            (Side::Vessel("stated".into()), Some(VersionRange::new(23, 24))),
            (Side::Vessel("unstated".into()), None),
            (Side::Client("flotilla's programs".into()), Some(VersionRange::new(23, 25))),
            (Side::Outside("a program on this machine".into()), None),
        ]
    );
}

// Behaviour (#4197): the intent record is the `verb.invocation` span. It carries the caller,
// verb, subjects, params, invocation id and each subject's outcome (without the verb's `result`),
// and the verb's own spans nest under it. A request refused whole carries its refusal instead,
// and long parameters or subject lists are cut to the field limit.
#[tokio::test]
async fn the_invocation_span_records_the_intent_and_the_outcomes() {
    let exporter = InMemorySpanExporter::default();
    let provider = SdkTracerProvider::builder().with_simple_exporter(exporter.clone()).build();
    let _subscriber = tracing::dispatcher::set_default(&flotilla_log_testkit::dispatch(
        tracing_subscriber::registry().with(flotilla_tracing::layer().with_tracer(provider.tracer("verbs"))),
    ));
    let Fixture { router, callers, .. } = fixture().await;
    let missing = "project:flotilla/convoy:missing";
    let request = json!({"invocation": "rec", "subjects": [RUNNING, missing], "params": {"note": "why"}});
    let (crew, evidence) = crew_on_the_main_socket();
    let (status, bytes) = send_with(&router, crew, Some(evidence), "POST", "/verbs/convoy.touch", Some(request)).await;
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcomes"][1], json!({"subject": missing, "status": "failed", "error": format!("no convoy at `{missing}`")}));
    let (status, _) = invoke(&router, CallerAuth::Bearer, "convoy.touch", json!({"invocation": "bad", "subjects": []})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let long = json!({"invocation": "long", "subjects": [RUNNING], "params": {"note": "é".repeat(FIELD_LIMIT)}});
    let (status, _) = invoke(&router, CallerAuth::Bearer, "convoy.touch", long).await;
    assert_eq!(status, StatusCode::OK);
    // More distinct subjects than the field holds: each is answered, and the record is cut.
    let many: Vec<_> = (0..=FIELD_LIMIT / RUNNING.len()).map(|index| format!("{RUNNING}-{index}")).collect();
    let (status, answered) = invoke(&router, CallerAuth::Bearer, "convoy.touch", json!({"invocation": "many", "subjects": many})).await;
    assert_eq!(status, StatusCode::OK, "{answered}");
    assert_eq!(answered["outcomes"].as_array().map(Vec::len), Some(many.len()));
    provider.force_flush().unwrap();
    let spans = exporter.get_finished_spans().unwrap();
    let invocation = |id: &str| {
        spans
            .iter()
            .find(|span| span.name == "verb.invocation" && attribute(span, "verb.invocation").as_deref() == Some(id))
            .unwrap_or_else(|| panic!("no span for {id}: {spans:?}"))
    };
    let span = invocation("rec");
    // A crew on the main socket is recorded as the crew, not as its process's uid, and the verb's
    // handler is handed that same resolved caller (#4267 ruling 4).
    assert_eq!(attribute(span, "verb.caller").as_deref(), Some("crew:flotilla/convoy-1/work/coder#crew-1"));
    let seen = callers.lock().unwrap()[0].clone();
    assert_eq!(seen.crew.as_ref().map(|crew| crew.crew_id.as_str()), Some("crew-1"));
    assert_eq!(Some(seen.to_string()), attribute(span, "verb.caller"));
    assert_eq!(attribute(span, "verb.name").as_deref(), Some("convoy.touch"));
    assert_eq!(attribute(span, "verb.subjects").map(|text| serde_json::from_str::<Value>(&text).unwrap()), Some(json!([RUNNING, missing])));
    assert_eq!(attribute(span, "verb.params").map(|text| serde_json::from_str::<Value>(&text).unwrap()), Some(json!({"note": "why"})));
    let outcomes: Value = serde_json::from_str(&attribute(span, "verb.outcomes").expect("outcomes")).unwrap();
    let mut expected = body["outcomes"].clone();
    assert!(expected[0].as_object_mut().unwrap().remove("result").is_some());
    assert_eq!(outcomes, expected);
    let effect = spans.iter().find(|span| span.name == "convoy.touch.effect").expect("the verb's span");
    assert_eq!(effect.parent_span_id, span.span_context.span_id(), "the verb's spans nest under the invocation");
    let refused = invocation("bad");
    assert_eq!(
        attribute(refused, "verb.caller"),
        Some("not known".into()),
        "the bearer token holder is the account's person, here not listed"
    );
    assert!(attribute(refused, "verb.refusal").expect("refusal").contains("at least one subject"));
    assert_eq!(attribute(refused, "verb.outcomes"), None);
    let params = attribute(invocation("long"), "verb.params").expect("params");
    assert!(params.len() <= FIELD_LIMIT && params.ends_with('…'), "{} bytes", params.len());
    let many = invocation("many");
    for field in ["verb.subjects", "verb.outcomes"] {
        let text = attribute(many, field).expect(field);
        assert!(text.len() <= FIELD_LIMIT && text.ends_with('…'), "{field}: {} bytes", text.len());
    }
    provider.shutdown().unwrap();
}

// Behaviour (#4197): a request that does not fit the verb is refused whole, before anything runs;
// only callers acting as the user reach the route.
#[tokio::test]
async fn requests_that_do_not_fit_the_verb_are_refused_whole() {
    let Fixture { router, runs, .. } = fixture().await;
    let too_many: Vec<_> = (0..=SUBJECT_LIMIT).map(|index| format!("{RUNNING}-{index}")).collect();
    for (verb, body, status) in [
        ("convoy.nothing", json!({"invocation": "x", "subjects": [RUNNING]}), StatusCode::NOT_FOUND),
        ("convoy.touch", json!({"invocation": "x", "subjects": []}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "", "subjects": [RUNNING]}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "x".repeat(INVOCATION_LIMIT + 1), "subjects": [RUNNING]}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "x", "subjects": ["project:flotilla"]}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "x", "subjects": [RUNNING, RUNNING]}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "x", "subjects": too_many}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "x", "subjects": [RUNNING], "params": {"other": 1}}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"invocation": "x", "subjects": [RUNNING], "params": {"note": 1}}), StatusCode::BAD_REQUEST),
        ("convoy.touch", json!({"subjects": [RUNNING]}), StatusCode::BAD_REQUEST),
    ] {
        let (answered, body) = invoke(&router, CallerAuth::Bearer, verb, body.clone()).await;
        assert_eq!(answered, status, "{verb} {body}");
    }
    let environment = CallerAuth::Environment { environment: flotilla_protocol::EnvironmentId::new("env"), peer: None };
    for (caller, status) in [(CallerAuth::Anonymous, StatusCode::UNAUTHORIZED), (environment, StatusCode::FORBIDDEN)] {
        let (answered, _) = invoke(&router, caller, "convoy.touch", json!({"invocation": "x", "subjects": [RUNNING]})).await;
        assert_eq!(answered, status);
    }
    // The router's default body limit applies to the route.
    let huge = json!({"invocation": "x", "subjects": [RUNNING], "params": {"note": "x".repeat(3 * 1024 * 1024)}});
    let (status, _) = send(&router, CallerAuth::Bearer, "POST", "/verbs/convoy.touch", Some(huge)).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(runs.load(Ordering::SeqCst), 0);
}

// Behaviour (#4197 operator check, #4234, #4267): the catalog lists `convoy.explain`, which
// flotilla-projections registers, unbroken, and it runs through the route over the daemon's own
// convoy, named by its record name or by its role under its project. The role under another
// project names nothing.
#[tokio::test]
async fn convoy_explain_finds_a_convoy_by_its_record_name_or_role() {
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    // An explanation reads the convoy's messages.
    let _namespace = daemon.provisioning_namespace().await;
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).role("fix-3774".into()).build();
    let convoy = flotilla_engine_convoys_testkit::convoy("convoy-0123", spec, flotilla_engine_convoys_testkit::single_agent("coder"));
    let launch = admit_convoy(&daemon, convoy).await;
    let router =
        HttpRouter::for_daemon(Arc::clone(&daemon), Arc::new(LoginStore::new(daemon.clock_for_scenarios())), ListenerOrigin::default())
            .into_router();
    let verbs = rows(&router, "/tables/verbs/rows").await;
    let explain = verbs.iter().find(|verb| verb["name"] == "convoy.explain").expect("listed");
    assert_eq!((&explain["effect"], &explain["picks"], &explain["broken"]), (&json!("read"), &json!("each"), &Value::Null));
    let record = format!("convoy:{}", flotilla_address::encode(&launch));
    let subjects = [record.as_str(), "project:flotilla/convoy:fix-3774", "project:other/convoy:fix-3774"];
    let (status, body) = invoke(&router, CallerAuth::Bearer, "convoy.explain", json!({"invocation": "r", "subjects": subjects})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for outcome in &body["outcomes"].as_array().unwrap()[..2] {
        assert_eq!(outcome["status"], "done", "{body}");
        assert!(outcome["result"].is_object(), "{body}");
    }
    assert_eq!(
        body["outcomes"][2],
        json!({"subject": subjects[2], "status": "failed", "error": format!("no convoy at `{}`", subjects[2])})
    );
}

/// A read verb answering with the record its subject's row is.
#[derive(Verb, Deserialize)]
#[verb(name = "convoy.record", subject = "convoy", effect = "read")]
struct Record {}

struct Records;

#[async_trait]
impl NativeVerb for Records {
    type Params = Record;

    async fn run(&self, call: Call<'_>, _params: &Record) -> Result<Option<Value>, Failure> {
        Ok(call.subjects.first().map(|subject| subject.row["metadata.name"].clone()))
    }
}

// Behaviour (#4199, #4272): a convoy row's own address acts on that row's convoy. A record named
// like a role (`lander`, holding `coder`) is not displaced by the live holder of `lander`, nor an
// ended holder of a role by its live one: each row read from `/tables/convoys` is invoked on by
// its `address`, and the verb sees that row's record.
#[tokio::test(start_paused = true)]
async fn a_convoy_rows_address_acts_on_that_rows_convoy() {
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let namespace = daemon.provisioning_namespace().await;
    let reads = daemon.resource_reads();
    let engine = daemon.convoy_engine_path();
    let mut retired = BTreeMap::new();
    let launches =
        [("lander", "coder", false), ("convoy-1", "lander", true), ("convoy-2", "lander", false), ("convoy-3", "reviewer", true)];
    for (record, role, landed) in launches {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).role(role.into()).build();
        let convoy = flotilla_engine_convoys_testkit::convoy(record, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        let launch = admit_convoy(&daemon, convoy).await;
        if landed {
            // An operator keeps its work and it is delivered: an ended holder of `lander`.
            let convoy = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &launch).expect("convoy");
            let scope = flotilla_resources::convoy::engine::VerdictScope { vessel: "work".to_string(), role: None };
            engine.keep_by_verdict(&convoy.launch, &scope, "landed").await.expect("keep the work");
            let evidence = flotilla_resources::convoy::engine::SettlementEvidence::after(engine.position().expect("position"));
            // Delivery ends it; the home's retirement follower retires it, nothing holding it,
            // so the listing below waits for that write rather than racing the follower.
            let mut convoy_writes =
                EngineWatch::start(daemon.decided_store(), [<Resource<StateConvoy> as SchemaKind>::CODE]).expect("watch the convoy kind");
            engine.deliver(&convoy.launch, "claim", &evidence).await.expect("deliver");
            let retirement = async {
                while daemon.engine_convoys().get(record).expect("the log reads").expect("held").label() != ConvoyLabel::Retired {
                    convoy_writes.woken().await;
                    convoy_writes.take();
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(30), retirement).await.expect("the follower retires the delivered convoy");
            retired.insert(role, launch);
        }
    }
    let mut registry = VerbRegistry::new();
    flotilla_store::register_subjects(&mut registry).unwrap();
    registry.register(Records).unwrap();
    let router = HttpRouter::builder()
        .reads(reads)
        .daemon(Arc::clone(&daemon))
        .logins(Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()))))
        .registry(registry)
        .build()
        .into_router();
    // The landed convoys retired: the table lists the live two, as a listing does.
    let rows = rows(&router, &format!("/tables/convoys/rows?namespace={namespace}")).await;
    assert_eq!(rows.len(), 2);
    for row in rows {
        let request = json!({"invocation": "r", "subjects": [row["address"]]});
        let (status, body) = invoke(&router, CallerAuth::Bearer, "convoy.record", request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((&body["outcomes"][0]["status"], &body["outcomes"][0]["result"]), (&json!("done"), &row["metadata.name"]), "{body}");
    }
    // A retired convoy's record address still acts on it, and so does its role's while no other
    // convoy holds the role: a caller still waiting on it by its role learns how it ended (#5152).
    let named = |name: &str| Address::project("flotilla").and_then(|project| project.child(Kind::Convoy, name)).expect("an address");
    // Read by its address, its row says how it ended.
    // Its role's address reads it too, where no other convoy holds the role (#6176).
    for address in [named(&retired["lander"]), named("reviewer")] {
        let asked = address.to_string().replace('%', "%25");
        let retired_row = format!("/tables/convoys/rows?namespace={namespace}&where=address%20%3D%3D%20%22{asked}%22");
        let row = self::rows(&router, &retired_row).await;
        let said: Vec<_> = row.iter().map(|row| (&row["address"], &row["status.phase"])).collect();
        assert_eq!(said, [(&json!(address.to_string()), &json!("Landed"))]);
    }
    for (address, role) in
        [(named(&retired["lander"]), "lander"), (named(&retired["reviewer"]), "reviewer"), (named("reviewer"), "reviewer")]
    {
        let request = json!({"invocation": "r", "subjects": [address.to_string()]});
        let (status, body) = invoke(&router, CallerAuth::Bearer, "convoy.record", request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((&body["outcomes"][0]["status"], &body["outcomes"][0]["result"]), (&json!("done"), &json!(retired[role])), "{body}");
    }
}

/// A read verb on an agent session, answering with its session's record name.
#[derive(Verb, Deserialize)]
#[verb(name = "session.name", subject = "session", effect = "read")]
struct SessionName {}

struct SessionNames;

#[async_trait]
impl NativeVerb for SessionNames {
    type Params = SessionName;

    async fn run(&self, call: Call<'_>, _params: &SessionName) -> Result<Option<Value>, Failure> {
        Ok(call.subjects.first().map(|subject| subject.row["resource.name"].clone()))
    }
}

const CODER: &str = "project:flotilla/convoy:fix/role:coder";

/// The session subject table as an owning crate would register it: `agent_session` rows, each
/// the session of `CODER` its record names.
fn sessions_of_coder() -> flotilla_verbs::SubjectTable {
    flotilla_verbs::SubjectTable {
        kind: Kind::Session.token(),
        table: "agent_session",
        address: |row| CODER.parse::<Address>().ok()?.child(Kind::Session, &row("resource.name")?).ok(),
        described: &[],
        parent: None,
    }
}

// Behaviour: a kind held only by the engine is a verb subject through its registration
// alone. Its engine table, read through `/tables`, names the subject and gives each row its
// `session` address, which `where` reads; the verb invoked on a row's address sees that row's
// record. An address naming the record under another role is no row's, and finds no session.
#[tokio::test]
async fn an_engine_kinds_row_address_acts_on_that_rows_record() {
    use flotilla_state_machines::{
        machines::agent_session::{AgentSession, MemoryAgentSessionWorld},
        Home,
    };
    let (dir, daemon) = super::super::tests::empty_daemon().await;
    let service = Arc::new(
        flotilla_engine_store::stream::Service::open(&dir.path().join("engine.db"), "home", crate::runtime::decided_registry().unwrap())
            .unwrap(),
    );
    let sessions =
        Home::<AgentSession, flotilla_engine_store::StoreLog>::with_log("home", flotilla_engine_store::StoreLog::new(service.store()))
            .unwrap();
    for (name, at) in [("s-1", 1), ("s-2", 2), ("s-3", 3)] {
        sessions.create(name, agent_session_request().into(), &MemoryAgentSessionWorld::default(), flotilla_schema::Timestamp(at)).unwrap();
    }
    let mut registry = VerbRegistry::new();
    registry.register_subject(sessions_of_coder()).unwrap();
    registry.register(SessionNames).unwrap();
    let router = HttpRouter::builder()
        .reads(flotilla_read_surface::ResourceReads::new())
        .daemon(Arc::clone(&daemon))
        .table_store(service)
        .logins(Arc::new(LoginStore::new(Arc::new(flotilla_store_testkit::PausedClock::start()))))
        .registry(registry)
        .build()
        .into_router();
    let verbs = rows(&router, "/tables/verbs/rows").await;
    assert_eq!((&verbs[0]["name"], &verbs[0]["broken"]), (&json!("session.name"), &Value::Null));
    let (status, schema) = send(&router, CallerAuth::Bearer, "GET", "/tables/agent_session", None).await;
    assert_eq!(status, StatusCode::OK);
    let schema: Value = serde_json::from_slice(&schema).unwrap();
    assert_eq!(schema["subject"], json!({"kind": "session", "field": "address"}));
    let field = schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == "address").unwrap().clone();
    assert_eq!(field["type"], "address");

    let all = rows(&router, "/tables/agent_session/rows?columns=resource.name").await;
    let addresses: Vec<_> = all.iter().map(|row| (row["resource.name"].clone(), row["address"].clone())).collect();
    let expected: Vec<_> = ["s-1", "s-2", "s-3"].map(|name| (json!(name), json!(format!("{CODER}/session:{name}")))).into();
    assert_eq!(addresses, expected);
    // The filter on the derived address is evaluated over every stored row, not a page of them:
    // under `limit=1` the last session is still found.
    let selected = rows(&router, &format!("/tables/agent_session/rows?limit=1&where=address%20%3D%3D%20%22{CODER}/session:s-3%22")).await;
    assert_eq!(selected.iter().map(|row| row["resource.name"].clone()).collect::<Vec<_>>(), [json!("s-3")]);
    for row in &all {
        let request = json!({"invocation": "s", "subjects": [row["address"]]});
        let (status, body) = invoke(&router, CallerAuth::Bearer, "session.name", request).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((&body["outcomes"][0]["status"], &body["outcomes"][0]["result"]), (&json!("done"), &row["resource.name"]), "{body}");
    }
    let elsewhere = "project:flotilla/convoy:fix/role:reviewer/session:s-1";
    let (status, body) = invoke(&router, CallerAuth::Bearer, "session.name", json!({"invocation": "e", "subjects": [elsewhere]})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcomes"][0], json!({"subject": elsewhere, "status": "failed", "error": format!("no session at `{elsewhere}`")}));
}

/// The daemon's own route, with its command routing, as the main socket serves it.
fn routed(daemon: &Arc<InProcessDaemon>) -> Router {
    let remote = crate::server::build_remote_command_router(daemon);
    let (shutdown, _) = tokio::sync::mpsc::unbounded_channel();
    HttpRouter::for_daemon(Arc::clone(daemon), Arc::new(LoginStore::new(daemon.clock_for_scenarios())), ListenerOrigin::default())
        .with_commands(remote, shutdown)
        .into_router()
}

// Behaviour: `convoy.abandon` over two convoys abandons each, one outcome per convoy; on
// a landed convoy it is not applicable, naming the condition that failed, and acts on nothing.
// The catalog lists it with its baked label and conditions, and the invocation's request and
// answer are checked in for clients to test against.
#[tokio::test]
async fn convoy_abandon_abandons_each_live_convoy_and_not_a_landed_one() {
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let _namespace = daemon.provisioning_namespace().await;
    let engine = daemon.convoy_engine_path();
    let mut launches = Vec::new();
    for record in ["convoy-a", "convoy-b", "convoy-l"] {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
        let convoy = flotilla_engine_convoys_testkit::convoy(record, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        launches.push(admit_convoy(&daemon, convoy).await);
    }
    let landed = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &launches[2]).expect("convoy");
    let scope = flotilla_resources::convoy::engine::VerdictScope { vessel: "work".to_string(), role: None };
    engine.keep_by_verdict(&landed.launch, &scope, "landed").await.expect("keep the work");
    let evidence = flotilla_resources::convoy::engine::SettlementEvidence::after(engine.position().expect("position"));
    engine.deliver(&landed.launch, "claim", &evidence).await.expect("deliver");
    let router = routed(&daemon);

    let verbs = rows(&router, "/tables/verbs/rows").await;
    let abandon = verbs.iter().find(|verb| verb["name"] == "convoy.abandon").expect("listed");
    assert_eq!(
        (&abandon["label"], &abandon["effect"], &abandon["broken"]),
        (&json!("Abandon convoy"), &json!("destructive"), &Value::Null)
    );
    assert_eq!(abandon["person_when"][0], ".status.phase != Landed", "{abandon:?}");

    let address = |launch: &String| format!("convoy:{}", flotilla_address::encode(launch));
    let subjects = [address(&launches[0]), address(&launches[1])];
    let request = json!({"invocation": "i-1", "subjects": subjects, "params": {"reason": "superseded"}});
    let (status, body) = invoke(&router, CallerAuth::Bearer, "convoy.abandon", request.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcomes"], json!([{"subject": subjects[0], "status": "done"}, {"subject": subjects[1], "status": "done"}]));
    captured_fixture("convoy.abandon.invoke.ndjson", &ndjson(&[request, body]));
    for launch in &launches[..2] {
        let convoy = convoy_reads::held(daemon.lifecycle_reads().as_ref(), launch).expect("convoy");
        assert_eq!(convoy.phase, flotilla_resources::ConvoyPhase::Abandoned, "{launch}");
    }

    let subject = address(&launches[2]);
    let request = json!({"invocation": "i-2", "subjects": [subject], "params": {"reason": "superseded"}});
    let (status, body) = invoke(&router, CallerAuth::Bearer, "convoy.abandon", request).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reason = format!("convoy `{}` has already ended (delivered: claim); there is nothing to abandon", launches[2]);
    assert_eq!(body["outcomes"], json!([{"subject": subject, "status": "refused", "reason": reason}]));
    let convoy = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &launches[2]).expect("convoy");
    assert_eq!(convoy.phase, flotilla_resources::ConvoyPhase::Landed);
}

// Behaviour (#4783): the fleet's dispatch weights are edited through the general verb route on
// the `dispatchweights` table: each verb rewrites one cell of the fleet's record, a weight the
// document refuses writes nothing and is the subject's refusal, and the catalog lists the verbs.
#[tokio::test]
async fn the_fleet_weights_verbs_edit_the_fleets_dispatch_weights() {
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let namespace = daemon.provisioning_namespace().await;
    let weights = daemon.resource_reads().keyed::<flotilla_resources::DispatchWeights>();
    let meta = flotilla_resources::InputMeta::builder().name(flotilla_resources::dispatch_weights::FLEET_WEIGHTS.into()).build();
    weights.create(&namespace, &meta, flotilla_resources::DispatchWeightsSpec::builtin()).await.expect("weights");
    let router = routed(&daemon);
    let verbs = rows(&router, "/tables/verbs/rows").await;
    for name in ["fleet.weigh", "fleet.spell", "fleet.drop", "fleet.surface"] {
        let verb = verbs.iter().find(|verb| verb["name"] == name).unwrap_or_else(|| panic!("{name} listed"));
        assert_eq!(verb["broken"], Value::Null, "{verb:?}");
    }

    let fleet = format!("fleet:{namespace}");
    let mut invocation = 0;
    let mut run = |verb: &'static str, params: Value| {
        invocation += 1;
        let request = json!({"invocation": format!("w-{invocation}"), "subjects": [fleet.clone()], "params": params});
        let router = router.clone();
        async move { invoke(&router, CallerAuth::Bearer, verb, request).await }
    };
    for (verb, params) in [
        ("fleet.weigh", json!({"table": "models", "row": "code", "model": "claude-opus", "weight": 3.0})),
        ("fleet.weigh", json!({"table": "features", "row": "ui", "model": "codex-default", "weight": 0.0})),
        ("fleet.spell", json!({"harness": "claude-code", "model": "claude-sonnet", "spelling": "sonnet"})),
        // A family's weighted versions and a feature's sentence (#5044).
        ("fleet.spell", json!({"harness": "claude-code", "model": "claude-opus", "spelling": "claude-opus-5-5", "weight": 1.0})),
        ("fleet.weigh", json!({"table": "features", "row": "wire", "applies_when": "The task changes bytes another build reads."})),
        ("fleet.spell", json!({"harness": "claude-code", "model": "claude-fable", "spelling": "fable-old", "weight": 1.0})),
        ("fleet.drop", json!({"table": "harnesses", "row": "claude-code", "model": "claude-fable", "spelling": "fable-old"})),
        ("fleet.weigh", json!({"table": "harnesses", "row": "codex", "weight": 2.0})),
        ("fleet.drop", json!({"table": "models", "row": "governor"})),
        ("fleet.surface", json!({"surface": "agent-view"})),
    ] {
        let (status, body) = run(verb, params).await;
        assert_eq!((status, &body["outcomes"][0]["status"]), (StatusCode::OK, &json!("done")), "{verb}: {body}");
    }
    let (status, body) = run("fleet.weigh", json!({"table": "models", "row": "code", "model": "claude-opus", "weight": -1.0})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["outcomes"][0]["status"], "refused", "{body}");

    let spec = weights.get(&namespace, flotilla_resources::dispatch_weights::FLEET_WEIGHTS).await.expect("weights").spec;
    use flotilla_resources::Weight;
    assert_eq!(spec.models["code"]["claude-opus"], Weight(3.0));
    assert_eq!(spec.features["ui"].multipliers["codex-default"], Weight(0.0));
    assert_eq!(spec.harnesses["claude-code"].models["claude-sonnet"], flotilla_resources::FamilyNames::from("sonnet"));
    let versions = BTreeMap::from([("opus".to_owned(), Weight(1.0)), ("claude-opus-5-5".to_owned(), Weight(1.0))]);
    assert_eq!(spec.harnesses["claude-code"].models["claude-opus"], flotilla_resources::FamilyNames::Weighted(versions));
    assert_eq!(
        spec.harnesses["claude-code"].models["claude-fable"],
        flotilla_resources::FamilyNames::Weighted([("fable".to_owned(), Weight(1.0))].into())
    );
    assert_eq!(spec.features["wire"].applies_when.as_deref(), Some("The task changes bytes another build reads."));
    assert_eq!(spec.harnesses["codex"].weight, Weight(2.0));
    assert!(!spec.models.contains_key("governor"));
    assert_eq!(spec.surface_default, flotilla_resources::DispatchSurface::AgentView);
}

/// A checked-in capture of what the daemon serves, for clients to test against: compared with
/// `captured`, or rewritten with `FLOTILLA_WRITE_FIXTURES=1`.
fn captured_fixture(name: &str, captured: &str) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/verbs").join(name);
    if std::env::var_os("FLOTILLA_WRITE_FIXTURES").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, captured).unwrap();
    }
    let checked_in = std::fs::read_to_string(&path).unwrap_or_default();
    assert_eq!(checked_in, captured, "{} is stale; rewrite it with FLOTILLA_WRITE_FIXTURES=1", path.display());
}

/// A watch's opening lines, through its `synced`, its incarnation masked.
async fn watch_until_synced(router: &Router, table: &str) -> Vec<Value> {
    use futures::StreamExt;
    let mut request = Request::builder()
        .uri(format!("/tables/{table}/rows?watch=true"))
        .header("accept", "application/x-ndjson")
        .body(Body::empty())
        .unwrap();
    request.extensions_mut().insert(CallerAuth::Bearer);
    let response = router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body().into_data_stream();
    let (mut buffer, mut lines) = (Vec::new(), Vec::new());
    while let Some(chunk) = body.next().await {
        buffer.extend_from_slice(&chunk.unwrap());
        while let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            let mut message: Value = serde_json::from_slice(&line).unwrap();
            if message.get("incarnation").is_some() {
                message["incarnation"] = json!("<incarnation>");
            }
            let synced = message["type"] == "synced";
            lines.push(message);
            if synced {
                return lines;
            }
        }
    }
    panic!("the {table} watch ended before it synced: {lines:?}")
}

fn ndjson(lines: &[Value]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

// Behaviour: a client reads the convoy verbs from the daemon's own `verbs` and
// `verbs_params` watches through the shared client model, and finds `convoy.abandon` applicable
// to a convoy in every phase one still open can have, a failed one's too, with its confirm filled
// from the row. A person is offered nothing that writes on one that has landed or was abandoned.
// Every table of convoy rows carries the columns the convoy verbs' `when` reads. The watches'
// opening lines are checked in for clients to test against.
#[tokio::test]
async fn a_client_reads_the_convoy_verbs_from_the_daemons_watches() {
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let router = routed(&daemon);
    let mut catalogue = rigging_verbs::Catalogue::new();
    for (table, upsert) in [
        ("verbs", rigging_verbs::Catalogue::upsert_verb as fn(&mut rigging_verbs::Catalogue, rigging_verbs::Fields) -> _),
        ("verbs_params", rigging_verbs::Catalogue::upsert_param),
    ] {
        let lines = watch_until_synced(&router, table).await;
        captured_fixture(&format!("{table}.watch.ndjson"), &ndjson(&lines));
        for row in lines.iter().filter(|line| line["type"] == "rows").flat_map(|line| line["rows"].as_array().unwrap()) {
            let Value::Object(row) = row.clone() else { panic!("a row is an object") };
            upsert(&mut catalogue, row).expect("the client reads the row");
        }
    }

    let (status, listed) = send(&router, CallerAuth::Bearer, "GET", "/tables", None).await;
    assert_eq!(status, StatusCode::OK);
    let listed: Value = serde_json::from_slice(&listed).unwrap();
    let mut convoy_tables = 0;
    for name in listed["kinds"].as_array().unwrap().iter().flat_map(|kind| kind["tables"].as_array().unwrap()) {
        let (status, described) = send(&router, CallerAuth::Bearer, "GET", &format!("/tables/{}", name.as_str().unwrap()), None).await;
        assert_eq!(status, StatusCode::OK, "{name}");
        let described: Value = serde_json::from_slice(&described).unwrap();
        if described["subject"]["kind"] != "convoy" {
            continue;
        }
        convoy_tables += 1;
        let fields = described["fields"].as_array().unwrap().iter().map(|field| field["name"].as_str().unwrap()).collect::<BTreeSet<_>>();
        for verb in catalogue.verbs_for("convoy") {
            for column in &verb.reads {
                assert!(fields.contains(column.as_str()), "{name} lacks `{column}`, which {} reads", verb.name);
            }
        }
    }
    assert!(convoy_tables > 0, "some table serves convoy rows");

    let abandon = catalogue.verb("convoy.abandon").expect("abandon is catalogued");
    assert_eq!((abandon.effect, abandon.broken.as_deref()), (rigging_verbs::Effect::Destructive, None));
    let reason = catalogue.params("convoy.abandon").map(|param| param.name.as_str()).collect::<Vec<_>>();
    assert_eq!(reason, ["reason"]);
    use flotilla_resources::ConvoyPhase;
    for phase in [
        ConvoyPhase::Pending,
        ConvoyPhase::Active,
        ConvoyPhase::Interrupted,
        ConvoyPhase::Landing,
        ConvoyPhase::Landed,
        ConvoyPhase::Failed,
        ConvoyPhase::Abandoned,
        ConvoyPhase::Ended,
    ] {
        let over = matches!(phase, ConvoyPhase::Landed | ConvoyPhase::Abandoned | ConvoyPhase::Ended);
        let row = rigging_verbs::Fields::from_iter([
            ("status.phase".to_owned(), serde_json::to_value(phase).unwrap()),
            ("metadata.name".to_owned(), json!("convoy-a")),
        ]);
        assert_eq!(rigging_verbs::for_person(abandon, &row), !over, "{phase:?}");
        let asks = "Abandon convoy-a? Its crew stops and its machines are taken down. \
                    Flotilla tries to save unfinished work first, but can't promise to.";
        assert_eq!(rigging_verbs::confirm_text(abandon, &row).as_deref(), Some(asks));
        let offered = catalogue.verbs_for("convoy").filter(|verb| verb.effect != rigging_verbs::Effect::Read).filter(|verb| {
            rigging_verbs::applies(verb, &row) == rigging_verbs::Applicability::Applies && rigging_verbs::for_person(verb, &row)
        });
        assert_eq!(offered.count() == 0, over, "{phase:?}");
    }

    let offered = |stalled: bool, open: u64| {
        let row = rigging_verbs::Fields::from_iter([
            ("status.phase".to_owned(), json!("Active")),
            ("crew.stalled".to_owned(), json!(stalled)),
            ("promises.open".to_owned(), json!(open)),
        ]);
        let writes = catalogue.verbs_for("convoy").filter(|verb| verb.effect != rigging_verbs::Effect::Read);
        writes.filter(|verb| rigging_verbs::for_person(verb, &row)).map(|verb| verb.label.as_str()).collect::<Vec<_>>()
    };
    let (always, endings) = (["Rename convoy", "Send message"], ["End convoy", "Abandon convoy"]);
    assert_eq!(offered(false, 0), [always, endings].concat(), "the milder ending first, and no second way to send a message");
    assert_eq!(offered(false, 1), [&["Rename convoy", "Settle a promise", "Send message"][..], &endings].concat());
    assert_eq!(offered(true, 0), [&["Rename convoy", "Resolve a stalled crew", "Send message"][..], &endings].concat());
    assert!(catalogue.verb("convoy.resume").is_some_and(|verb| verb.unlisted), "still there to call by name");
}

// Behaviour (#4760, binnacle#289 ruling 3): a subject picker reads a convoy's vessels. A read
// that binds the invoking convoy row's address as `bind.row.subject` reads only that convoy's
// vessels with `convoy == row.subject`, each addressed under it, and a watch so bound sends only
// their changes. The same `where` unbound is `invalid_filter`, a variable no table declares is
// `invalid_request`, and a non-canonical address is `type_mismatch`.
#[tokio::test(start_paused = true)]
async fn a_bound_row_subject_picks_one_convoys_vessels() {
    use super::table_tests::{call, condition, decode, error_body};
    use futures::StreamExt;
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let namespace = daemon.provisioning_namespace().await;
    let mut launches = Vec::new();
    for record in ["convoy-a", "convoy-b"] {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
        let convoy = flotilla_engine_convoys_testkit::convoy(record, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        launches.push(admit_convoy(&daemon, convoy).await);
    }
    let engine = engine(&daemon);
    for launch in &launches {
        engine.vessels.request(launch, "work", "home");
    }
    let router = routed(&daemon);
    let convoys = rows(&router, &format!("/tables/convoys/rows?namespace={namespace}")).await;
    let subject = convoys.iter().find(|row| row["metadata.name"] == json!(launches[0])).expect("convoy-a's row")["address"].clone();
    let subject = subject.as_str().expect("an address").to_owned();
    let picker = format!(
        "/tables/vessels/rows?namespace={namespace}&where={}&bind.row.subject={}",
        condition("convoy == row.subject"),
        condition(&subject)
    );
    let picked = rows(&router, &picker).await;
    let read = |row: &Row| (row["spec.convoy_ref"].clone(), row["convoy"].clone(), row["address"].clone());
    assert_eq!(
        picked.iter().map(read).collect::<Vec<_>>(),
        [(json!(launches[0]), json!(subject), json!(format!("{subject}/vessel:work")))]
    );

    for (query, code) in [
        (format!("where={}", condition("convoy == row.subject")), "invalid_filter"),
        (format!("where={}&bind.row.other={}", condition("convoy == row.subject"), condition(&subject)), "invalid_request"),
        (format!("where={}&bind.row.subject=convoy%3Aa%2F", condition("convoy == row.subject")), "type_mismatch"),
    ] {
        let response = call(&router, &format!("/tables/vessels/rows?namespace={namespace}&{query}"), false).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(error_body(response).await["code"], code, "{query}");
    }

    let response = call(&router, &format!("{picker}&watch"), false).await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let mut next = async || decode(&stream.next().await.expect("a message").expect("bytes"), false);
    while !next().await.iter().any(|message| matches!(message, Message::Synced { .. })) {}
    let other = engine.vessels.request(&launches[1], "review", "home");
    let own = engine.vessels.request(&launches[0], "review", "home");
    let changed = loop {
        let messages = next().await;
        if let Some(Message::Upsert { row, .. }) = messages.into_iter().find(|message| matches!(message, Message::Upsert { .. })) {
            break row;
        }
    };
    assert_eq!((&changed["metadata.name"], &changed["convoy"]), (&json!(own), &json!(subject)), "not {other}");
}

// Behaviour (#4201): an MCP client lists tools generated from the verbs the route lists, and a
// tool call runs through `POST /verbs/{name}` with the agent recorded as the caller: here a crew,
// whose listing holds only the verbs a crew may call. Its partial subject address completes under
// its context; a subject the verb does not apply to answers `isError` naming the failing
// condition, without running the verb.
#[tokio::test]
async fn an_mcp_client_calls_verbs_as_the_agent() {
    use flotilla_mcp::{
        daemon::SocketVerbs,
        server::{Caller, Server},
        tools::Context,
    };
    let Fixture { router, runs, touched, callers, .. } = fixture().await;
    let sockets = flotilla_test_support::TestSocketDir::new();
    let socket = sockets.socket_path("verbs.sock");
    // The socket's peer is the crew's own process, as on the main socket of a host-direct crew.
    let (crew, evidence) = crew_on_the_main_socket();
    let served = router.layer(axum::Extension(crew)).layer(axum::Extension(Arc::clone(&evidence)));
    let listener = tokio::net::UnixListener::bind(&socket).expect("bind the verb socket");
    let serving = tokio::spawn(async move { axum::serve(listener, served).await });
    let verbs = SocketVerbs::new(DaemonEndpoint::Local(socket), evidence.claims.clone().into_iter().collect());
    let context = Context::new(Some("project:flotilla/convoy:convoy-1/role:coder".parse().unwrap()));
    let server = Server::new(verbs, context, Caller::Crew { role: "coder".into(), convoy: "convoy-1".into() });
    let mut id = 0;
    let mut request = async |method: &str, params: Value| {
        id += 1;
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        server.answer(&line).await.expect("a request is answered")
    };

    let initialized = request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}})).await;
    assert_eq!(initialized["result"]["protocolVersion"], "2025-06-18");
    let instructions = initialized["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("crew `coder` of convoy `convoy-1`"), "{instructions}");

    let listed = request("tools/list", json!({})).await;
    let address = "convoy address, e.g. project:flotilla/convoy:convoy-1 (yours); a partial one completes under \
                   project:flotilla/convoy:convoy-1/role:coder";
    let tools = listed["result"]["tools"].as_array().unwrap();
    let (read, verbs) = tools.split_last().expect("tools");
    assert_eq!((&read["name"], &read["annotations"]["readOnlyHint"]), (&json!("table_read"), &json!(true)));
    assert_eq!(
        json!(verbs),
        json!([{
            "name": "convoy_touch",
            "title": "Touch convoy",
            "description": "Touch convoy.\nApplies when: .status.phase != Landed",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subjects": {"type": "array", "minItems": 1, "items": {"type": "string", "description": address}},
                    "note": {"type": "string", "description": "text; may span lines"},
                    "invocation": {"type": "string", "description": "client id; a repeat with the same id changes nothing new"},
                },
                "required": ["subjects"],
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false},
        }]),
        "convoy.look grants a crew nothing, so it lists no tool"
    );

    let called = request(
        "tools/call",
        json!({"name": "convoy_touch", "arguments": {"subjects": ["convoy:running"], "note": "via mcp", "invocation": "mcp-1"}}),
    )
    .await;
    let result = &called["result"];
    assert_eq!(result["isError"], false, "{called}");
    assert_eq!(result["content"][0]["text"], r#"{"note":"via mcp","subjects":1}"#);
    assert_eq!(result["structuredContent"]["outcomes"][0]["subject"], RUNNING);
    assert_eq!(*touched.lock().unwrap(), BTreeSet::from([(RUNNING.to_owned(), "mcp-1".to_owned())]));
    let seen = callers.lock().unwrap()[0].clone();
    assert_eq!(
        seen.crew.as_ref().map(|crew| (crew.crew_id.as_str(), crew.role.as_str())),
        Some(("crew-1", "coder")),
        "the agent is the caller"
    );

    let landed = request("tools/call", json!({"name": "convoy_touch", "arguments": {"subjects": ["convoy:landed"]}})).await;
    assert_eq!(landed["result"]["isError"], true, "{landed}");
    assert_eq!(landed["result"]["content"][0]["text"], format!("{LANDED}: not applicable: `.status.phase != Landed` does not hold"));
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the inapplicable call ran nothing");

    let unknown = request("tools/call", json!({"name": "convoy_look", "arguments": {"subjects": [RUNNING]}})).await;
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    serving.abort();
}

/// Serves `router` on `socket` as flotillad serves its main socket, to this machine's user.
fn serve_main_socket(router: Router, socket: &std::path::Path) -> tokio::task::JoinHandle<()> {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::UnixListener::bind(socket).expect("bind the socket");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let router = router.clone();
            tokio::spawn(async move {
                let Ok(first) = stream.read_u8().await else { return };
                let caller = |peer| CallerAuth::Socket(Some(peer));
                let _ = super::serve_sniffed(stream, first, router, caller, std::future::pending()).await;
            });
        }
    })
}

// Behaviour: requests over one MCP session are served side by side. While a wait is
// outstanding another call answers; cancelling the wait ends the verb at the daemon and answers
// nothing for it; and the input's end ends the session with a wait outstanding, and that wait at
// the daemon.
#[tokio::test(start_paused = true)]
async fn an_mcp_wait_holds_up_no_other_call_and_ends_when_cancelled() {
    use flotilla_mcp::{
        daemon::SocketVerbs,
        server::{Caller, Server},
        tools::Context,
    };
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let (told, mut hold) = tokio::sync::mpsc::unbounded_channel();
    let Fixture { router, _dir, .. } = fixture_with(|registry| registry.register(Holding(told)).unwrap()).await;
    let sockets = flotilla_test_support::TestSocketDir::new();
    let socket = sockets.socket_path("verbs.sock");
    let listening = serve_main_socket(router, &socket);
    let server = Arc::new(Server::new(SocketVerbs::new(DaemonEndpoint::Local(socket), BTreeMap::new()), Context::default(), Caller::User));
    let (client, stdio) = tokio::io::duplex(64 * 1024);
    let (stdin, stdout) = tokio::io::split(stdio);
    let session = tokio::spawn(server.serve(BufReader::new(stdin), stdout));
    let (answers, mut input) = tokio::io::split(client);
    let mut answers = BufReader::new(answers).lines();
    let call = |id: Value, tool: &str| {
        let params = json!({"name": tool, "arguments": {"subject": RUNNING}});
        format!("{}\n", json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params}))
    };
    let mut answered = async || serde_json::from_str::<Value>(&answers.next_line().await.unwrap().expect("an answer")).unwrap();

    input.write_all(call(json!(1), "convoy_hold").as_bytes()).await.unwrap();
    assert_eq!(hold.recv().await, Some("started"));
    input.write_all(call(json!("1"), "convoy_look").as_bytes()).await.unwrap();
    let looked = answered().await;
    assert_eq!((&looked["id"], &looked["result"]["isError"]), (&json!("1"), &json!(false)), "{looked}");

    let cancelled = json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1, "reason": "gave up"}});
    input.write_all(format!("{cancelled}\n").as_bytes()).await.unwrap();
    assert_eq!(hold.recv().await, Some("ended"), "the daemon's side of the wait ends too");
    input.write_all(call(json!(2), "convoy_look").as_bytes()).await.unwrap();
    assert_eq!(answered().await["id"], 2, "the cancelled wait is not answered");

    input.write_all(call(json!(3), "convoy_hold").as_bytes()).await.unwrap();
    assert_eq!(hold.recv().await, Some("started"));
    input.shutdown().await.unwrap();
    session.await.unwrap().expect("the session ends with its input");
    assert_eq!(hold.recv().await, Some("ended"));
    assert_eq!(answers.next_line().await.unwrap(), None, "the wait the input's end cut is not answered");
    listening.abort();
}

// Behaviour: an answer of the table tool holds a bounded number of bytes. A table longer than
// that comes in pages, each saying there is more and giving the cursor that reads on, until every
// row has come once, in order. A row too long for any answer is an error naming its widest
// column, and reads without it. A cursor with another `where` is an error, not other rows.
#[tokio::test(start_paused = true)]
async fn a_long_table_reads_through_mcp_in_bounded_pages() {
    use flotilla_mcp::{
        daemon::SocketVerbs,
        server::{Caller, Server},
        tools::Context,
    };
    use rigging_mcp::tables::ANSWER_LIMIT;
    let (_dir, daemon) = super::super::tests::empty_daemon().await;
    let create = async |name: &str, bytes: usize| {
        let meta = flotilla_resources::InputMeta::builder().name(name.into()).build();
        let spec = serde_json::from_value(json!({"display_name": "x".repeat(bytes)})).expect("a project spec");
        daemon.resource_reads().keyed::<flotilla_resources::Project>().create("flotilla", &meta, spec).await.expect("the project");
    };
    let names = (0..90).map(|index| format!("p{index:03}")).collect::<Vec<_>>();
    for name in &names {
        create(name, 1500).await;
    }
    let sockets = flotilla_test_support::TestSocketDir::new();
    let socket = sockets.socket_path("tables.sock");
    let listening = serve_main_socket(routed(&daemon), &socket);
    let server = Server::new(SocketVerbs::new(DaemonEndpoint::Local(socket), BTreeMap::new()), Context::default(), Caller::User);
    let read = async |arguments: Value| {
        let params = json!({"name": "table_read", "arguments": arguments});
        let line = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": params}).to_string();
        server.answer(&line).await.expect("answered")["result"].clone()
    };

    let mut seen = Vec::new();
    let mut arguments = json!({"table": "projects", "where": ["metadata.name != \"other\""], "limit": 80});
    let mut pages = 0;
    loop {
        let page = read(arguments.clone()).await;
        assert_eq!(page["isError"], false, "{page}");
        let answer = &page["structuredContent"];
        assert_eq!(serde_json::from_str::<Value>(page["content"][0]["text"].as_str().unwrap()).unwrap(), *answer);
        let rows = answer["rows"].as_array().unwrap();
        assert!(json!(rows).to_string().len() <= ANSWER_LIMIT + 1, "a bounded answer");
        seen.extend(rows.iter().map(|row| row["metadata.name"].as_str().unwrap().to_owned()));
        pages += 1;
        if answer["more"] == false {
            assert!(answer.get("cursor").is_none(), "the last page reads no further: {answer}");
            break;
        }
        assert!(answer["next"].as_str().is_some_and(|next| next.contains("cursor")), "{answer}");
        arguments["cursor"] = answer["cursor"].clone();
    }
    assert_eq!(seen, names, "every row once, in order");
    assert!(pages > 2, "the bytes cut the pages shorter than their limit: {pages}");

    arguments["where"] = json!(["metadata.name != \"another\""]);
    let stale = read(arguments).await;
    assert_eq!(stale["isError"], true, "{stale}");

    create("wide", ANSWER_LIMIT).await;
    let wide = json!({"table": "projects", "where": ["metadata.name == \"wide\""]});
    let refused = read(wide.clone()).await;
    assert_eq!(refused["isError"], true, "a row too long is refused");
    assert!(refused["content"][0]["text"].as_str().unwrap().contains("`spec.display_name`"), "{refused}");
    let mut narrow = wide;
    narrow["columns"] = json!(["metadata.name"]);
    let narrow = read(narrow).await;
    assert_eq!(narrow["structuredContent"]["rows"][0]["address"], "project:wide", "{narrow}");
    listening.abort();
}
