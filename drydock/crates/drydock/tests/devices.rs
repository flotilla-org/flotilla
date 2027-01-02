//! Devices lent through drydockd's API: over a Docker Engine, what a container
//! is made with; over the reference module, whose vessels are a real agent on
//! the test host, how what each asks for is counted, limited and refused.
#![cfg(target_os = "linux")]
#[path = "support/drydockd.rs"]
mod drydockd;
#[path = "support/engine.rs"]
mod engine;
#[allow(dead_code)]
#[path = "support/tender.rs"]
mod tender_support;
use drydock::{
    client::{Client, Error},
    daemon::ProviderApi,
};
use drydock_protocol::*;
use drydockd::Drydock;
use engine::Engine;
use serde_json::{Value, json};
use sha2::Digest;
use std::{os::unix::fs::PermissionsExt, path::Path};
use tender_support::{Tender, private_dir};

const GIB: u64 = 1 << 30;
const CARD: &str = "nvidia.com/gpu=0";

fn request(provider: &str, label: &str, prepared: &str, devices: Value) -> ProvisionRequest {
    let image = json!({"provider": provider, "id": prepared, "platform": {"os": "linux", "architecture": "amd64"},
        "image_digest": "i", "tools_digest": "t"});
    let ask = json!({"label": label, "prepared": image, "size": {"cpus": 1.0, "memory_bytes": GIB},
        "ssh_public_key": "ssh-ed25519 AAAA test", "devices": devices});
    serde_json::from_value(ask).unwrap()
}
fn reason(error: Error) -> String {
    match error {
        Error::Protocol(ProtocolError::QuotaExhausted { reason, .. } | ProtocolError::Refused { reason }) => reason,
        other => panic!("not a refusal: {other:?}"),
    }
}

// #5975: a container is given a device only when its request names it, with
// the limit where the request's hold is one. The names for every card, and a
// card's second name, are not offered beside the card. The engine keeps what
// was asked for, so the next drydockd still counts it.
#[tokio::test(flavor = "multi_thread")]
async fn a_container_is_given_the_device_its_request_names() {
    let listed = ["nvidia.com/gpu=0", "nvidia.com/gpu=GPU-5f3c", "nvidia.com/gpu=all"].map(|id| json!({"Source": "cdi", "ID": id}));
    let engine = Engine { info: json!({"DiscoveredDevices": listed}), ..Default::default() };
    let dir = private_dir();
    engine.serve(&dir.path().join("engine.sock"));
    let config = format!(
        "[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}'}}\n",
        dir.path().join("engine.sock").display()
    );
    let mut drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    let offer = client.provider("engine").await.unwrap();
    assert_eq!(offer.devices, [OfferedDevice { name: CARD.into(), memory_bytes: None, limits: None }]);

    // The stand-in runs no agent, so each provision ends with its container made.
    let make = async |client: &Client, label: &str, devices| {
        ProviderApi::provision(client, "engine", &request("engine", label, "sha256:i", devices)).await.unwrap_err()
    };
    assert!(matches!(make(&client, "plain", json!([])).await.left, Left::Made { .. }));
    assert!(matches!(make(&client, "draws", json!([{"name": CARD}])).await.left, Left::Made { .. }));
    let made = engine.containers.lock().unwrap().clone();
    assert_eq!((&made[0]["HostConfig"]["DeviceRequests"], &made[0]["Config"]["Env"]), (&Value::Null, &Value::Null));
    assert_eq!(made[1]["HostConfig"]["DeviceRequests"], json!([{"Driver": "cdi", "DeviceIDs": [CARD]}]));
    // Every container is given the space its agent reports for the system's writes.
    assert!(
        made.iter().all(|row| row["HostConfig"]["Tmpfs"][ReservedSpace::PATH].as_str().is_some_and(|options| options.contains("size=8m")))
    );
    assert_eq!(made[1]["Config"]["Env"], Value::Null);

    drydock.stop().await;
    drydock.serve().await;
    let said = reason(make(&drydock.local(), "second", json!([{"name": CARD}])).await.error);
    assert!(said.contains(CARD) && said.contains("1 environment holds all of it"), "{said}");
    let said = reason(make(&drydock.local(), "other", json!([{"name": "nvidia.com/gpu=1"}])).await.error);
    assert!(said.contains("no device nvidia.com/gpu=1"), "{said}");
}

