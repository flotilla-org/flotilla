//! Named storage through drydockd's API, against the reference module: each
//! mount is checked against the declared storage, and what the modelled
//! vendor refuses or reports passes through.
#[path = "../../drydock-host/tests/support/public_server.rs"]
mod public_server;
use drydock::{api::ProviderApi, client::Client, runtime::Runtime};
use drydock_host::reference;
use drydock_protocol::*;
use reqwest::Method;
use serde_json::{Value, json};

struct Harness {
    client: Client,
    prepared: Prepared,
    _dir: tempfile::TempDir,
}
impl Harness {
    /// One reference instance, `a`, with these settings and configuration keys.
    async fn start(settings: Value, keys: Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        let client = public_server::client(Runtime::new(reference::registry()), dir.path().join("drydock.sock")).await;
        let mut provider = json!({"module": "reference", "settings": settings});
        provider.as_object_mut().unwrap().extend(keys.as_object().unwrap().clone());
        let (status, _) = client.wire(Method::PUT, &["v1", "config"], &[], Some(&json!({"providers": {"a": provider}}))).await.unwrap();
        assert_eq!(status, 204);
        client.credential("a", Secret::new("token")).await.unwrap();
        let request = json!({"image_digest": "sha256:i", "tools_digest": "sha256:t", "size": {"cpus": 1.0, "memory_bytes": 1024}});
        let (_, prepared) = client.wire(Method::POST, &["v1", "providers", "a", "prepare"], &[], Some(&request)).await.unwrap();
        Self { client, prepared: serde_json::from_value(prepared).unwrap(), _dir: dir }
    }
    async fn provision(&self, label: &str, mounts: Value) -> (u16, Value) {
        let request = json!({"label": label, "prepared": self.prepared, "size": {"cpus": 1.0, "memory_bytes": 1024}, "mounts": mounts});
        self.client.wire(Method::POST, &["v1", "providers", "a", "environments"], &[], Some(&request)).await.unwrap()
    }
    async fn made(&self, label: &str, mounts: Value) -> String {
        let (status, row) = self.provision(label, mounts).await;
        assert_eq!(status, 201, "{row}");
        row["id"].as_str().unwrap().to_owned()
    }
    async fn attach(&self, id: &str, mount: Value) -> (u16, Value) {
        self.client.wire(Method::PUT, &["v1", "providers", "a", "environments", id, "mounts"], &[], Some(&mount)).await.unwrap()
    }
    async fn detach(&self, id: &str, target: &str) -> (u16, Value) {
        self.client
            .wire(Method::DELETE, &["v1", "providers", "a", "environments", id, "mounts"], &[("target", target)], None)
            .await
            .unwrap()
    }
    async fn mounts(&self, id: &str) -> Vec<Mounted> {
        self.client.inspect("a", id).await.unwrap().mounts.unwrap()
    }
}

fn declared(kind: &str, attach: &[&str], read_only: bool) -> Value {
    json!({"kind": kind, "attach": attach, "read_only": read_only})
}
fn path(at: &str) -> Value {
    json!({"storage": {"kind": "host_path", "path": at}, "target": at})
}
fn volume(name: &str, target: &str, read_only: bool) -> Value {
    json!({"storage": {"kind": "volume", "name": name}, "target": target, "read_only": read_only})
}
/// A 422 whose reason has all of `words`, having left nothing.
fn refused(answer: (u16, Value), words: &[&str]) {
    let (status, body) = answer;
    assert_eq!(status, 422, "{body}");
    let reason = body["reason"].as_str().unwrap();
    assert!(words.iter().all(|w| reason.contains(w)), "{reason}");
    assert!(body.get("left").is_none_or(|left| left["kind"] == "none"), "{body}");
}

