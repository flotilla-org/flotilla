//! Both carriers exercise the same router scenario without binding a listener.
use super::{table_api, CallerAuth, HttpRouter, ListenerOrigin, LoginStore};
use crate::{
    server::tests::{daemon_with_decided_store, empty_daemon},
    testkits::engine::{admit_convoy, engine},
};
use axum::{
    body::{to_bytes, Body},
    http::{Request, StatusCode},
    Router,
};
use binnacle_described::{decode_json_line, DescribedSource, Endpoint, Listing, Opening, Relation, Scope, Wire};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_engine_messages_testkit::agent_session_request;
use flotilla_engine_store::store::LogOrder;
use flotilla_engine_store::stream::Service;
use flotilla_engine_store::StoreLog;
use flotilla_protocol::table::Message;
use flotilla_provisioning_testkit::{serve, TerminalsFixture};
use flotilla_read_surface::ResourceReads;
use flotilla_resources::{
    access_delivery::access_key,
    terminal_records::{TerminalLaunchFacts, TerminalLaunchRequest, TerminalLaunchSource},
    AccessDeliverySpec, ConvoySpec, InputMeta, Project, ProjectSpec,
};
use flotilla_schema::{Ref, Timestamp};
use flotilla_state_machines::{
    machines::agent_session::{AgentSession, AgentSessionRequest, MemoryAgentSessionWorld},
    Home,
};
use futures::StreamExt;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tower::ServiceExt;

/// The router over `reads`, whose resource tables are positioned in `store`'s log.
fn router(reads: ResourceReads, store: &EngineStore) -> Router {
    HttpRouter::builder()
        .reads(reads)
        .table_store(Arc::clone(&store.service))
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router()
}
/// The router over `daemon`, as its listeners serve it.
pub(super) fn served(daemon: &Arc<InProcessDaemon>) -> Router {
    HttpRouter::for_daemon(Arc::clone(daemon), Arc::new(LoginStore::new(paused_clock())), ListenerOrigin::default()).into_router()
}
/// The router over `reads` and a daemon composed over `service`, whose memory holds its convoy
/// and vessel tables.
async fn served_over(reads: ResourceReads, service: Arc<Service>) -> (tempfile::TempDir, Router) {
    let (directory, daemon) = daemon_with_decided_store("home", Arc::clone(&service)).await;
    engine(&daemon);
    let router = HttpRouter::builder()
        .reads(reads)
        .table_store(service)
        .daemon(daemon)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();
    (directory, router)
}
/// The decided store an engine read surface serves from, living as long as its directory.
pub(super) struct EngineStore {
    pub(super) service: Arc<flotilla_engine_store::stream::Service>,
    _directory: tempfile::TempDir,
}
/// A daemon's read surface as production composes it, serving AccessDelivery and Project from a
/// decided store in `test`. The carrier tests read `projects`, a resource table a subject
/// registration reads, because the engine takes a Project's creates, updates and deletes through
/// its port; a Convoy is admitted, never written, so only its own case seeds one, by launch.
pub(super) fn engine_reads() -> (ResourceReads, EngineStore) {
    engine_reads_in("test")
}
/// [`engine_reads`] serving in `namespace`, with the definition and Project kinds a fleet's
/// designation is written to.
pub(super) fn engine_reads_in(namespace: &str) -> (ResourceReads, EngineStore) {
    engine_reads_over(namespace, tempfile::tempdir().unwrap())
}
/// An empty read surface serving `namespace`, which a test installs the paths it needs into.
fn surface_in(namespace: &str) -> ResourceReads {
    let reads = ResourceReads::new();
    reads.serve_in(namespace);
    reads
}
impl EngineStore {
    /// The daemon restarted over this store: its ports reopened in `namespace` from what the
    /// store holds. Every reader of the old ports is dropped first.
    pub(super) fn restart(self, namespace: &str) -> (ResourceReads, EngineStore) {
        let Self { service, _directory: directory } = self;
        drop(service);
        engine_reads_over(namespace, directory)
    }
}
/// Wall time on the test's paused runtime.
pub(super) fn paused_clock() -> Arc<dyn flotilla_resources::Clock> {
    Arc::new(flotilla_store_testkit::PausedClock::start())
}