// flotilla-org/flotilla#6194: a container that goes while it is made refused nothing, so another
// may be made: the provision says it is unavailable. One that only did not start is not that.
#[tokio::test(flavor = "multi_thread")]
async fn a_container_that_goes_as_it_is_made_is_unavailable() {
    for (goes, unavailable) in
        [(Some(("start", true)), true), (Some(("exec", true)), true), (Some(("exec", false)), true), (Some(("start", false)), false)]
    {
        let engine = Engine { goes, ..Default::default() };
        let dir = private_dir();
        let socket = dir.path().join("engine.sock");
        engine.serve(&socket);
        let config = format!("[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}'}}\n", socket.display());
        let drydock = Drydock::start(&config, None).await;
        let failed =
            ProviderApi::provision(&drydock.local(), "engine", &request("engine", "crew", "sha256:i", json!([]))).await.unwrap_err();
        assert!(matches!(failed.left, Left::Made { .. }), "{goes:?}: {failed:?}");
        assert_eq!(matches!(failed.error, Error::Protocol(ProtocolError::Unavailable { .. })), unavailable, "{goes:?}: {failed:?}");
    }
}

/// A vessel's agent, on a socket every environment's relay leads to. Its card
/// has 24 GiB, 1 GiB of them the driver's.
struct Vessel {
    dir: tempfile::TempDir,
    agent: tokio::task::JoinHandle<std::io::Result<std::path::PathBuf>>,
}
impl Drop for Vessel {
    fn drop(&mut self) {
        self.agent.abort();
    }
}
impl Vessel {
    fn start() -> Self {
        let dir = private_dir();
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("nvidia-smi"), "#!/bin/sh\ncat \"$0.said\"\n").unwrap();
        std::fs::set_permissions(at("nvidia-smi"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let listener = tokio::net::UnixListener::bind(at("agent.sock")).unwrap();
        let agent = drydock_agent::Agent::new(listener, format!("{:x}", sha2::Sha256::digest(drydockd::BUILD)), at("agent"))
            .with_platform(Platform::new("linux", "amd64"))
            .with_device_system(at("nvidia-smi"), at("dmem.max"));
        let vessel = Self { agent: tokio::spawn(agent.run()), dir };
        vessel.limit("max");
        vessel
    }
    /// What the control group of whoever looks next says. The driver tells a
    /// limited vessel its limit for the card's total.
    fn limit(&self, limit: &str) {
        let mebibytes = limit.parse().map_or(24576, |bytes: u64| (bytes >> 20) + 1024);
        std::fs::write(self.dir.path().join("nvidia-smi.said"), format!("00000000:01:00.0, {mebibytes}, 1024\n")).unwrap();
        std::fs::write(self.dir.path().join("dmem.max"), format!("nvidia/00000000:01:00.0/vidmem {limit}\n")).unwrap();
    }
    fn socket(&self) -> std::path::PathBuf {
        self.dir.path().join("agent.sock")
    }
}
/// The reference module lending one card, with these choices.
fn lending(name: &str, socket: &Path, devices: &str) -> String {
    format!(
        "[providers.{name}]\nmodule='reference'\nownership='owned_account'\n{devices}\n\
         settings={{owned=true, agent=true, devices=['{CARD}'], relay_socket='{}'}}\n",
        socket.display()
    )
}
async fn provision(client: &Client, provider: &str, label: &str, device: Value) -> Result<Environment, String> {
    let prepare = json!({"image_digest": "i", "tools_digest": "t", "platform": {"os": "linux", "architecture": "amd64"},
        "size": {"cpus": 1.0, "memory_bytes": GIB}});
    let prepared = ProviderApi::prepare(client, provider, &serde_json::from_value(prepare).unwrap()).await.unwrap();
    let mut device = device;
    device["name"] = json!(CARD);
    let request = request(provider, label, &prepared.id, json!([device]));
    let told = client.can_take(provider, &CanTakeRequest::from(&request)).await.unwrap();
    let made = ProviderApi::provision(client, provider, &request).await;
    let made = made.map(|made| made.into_inner()).map_err(|failure| reason(failure.error));
    // #6076: what it would take is what it takes, and a refusal has the same words.
    if let Err(why) = &made {
        let [refused] = &told.refusals[..] else { panic!("the card is refused: {told:?}") };
        assert_eq!((told.answer, told.reason.as_ref(), refused.dimension.as_str()), (Answer::No, Some(why), CARD));
    } else {
        assert!(told.refusals.is_empty() && !matches!(told.answer, Answer::No), "{told:?}");
    }
    made
}
async fn row(client: &Client, provider: &str) -> (Option<f64>, Option<f64>) {
    let quota = client.quota(provider).await.unwrap();
    let row = quota.resources.into_iter().find(|row| row.key.class.as_deref() == Some(CARD)).unwrap();
    assert_eq!((row.key.resource, row.unit.as_str()), (ResourceKind::Gpu, "By"));
    (row.in_use, row.limit)
}
fn gib(n: u64) -> Option<f64> {
    Some((n * GIB) as f64)
}

// #5975: how much memory a card has is read by the first vessel given the
// whole of it. Until then an amount is refused, saying why; from then on
// amounts are lent while they fit, whoever asks, a whole card only while
// nobody holds any of it, and nothing beside one lent whole.
#[tokio::test(flavor = "multi_thread")]
async fn a_cards_memory_is_found_and_then_never_lent_twice() {
    let (home, away) = (Tender::start().await, Tender::start().await);
    home.trust(&away).await;
    away.trust(&home).await;
    let vessel = Vessel::start();
    let config =
        format!("[publication]\naudience=['{}']\n", away.fingerprint()) + &lending("a", &vessel.socket(), "devices={hold='limit'}");
    let drydock = Drydock::start(&config, Some(&home)).await;
    let (client, other) = (drydock.local(), away.client(&home).await);

    let said = provision(&client, "a", "early", json!({"memory_bytes": GIB})).await.unwrap_err();
    assert!(said.contains(CARD) && said.contains("not known yet"), "{said}");
    let whole = provision(&client, "a", "whole", json!({})).await.unwrap();
    assert_eq!(whole.devices, [GivenDevice { name: CARD.into(), memory_bytes: None, limited: false }]);
    let offer = client.provider("a").await.unwrap();
    // The one it does not set is the default.
    assert_eq!(offer.device_choices.unwrap().overcommit, Some(OvercommitChoice::default()));
    assert_eq!((offer.devices[0].memory_bytes, offer.devices[0].limits), (Some(23 * GIB), Some(true)));
    assert_eq!(row(&client, "a").await, (gib(23), gib(23)));
    for ask in [json!({}), json!({"memory_bytes": GIB})] {
        let said = provision(&other, "a", "beside", ask).await.unwrap_err();
        assert!(said.contains("holds all of it"), "{said}");
    }
    client.destroy("a", &whole.id).await.unwrap();

    vessel.limit("21474836480");
    let most = provision(&client, "a", "most", json!({"memory_bytes": 20 * GIB})).await.unwrap();
    assert_eq!(most.devices, [GivenDevice { name: CARD.into(), memory_bytes: Some(20 * GIB), limited: true }]);
    assert_eq!(client.inspect("a", &most.id).await.unwrap().devices, most.devices);
    let said = provision(&other, "a", "more", json!({"memory_bytes": 4 * GIB})).await.unwrap_err();
    assert!(said.contains(CARD) && said.contains("has 3 GiB of memory free") && said.contains("asks for 4 GiB"), "{said}");
    assert!(provision(&other, "a", "whole", json!({})).await.unwrap_err().contains("asks for the whole device"));
    provision(&other, "a", "rest", json!({"memory_bytes": 3 * GIB})).await.unwrap();
    assert_eq!(row(&client, "a").await, (gib(23), gib(23)));
}

// #5975: how an amount is held, and how far amounts may add up past the
// card's memory, are the instance's to set, and a request may ask only for
// what it allows.
#[tokio::test(flavor = "multi_thread")]
async fn an_instance_sets_how_its_cards_memory_is_held() {
    let vessel = Vessel::start();
    let config = lending("open", &vessel.socket(), "devices={hold={default='count', allow=['none']}, overcommit={default=false, most=2}}");
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    let first = provision(&client, "open", "first", json!({})).await.unwrap();
    client.destroy("open", &first.id).await.unwrap();

    let choices = client.provider("open").await.unwrap().device_choices.unwrap();
    assert_eq!(choices.hold, Some(HoldChoice { default: Hold::Count, allow: vec![Hold::None] }));
    provision(&client, "open", "crew", json!({"memory_bytes": 20 * GIB})).await.unwrap();
    let more = |choice: Value| {
        let mut ask = json!({"memory_bytes": 20 * GIB});
        ask.as_object_mut().unwrap().extend(choice.as_object().unwrap().clone());
        ask
    };
    for refused in [json!({}), json!({"hold": "limit"}), json!({"overcommit": 3}), json!({"overcommit": 1.5})] {
        provision(&client, "open", "more", more(refused)).await.unwrap_err();
    }
    provision(&client, "open", "over", more(json!({"overcommit": 2}))).await.unwrap();
    provision(&client, "open", "past", more(json!({"hold": "none"}))).await.unwrap();
    assert_eq!(row(&client, "open").await, (gib(60), gib(23)));
}

// #5988: an instance that sets nothing counts a card's memory and does not
// overcommit it. Its offer says so, and it allows a request no other choice.
#[tokio::test(flavor = "multi_thread")]
async fn an_instance_that_sets_nothing_counts_its_cards_memory() {
    let vessel = Vessel::start();
    let drydock = Drydock::start(&lending("unset", &vessel.socket(), ""), None).await;
    let client = drydock.local();
    let choices = client.provider("unset").await.unwrap().device_choices.unwrap();
    assert_eq!(choices.hold, Some(HoldChoice { default: Hold::Count, allow: vec![] }));
    assert_eq!(choices.overcommit, Some(OvercommitChoice { default: Overcommit::No, most: Overcommit::No }));
    let first = provision(&client, "unset", "first", json!({})).await.unwrap();
    client.destroy("unset", &first.id).await.unwrap();

    provision(&client, "unset", "crew", json!({"memory_bytes": 20 * GIB})).await.unwrap();
    assert_eq!(row(&client, "unset").await, (gib(20), gib(23)));
    let said = provision(&client, "unset", "more", json!({"memory_bytes": 4 * GIB})).await.unwrap_err();
    assert!(said.contains("has 3 GiB of memory free") && said.contains("asks for 4 GiB"), "{said}");
    for other in [json!({"hold": "limit"}), json!({"hold": "none"}), json!({"overcommit": 2})] {
        let mut ask = json!({"memory_bytes": GIB});
        ask.as_object_mut().unwrap().extend(other.as_object().unwrap().clone());
        let said = provision(&client, "unset", "other", ask).await.unwrap_err();
        assert!(said.contains("does not let a request"), "{said}");
    }
    provision(&client, "unset", "rest", json!({"memory_bytes": 3 * GIB, "hold": "count"})).await.unwrap();
}