// The operator's storage_host comes back on the declaration, beside the declared storage
// and whether the engine remaps users.
#[tokio::test]
async fn the_declaration_states_storage_host_and_storage() {
    let h = Harness::start(
        json!({"storage": [declared("host_path", &["provision"], false)], "remaps_users": true}),
        json!({"storage_host": "feta"}),
    )
    .await;
    let declaration = h.client.provider("a").await.unwrap();
    assert_eq!(declaration.storage_host.as_deref(), Some("feta"));
    assert_eq!(declaration.capabilities.storage[0].kind, StorageKind::HostPath);
    assert_eq!(declaration.capabilities.remaps_users, Some(true));
    let h = Harness::start(json!({}), json!({})).await;
    let declaration = h.client.provider("a").await.unwrap();
    assert_eq!((declaration.storage_host, declaration.capabilities.storage), (None, vec![]));
    assert_eq!(declaration.capabilities.remaps_users, None);
}

// A kind the module does not declare is refused, in a provision and on attach.
#[tokio::test]
async fn an_undeclared_kind_is_refused() {
    let h = Harness::start(json!({"storage": [declared("host_path", &["provision", "running"], true)]}), json!({})).await;
    refused(h.provision("x", json!([volume("v", "/v", false)])).await, &["volume", "mounts none"]);
    let id = h.made("y", json!([])).await;
    refused(h.attach(&id, volume("v", "/v", false)).await, &["volume", "mounts none"]);
}

// A kind attached when its declaration does not allow it is refused, either way round.
#[tokio::test]
async fn a_kind_is_attached_only_when_declared() {
    let h = Harness::start(
        json!({"storage": [declared("host_path", &["provision"], true), declared("volume", &["running"], true)]}),
        json!({}),
    )
    .await;
    let id = h.made("x", json!([])).await;
    refused(h.attach(&id, path("/p")).await, &["host_path", "running"]);
    refused(h.provision("y", json!([volume("v", "/v", false)])).await, &["volume", "provision"]);
}

// Read-only is refused of a kind that cannot honour it.
#[tokio::test]
async fn read_only_is_refused_where_not_honoured() {
    let h = Harness::start(json!({"storage": [declared("volume", &["provision"], false)]}), json!({})).await;
    refused(h.provision("x", json!([volume("v", "/v", true)])).await, &["volume", "read-only"]);
}

// Two mounts at one target in a provision are refused, even under a label
// that names an environment: the request is checked before the label is. A
// target is a normal path, so one target has one spelling.
#[tokio::test]
async fn one_target_takes_one_mount() {
    let h = Harness::start(json!({"storage": [declared("volume", &["provision"], false)]}), json!({})).await;
    refused(h.provision("x", json!([volume("v", "/v", false), volume("w", "/v", false)])).await, &["/v"]);
    for target in ["/v/", "//v", "/./v", "/w/../v"] {
        let (status, body) = h.provision("x", json!([volume("v", "/v", false), volume("w", target, false)])).await;
        assert_eq!(status, 422, "{target}: {body}");
    }
    h.made("y", json!([])).await;
    refused(h.provision("y", json!([volume("v", "/v", false), volume("w", "/v", false)])).await, &["/v"]);
}

// Storage the vendor does not have is the vendor's refusal, naming it; drydockd does not look first.
#[tokio::test]
async fn the_vendors_refusal_of_absent_storage_names_it() {
    let settings = json!({"storage": [declared("host_path", &["provision", "running"], false)], "absent_storage": [{"kind": "host_path", "path": "/gone"}]});
    let h = Harness::start(settings, json!({})).await;
    refused(h.provision("x", json!([path("/gone")])).await, &["/gone"]);
    let id = h.made("y", json!([])).await;
    refused(h.attach(&id, path("/gone")).await, &["/gone"]);
}

// A single-writer vendor's refusal passes through, naming the storage and its writer.
#[tokio::test]
async fn the_vendors_single_writer_refusal_passes_through() {
    let h = Harness::start(json!({"storage": [declared("volume", &["provision"], true)], "single_writer": true}), json!({})).await;
    let writer = h.made("x", json!([volume("disk", "/d", false)])).await;
    refused(h.provision("y", json!([volume("disk", "/d", false)])).await, &["volume disk", &writer]);
    h.made("z", json!([volume("disk", "/d", true)])).await;
}