/// [`engine_reads_in`] over the decided store in `directory`, created or reopened.
fn engine_reads_over(namespace: &str, directory: tempfile::TempDir) -> (ResourceReads, EngineStore) {
    use flotilla_provisioning::engine::{
        access_deliveries::EngineAccessDeliveries, definitions::EngineDefinitions, projects::EngineProjects,
    };
    let service = Arc::new(
        flotilla_engine_store::stream::Service::open(
            &directory.path().join("decided.sqlite"),
            "home",
            flotilla_provisioning::stored::decided_registry().unwrap(),
        )
        .unwrap(),
    );
    let clock: Arc<dyn flotilla_resources::Clock> = paused_clock();
    let reads = surface_in(namespace);
    serve(&reads, Arc::new(EngineAccessDeliveries::open(Arc::clone(&service), Arc::clone(&clock)).unwrap()));
    serve(&reads, Arc::new(EngineDefinitions::open(Arc::clone(&service), Arc::clone(&clock)).unwrap()));
    serve(&reads, Arc::new(EngineProjects::open(Arc::clone(&service), clock).unwrap()));
    (reads, EngineStore { service, _directory: directory })
}
/// A delivery whose convoy label reads `convoy`.
pub(super) fn delivery(convoy: &str) -> AccessDeliverySpec {
    AccessDeliverySpec {
        access: access_key("flotilla", convoy, "implement", "coder").into(),
        place: "env".into(),
        harness: "claude-code".into(),
        home: "/home".into(),
        needs: BTreeMap::new(),
        retry: None,
    }
}
/// A project whose display name, its card's caption, is `caption`.
pub(super) fn project(caption: &str) -> ProjectSpec {
    ProjectSpec::builder().display_name(caption.into()).build()
}
async fn seed(reads: &ResourceReads, name: &str, caption: &str) {
    reads.keyed::<Project>().create("test", &InputMeta::builder().name(name.into()).build(), project(caption)).await.unwrap();
}
/// Moves `name`'s display name to `caption`.
async fn recaption(reads: &ResourceReads, name: &str, caption: &str) {
    let projects = reads.keyed::<Project>();
    let current = projects.get("test", name).await.unwrap();
    projects
        .update("test", &InputMeta::builder().name(name.into()).build(), &current.metadata.resource_version, project(caption))
        .await
        .unwrap();
}
/// A `where` on the display name [`seed`] gives.
fn captioned(caption: &str) -> String {
    condition(&format!(r#"spec.display_name == "{caption}""#))
}
pub(super) async fn call(router: &Router, path: &str, cbor: bool) -> axum::response::Response {
    let mut request = Request::builder()
        .uri(path)
        .header("accept", if cbor { "application/cbor-seq" } else { "application/json" })
        .body(Body::empty())
        .unwrap();
    request.extensions_mut().insert(CallerAuth::Bearer);
    router.clone().oneshot(request).await.unwrap()
}
pub(super) fn decode(bytes: &[u8], cbor: bool) -> Vec<Message> {
    if !cbor {
        return bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();
    }
    // Find each self-delimiting item through the profile decoder. No framing bytes are
    // permitted: this deliberately decodes the RFC 8742 sequence, not length-prefixed frames.
    let mut remaining = bytes;
    let mut messages = vec![];
    while !remaining.is_empty() {
        let (size, message) = (1..=remaining.len())
            .find_map(|size| {
                flotilla_cbor::from_slice::<Message>(&remaining[..size], &Default::default()).ok().map(|message| (size, message))
            })
            .expect("complete CBOR item");
        messages.push(message);
        remaining = &remaining[size..];
    }
    messages
}
pub(super) async fn error_body(response: axum::response::Response) -> serde_json::Value {
    let cbor = response.headers().get("content-type").is_some_and(|value| value == "application/cbor");
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    if cbor {
        flotilla_cbor::from_slice(&bytes, &Default::default()).unwrap()
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}
/// A `where` condition as a query value, every byte but a letter or digit percent-encoded.
pub(super) fn condition(text: &str) -> String {
    text.bytes().map(|byte| if byte.is_ascii_alphanumeric() { char::from(byte).to_string() } else { format!("%{byte:02X}") }).collect()
}
pub(super) async fn messages(router: &Router, path: &str, cbor: bool) -> Vec<Message> {
    let response = call(router, path, cbor).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    decode(&to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap(), cbor)
}

// ADR 0067: listing, typed descriptions, projection, sorting, count, portable keyset
// pages and resync have identical decoded meaning in JSON Lines and CBOR sequences.
#[tokio::test(start_paused = true)]
async fn table_carriers_share_paging_filter_count_and_resync_contract() {
    let (reads, store) = engine_reads();
    for (name, label) in [("a", "yes"), ("z", "no"), ("b", "yes")] {
        seed(&reads, name, label).await;
    }
    let router = router(reads, &store);
    let listed = call(&router, "/tables", false).await;
    let listed: serde_json::Value = serde_json::from_slice(&to_bytes(listed.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert!(listed["kinds"].as_array().unwrap().iter().any(|kind| kind["root"] == "projects"));
    let description = call(&router, "/tables/projects", false).await;
    let description: serde_json::Value = serde_json::from_slice(&to_bytes(description.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(description["primaryKey"], json!(["metadata.name"]));
    let path =
        format!("/tables/projects/rows?namespace=test&where={}&limit=1&sort=-metadata.name&columns=spec&count=exact", captioned("yes"));
    let path = path.as_str();
    let json = messages(&router, path, false).await;
    let cbor = messages(&router, path, true).await;
    assert_eq!(json, cbor);
    assert!(json.iter().any(|message| matches!(message, Message::Count { count: 2, estimate: false, .. })));
    let cursor = json
        .iter()
        .find_map(|message| {
            if let Message::Rows { rows, cursor, partial, .. } = message {
                assert!(*partial);
                assert_eq!(rows[0]["metadata.name"], "b");
                // The key, the projected `spec`, and the subject's address, always projected.
                assert_eq!(rows[0].len(), 3);
                cursor.clone()
            } else {
                None
            }
        })
        .unwrap();
    for cbor in [false, true] {
        let next = messages(&router, &format!("{path}&cursor={cursor}"), cbor).await;
        assert!(next.iter().any(|message| matches!(message,Message::Rows{rows,cursor:None,..} if rows[0]["metadata.name"]=="a")));
        let reset = messages(&router, &format!("{path}&cursor=broken"), cbor).await;
        assert!(matches!(reset[0], Message::Resync { .. }));
        let contradiction = messages(&router, &format!("{path}&where={}", captioned("no")), cbor).await;
        assert!(contradiction.iter().any(|message| matches!(message, Message::Count { count: 0, .. })));
        let offset = messages(&router, "/tables/projects/rows?namespace=test&offset=2&count=estimate", cbor).await;
        assert!(offset.iter().any(|message| matches!(message,Message::Rows{rows,partial:true,..} if rows[0]["metadata.name"]=="z")));
        let empty = messages(&router, "/tables/projects/rows?namespace=empty", cbor).await;
        assert!(empty.iter().any(|message| matches!(message,Message::Rows{rows,partial:false,..} if rows.is_empty())));
    }
    // #4108: the former spelling is refused.
    let refused = call(&router, "/tables/projects/rows?namespace=test&where=.metadata.name%20%21%3D%20a", false).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused: serde_json::Value = serde_json::from_slice(&to_bytes(refused.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(refused["code"], "invalid_filter");
    // What the store does not index is evaluated over the rows it returns, before paging.
    let path = format!("/tables/projects/rows?namespace=test&where={}&count=exact", condition(r#"metadata.name != "a""#));
    let others = messages(&router, &path, false).await;
    assert!(others.iter().any(|message| matches!(message, Message::Count { count: 2, .. })));
    assert!(others
        .iter()
        .any(|message| matches!(message, Message::Rows { rows, .. } if rows.iter().all(|row| row["metadata.name"] != "a"))));
}

// #4108: a resource kind evaluates what its store does not index over every row it reads, before
// paging, so a selective in-memory filter still fills each page and its cursor walks the rest. A
// null cell is absent: `!=` does not keep it (the condition is unknown), and `!has` selects it.
#[tokio::test(start_paused = true)]
async fn in_memory_filters_page_fully_and_read_null_cells_as_absent() {
    let (reads, store) = engine_reads();
    for name in ["a", "b", "c", "d", "e"] {
        seed(&reads, name, "yes").await;
    }
    let router = router(reads, &store);
    let names = |messages: &[Message]| -> Vec<serde_json::Value> {
        messages
            .iter()
            .flat_map(|message| if let Message::Rows { rows, .. } = message { rows.clone() } else { vec![] })
            .map(|row| row["metadata.name"].clone())
            .collect()
    };
    let selective = condition(r#"metadata.name in ["b", "d", "e"]"#);
    let mut seen = Vec::new();
    let mut path = format!("/tables/projects/rows?namespace=test&where={selective}&limit=2");
    loop {
        let page = messages(&router, &path, false).await;
        let rows = names(&page);
        let cursor = page.iter().find_map(|message| if let Message::Rows { cursor, .. } = message { cursor.clone() } else { None });
        if cursor.is_some() {
            assert_eq!(rows.len(), 2, "a page with more to come is full");
        }
        seen.extend(rows);
        match cursor {
            Some(cursor) => path = format!("/tables/projects/rows?namespace=test&where={selective}&limit=2&cursor={cursor}"),
            None => break,
        }
    }
    assert_eq!(seen, [json!("b"), json!("d"), json!("e")]);
    let unequal =
        messages(&router, &format!("/tables/projects/rows?namespace=test&where={}", condition(r#"status.phase != "Running""#)), false)
            .await;
    assert!(names(&unequal).is_empty(), "a null phase is unknown under !=");
    let missing =
        messages(&router, &format!("/tables/projects/rows?namespace=test&where={}", condition("!has(status.phase)")), false).await;
    assert_eq!(names(&missing).len(), 5);
}

// Table reads inherit the user-caller gate of the resource routes, for all but a resolved crew.
#[tokio::test(start_paused = true)]
async fn tables_do_not_bypass_resource_caller_access() {
    let (reads, store) = engine_reads();
    seed(&reads, "private", "yes").await;
    let router = router(reads, &store);
    for path in ["/tables", "/tables/projects", "/tables/projects/rows?namespace=test", "/apis/flotilla.work/v1/namespaces/test/projects"] {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        assert_eq!(router.clone().oneshot(request).await.unwrap().status(), StatusCode::UNAUTHORIZED);
        let terminal = flotilla_protocol::AgentHookTerminalRef { namespace: "test".into(), session_name: "crew".into() };
        for caller in [
            CallerAuth::Environment { environment: flotilla_protocol::EnvironmentId::new("env-work"), peer: None },
            CallerAuth::Hook { terminal, generation: "1".into() },
        ] {
            let mut request = Request::builder().uri(path).body(Body::empty()).unwrap();
            request.extensions_mut().insert(caller);
            assert_eq!(router.clone().oneshot(request).await.unwrap().status(), StatusCode::FORBIDDEN);
        }
    }
}

// #4363, the owner-approved shape: `scope` bounds the view and `where` filters it. The count's
// `total` is the scope's rows, a `where` on `metadata.name` leaves `metadata.name`'s own values
// whole, and it narrows every other field's.
#[tokio::test(start_paused = true)]
async fn scope_totals_and_values_answer_a_filtered_view() {
    let (reads, store) = engine_reads();
    for (name, convoy) in [("one", "flotilla"), ("two", "flotilla"), ("three", "flotilla"), ("four", "other")] {
        seed(&reads, name, convoy).await;
    }
    let router = router(reads, &store);
    let path = format!(
        "/tables/projects/rows?namespace=test&scope={}&where={}&count=exact&values=metadata.name,spec.display_name",
        captioned("flotilla"),
        condition(r#"metadata.name in ["one", "four"]"#)
    );
    let json = messages(&router, &path, false).await;
    assert_eq!(json, messages(&router, &path, true).await);
    assert!(json.iter().any(|message| matches!(message, Message::Count { count: 1, total: 3, estimate: false, .. })), "{json:?}");
    let values = |field: &str| {
        json.iter()
            .find_map(|message| match message {
                Message::Values { field: named, values, more: false, .. } if named == field => {
                    Some(values.iter().map(|entry| (entry.value.clone(), entry.count)).collect::<Vec<_>>())
                }
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(values("metadata.name"), [(json!("one"), 1), (json!("three"), 1), (json!("two"), 1)]);
    assert_eq!(values("spec.display_name"), [(json!("flotilla"), 1)]);
    // The summary precedes the rows.
    let position = |kind: fn(&Message) -> bool| json.iter().position(kind).unwrap();
    assert!(position(|message| matches!(message, Message::Values { .. })) < position(|message| matches!(message, Message::Rows { .. })));
}

// The snapshot boundary hands off without a listener; creates and deletes after synced
// emit the same natural keys and sequence numbers on both carriers.
#[tokio::test(start_paused = true)]
async fn table_watch_delivers_live_changes_on_both_carriers() {
    for cbor in [false, true] {
        let (reads, store) = engine_reads();
        seed(&reads, "before", "yes").await;
        let router = router(reads.clone(), &store);
        let response = call(&router, "/tables/projects/rows?namespace=test&watch&count=exact", cbor).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        for _ in 0..4 {
            stream.next().await.unwrap().unwrap();
        }
        seed(&reads, "after", "yes").await;
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(&decode(&bytes,cbor)[0],Message::Upsert{key,..} if key==&vec![json!("after")]));
        let bytes = stream.next().await.unwrap().unwrap();
        assert!(matches!(decode(&bytes, cbor)[0], Message::Count { count: 2, .. }));
        reads.keyed::<Project>().delete("test", "after").await.unwrap();
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(&decode(&bytes,cbor)[0],Message::Delete{key,..} if key==&vec![json!("after")]));
    }
}

// The convoys table as the daemon serves it: a launch admitted after synced arrives as an upsert
// on both carriers. A Convoy cannot be deleted on the engine, so there is no removal step.
#[tokio::test(start_paused = true)]
async fn convoys_table_watch_delivers_a_launch_on_both_carriers() {
    for cbor in [false, true] {
        let (_dir, daemon) = empty_daemon().await;
        let launch = |name: &str| {
            let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
            admit_convoy(
                &daemon,
                flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder")),
            )
        };
        launch("before").await;
        let router = served(&daemon);
        let response = call(&router, "/tables/convoys/rows?namespace=flotilla&watch&count=exact", cbor).await;
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        for _ in 0..4 {
            stream.next().await.unwrap().unwrap();
        }
        let after = launch("after").await;
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(&decode(&bytes,cbor)[0],Message::Upsert{key,..} if key==&vec![json!(after)]));
        let bytes = stream.next().await.unwrap().unwrap();
        assert!(matches!(decode(&bytes, cbor)[0], Message::Count { count: 2, .. }));
    }
}

// ADR 0067 ordering: null sorts first ascending, and supplementary characters compare
// by Unicode code point rather than UTF-16 code units. One boundary example suffices.
#[test]
fn ordering_obeys_null_and_codepoint_contract() {
    table_api::test_ordering();
}

#[derive(flotilla_schema::Stored)]
#[store(kind = "TableSample", code = "ts")]
struct TableSample {
    #[store(intern = "tt")]
    text: String,
    number: i64,
    bytes: Vec<u8>,
    reference: Option<flotilla_schema::Ref<TableSample>>,
    #[store(child)]
    tags: Vec<String>,
}

// ADR 0067: a derived source uses its existing descriptor, resolves interned text,
// exposes every child/log table, and applies predicates inside the real SQLite store.
#[tokio::test(start_paused = true)]
async fn derived_table_router_uses_native_values_and_sql_predicates() {
    let directory = tempfile::tempdir().unwrap();
    let mut registry = flotilla_schema::KindRegistry::new();
    registry.register::<TableSample>().unwrap();
    let remote = flotilla_engine_store::stream::Service::open(&directory.path().join("remote.db"), "remote", registry.clone()).unwrap();
    remote
        .with_store(|store| {
            let mut write = store.write()?;
            write.insert(
                "one",
                &TableSample { text: "remote target".into(), number: 99, bytes: vec![], reference: None, tags: vec![] },
                &flotilla_schema::NewChange::new("test", flotilla_schema::Timestamp(1)),
            )?;
            write.commit()
        })
        .unwrap();
    let service = Arc::new(flotilla_engine_store::stream::Service::open(&directory.path().join("table.db"), "home", registry).unwrap());
    // The remote record reaches this home as replication delivers it.
    let mut frames = Vec::new();
    remote
        .serve(None, flotilla_schema::Timestamp(2), |frame| {
            frames.push(frame.to_vec());
            Ok(())
        })
        .unwrap();
    service
        .with_store(|store| {
            flotilla_engine_store::stream::Follower::new(store).receive("remote", |sink| frames.iter().try_for_each(|frame| sink(frame)))
        })
        .unwrap();
    flotilla_engine_store::views::Views::of(&service.store()).and_then(|views| views.bring_up("remote")).unwrap();
    service
        .with_store(|store| {
            let mut write = store.write()?;
            for (name, text, number) in [("one", "match", 1), ("two", "other", 2)] {
                write.insert(
                    name,
                    &TableSample {
                        text: text.into(),
                        number,
                        bytes: vec![0, 255, 1],
                        reference: Some(flotilla_schema::Ref::new("one", "remote")),
                        tags: vec!["tag".into()],
                    },
                    &flotilla_schema::NewChange::new("test", flotilla_schema::Timestamp(1)),
                )?;
            }
            write.commit()
        })
        .unwrap();
    service
        .with_store(|store| {
            let bounded = store.log_read("table_sample.log", LogOrder::Oldest, None, None, 1)?;
            assert_eq!(bounded.rows.len(), 1, "SQL must apply the log limit before materializing rows");
            let fields = bounded.descriptor.filterable();
            let check =
                |text: &str| rigging_condition::Checked::new(rigging_condition::Condition::parse_strict(text).unwrap(), fields.schema());
            for text in [r#"sequence == "abc""#, "cause == 3", r#"at == "not-a-time""#, r#"cause == "Nope""#] {
                assert!(check(text).is_err(), "{text}");
            }
            let null_edge = check("!has(edge)").unwrap();
            assert_eq!(store.log_read("table_sample.log", LogOrder::Oldest, None, Some(&null_edge), 1)?.rows.len(), 1);
            assert!(store.log_read("table_sample.log", LogOrder::Oldest, None, None, 0).is_err());
            assert!(store.log_read("table_sample.log", LogOrder::Oldest, None, None, 10_001).is_err());
            Ok(())
        })
        .unwrap();
    let router = HttpRouter::builder()
        .reads(ResourceReads::new())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();
    let path = format!("/tables/table_sample/rows?where={}&count=exact", condition(r#"text == "match""#));
    let json = messages(&router, &path, false).await;
    assert_eq!(json, messages(&router, &path, true).await);
    assert!(json.iter().any(|message|matches!(message,Message::Rows{rows,..} if rows.len()==1&&rows[0]["text"]=="match"&&rows[0]["resource.name"]=="one"&&rows[0]["number"]==1&&rows[0]["bytes"]=="AP8B"&&rows[0]["reference.home"]=="remote"&&rows[0]["reference"]=="one")));
    let projected = messages(&router, "/tables/table_sample/rows?columns=reference", true).await;
    assert!(projected
        .iter()
        .any(|message| matches!(message,Message::Rows{rows,..}if rows[0]["reference.home"]=="remote"&&rows[0]["reference"]=="one")));
    let target = messages(
        &router,
        &format!("/tables/table_sample/rows?where={}", condition(r#"resource.home == "remote" && resource.name == "one""#)),
        false,
    )
    .await;
    assert!(target.iter().any(|message|matches!(message,Message::Rows{rows,..}if rows.len()==1&&rows[0]["text"]=="remote target"&&rows[0]["resource.home"]=="remote")));
    let ranged = messages(
        &router,
        &format!("/tables/table_sample/rows?where={}&where={}", condition("number >= 1 && number <= 2"), condition("number != 1")),
        false,
    )
    .await;
    assert!(ranged.iter().any(|message| matches!(message,Message::Rows{rows,..}if rows.len()==1&&rows[0]["number"]==2)));
    let log_range = messages(&router, &format!("/tables/table_sample.log/rows?where={}", condition("sequence > 0")), true).await;
    assert!(log_range.iter().any(|message| matches!(message,Message::Rows{rows,..}if !rows.is_empty())));
    let schema = call(&router, "/tables/table_sample", false).await;
    let schema: serde_json::Value = serde_json::from_slice(&to_bytes(schema.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert!(schema["foreignKeys"].as_array().unwrap().iter().any(|fk| fk["fields"] == json!(["reference.home", "reference"])
        && fk["reference"]["fields"] == json!(["resource.home", "resource.name"])
        && fk["reference"]["resource"] == "table_sample"));
    for cbor in [false, true] {
        let child = messages(&router, "/tables/table_sample_tags/rows", cbor).await;
        assert!(child.iter().any(|message| matches!(message,Message::Rows{rows,..} if rows.len()==2&&rows[0]["value"]=="tag")));
        let log = messages(&router, "/tables/table_sample.log/rows?limit=1", cbor).await;
        assert!(log.iter().any(|message| matches!(message, Message::Rows { rows, partial: true, cursor: Some(_), .. } if rows.len() == 1)));
        assert!(log.iter().any(|message| matches!(message,Message::Rows{rows,..} if rows[0]["cause"]=="Create")));
        // Counting a log would read all of it: a client that asks for counts is sent the page without.
        let counted = messages(&router, "/tables/table_sample.log/rows?limit=1&count=exact&values=cause", cbor).await;
        assert_eq!(counted, log);
        let lost = messages(&router, "/tables/table_sample.log/rows?limit=1&cursor=anything", cbor).await;
        assert!(matches!(&lost[0], Message::Resync { .. }) && lost[1..] == log[..], "{lost:?}");
    }
    for cbor in [false, true] {
        let labels = condition(r#"metadata.labels["group"] == "match""#);
        for (path, code) in [
            (format!("/tables/table_sample/rows?where={labels}"), "unknown_column"),
            (format!("/tables/table_sample_tags/rows?where={labels}"), "unknown_column"),
            (format!("/tables/table_sample/rows?where={}", condition(r#"bytes == "AP8B""#)), "unsupported_filter"),
            (format!("/tables/table_sample/rows?where={}", condition(r#"text.under("project:flotilla")"#)), "type_mismatch"),
        ]
        .into_iter()
        .chain(
            [
                ("/tables/table_sample/rows?sort=bytes", "unsupported_sort"),
                ("/tables/table_sample.log/rows?offset=1", "unsupported_log_paging"),
                ("/tables/table_sample.log/rows?sort=-sequence", "unsupported_log_paging"),
            ]
            .map(|(path, code)| (path.to_owned(), code)),
        ) {
            let path = path.as_str();
            let response = call(&router, path, cbor).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{path}");
            let body = error_body(response).await;
            assert_eq!(body["code"], code, "{path}");
        }
    }
    let empty = messages(
        &router,
        &format!(
            "/tables/table_sample/rows?where={}&where={}&count=exact",
            condition(r#"text == "match""#),
            condition(r#"text == "other""#)
        ),
        false,
    )
    .await;
    assert!(empty.iter().any(|message| matches!(message, Message::Count { count: 0, .. })));
    let markdown = call(&router, "/tables/table_sample?format=markdown", false).await;
    assert_eq!(markdown.status(), StatusCode::OK);
    assert!(String::from_utf8(to_bytes(markdown.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap().contains("table_sample"));
}

// ADR 0067 renderings come from MachineDef and committed log entries, and primitive
// rows describe and return the same natural values on both HTTP carriers.
#[tokio::test(start_paused = true)]
async fn primitive_diagrams_describe_declared_and_observed_transitions() {
    use flotilla_state_machines::{
        machines::agent_session::{AgentSession, End, EndReason, MemoryAgentSessionWorld},
        Home,
    };
    let directory = tempfile::tempdir().unwrap();
    let service = Arc::new(
        flotilla_engine_store::stream::Service::open(
            &directory.path().join("primitives.db"),
            "home",
            crate::runtime::decided_registry().unwrap(),
        )
        .unwrap(),
    );
    let sessions =
        Home::<AgentSession, flotilla_engine_store::StoreLog>::with_log("home", flotilla_engine_store::StoreLog::new(service.store()))
            .unwrap();
    let mut world = MemoryAgentSessionWorld::default();
    let observed = flotilla_state_machines::Ref::new("end");
    world.ends.put(&observed, EndReason::Completed);
    sessions.create("session", agent_session_request().into(), &world, flotilla_schema::Timestamp(1)).unwrap();
    sessions.apply("session", End { reason: EndReason::Completed, observed }, &world, flotilla_schema::Timestamp(2)).unwrap();
    let router = HttpRouter::builder()
        .reads(ResourceReads::new())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();
    for format in ["mermaid", "observed"] {
        let response = call(&router, &format!("/tables/agent_session?format={format}&name=session&namespace=default"), false).await;
        assert_eq!(response.status(), StatusCode::OK);
        let text = String::from_utf8(to_bytes(response.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap();
        assert!(text.contains("Live --> Ended"), "{text}");
        if format == "observed" {
            assert!(text.contains(": 1"));
        }
    }
    for cbor in [false, true] {
        let response = call(&router, "/tables/agent_session/rows?watch", cbor).await;
        let mut stream = response.into_body().into_data_stream();
        for _ in 0..3 {
            stream.next().await.unwrap().unwrap();
        }
        let name = if cbor { "new-cbor" } else { "new-json" };
        sessions.create(name, agent_session_request().into(), &world, flotilla_schema::Timestamp(3)).unwrap();
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(&decode(&event,cbor)[0],Message::Upsert{row,..} if row["resource.name"]==name));
    }
    let json = messages(&router, "/tables/agent_session/rows", false).await;
    assert_eq!(json, messages(&router, "/tables/agent_session/rows", true).await);
    assert!(json
        .iter()
        .any(|message| matches!(message,Message::Rows{rows,..}if rows.len()==3&&rows.iter().any(|row|row["resource.name"]=="session"))));
}

pub(super) async fn json(router: &Router, path: &str) -> serde_json::Value {
    let response = call(router, path, false).await;
    assert_eq!(response.status(), StatusCode::OK, "{path}");
    serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap()
}

// #4214: every table the daemon serves types its address columns `address` and declares each
// enum column's value set as `constraints.enum`, the column's readable names in code order; a
// rows read of each table carries only names from that set, and `where` compares names. Message's
// conditions share the address domain but are no addresses.
#[tokio::test(start_paused = true)]
async fn served_tables_type_addresses_and_carry_enum_names() {
    use flotilla_schema::{ColumnType, ADDRESS_DOMAIN};
    use flotilla_state_machines::{
        machines::agent_session::{AgentSession, End, EndReason, MemoryAgentSessionWorld},
        Home,
    };
    let directory = tempfile::tempdir().unwrap();
    let registry = crate::runtime::decided_registry().unwrap();
    let service =
        Arc::new(flotilla_engine_store::stream::Service::open(&directory.path().join("served.db"), "home", registry.clone()).unwrap());
    let sessions =
        Home::<AgentSession, flotilla_engine_store::StoreLog>::with_log("home", flotilla_engine_store::StoreLog::new(service.store()))
            .unwrap();
    let mut world = MemoryAgentSessionWorld::default();
    let observed = flotilla_state_machines::Ref::new("end");
    world.ends.put(&observed, EndReason::Completed);
    sessions.create("ended", agent_session_request().into(), &world, flotilla_schema::Timestamp(1)).unwrap();
    sessions.apply("ended", End { reason: EndReason::Completed, observed }, &world, flotilla_schema::Timestamp(2)).unwrap();
    sessions.create("live", agent_session_request().into(), &world, flotilla_schema::Timestamp(3)).unwrap();
    // A daemon composed over the store, serving every resource table from its engine.
    let (_daemon_dir, daemon) = daemon_with_decided_store("home", Arc::clone(&service)).await;
    engine(&daemon);
    let router = HttpRouter::builder()
        .reads(daemon.resource_reads())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();
    let listed = json(&router, "/tables").await;
    let tables: Vec<String> = listed["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|kind| kind["tables"].as_array().unwrap().iter().map(|table| table.as_str().unwrap().to_owned()))
        .collect();
    let mut addresses = Vec::new();
    for table in &tables {
        let stored = registry.iter().find_map(|set| {
            set.tables
                .iter()
                .find(|stored| stored.name == *table)
                .cloned()
                .or_else(|| (set.log_projection().name == *table).then(|| set.log_projection()))
        });
        let schema = json(&router, &format!("/tables/{table}")).await;
        let mut enums = BTreeMap::new();
        for field in schema["fields"].as_array().unwrap() {
            let name = field["name"].as_str().unwrap();
            let column = stored.as_ref().and_then(|stored| stored.key.iter().chain(&stored.columns).find(|column| column.name == name));
            // #4108: every scalar column is filterable; none is dropped for a path it cannot spell.
            // A resource kind's labels are the one object filtered, as a map.
            let filterable = (field["type"].as_str().is_some_and(|ty| !["object", "array"].contains(&ty)) && field["format"] != "binary")
                || name == "metadata.labels";
            assert_eq!(
                field["whereOperators"].as_array().is_some_and(|ops| !ops.is_empty()),
                filterable,
                "{table}.{name} whereOperators: {field}"
            );
            if field["type"] == "address" {
                // A stored address is interned; a subject row's address is derived (#4199).
                if stored.is_some() && schema["subject"]["field"] != name {
                    assert_eq!(column.map(|column| &column.ty), Some(&ColumnType::Interned(ADDRESS_DOMAIN)), "{table}.{name}");
                }
                addresses.push(format!("{table}.{name}"));
            }
            match column.map(|column| (&column.ty, &column.categories)) {
                Some((ColumnType::Code(_), categories)) => {
                    let names: Vec<_> = categories.iter().map(|(_, name)| json!(name)).collect();
                    assert_eq!(field["constraints"]["enum"], json!(names), "{table}.{name}");
                    enums.insert(name.to_owned(), names);
                }
                // A derived table has no stored columns; its declared value set is what its rows must use.
                _ if stored.is_none() => {
                    if let Some(names) = field["constraints"]["enum"].as_array() {
                        enums.insert(name.to_owned(), names.clone());
                    }
                }
                _ => assert!(field["constraints"].get("enum").is_none(), "{table}.{name} is no enum"),
            }
        }
        for message in messages(&router, &format!("/tables/{table}/rows"), false).await {
            let Message::Rows { rows, .. } = message else { continue };
            for row in rows {
                for (name, names) in &enums {
                    assert!(row[name].is_null() || names.contains(&row[name]), "{table}.{name}: {} is not one of {names:?}", row[name]);
                }
            }
        }
    }
    for column in ["inbox", "sender", "reason_by", "reason_authority"] {
        assert!(addresses.contains(&format!("message.{column}")), "message.{column} in {addresses:?}");
    }
    assert!(!addresses.iter().any(|address| address.ends_with("_condition")), "{addresses:?}");
    let rows = |messages: Vec<Message>| -> Vec<flotilla_protocol::table::Row> {
        messages.into_iter().flat_map(|message| if let Message::Rows { rows, .. } = message { rows } else { vec![] }).collect()
    };
    let ended = rows(messages(&router, &format!("/tables/agent_session/rows?where={}", condition(r#"state == "Ended""#)), false).await);
    assert_eq!(
        ended.iter().map(|row| (row["resource.name"].clone(), row["state"].clone(), row["reason"].clone())).collect::<Vec<_>>(),
        [(json!("ended"), json!("Ended"), json!("Completed"))]
    );
    let response = call(&router, &format!("/tables/agent_session/rows?where={}", condition(r#"state == "en""#)), false).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(error_body(response).await["code"], "type_mismatch", "a stored code is no wire value");
    let log = rows(messages(&router, "/tables/agent_session.log/rows", false).await);
    let entries: Vec<_> =
        log.iter().map(|row| (row["cause"].clone(), row["edge"].clone(), row["from"].clone(), row["to"].clone())).collect();
    assert!(entries.contains(&(json!("Create"), json!(null), json!(null), json!(null))), "{entries:?}");
    assert!(entries.contains(&(json!("Edge"), json!("End"), json!("Live"), json!("Ended"))), "{entries:?}");
}

// A quiet watch proves liveness without requiring any resource mutation.
#[tokio::test(start_paused = true)]
async fn quiet_table_watch_sends_progress() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    let response = call(&router, "/tables/projects/rows?namespace=test&watch", false).await;
    let mut stream = response.into_body().into_data_stream();
    let mut synced = None;
    for _ in 0..3 {
        if let Message::Synced { sequence, .. } = decode(&stream.next().await.unwrap().unwrap(), false)[0] {
            synced = Some(sequence);
        }
    }
    let heartbeat = stream.next().await.unwrap().unwrap();
    // The table's position in the store's log, unmoved by a quiet store.
    assert!(matches!(decode(&heartbeat, false)[0], Message::Progress { sequence, .. } if Some(sequence) == synced));
}

// Unknown columns, incompatible types, unsupported pushdown, invalid paging and
// unacceptable carriers are distinct public refusals, independent of stored rows.
#[tokio::test(start_paused = true)]
async fn table_request_errors_and_content_negotiation_are_explicit() {
    let (reads, store) = engine_reads();
    let router = router(reads, &store);
    for (query, code) in [
        (format!("where={}", condition(r#"unknown == "x""#)), "unknown_column"),
        (format!("where={}", condition(r#"spec == "x""#)), "unsupported_filter"),
        (format!("where={}", condition(r#"metadata.creationTimestamp == "x""#)), "type_mismatch"),
        (format!("where={}", condition(r#"status.phase < 3"#)), "type_mismatch"),
        (format!("where={}", condition("status.phase == Running")), "invalid_filter"),
        ("where=.status.phase%20%3D%3D%20x".into(), "invalid_filter"),
        ("limit=0".into(), "invalid_paging"),
        ("columns=absent".into(), "unknown_column"),
        // #4363: `scope` fails as `where` does, and `values` names only a filterable field.
        (format!("scope={}", condition("status.phase == Running")), "invalid_filter"),
        (format!("scope={}", condition(r#"unknown == "x""#)), "unknown_column"),
        (format!("scope={}", condition(r#"status.phase < 3"#)), "type_mismatch"),
        ("values=spec".into(), "unsupported_filter"),
        ("values=status.phase,absent".into(), "unknown_column"),
    ] {
        let response = call(&router, &format!("/tables/projects/rows?{query}"), false).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = error_body(response).await;
        assert_eq!(body["code"], code, "{query}");
    }
    let response = call(&router, "/tables/projects?format=markdown", false).await;
    assert_eq!(response.headers()["vary"], "Accept");
    let markdown = String::from_utf8(to_bytes(response.into_body(), 1024 * 1024).await.unwrap().to_vec()).unwrap();
    assert!(markdown.contains("`metadata.name`"));
    assert!(!markdown.contains("`id`"));
    let mut request = Request::builder()
        .uri("/tables/projects/rows")
        .header("accept", "application/cbor-seq;q=0, application/x-ndjson;q=0.5")
        .body(Body::empty())
        .unwrap();
    request.extensions_mut().insert(CallerAuth::Bearer);
    assert_eq!(router.clone().oneshot(request).await.unwrap().headers()["content-type"], "application/x-ndjson");
    for (accept, status, media) in [
        ("Application/CBOR-SEQ; q = 0.5, application/json; q=0", StatusCode::OK, "application/cbor-seq"),
        ("application/x-ndjson;q=0, application/json;q=1", StatusCode::OK, "application/json"),
        ("application/json;q=no", StatusCode::NOT_ACCEPTABLE, "application/json"),
        ("Application/CBOR-SEQ; q = no", StatusCode::NOT_ACCEPTABLE, "application/cbor"),
    ] {
        let mut request = Request::builder().uri("/tables/projects/rows").header("accept", accept).body(Body::empty()).unwrap();
        request.extensions_mut().insert(CallerAuth::Bearer);
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["content-type"], media);
        assert_eq!(response.headers()["cache-control"], "no-store");
        // Streamed rows and refusals alike vary by Accept.
        assert_eq!(response.headers()["vary"], "Accept");
    }
    let response = call(&router, "/tables/projects/rows?format=arrow", false).await;
    assert_eq!(response.status(), StatusCode::NOT_ACCEPTABLE);
}

// Concurrent commits may overtake consumption. The live stream reconciles one
// pushed-down snapshot, so stale queued events cannot reintroduce a departed row.
#[tokio::test(start_paused = true)]
async fn table_watch_interleaving_preserves_filter_membership() {
    for cbor in [false, true] {
        let (reads, store) = engine_reads();
        seed(&reads, "before", "yes").await;
        let router = router(reads.clone(), &store);
        let response =
            call(&router, &format!("/tables/projects/rows?namespace=test&watch&count=exact&where={}", captioned("yes")), cbor).await;
        let mut stream = response.into_body().into_data_stream();
        for _ in 0..4 {
            stream.next().await.unwrap().unwrap();
        }
        recaption(&reads, "before", "no").await;
        seed(&reads, "transient", "yes").await;
        reads.keyed::<Project>().delete("test", "transient").await.unwrap();
        let event = stream.next().await.unwrap().unwrap();
        assert!(matches!(&decode(&event,cbor)[0],Message::Delete{key,..}if key==&vec![json!("before")]));
        let event = stream.next().await.unwrap().unwrap();
        assert!(matches!(decode(&event, cbor)[0], Message::Count { count: 0, .. }));
        let event = stream.next().await.unwrap().unwrap();
        assert!(matches!(decode(&event, cbor)[0], Message::Progress { .. }));
    }
}

// Resource versions stay opaque strings: numeric-looking tokens must not advertise
// lexicographic sorting as though it were version ordering (review finding 1).
#[tokio::test(start_paused = true)]
async fn resource_version_sort_is_explicitly_unsupported() {
    let (reads, store) = engine_reads();
    for number in 0..12 {
        seed(&reads, &format!("row-{number}"), "yes").await;
    }
    let router = router(reads, &store);
    let response = call(&router, "/tables/projects/rows?namespace=test&sort=metadata.resourceVersion", false).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = error_body(response).await;
    assert_eq!(body["code"], "unsupported_sort");
    let response = call(&router, "/tables/projects", false).await;
    let schema: serde_json::Value = serde_json::from_slice(&to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    assert_eq!(
        schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == "metadata.resourceVersion").unwrap()["sortable"],
        false
    );
}

// Paging bounds only the initial page. A table watch follows the entire filtered set;
// positioned windows belong to ADR 0067 view subscriptions (review finding 5).
#[tokio::test(start_paused = true)]
async fn table_watch_tracks_rows_outside_its_initial_page() {
    for cbor in [false, true] {
        let (reads, store) = engine_reads();
        seed(&reads, "a", "yes").await;
        seed(&reads, "z", "yes").await;
        let router = router(reads.clone(), &store);
        let response = call(&router, "/tables/projects/rows?namespace=test&limit=1&watch", cbor).await;
        let mut stream = response.into_body().into_data_stream();
        stream.next().await.unwrap().unwrap();
        let page = stream.next().await.unwrap().unwrap();
        assert!(matches!(&decode(&page,cbor)[0],Message::Rows{rows,partial:true,..}if rows.len()==1&&rows[0]["metadata.name"]=="a"));
        stream.next().await.unwrap().unwrap();
        recaption(&reads, "z", "changed").await;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), stream.next()).await.unwrap().unwrap().unwrap();
        assert!(matches!(&decode(&event,cbor)[0],Message::Upsert{row,..}if row["metadata.name"]=="z"));
    }
}

const TABLES_DOC: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/tables.md"));

fn documented(list: &str) -> Vec<&'static str> {
    let opening = format!("```list {list}\n");
    let body = TABLES_DOC.split_once(&opening).unwrap_or_else(|| panic!("docs/tables.md has no `list {list}` block")).1;
    body.split_once("```").expect("list block is closed").0.lines().collect()
}

fn sorted(mut names: Vec<&str>) -> Vec<&str> {
    names.sort();
    names
}

#[test]
fn tables_doc_lists_the_message_kinds_of_the_code() {
    fn kind(message: &Message) -> &'static str {
        match message {
            Message::Table { .. } => "table",
            Message::Rows { .. } => "rows",
            Message::Synced { .. } => "synced",
            Message::Upsert { .. } => "upsert",
            Message::Delete { .. } => "delete",
            Message::Progress { .. } => "progress",
            Message::Resync { .. } => "resync",
            Message::Count { .. } => "count",
            Message::Values { .. } => "values",
        }
    }
    let samples = [
        Message::Table { table: String::new(), schema: json!({}), incarnation: String::new(), sequence: 0 },
        Message::Rows { rows: vec![], sequence: 0, partial: false, cursor: None },
        Message::Synced { sequence: 0, position: None },
        Message::Upsert { key: vec![], row: Default::default(), sequence: 0 },
        Message::Delete { key: vec![], sequence: 0 },
        Message::Progress { sequence: 0, position: None },
        Message::Resync { reason: String::new() },
        Message::Count { count: 0, total: 0, estimate: false, sequence: 0 },
        Message::Values { field: String::new(), values: vec![], more: false, sequence: 0, whole: false },
    ];
    for sample in &samples {
        assert_eq!(serde_json::to_value(sample).unwrap()["type"], kind(sample));
    }
    assert_eq!(sorted(samples.iter().map(kind).collect()), sorted(documented("messages")));
}

// #3249: the WebSocket section lists every message type the surface channel reads and writes.
#[test]
fn tables_doc_lists_the_surface_messages_of_the_code() {
    let commands = [
        super::commands::CommandProgress::CommandStep {
            step: flotilla_protocol::DaemonEvent::HostRemoved { environment_id: flotilla_protocol::EnvironmentId::new("e"), seq: 0 },
        },
        super::commands::CommandProgress::CommandOutcome { state: "", outcome: None, progress_truncated: false, observation_error: None },
    ];
    let commands: Vec<String> =
        commands.iter().map(|sample| serde_json::to_value(sample).unwrap()["type"].as_str().unwrap().to_owned()).collect();
    assert!(commands.iter().all(|name| super::surface::SERVER_TYPES.contains(&name.as_str())));
    let code = super::surface::CLIENT_TYPES.iter().chain(super::surface::SERVER_TYPES).copied().collect();
    assert_eq!(sorted(code), sorted(documented("surface-messages")));
}

#[test]
fn tables_doc_lists_the_column_types_of_the_code() {
    use flotilla_schema::ColumnType;
    fn name(ty: &ColumnType) -> &'static str {
        match ty {
            ColumnType::Integer => "integer",
            ColumnType::Number => "number",
            ColumnType::Bool => "bool",
            ColumnType::Text => "text",
            ColumnType::Blob => "blob",
            ColumnType::Timestamp => "timestamp",
            ColumnType::Code(_) => "code",
            ColumnType::Interned(_) => "interned",
            ColumnType::Ref => "ref",
            ColumnType::Frozen => "frozen",
            ColumnType::Cbor => "cbor",
        }
    }
    let all = [
        ColumnType::Integer,
        ColumnType::Number,
        ColumnType::Bool,
        ColumnType::Text,
        ColumnType::Blob,
        ColumnType::Timestamp,
        ColumnType::Code(vec![]),
        ColumnType::Interned(flotilla_schema::HOME_DOMAIN),
        ColumnType::Ref,
        ColumnType::Frozen,
        ColumnType::Cbor,
    ];
    assert_eq!(sorted(all.iter().map(name).collect()), sorted(documented("column-types")));
}

// #4214: the field types and constraints the description renders, over every column type and an
// address column, are the ones `docs/tables.md` lists.
#[test]
fn tables_doc_lists_the_field_types_and_constraints_of_the_code() {
    use flotilla_schema::{ColumnType, Layout};
    let mut layout = Layout::description("sample");
    for (index, ty) in [
        ColumnType::Integer,
        ColumnType::Number,
        ColumnType::Bool,
        ColumnType::Text,
        ColumnType::Blob,
        ColumnType::Timestamp,
        ColumnType::Code(vec!["a".into()]),
        ColumnType::Interned(flotilla_schema::HOME_DOMAIN),
        ColumnType::Ref,
        ColumnType::Frozen,
        ColumnType::Cbor,
        ColumnType::Interned(flotilla_schema::ADDRESS_DOMAIN),
    ]
    .into_iter()
    .enumerate()
    {
        let address = ty == ColumnType::Interned(flotilla_schema::ADDRESS_DOMAIN);
        layout.column(&format!("c{index}"), ty, false);
        if address {
            layout.address();
        }
    }
    let schema = layout.finish().tables.remove(0).frictionless();
    let fields = schema["fields"].as_array().unwrap();
    let types: BTreeSet<&str> = fields.iter().map(|field| field["type"].as_str().unwrap()).collect();
    let constraints: BTreeSet<&str> =
        fields.iter().flat_map(|field| field["constraints"].as_object().unwrap().keys().map(String::as_str)).collect();
    assert_eq!(types, documented("field-types").into_iter().collect());
    assert_eq!(constraints, documented("constraints").into_iter().collect());
}

#[test]
fn tables_doc_lists_the_routes_of_the_code() {
    let source = include_str!("mod.rs");
    let routes: Vec<&str> = source
        .lines()
        .filter_map(|line| line.trim().strip_prefix(".route(\"")?.split('"').next())
        .filter(|path| path.starts_with("/tables"))
        .collect();
    assert_eq!(routes.len(), source.matches("\"/tables").count());
    assert_eq!(sorted(routes), sorted(documented("routes")));
}

// #4108: `where` speaks the condition language. A message's `inbox` is an address column whose
// `whereOperators` admit `under`; `under` a convoy keeps the messages of the convoy's roles,
// not a sibling convoy whose name extends it (`fix-37740`) nor the same convoy in another project.
// A page's cursor binds the canonical text, so any spelling of the same condition continues it,
// while a cursor of the former `where` (version 1, which embedded comparisons) answers `resync`.
#[tokio::test(start_paused = true)]
async fn messages_filter_under_a_convoy_address() {
    use flotilla_engine_store::MessageLog;
    use flotilla_schema::{Address, Timestamp};
    use flotilla_state_machines::{
        machines::message::{MemoryMessageWorld, Message as Mail, MessageBody, MessageSpec, Relation},
        Home,
    };
    let directory = tempfile::tempdir().unwrap();
    let registry = crate::runtime::decided_registry().unwrap();
    let service = Arc::new(flotilla_engine_store::stream::Service::open(&directory.path().join("messages.db"), "home", registry).unwrap());
    let mail = Home::<Mail, MessageLog>::with_log("home", MessageLog::new(service.store())).unwrap();
    let world = MemoryMessageWorld::default();
    let inboxes = [
        "project:flotilla/convoy:fix-3774/role:coder",
        "project:flotilla/convoy:fix-3774/role:reviewer",
        "project:flotilla/convoy:fix-37740/role:coder",
        "project:flotilla2/convoy:fix-3774/role:coder",
    ];
    for (index, inbox) in inboxes.iter().enumerate() {
        let inbox: Address = inbox.parse().unwrap();
        let sender = "project:flotilla/role:governor".parse().unwrap();
        let spec = MessageSpec::new(sender, inbox.clone(), Relation::System, MessageBody::text("hello").unwrap());
        let name = Address::message(&inbox, &format!("m{index}")).unwrap();
        mail.create(name.as_str(), spec, &world, Timestamp(1)).unwrap();
    }
    let router = HttpRouter::builder()
        .reads(ResourceReads::new())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();
    let schema = json(&router, "/tables/message").await;
    let field = |name: &str| schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == name).unwrap().clone();
    assert_eq!(field("inbox")["type"], "address");
    assert_eq!(field("inbox")["whereOperators"], json!(["==", "!=", "in", "under", "has"]));
    assert_eq!(field("admitted_seq")["whereOperators"], json!(["==", "!=", "<", "<=", ">", ">=", "in", "has"]));
    assert_eq!(field("state")["whereOperators"], json!(["==", "!=", "in", "has"]));
    assert_eq!(field("body")["whereOperators"], json!([]));

    let inbox_of = |messages: &[Message]| -> Vec<String> {
        let mut inboxes: Vec<String> = messages
            .iter()
            .flat_map(|message| if let Message::Rows { rows, .. } = message { rows.clone() } else { vec![] })
            .map(|row| row["inbox"].as_str().unwrap().to_owned())
            .collect();
        inboxes.sort();
        inboxes
    };
    let under = condition(r#"inbox.under("project:flotilla/convoy:fix-3774")"#);
    let selected = messages(&router, &format!("/tables/message/rows?where={under}&count=exact"), false).await;
    assert_eq!(inbox_of(&selected), ["project:flotilla/convoy:fix-3774/role:coder", "project:flotilla/convoy:fix-3774/role:reviewer"]);
    assert!(selected.iter().any(|message| matches!(message, Message::Count { count: 2, .. })));
    let outside = condition(r#"!inbox.under("project:flotilla/convoy:fix-3774") && state == "Pending""#);
    let outside = messages(&router, &format!("/tables/message/rows?where={outside}"), true).await;
    assert_eq!(inbox_of(&outside), ["project:flotilla/convoy:fix-37740/role:coder", "project:flotilla2/convoy:fix-3774/role:coder"]);

    let first = messages(&router, &format!("/tables/message/rows?where={under}&limit=1"), false).await;
    let cursor = first.iter().find_map(|message| if let Message::Rows { cursor, .. } = message { cursor.clone() } else { None }).unwrap();
    let respelled = condition(r#"inbox.under( 'project:flotilla/convoy:fix-3774' )"#);
    let next = messages(&router, &format!("/tables/message/rows?where={respelled}&limit=1&cursor={cursor}"), false).await;
    assert!(!matches!(next[0], Message::Resync { .. }), "the canonical text binds the cursor");
    assert_eq!(inbox_of(&[first, next].concat()).len(), 2);

    let former = json!({
        "version": 1,
        "table": "message",
        "namespace": "default",
        "sort": [["resource.home", false], ["resource.name", false]],
        "filter": [{"field": "inbox", "operator": "==", "literal": "project:flotilla/convoy:fix-3774"}],
        "values": ["home", "m0"],
    });
    let former = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(flotilla_cbor::to_vec(&former, &Default::default()).unwrap())
    };
    let resumed = messages(&router, &format!("/tables/message/rows?where={under}&cursor={former}"), false).await;
    assert!(matches!(resumed[0], Message::Resync { .. }), "{resumed:?}");
    assert_eq!(inbox_of(&resumed).len(), 2, "a fresh first page follows the resync");
}

// #4199: `/tables/convoys` names its subject: each row is a convoy, whose canonical address is
// the derived `address` field, under its project when it has one. The field is an address column,
// always projected, and filterable with `under`; each row's address resolves to that convoy.
#[tokio::test(start_paused = true)]
async fn convoy_rows_name_their_subject_by_address() {
    use crate::server::{
        tables::{Catalog, Held, SubjectTables},
        verbs::{catalog::Subjects, subjects::StoredSubjects},
    };
    let (_dir, daemon) = empty_daemon().await;
    let mut launched = Vec::new();
    for (name, project) in [("convoy-1", "flotilla"), ("convoy-2", "flotilla2"), ("convoy-3", "test")] {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref(project.into()).build();
        let convoy = flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder"));
        launched.push(admit_convoy(&daemon, convoy).await);
    }
    let address = |project: &str, record: &str| {
        flotilla_schema::Address::project(project)
            .and_then(|project| project.child(flotilla_address::Kind::Convoy, record))
            .unwrap()
            .to_string()
    };
    let router = served(&daemon);
    let schema = json(&router, "/tables/convoys").await;
    assert_eq!(schema["subject"], json!({"kind": "convoy", "field": "address"}));
    let field = schema["fields"].as_array().unwrap().iter().find(|field| field["name"] == "address").unwrap().clone();
    assert_eq!((&field["type"], &field["constraints"]["required"]), (&json!("address"), &json!(true)));
    assert_eq!(field["whereOperators"], json!(["==", "!=", "in", "under", "has"]));
    // A card's caption is the first with a value, so a title given leads the role (#4962).
    let captions: Vec<_> = schema["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|field| field["roles"].as_array().is_some_and(|roles| roles.contains(&json!("caption"))))
        .map(|field| &field["name"])
        .collect();
    assert_eq!(captions, [&json!("spec.title"), &json!("spec.role")]);

    let rows = |messages: Vec<Message>| -> Vec<flotilla_protocol::table::Row> {
        messages.into_iter().flat_map(|message| if let Message::Rows { rows, .. } = message { rows } else { vec![] }).collect()
    };
    let all = rows(messages(&router, "/tables/convoys/rows?namespace=flotilla&columns=status.phase", false).await);
    let addresses: Vec<_> = all.iter().map(|row| (row["metadata.name"].clone(), row["address"].clone())).collect();
    assert_eq!(
        addresses,
        [
            (json!(launched[0]), json!(address("flotilla", "convoy-1"))),
            (json!(launched[1]), json!(address("flotilla2", "convoy-2"))),
            (json!(launched[2]), json!(address("test", "convoy-3"))),
        ]
    );
    let subjects = StoredSubjects::new(Catalog::stores(
        daemon.resource_reads(),
        Some(daemon.decided_store()),
        daemon.memory_tables(),
        SubjectTables::registered(),
        daemon.fleet_people().clone(),
        "test".into(),
    ))
    .0;
    for row in &all {
        let address: flotilla_schema::Address = row["address"].as_str().unwrap().parse().unwrap();
        let Held::Here(resolved) = subjects.held("flotilla", &address).await.unwrap() else {
            panic!("the row's address names a convoy here")
        };
        assert_eq!(resolved["metadata.name"], row["metadata.name"], "{address}");
        assert_eq!(resolved["address"], row["address"]);
    }

    let under = condition(r#"address.under("project:flotilla")"#);
    let selected = rows(messages(&router, &format!("/tables/convoys/rows?namespace=flotilla&where={under}"), false).await);
    assert_eq!(selected.iter().map(|row| row["metadata.name"].clone()).collect::<Vec<_>>(), [json!(launched[0])]);
}

// Behaviour: a convoy's row says whether its first seat still owes work: an agent does until it has
// finished, a tool never does. A launch that cannot be read is a row saying why, with no phase.
#[tokio::test(start_paused = true)]
async fn convoy_rows_say_whose_entry_is_due_and_what_cannot_be_read() {
    use flotilla_engine_convoys::{admitting::Uniqueness, convoy_map};
    use flotilla_engine_convoys_testkit::{agent, convoy, keep_all, single_agent, workflow};
    use flotilla_resources::{convoy_reads, CrewSource, CrewSpec, VesselRequirement};
    use flotilla_schema::{Frozen, Timestamp};
    use flotilla_state_machines::machines::convoy::AdmissionBytes;

    let (_dir, daemon) = empty_daemon().await;
    let spec = || ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let working = admit_convoy(&daemon, convoy("working", spec(), single_agent("coder"))).await;
    let finished = admit_convoy(&daemon, convoy("finished", spec(), single_agent("coder"))).await;
    let launch = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &finished).unwrap().launch;
    keep_all(&daemon.convoy_engine_path(), &launch).await;
    let tool = CrewSpec::builder().role("logs".into()).source(CrewSource::Tool { command: "tail -f log".into() }).build();
    let entered_by_a_tool = workflow(vec![VesselRequirement::builder().name("work".into()).crew(vec![tool, agent("coder")]).build()]);
    let tooled = admit_convoy(&daemon, convoy("tooled", spec(), entered_by_a_tool)).await;
    let mut request = convoy_map::request(&convoy("broken", spec(), single_agent("coder"))).unwrap();
    request.admission = Some(Frozen::new(AdmissionBytes::new(vec![0xff, 0x00])).unwrap());
    let (rule, now) = (Uniqueness::of(&request), Timestamp::from_datetime(&flotilla_resources::clock::now()));
    let broken = daemon.engine_convoys().reserve("broken", now).unwrap();
    daemon.engine_convoys().create_reserved(&broken, request, rule, now).unwrap();

    let messages = messages(&served(&daemon), "/tables/convoys/rows?namespace=flotilla", false).await;
    let rows = messages.into_iter().flat_map(|message| if let Message::Rows { rows, .. } = message { rows } else { vec![] });
    let rows: BTreeMap<String, _> = rows.map(|row| (row["metadata.name"].as_str().unwrap().to_owned(), row)).collect();
    let entry = |name: &str| (rows[name]["entry.role"].clone(), rows[name]["entry.due"].clone(), rows[name]["status.phase"].clone());
    assert_eq!(entry(&working), (json!("coder"), json!(true), json!("Active")));
    assert_eq!(entry(&finished), (json!("coder"), json!(false), json!("Landing")));
    assert_eq!(entry(&tooled), (json!("logs"), json!(false), json!("Active")));
    assert_eq!(entry(&broken), (json!(null), json!(null), json!(null)));
    let open = |name: &str| rows[name]["promises.open"].as_u64();
    assert!(open(&working) > Some(0), "{:?}", rows[&working]);
    assert_eq!((open(&finished), open(&broken)), (Some(0), None));
    assert!([&working, &finished, &tooled].iter().all(|name| rows[*name]["crew.stalled"] == json!(false)));
    assert!(rows[&broken]["unreadable"].as_str().unwrap().contains("does not decode"), "{:?}", rows[&broken]);
    assert!([&working, &finished, &tooled].iter().all(|name| rows[*name]["unreadable"].is_null()));
}

// Behaviour (#6081): a convoy's row says how ready its vessels are, how many are done, and which
// change requests it is linked to, by repository only where they are in several.
#[tokio::test(start_paused = true)]
async fn a_convoys_row_says_how_it_stands() {
    use flotilla_engine_convoys_testkit::{convoy, keep_all, single_agent};
    use flotilla_protocol::{IssueSource, Relationship, Subject, SubjectKind};
    use flotilla_resources::{convoy_reads, DeclaredSubject};
    let (_dir, daemon) = empty_daemon().await;
    let subject = |scope: &str, number: u64| DeclaredSubject {
        subject: Subject {
            kind: SubjectKind::ChangeRequest,
            source: IssueSource { service: "github".into(), scope: scope.into() },
            id: number.to_string(),
        },
        relationship: Relationship::Produces,
        issue: None,
        change_request: None,
    };
    let spec = |subjects| ConvoySpec::builder().workflow_ref("crew-pr".into()).project_ref("flotilla".into()).subjects(subjects).build();
    let working =
        admit_convoy(&daemon, convoy("working", spec(vec![subject("org/a", 4), subject("org/a", 5)]), single_agent("coder"))).await;
    let finished =
        admit_convoy(&daemon, convoy("finished", spec(vec![subject("org/a", 4), subject("org/b", 6)]), single_agent("coder"))).await;
    let launch = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &finished).unwrap().launch;
    keep_all(&daemon.convoy_engine_path(), &launch).await;
    // Its vessel is ready, but not the checkout it works in.
    let stuck = admit_convoy(&daemon, convoy("stuck", spec(vec![]), single_agent("coder"))).await;
    let store = daemon.decided_store();
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&store);
    engine.vessels.ready(&engine.vessels.request(&stuck, "work", store.home()), "env");
    let observed = flotilla_resources::ObservedCheckoutSpec {
        r#ref: "main".into(),
        path: "/work/stuck".into(),
        repo_ref: flotilla_protocol::RepositoryKey("repo".into()),
        host_ref: "local".into(),
        is_main: false,
    };
    let holder = flotilla_resources::checkout_records::CheckoutHolder::named(stuck.clone());
    let checkout = engine.checkouts.request("stuck", &flotilla_resources::CheckoutSpec::Observed(observed), Some(&holder));
    engine.checkouts.finish(&checkout, flotilla_provisioning_testkit::Ending::GaveUp("no such branch"));

    let messages = messages(&served(&daemon), "/tables/convoys/rows?namespace=flotilla", false).await;
    let rows = messages.into_iter().flat_map(|message| if let Message::Rows { rows, .. } = message { rows } else { vec![] });
    let rows: BTreeMap<String, _> = rows.map(|row| (row["metadata.name"].as_str().unwrap().to_owned(), row)).collect();
    let stands = |name: &str| ["readiness", "vessels.progress", "change_requests", "attention"].map(|field| rows[name][field].clone());
    assert_eq!(stands(&working), [json!("provisioning"), json!("0/1"), json!("!4, !5"), json!(null)]);
    assert_eq!(stands(&finished), [json!("ready"), json!("1/1"), json!("org/a!4, org/b!6"), json!(null)]);
    assert_eq!(rows[&stuck]["readiness"], json!("failed"), "as its checkout's");
}

// Behaviour (#6081): each state a person watches is described with its values and their levels, by
// the crate that owns it, whether the table is read from the engine or worked out in memory.
#[tokio::test(start_paused = true)]
async fn states_are_described_with_their_levels() {
    let (_dir, daemon) = empty_daemon().await;
    let router = served(&daemon);
    let mut levels = BTreeMap::new();
    for (table, field) in [("convoys", "status.phase"), ("agent_session", "activity")] {
        let schema = json(&router, &format!("/tables/{table}")).await;
        let fields = schema["fields"].as_array().unwrap();
        let categories = fields.iter().find(|described| described["name"] == field).unwrap()["categories"].clone();
        for category in categories.as_array().unwrap() {
            levels.insert(category["value"].as_str().unwrap().to_owned(), (category["label"].clone(), category["level"].clone()));
        }
    }
    let level = |value: &str| levels[value].1.clone();
    assert_eq!(["Landed", "Interrupted", "Failed"].map(level), ["ok", "warn", "critical"]);
    assert_eq!(["Pending", "Abandoned", "Ended"].map(level), ["neutral"; 3]);
    assert_eq!(["Active", "Landing", "Working"].map(level), [json!(null), json!(null), json!(null)]);
    assert_eq!(levels["NeedsInput"], (json!("Needs input"), json!("warn")));
}

#[test]
fn tables_doc_lists_the_where_operators_of_the_code() {
    use rigging_condition::Type;
    let mut covered = BTreeSet::new();
    for line in documented("where-operators") {
        let (names, operators) = line.split_once(": ").expect("`types: operators`");
        for name in names.split(", ") {
            let ty = match name {
                "integer" => Type::Int,
                "number" => Type::Number,
                "string" => Type::String,
                "datetime" => Type::Timestamp,
                "boolean" => Type::Bool,
                "enum" => Type::enumeration(["Pending"]),
                "address" => Type::Address,
                "map" => Type::Map(Box::new(Type::String)),
                other => panic!("docs/tables.md lists an unknown type {other}"),
            };
            assert_eq!(flotilla_schema::where_operators(Some(&ty)).join(" "), operators, "{name}");
            covered.insert(name);
        }
    }
    assert_eq!(covered.len(), 8, "every filterable type is listed");
}

/// `table`'s rows as a binnacle-described client holds them, read over the tables HTTP surface.
async fn described(router: &Router, table: &str) -> DescribedSource {
    let mut source = DescribedSource::new(table, Scope::new("default"));
    source.poll_request();
    let response = call(router, &format!("/tables/{table}/rows"), false).await;
    assert_eq!(response.status(), StatusCode::OK, "{table}");
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024).await.unwrap();
    for line in bytes.split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        source.receive(decode_json_line(line).unwrap());
        // As a host does: answer the watch the table asks for, so the rows that follow are read.
        while source.poll_request().is_some() {}
    }
    source
}

// Behaviour: a session whose Cleat daemon's endpoint is not observed has no publication to open,
// so its facet is unreachable and says so.
#[tokio::test(start_paused = true)]
async fn a_session_without_an_endpoint_has_an_unreachable_cleat_facet_with_a_reason() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let terminals = TerminalsFixture::over_service(&service);
    let unobserved = terminals.request(&TerminalsFixture::agent("v1", "coder", "env-a"));
    terminals.ready(&unobserved, "cleat-7", &TerminalLaunchFacts::default());
    let router = HttpRouter::builder()
        .reads(ResourceReads::new())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();

    let launches = described(&router, "terminal_session").await;
    let row = launches.row_key(&[Wire::Text("home".into()), Wire::Text(unobserved)]).expect("the session's row");
    let facet = launches.row_facets(row).into_iter().find(|facet| facet.facet.recipe == "cleat-session").expect("cleat facet");
    assert!(!facet.reachable);
    assert_eq!(facet.reason, Some("no observed Cleat daemon endpoint for this session"));
}

// Wheelhouse's publication recipe (`LocalRecipe::CleatBinding`, flotilla-org/wheelhouse
// crates/wheelhouse-core/src/suggested_layout.rs) reads `scope`, `name`, `label` and `session`
// from a facet by these names.
#[tokio::test(start_paused = true)]
async fn the_cleat_facet_names_the_fields_wheelhouses_publication_recipe_reads() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let router = HttpRouter::builder()
        .reads(ResourceReads::new())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();

    let launches = described(&router, "terminal_session").await;
    let facet = launches.schema().expect("a schema").facets.iter().find(|facet| facet.recipe == "cleat-session").expect("cleat facet");
    let Endpoint::Fields(endpoint) = &facet.endpoint else { panic!("a cleat facet takes fields") };
    let fields: BTreeSet<&str> = endpoint.keys().map(String::as_str).collect();
    assert!(["scope", "name", "label", "session"].iter().all(|field| fields.contains(field)), "{fields:?}");
}

// A feeder's Process row is a facet of its AgentSession whose conversation Wheelhouse opens as
// its `agent-session` recipe reads it: its vessel's Fearnought server's publication (`scope`,
// `name`, `label`) and the thread inside it.
#[tokio::test(start_paused = true)]
async fn a_feeders_conversation_facet_names_its_publication_and_thread() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let router = HttpRouter::builder()
        .reads(flotilla_read_surface::ResourceReads::new())
        .table_store(service)
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();

    let processes = described(&router, "process").await;
    let schema = processes.schema().expect("a schema");
    let facet = schema.facets.iter().find(|facet| facet.recipe == "agent-session").expect("conversation facet");
    let Endpoint::Fields(endpoint) = &facet.endpoint else { panic!("a conversation facet takes fields") };
    let fields: BTreeSet<&str> = endpoint.keys().map(String::as_str).collect();
    assert_eq!(fields, BTreeSet::from(["scope", "name", "label", "thread"]));
    assert_eq!(facet.presentation.as_deref(), Some("conversation"));
    let of = schema.foreign_keys.iter().find(|key| key.relation.is_some()).expect("a facet of something");
    assert_eq!((of.resource.as_deref(), of.fields.last().map(String::as_str)), (Some("agent_session"), Some("agent_session")), "{of:?}");
}

// Behaviour (#4438 acceptance): a binnacle-described client finds what a surface opens from the
// tables alone. The listing names the session subject table and the facet tables. An agent's
// running launch is a facet of its session and opens its cleat session through its vessel's
// Tender publication, with host paths for a viewer on its machine; a session in no vessel has only
// the host paths, and an ended one is unreachable and says why. A session's parent key reaches its convoy's subject row,
// and its attach command renders with its address. A tool's launch held for a vessel is parented
// by that vessel's convoy, through a key the read joins from the vessel.
#[tokio::test(start_paused = true)]
async fn a_described_client_finds_subjects_parents_and_facets() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let terminals = TerminalsFixture::over_service(&service);
    let cleat = TerminalLaunchFacts { endpoint: Some(("/run/cleat".into(), "default@3".into())), ..Default::default() };
    let running = terminals.request(&TerminalsFixture::agent("v1", "coder", "env-a"));
    terminals.ready(&running, "cleat-7", &cleat);
    let ended = terminals.request(&TerminalsFixture::agent("v1", "review", "env-a"));
    terminals.ready(&ended, "cleat-8", &cleat);
    terminals.lost(&ended, "pool restarted");
    let tool = TerminalLaunchRequest {
        session: "terminal-tool".into(),
        vessel: None,
        source: TerminalLaunchSource::Tool { command: "htop".into() },
        ..TerminalsFixture::agent("v1", "tool", "env-a")
    };
    let standalone = terminals.request(&tool);
    terminals.ready(&standalone, "cleat-9", &cleat);
    let reads = ResourceReads::new();
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, paused_clock(), engine.reads());
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let launched = convoys
        .launch(flotilla_engine_convoys_testkit::convoy("convoy-a", spec, flotilla_engine_convoys_testkit::single_agent("coder")))
        .await;
    let work = engine.vessels.request(&launched, "work", "home");
    let held = TerminalLaunchRequest {
        session: "terminal-watch".into(),
        vessel: Some(work),
        source: TerminalLaunchSource::Tool { command: "tail -f log".into() },
        ..TerminalsFixture::agent("v1", "watch", "env-a")
    };
    let held = terminals.request(&held);
    let sessions = Home::<AgentSession, StoreLog>::with_log("home", StoreLog::new(service.store())).unwrap();
    let convoy = Ref::new(launched.as_str(), "home");
    for (name, role) in [(&running, "coder"), (&ended, "review")] {
        let request = AgentSessionRequest { convoy: convoy.clone(), role: role.into(), vessel: None };
        sessions.create(name, request.into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).unwrap();
    }
    let (_dir, router) = served_over(reads, service).await;

    let listing = Listing::from_json(&json(&router, "/tables").await).unwrap();
    assert!(listing.subject_tables().any(|table| table == "agent_session"));
    let facets: Vec<&str> = listing.facet_tables().collect();
    assert!(facets.contains(&"terminal_session") && facets.contains(&"agent_session"), "{facets:?}");

    let key = |source: &DescribedSource, name: &str| {
        source.row_key(&[Wire::Text("home".into()), Wire::Text(name.into())]).unwrap_or_else(|| panic!("{name}"))
    };
    let launches = described(&router, "terminal_session").await;
    let agent = key(&launches, &running);
    let of = launches.row_facet_of(agent).expect("an agent's launch is a facet of its session");
    assert_eq!((of.resource(), of.values.clone()), (Some("agent_session"), vec![&Wire::Text("home".into()), &Wire::Text(running.clone())]));
    let cleat = |row| launches.row_facets(row).into_iter().find(|facet| facet.facet.recipe == "cleat-session").expect("cleat facet");
    let text = |value: &str| Wire::Text(value.into());
    let opened = |row| {
        let Opening::Endpoint(endpoint) = cleat(row).opening else { panic!("an endpoint") };
        endpoint.into_iter().map(|(field, value)| (field.to_owned(), value.clone())).collect::<BTreeMap<_, _>>()
    };
    let host_paths = [("session", "cleat-7"), ("host", "home"), ("runtime_root", "/run/cleat"), ("daemon", "default")]
        .map(|(f, v)| (f.to_owned(), text(v)));
    let publication = terminals.record(&running).cleat_endpoint().expect("a cleat endpoint").publication("v1");
    let published = [("scope", publication.scope), ("name", publication.name), ("label", publication.label)];
    assert_eq!(opened(agent), host_paths.clone().into_iter().chain(published.map(|(f, v)| (f.to_owned(), Wire::Text(v)))).collect());
    assert!(cleat(agent).reachable);
    let unpublished = opened(key(&launches, &standalone));
    let home_publication = terminals.record(&standalone).cleat_endpoint().expect("a cleat endpoint").home_publication_name("home");
    assert_eq!(unpublished.get("name"), Some(&text(&home_publication)), "a session in no vessel is its home's publication");
    assert_eq!(unpublished.get("scope"), None, "under its home's own instance scope, which no record holds");
    let tool = launches.row_parent(key(&launches, &held)).expect("a held tool's launch has a parent");
    assert_eq!((tool.resource(), tool.values.clone()), (Some("convoys"), vec![&text(&launched)]), "its vessel's convoy");
    assert!(launches.row_parent(key(&launches, &standalone)).is_none(), "a session in no vessel has no convoy");
    let gone = cleat(key(&launches, &ended));
    assert!(!gone.reachable, "an ended terminal cannot be reached");
    assert_eq!(gone.reason, Some("Lost"));

    let agents = described(&router, "agent_session").await;
    let session = key(&agents, &running);
    let parent = agents.row_parent(session).expect("a session's parent");
    assert_eq!((parent.resource(), parent.values.clone()), (Some("convoys"), vec![&text(&launched)]));
    let convoy_rows = described(&router, "convoys").await;
    let convoy_row = convoy_rows.row_key(&[Wire::Text(launched.clone())]).expect("the parent key reaches a convoy row");
    let convoy_address =
        flotilla_schema::Address::project("flotilla").and_then(|project| project.child(flotilla_address::Kind::Convoy, "convoy-a"));
    assert_eq!(convoy_rows.row_subject(convoy_row), Some(convoy_address.unwrap().as_str()));
    assert_eq!(agents.row_related(session, &Relation::FacetOf), None);
    let address = agents.row_subject(session).expect("a session's address").to_owned();
    assert_eq!(address, format!("host:home/convoy:{}/role:coder/session:{}", launched.replace('#', "%23"), running.replace('#', "%23")));
    let inbox = agents.schema().unwrap().role_fields("inbox").next().expect("an inbox column");
    let seat = flotilla_resources::convoy::engine::seat_address(&"project:flotilla".parse().unwrap(), &launched, "coder").unwrap();
    let sent_to = agents.cell(session, agents.column_key(&inbox.name).unwrap());
    assert_eq!(sent_to, Some(&binnacle_described::typed(inbox, &text(&seat.to_string()))));
    // A session's terminal is one presentation with two routes: `flotilla attach` here, and
    // `terminal_session`'s `cleat-session` facet (#4582).
    let schema = agents.schema().expect("a schema");
    let attach = schema.facets.iter().find(|facet| facet.recipe == "command").expect("attach");
    assert_eq!(attach.presentation.as_deref(), Some("terminal"));
    let launches = described(&router, "terminal_session").await;
    let cleat = launches.schema().expect("a schema").facets.iter().find(|facet| facet.recipe == "cleat-session").expect("cleat facet");
    assert_eq!(cleat.presentation, attach.presentation);
}

// Behaviour (#4598, #4695): a session's Attach command is reachable exactly while `flotilla attach`
// takes its terminal launch, while that launch runs. A session whose launch has not started or has
// ended describes its Attach unreachable and says why, a failed one with its failure; one with no
// terminal launch, such as a feeder's, says it has none.
#[tokio::test(start_paused = true)]
async fn a_sessions_attach_is_reachable_only_while_its_terminal_runs() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let terminals = TerminalsFixture::over_service(&service);
    let running = terminals.request(&TerminalsFixture::agent("v1", "coder", "env-a"));
    terminals.ready(&running, "cleat-7", &TerminalLaunchFacts::default());
    let starting = terminals.request(&TerminalsFixture::agent("v1", "review", "env-a"));
    let lost = terminals.request(&TerminalsFixture::agent("v1", "watch", "env-a"));
    terminals.ready(&lost, "cleat-8", &TerminalLaunchFacts::default());
    terminals.lost(&lost, "pool restarted");
    let failed = terminals.request(&TerminalsFixture::agent("v1", "tail", "env-a"));
    terminals.ready(&failed, "cleat-9", &TerminalLaunchFacts::default());
    terminals.failed(&failed, "pool refused it");
    let reads = ResourceReads::new();
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, paused_clock(), engine.reads());
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let convoy = convoys
        .launch(flotilla_engine_convoys_testkit::convoy("convoy-a", spec, flotilla_engine_convoys_testkit::single_agent("coder")))
        .await;
    let sessions = Home::<AgentSession, StoreLog>::with_log("home", StoreLog::new(service.store())).unwrap();
    for name in [running.as_str(), starting.as_str(), lost.as_str(), failed.as_str(), "feeder-1"] {
        let request = AgentSessionRequest { convoy: Ref::new(convoy.as_str(), "home"), role: "coder".into(), vessel: None };
        sessions.create(name, request.into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).unwrap();
    }
    let router =
        HttpRouter::builder().reads(reads).table_store(service).logins(Arc::new(LoginStore::new(paused_clock()))).build().into_router();

    let agents = described(&router, "agent_session").await;
    let attach = |name: &str| {
        let row = agents.row_key(&[Wire::Text("home".into()), Wire::Text(name.into())]).unwrap_or_else(|| panic!("{name}"));
        let facets = agents.row_facets(row);
        let attach = facets.into_iter().find(|facet| facet.facet.recipe == "command").expect("attach");
        (attach.reachable, attach.reason)
    };
    assert_eq!(attach(&running), (true, None), "a session whose terminal runs attaches");
    assert_eq!(attach(&starting), (false, Some("this session's terminal is not running")));
    assert_eq!(attach(&lost), (false, Some("this session's terminal is not running")));
    assert_eq!(attach(&failed), (false, Some("pool refused it")), "a failed terminal says why");
    assert_eq!(attach("feeder-1"), (false, Some("this session has no terminal")));
}

// Behaviour (#4603): a retired session leaves the `agent_session` listing, while its subject
// address still reads it by name, as it ended.
#[tokio::test(start_paused = true)]
async fn a_retired_session_is_not_listed_and_still_reads_by_its_address() {
    use crate::server::{
        tables::{Catalog, Held, SubjectTables},
        verbs::{catalog::Subjects, subjects::StoredSubjects},
    };
    use flotilla_state_machines::machines::agent_session::{End, EndReason, Holds, Retire, SessionEnd};
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let reads = ResourceReads::new();
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, paused_clock(), engine.reads());
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).build();
    let launched = convoys
        .launch(flotilla_engine_convoys_testkit::convoy("convoy-a", spec, flotilla_engine_convoys_testkit::single_agent("coder")))
        .await;
    let sessions = Home::<AgentSession, StoreLog>::with_log("home", StoreLog::new(service.store())).unwrap();
    for name in ["live", "retired"] {
        let request = AgentSessionRequest { convoy: Ref::new(launched.as_str(), "home"), role: "coder".into(), vessel: None };
        sessions.create(name, request.into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).unwrap();
    }
    let mut world = MemoryAgentSessionWorld::default();
    world.ends.put(&flotilla_state_machines::Ref::<SessionEnd>::new("retired"), EndReason::Completed);
    world.holds.put(&flotilla_state_machines::Ref::<Holds>::new("retired"), BTreeSet::new());
    let end = End { reason: EndReason::Completed, observed: flotilla_state_machines::Ref::new("retired") };
    sessions.apply("retired", end, &world, Timestamp(2)).unwrap();
    sessions.apply("retired", Retire { holds: flotilla_state_machines::Ref::new("retired") }, &world, Timestamp(3)).unwrap();
    let router = HttpRouter::builder()
        .reads(reads.clone())
        .table_store(Arc::clone(&service))
        .logins(Arc::new(LoginStore::new(paused_clock())))
        .build()
        .into_router();

    let listed = described(&router, "agent_session").await;
    let key = |name: &str| listed.row_key(&[Wire::Text("home".into()), Wire::Text(name.into())]);
    assert!(key("live").is_some(), "a live session is listed");
    assert!(key("retired").is_none(), "a retired session is not");

    let subjects = StoredSubjects::new(Catalog::stores(
        reads,
        Some(service),
        Vec::new(),
        SubjectTables::registered(),
        Arc::new(flotilla_muster::People::in_memory()),
        "default".into(),
    ))
    .0;
    let address = flotilla_engine_messages::session_address("home", &launched, "coder", "retired").expect("an address");
    let Held::Here(read) = subjects.held("default", &address).await.unwrap() else { panic!("a retired session reads by its address") };
    assert_eq!((read["state"].as_str(), read["reason"].as_str()), (Some("Retired"), Some("Completed")));
}

/// The rows a watch with no namespace sends before it is synced, as JSON text.
async fn watched_rows(router: &Router, table: &str) -> String {
    let response = call(router, &format!("/tables/{table}/rows?watch"), false).await;
    assert_eq!(response.status(), StatusCode::OK, "{table}");
    let mut stream = response.into_body().into_data_stream();
    let mut rows = String::new();
    loop {
        for message in decode(&stream.next().await.unwrap().unwrap(), false) {
            match message {
                Message::Rows { rows: sent, .. } => rows.push_str(&serde_json::to_string(&sent).unwrap()),
                Message::Synced { .. } => return rows,
                _ => {}
            }
        }
    }
}

// Behaviour (wheelhouse#1007): a project's served row says how to open it, by a command whose
// address `flotilla view` reads as that project's view.
#[tokio::test(start_paused = true)]
async fn a_projects_row_opens_its_view() {
    let (reads, store) = engine_reads();
    seed(&reads, "alpha", "yes").await;
    let projects = described(&router(reads, &store), "projects").await;
    let row = projects.row_key(&[Wire::Text("alpha".into())]).expect("the project's row");
    let facets = projects.row_facets(row);
    let [open] = facets.as_slice() else { panic!("one way to open a project: {facets:?}") };
    assert!(open.reachable);
    let binnacle_described::Opening::Command(argv) = &open.opening else { panic!("a command: {open:?}") };
    let [program, verb, address] = argv.as_slice() else { panic!("{argv:?}") };
    assert_eq!((program.as_str(), verb.as_str()), ("flotilla", "view"));
    let view = address.parse::<flotilla_protocol::ViewAddress>().expect("an address `flotilla view` takes");
    assert_eq!(view, flotilla_protocol::ViewAddress::Project { namespace: "flotilla".into(), name: "alpha".into() });
}

// Behaviour (#4521 acceptance): a rows read that names no namespace filters by none, so a
// resource view served in a non-default namespace and an engine table both hold their seeded rows,
// listed and watched; naming a namespace still filters the resource view.
#[tokio::test(start_paused = true)]
async fn a_rows_read_with_no_namespace_holds_every_table_s_rows() {
    let (reads, store) = engine_reads();
    seed(&reads, "alpha", "yes").await;
    let terminals = TerminalsFixture::over_service(&store.service);
    let session = terminals.request(&TerminalsFixture::agent("v1", "coder", "env-a"));
    let router = router(reads, &store);

    let projects = described(&router, "projects").await;
    assert!(projects.row_key(&[Wire::Text("alpha".into())]).is_some(), "a resource view lists its rows");
    let launches = described(&router, "terminal_session").await;
    assert!(launches.row_key(&[Wire::Text("home".into()), Wire::Text(session.clone())]).is_some(), "an engine table lists its rows");

    assert!(watched_rows(&router, "projects").await.contains("alpha"));
    assert!(watched_rows(&router, "terminal_session").await.contains(&session));

    let elsewhere = messages(&router, "/tables/projects/rows?namespace=elsewhere", false).await;
    let sent = elsewhere.iter().filter_map(|message| match message {
        Message::Rows { rows, .. } => Some(rows.len()),
        _ => None,
    });
    assert_eq!(sent.sum::<usize>(), 0, "a named namespace still filters");
}

/// Asserts that the card of `source`'s row keyed `key` is captioned `caption`: its first
/// `caption` field with a value holds that text, as a card reads it (a convoy's title, else its
/// role).
fn assert_caption(source: &DescribedSource, key: &[Wire], caption: &str) {
    let row = source.row_key(key).unwrap_or_else(|| panic!("{key:?}"));
    let schema = source.schema().unwrap();
    let (field, cell) = schema
        .role_fields("caption")
        .map(|field| (field, source.cell(row, source.column_key(&field.name).unwrap())))
        .find(|(field, cell)| cell.is_some_and(|cell| *cell != binnacle_described::typed(field, &Wire::Null)))
        .unwrap_or_else(|| panic!("{} row {key:?} has no caption", source.table()));
    assert_eq!(cell, Some(&binnacle_described::typed(field, &Wire::Text(caption.into()))), "{}", source.table());
}

// Behaviour (#4501 acceptance): a binnacle-described client builds the tree from a project down.
// The listing names `projects` a subject table; a convoy's parent key reaches its project's row,
// so a session reaches the project through its convoy, as does a change request the convoy links,
// captioned by its address; an ended convoy's card says why; the project's card is captioned by its
// name and the convoy's by its role; and neither describes a way to open of its own.
#[tokio::test(start_paused = true)]
async fn a_described_client_reaches_a_project_through_its_convoys() {
    use flotilla_provisioning::engine::{definitions::EngineDefinitions, projects::EngineProjects};
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("surface.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let clock: Arc<dyn flotilla_resources::Clock> = paused_clock();
    let reads = surface_in("default");
    serve(&reads, Arc::new(EngineDefinitions::open(Arc::clone(&service), Arc::clone(&clock)).unwrap()));
    serve(&reads, Arc::new(EngineProjects::open(Arc::clone(&service), Arc::clone(&clock)).unwrap()));
    let project = flotilla_resources::ProjectSpec::builder().display_name("Flotilla".into()).build();
    let meta = InputMeta::builder().name("flotilla".into()).build();
    reads.keyed::<flotilla_resources::Project>().create("default", &meta, project).await.unwrap();
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, clock, engine.reads());
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).role("subject-facets".into()).build();
    let launched = convoys
        .launch(flotilla_engine_convoys_testkit::convoy("convoy-a", spec, flotilla_engine_convoys_testkit::single_agent("coder")))
        .await;
    let change_request = flotilla_protocol::Subject {
        kind: flotilla_protocol::SubjectKind::ChangeRequest,
        source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "org/repo".into() },
        id: "5".into(),
    };
    let convoy_resource = convoys.convoy(&launched);
    convoys.path().link(&convoy_resource.launch, &change_request, flotilla_resources::SubjectDiscoverySource::Operator).await.unwrap();
    let sessions = Home::<AgentSession, StoreLog>::with_log("home", StoreLog::new(service.store())).unwrap();
    let request = AgentSessionRequest { convoy: Ref::new(launched.as_str(), "home"), role: "coder".into(), vessel: None };
    sessions.create("session-a", request.into(), &MemoryAgentSessionWorld::default(), Timestamp(1)).unwrap();
    let (_dir, router) = served_over(reads, service).await;

    let listing = Listing::from_json(&json(&router, "/tables").await).unwrap();
    assert!(listing.subject_tables().any(|table| table == "projects"), "{listing:?}");

    let text = |value: &str| Wire::Text(value.into());
    let agents = described(&router, "agent_session").await;
    let session = agents.row_key(&[text("home"), text("session-a")]).expect("the session row");
    let parent = agents.row_parent(session).expect("a session's parent");
    let convoy_rows = described(&router, "convoys").await;
    let convoy = convoy_rows.row_key(&parent.values.into_iter().cloned().collect::<Vec<_>>()).expect("the session's convoy row");
    let parent = convoy_rows.row_parent(convoy).expect("a convoy's parent");
    assert_eq!((parent.resource(), parent.values.clone()), (Some("projects"), vec![&text("flotilla")]));
    let projects = described(&router, "projects").await;
    let project = projects.row_key(&[text("flotilla")]).expect("the convoy's parent key reaches its project's row");
    assert_eq!(projects.row_parent(project), None, "a project is a root");

    assert_caption(&convoy_rows, &[text(&launched)], "subject-facets");
    assert_caption(&projects, &[text("flotilla")], "Flotilla");

    let links = described(&router, "convoy_subjects").await;
    let link = links.row_key(&[text("home"), text(&launched), Wire::Int(0)]).expect("the convoy's subject link");
    let parent = links.row_parent(link).expect("a subject link's parent");
    assert_eq!((parent.resource(), parent.values.clone()), (Some("convoys"), vec![&text(&launched)]));
    let linked = convoy_rows.row_key(&[text(&launched)]).expect("the link's parent key reaches its convoy's row");
    assert_eq!(linked, convoy);
    assert_caption(&links, &[text("home"), text(&launched), Wire::Int(0)], "org/repo!5");
    assert_eq!(projects.row_subject(project), Some("project:flotilla"));
    // A convoy opens only through its sessions' own facets (#4668).
    assert!(convoy_rows.schema().expect("a schema").facets.is_empty());

    convoys.path().abandon(&convoy_resource.launch, "superseded by convoy-b").await.unwrap();
    let convoy_rows = described(&router, "convoys").await;
    let row = convoy_rows.row_key(&[text(&launched)]).expect("the abandoned convoy's row");
    let summary = convoy_rows.schema().unwrap().role_fields("badge").find(|field| field.name == "status.message").expect("a summary badge");
    let cell = convoy_rows.cell(row, convoy_rows.column_key(&summary.name).unwrap());
    assert_eq!(cell, Some(&binnacle_described::typed(summary, &text("superseded by convoy-b"))));
}

// Behaviour (#4524 acceptance): a convoy's linked issues and change requests are subjects under it.
// The listing names `convoy_subjects` among Convoy's subjects; a convoy linking an issue and a
// change request has two rows, of kinds issue and change request, each parented by the convoy and
// captioned `org/repo#7` or `org/repo!5`; an issue two convoys link is one row under each; an
// unlinked link is not served.
#[tokio::test(start_paused = true)]
async fn a_described_client_finds_a_convoys_issues_and_change_requests() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("subjects.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let clock: Arc<dyn flotilla_resources::Clock> = paused_clock();
    let reads = surface_in("default");
    let definitions =
        flotilla_provisioning::engine::definitions::EngineDefinitions::open(Arc::clone(&service), Arc::clone(&clock)).unwrap();
    serve(&reads, Arc::new(definitions));
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, clock, engine.reads());
    let mut launched = vec![];
    for (name, role) in [("convoy-a", "first"), ("convoy-b", "second")] {
        let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).role(role.into()).build();
        let name = convoys
            .launch(flotilla_engine_convoys_testkit::convoy(name, spec, flotilla_engine_convoys_testkit::single_agent("coder")))
            .await;
        launched.push(convoys.convoy(&name).launch);
    }
    let subject = |kind, id: &str| flotilla_protocol::Subject {
        kind,
        source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "org/repo".into() },
        id: id.into(),
    };
    let (issue, change_request, dropped) = (
        subject(flotilla_protocol::SubjectKind::Issue, "7"),
        subject(flotilla_protocol::SubjectKind::ChangeRequest, "5"),
        subject(flotilla_protocol::SubjectKind::Issue, "8"),
    );
    let operator = flotilla_resources::SubjectDiscoverySource::Operator;
    for (convoy, linked) in [(&launched[0], &issue), (&launched[0], &change_request), (&launched[0], &dropped), (&launched[1], &issue)] {
        convoys.path().link(convoy, linked, operator).await.unwrap();
    }
    convoys.path().unlink(&launched[0], &dropped).await.unwrap();
    let (_dir, router) = served_over(reads, service).await;

    let listing = Listing::from_json(&json(&router, "/tables").await).unwrap();
    let convoy = listing.kinds.iter().find(|kind| kind.kind == "Convoy").expect("Convoy is listed");
    assert_eq!(convoy.subjects, ["convoys", "convoy_subjects"]);

    let links = described(&router, "convoy_subjects").await;
    let mut rows: Vec<(String, String, String)> = links
        .row_keys()
        .iter()
        .map(|row| {
            let parent = links.row_parent(*row).expect("a subject link's parent");
            assert_eq!(parent.resource(), Some("convoys"));
            let [Wire::Text(convoy)] = parent.values[..] else { panic!("{:?}", parent.values) };
            let kind = links.row_subject_kind(*row).expect("a subject link's kind");
            (convoy.clone(), kind.to_owned(), links.row_subject(*row).expect("a subject link's address").to_owned())
        })
        .collect();
    rows.sort();
    let (issue, change_request) = ("forge:github/repo:org%2Frepo/issue:7", "forge:github/repo:org%2Frepo/cr:5");
    let (a, b) = (&launched[0].name, &launched[1].name);
    let row = |convoy: &str, kind: &str, address: &str| (convoy.to_owned(), kind.to_owned(), address.to_owned());
    let mut expected = vec![row(a, "cr", change_request), row(a, "issue", issue), row(b, "issue", issue)];
    expected.sort();
    assert_eq!(rows, expected, "the unlinked issue is absent");
    // #4552: each is captioned as its forge writes it.
    let text = |value: &str| Wire::Text(value.into());
    assert_caption(&links, &[text("home"), text(a), Wire::Int(0)], "org/repo#7");
    assert_caption(&links, &[text("home"), text(a), Wire::Int(1)], "org/repo!5");
    assert_caption(&links, &[text("home"), text(b), Wire::Int(0)], "org/repo#7");
}

// Behaviour (#4602 acceptance): a change request's and an issue's records are named by their
// address, the key `convoy_subjects` links them by. The listing names `change_request` and `issue`
// among their kinds' subjects, and a client merging the subject tables' rows by address finds one
// entity per linked item, holding the convoy's link and the observed record. A filter on a record's
// `address` reads its name: `==` finds the linked record, and `under` a repository keeps that
// repository's records but not a sibling's whose name it prefixes. A table whose records are not
// named by address still filters its address column.
#[tokio::test(start_paused = true)]
async fn a_described_client_joins_a_convoys_links_to_their_observed_records_by_address() {
    use flotilla_protocol::SubjectKind;
    use flotilla_provisioning::engine::{definitions::EngineDefinitions, observations::EngineObservations};
    use flotilla_resources::{address::record_name, ChangeRequest, ChangeRequestSpec, Issue, IssueSpec};
    let directory = tempfile::tempdir().unwrap();
    let service = Arc::new(Service::open(&directory.path().join("named.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let clock: Arc<dyn flotilla_resources::Clock> = paused_clock();
    let reads = surface_in("default");
    serve(&reads, Arc::new(EngineDefinitions::open(Arc::clone(&service), Arc::clone(&clock)).unwrap()));
    serve(&reads, Arc::new(EngineObservations::open(Arc::clone(&service), Arc::clone(&clock)).unwrap()));
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, clock, engine.reads());
    let spec = ConvoySpec::builder().workflow_ref("workflow".into()).project_ref("flotilla".into()).role("named".into()).build();
    let launched = convoys
        .launch(flotilla_engine_convoys_testkit::convoy("convoy-a", spec, flotilla_engine_convoys_testkit::single_agent("coder")))
        .await;
    let convoy = convoys.convoy(&launched);
    for (kind, id) in [(SubjectKind::ChangeRequest, "5"), (SubjectKind::Issue, "7")] {
        let linked = flotilla_protocol::Subject {
            kind,
            source: flotilla_protocol::IssueSource { service: "github.com".into(), scope: "org/repo".into() },
            id: id.into(),
        };
        convoys.path().link(&convoy.launch, &linked, flotilla_resources::SubjectDiscoverySource::Operator).await.unwrap();
    }
    // As the observer creates its records: the linked change request and issue, and a change
    // request of a repository whose path begins with the linked one's.
    for scope in ["org/repo", "org/repo2"] {
        let spec = ChangeRequestSpec::builder()
            .service("github.com".into())
            .scope(scope.into())
            .number(5)
            .observing_authority("home".into())
            .build();
        let name = record_name(&spec.address(&[]).unwrap()).unwrap();
        reads.listed::<ChangeRequest>().create("default", &InputMeta::builder().name(name).build(), spec).await.unwrap();
    }
    let spec = IssueSpec { service: "github.com".into(), scope: "org/repo".into(), number: 7, observing_authority: "home".into() };
    let name = record_name(&spec.address(&[]).unwrap()).unwrap();
    reads.keyed::<Issue>().create("default", &InputMeta::builder().name(name).build(), spec).await.unwrap();
    let router =
        HttpRouter::builder().reads(reads).table_store(service).logins(Arc::new(LoginStore::new(paused_clock()))).build().into_router();

    let listing = Listing::from_json(&json(&router, "/tables").await).unwrap();
    for (kind, table) in [("ChangeRequest", "change_request"), ("Issue", "issue")] {
        let listed = listing.kinds.iter().find(|listed| listed.kind == kind).unwrap_or_else(|| panic!("{kind} is listed"));
        assert_eq!(listed.subjects, [table], "{kind}");
    }
    let (change_request, issue, sibling) =
        ("forge:github/repo:org%2Frepo/cr:5", "forge:github/repo:org%2Frepo/issue:7", "forge:github/repo:org%2Frepo2/cr:5");
    let mut entities: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
    for table in ["convoy_subjects", "change_request", "issue"] {
        let source = described(&router, table).await;
        for row in source.row_keys() {
            let address = source.row_subject(*row).unwrap_or_else(|| panic!("a {table} row's subject"));
            if table != "convoy_subjects" {
                assert_eq!(source.row_subject_kind(*row), Some(address.rsplit('/').next().unwrap().split(':').next().unwrap()));
            }
            entities.entry(address.to_owned()).or_default().insert(table);
        }
    }
    let entity = |address: &str, tables: &[&'static str]| (address.to_owned(), tables.iter().copied().collect::<BTreeSet<_>>());
    assert_eq!(
        entities,
        BTreeMap::from([
            entity(change_request, &["convoy_subjects", "change_request"]),
            entity(issue, &["convoy_subjects", "issue"]),
            entity(sibling, &["change_request"]),
        ])
    );

    let filtered = async |table: &str, field: &str, where_: String| {
        let path = format!("/tables/{table}/rows?where={}", condition(&where_));
        let mut found: Vec<String> = messages(&router, &path, false)
            .await
            .into_iter()
            .filter_map(|message| match message {
                Message::Rows { rows, .. } => Some(rows),
                _ => None,
            })
            .flatten()
            .map(|row| row[field].as_str().unwrap_or_else(|| panic!("{path}: {row:?}")).to_owned())
            .collect();
        found.sort();
        found
    };
    let repository = "forge:github/repo:org%2Frepo";
    assert_eq!(filtered("change_request", "address", format!("address == {change_request:?}")).await, [change_request]);
    assert_eq!(filtered("issue", "address", format!("address == {issue:?}")).await, [issue]);
    assert_eq!(filtered("change_request", "address", format!("address.under({repository:?})")).await, [change_request]);
    assert_eq!(filtered("change_request", "address", format!("address != {change_request:?}")).await, [sibling]);
    assert_eq!(filtered("convoy_subjects", "subject", format!("subject == {change_request:?}")).await, [change_request]);
    assert_eq!(filtered("convoy_subjects", "subject", format!("subject.under({repository:?})")).await, [change_request, issue]);
}

// Behaviour (#4502): the listing gives each kind one entry. A kind read both as its resource table
// and as its engine tables lists every one of them, rooted at the resource table its subject
// registration names; a kind no subject registration reads is listed by its engine tables alone.
#[tokio::test(start_paused = true)]
async fn the_listing_names_each_kind_once() {
    let directory = tempfile::tempdir().unwrap();
    let service =
        Arc::new(Service::open(&directory.path().join("listing.db"), "home", crate::runtime::decided_registry().unwrap()).unwrap());
    let reads = ResourceReads::new();
    let engine = flotilla_provisioning_testkit::EngineFixture::over_service(&service);
    let _convoys = flotilla_engine_convoys_testkit::EngineConvoysHome::over(&service, "default", &reads, paused_clock(), engine.reads());
    let (_dir, router) = served_over(reads, service).await;

    let listing = Listing::from_json(&json(&router, "/tables").await).unwrap();
    let kinds: Vec<&str> = listing.kinds.iter().map(|kind| kind.kind.as_str()).collect();
    assert_eq!(kinds.iter().collect::<BTreeSet<_>>().len(), kinds.len(), "{kinds:?}");
    let convoy = listing.kinds.iter().find(|kind| kind.kind == "Convoy").expect("Convoy is listed");
    assert_eq!(convoy.root.as_deref(), Some("convoys"));
    assert!(convoy.tables.iter().any(|table| table == "convoys") && convoy.tables.iter().any(|table| table == "convoy"), "{convoy:?}");
    assert_eq!(convoy.subjects, ["convoys", "convoy_subjects"]);
    let delivery = listing.kinds.iter().find(|kind| kind.kind == "AccessDelivery").expect("AccessDelivery is listed");
    assert_eq!(delivery.root.as_deref(), Some("access_delivery"));
    assert!(!delivery.tables.iter().any(|table| table == "accessdeliveries"), "{delivery:?}");
    assert_eq!(call(&router, "/tables/accessdeliveries", false).await.status(), StatusCode::NOT_FOUND);
}

// #4707: the `change_request` and `issue` tables derive a web URL on read: the root of the
// Forge the row's address names, as this home reads it, then the forge kind's path. A forge with no
// Forge declared, public GitHub's included, gives a null cell, never a guess.
#[tokio::test(start_paused = true)]
async fn a_change_requests_or_issues_url_is_its_forges_root_and_the_kinds_path() {
    use flotilla_provisioning::engine::{definitions::EngineDefinitions, observations::EngineObservations};
    use flotilla_provisioning_testkit::other_home::OtherHome;
    use flotilla_resources::{
        address::record_name, engine_records::KindRecords, ChangeRequest, ChangeRequestSpec, Forge, ForgeKind, ForgeSpec, Issue,
        IssueSpec,
    };
    let directory = tempfile::tempdir().unwrap();
    let service = Arc::new(
        flotilla_engine_store::stream::Service::open(
            &directory.path().join("decided.sqlite"),
            "home",
            flotilla_provisioning::stored::decided_registry().unwrap(),
        )
        .unwrap(),
    );
    let forge = |id: &str, kind: ForgeKind, https_url: &str| {
        ForgeSpec::builder()
            .forge_id(id.to_owned())
            .kind(kind)
            .hosts([format!("{id}.example")].into())
            .https_url(https_url.to_owned())
            .git_ssh_host(format!("{id}.example"))
            .build()
    };
    let definitions = EngineDefinitions::open(Arc::clone(&service), paused_clock()).unwrap();
    let lab = forge("lab", ForgeKind::Forgejo, "https://lab.example/lab/");
    KindRecords::<Forge>::apply(&definitions, "lab", None, &Default::default(), &Default::default(), &lab).await.unwrap();
    // Another home declares `lab` elsewhere, and is alone in declaring `github`.
    let beta = OtherHome::open("beta");
    beta.definition::<Forge>("lab", &forge("lab", ForgeKind::Forgejo, "https://elsewhere.example")).await;
    beta.definition::<Forge>("github", &forge("github", ForgeKind::Github, "https://github.com")).await;
    beta.replicate_to(&service);
    let reads = surface_in("test");
    serve(&reads, Arc::new(EngineObservations::open(Arc::clone(&service), paused_clock()).unwrap()));
    let (change_requests, issues) = (reads.listed::<ChangeRequest>(), reads.listed::<Issue>());
    for (service, number) in [("lab", 1), ("github.com", 2), ("undeclared", 3)] {
        let spec = ChangeRequestSpec::builder()
            .service(service.into())
            .scope("team/repo".into())
            .number(number)
            .observing_authority("home".into())
            .build();
        let name = record_name(&spec.address(&[]).unwrap()).unwrap();
        change_requests.create("test", &InputMeta::builder().name(name).build(), spec).await.unwrap();
        let spec = IssueSpec::builder()
            .service(service.into())
            .scope("team/repo".into())
            .number(number)
            .observing_authority("home".into())
            .build();
        let name = record_name(&spec.address(&[]).unwrap()).unwrap();
        issues.create("test", &InputMeta::builder().name(name).build(), spec).await.unwrap();
    }
    let router = router(reads, &EngineStore { service, _directory: directory });
    for (table, on_lab, on_github) in [("change_request", "pulls", "pull"), ("issue", "issues", "issues")] {
        let rows = messages(&router, &format!("/tables/{table}/rows"), false).await;
        let urls: BTreeMap<u64, serde_json::Value> = rows
            .iter()
            .filter_map(|message| match message {
                Message::Rows { rows, .. } => Some(rows),
                _ => None,
            })
            .flatten()
            .map(|row| (row["number"].as_u64().unwrap(), row["web_url"].clone()))
            .collect();
        assert_eq!(
            urls,
            BTreeMap::from([
                (1, json!(format!("https://lab.example/lab/team/repo/{on_lab}/1"))),
                (2, json!(format!("https://github.com/team/repo/{on_github}/2"))),
                (3, serde_json::Value::Null),
            ]),
            "{table}"
        );
    }
}