// Attach answers 201 for a new mount, 200 for the same one again, and 409 for another at its target.
#[tokio::test]
async fn attach_creates_repeats_and_conflicts() {
    let h = Harness::start(json!({"storage": [declared("volume", &["running"], true)]}), json!({})).await;
    let id = h.made("x", json!([])).await;
    assert_eq!(h.attach(&id, volume("v", "/v", false)).await, (201, volume("v", "/v", false)));
    assert_eq!(h.attach(&id, volume("v", "/v", false)).await.0, 200);
    let (status, body) = h.attach(&id, volume("w", "/v", false)).await;
    assert_eq!((status, body["kind"].as_str()), (409, Some("conflict")), "{body}");
    assert_eq!(
        h.mounts(&id).await.iter().map(|m| &m.mount).collect::<Vec<_>>(),
        [&serde_json::from_value(volume("v", "/v", false)).unwrap()]
    );
}

// Detach answers 204 and the mount is gone; detaching nothing is a 404 naming
// the mount, and a target that is not an absolute path is refused.
#[tokio::test]
async fn detach_removes_then_finds_nothing() {
    let h = Harness::start(json!({"storage": [declared("volume", &["provision", "running"], true)]}), json!({})).await;
    let id = h.made("x", json!([volume("v", "/v", false)])).await;
    assert_eq!(h.detach(&id, "/v").await.0, 204);
    assert!(h.mounts(&id).await.is_empty());
    let (status, body) = h.detach(&id, "/v").await;
    assert_eq!((status, body["missing"].as_str()), (404, Some("mount")), "{body}");
    refused(h.detach(&id, "v").await, &["absolute"]);
}

// A module that mounts nothing while running refuses detach without asking the vendor.
#[tokio::test]
async fn detach_is_refused_where_nothing_attaches_while_running() {
    let h = Harness::start(json!({"storage": [declared("volume", &["provision"], true)]}), json!({})).await;
    let id = h.made("x", json!([volume("v", "/v", false)])).await;
    refused(h.detach(&id, "/v").await, &["only when it makes"]);
}

// What is mounted is what the vendor reports: the mount, its owner, and the other
// environments it is attached to; a module that declares no storage reports none.
#[tokio::test]
async fn observed_mounts_are_the_vendors() {
    let h = Harness::start(
        json!({"storage": [declared("volume", &["provision"], true)], "storage_owner": {"uid": 1000, "gid": 100}}),
        json!({}),
    )
    .await;
    let first = h.made("x", json!([volume("shared", "/s", false)])).await;
    let second = h.made("y", json!([volume("shared", "/t", true)])).await;
    let mounted = h.mounts(&first).await;
    assert_eq!(mounted[0].owner, Some(Owner { uid: 1000, gid: 100 }));
    assert_eq!(mounted[0].others.as_deref(), Some(&[second][..]));
    let h = Harness::start(json!({}), json!({})).await;
    let id = h.made("x", json!([])).await;
    assert_eq!(h.client.inspect("a", &id).await.unwrap().mounts, None);
}

// Conformance follows the declaration: a kind the run names storage of is
// provisioned with, attached, detached and mounted again after destroy; a kind
// it names none of is reported not checked.
#[tokio::test]
async fn conformance_checks_the_declared_kinds() {
    let settings = json!({"storage": [declared("host_path", &["provision", "running"], false), declared("volume", &["provision"], true)]});
    let h = Harness::start(settings, json!({})).await;
    let options = json!({
        "request": {"label": "conformance", "prepared": h.prepared, "size": {"cpus": 1.0, "memory_bytes": 1024}},
        "scenarios": ["storage"],
        "storage": [{"kind": "host_path", "path": "/srv/worktree"}],
    });
    let report = drydock::conformance::run(&h.client, "a", &serde_json::from_value(options).unwrap()).await;
    assert!(report.passed(), "{:?}", report.checks);
    assert!(report.checks.iter().any(|c| c.name == "storage_host_path"));
    assert!(report.not_applicable.iter().any(|n| n.name == "storage_volume" && n.reason.contains("not checked")));
}
