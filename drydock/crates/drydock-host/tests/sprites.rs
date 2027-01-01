//! Sprites through drydockd's public interface, over a stand-in that answers
//! as Sprites did when the operator recorded it live on 2027-01-01 (the
//! recording is on flotilla-org/flotilla#6068): a suspend, and a delete.
use async_trait::async_trait;
use bytes::Bytes;
use drydock::{
    api::{ConfigUpdate, ProviderApi},
    client::Error,
    runtime::Runtime,
};
use drydock_host::{
    module::{ByteStream, Module, Network, Provider, Registry, Request},
    sprites::SpritesModule,
};
use drydock_protocol::*;
use futures::StreamExt;
use http::{Method, Response};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncWriteExt, sync::mpsc, time::sleep};

/// One Sprite as the stand-in holds it: what the list says of it, and what
/// reads of it and of its rules answer.
#[derive(Clone)]
struct Held {
    listed: &'static str,
    get: (u16, Value),
    policy: (u16, Value),
}
/// A Sprite's record with `status`, tagged as the instance's.
fn record(name: &str, status: &str) -> Value {
    json!({"name": name, "status": status, "labels": ["drydock.provider:sprites", format!("flotilla.label:{name}")],
           "config": {"max_cpus": 1, "max_disk_gb": 10.0, "max_ram_gb": 1.0}, "updated_at_ms": 1_798_824_378_186_i64})
}
fn rules() -> (u16, Value) {
    (200, json!({"rules": [{"domain": "*", "action": "deny"}]}))
}
fn healthy(name: &str) -> Held {
    Held { listed: "running", get: (200, record(name, "running")), policy: rules() }
}

/// What a suspend answers after `.0` ms, and the statuses its feed tells of
/// meanwhile, each so many ms after the request.
type Suspend = (u64, u16, Value, &'static [(u64, &'static str)]);

#[derive(Default)]
struct Sprites {
    held: Mutex<BTreeMap<&'static str, Held>>,
    suspend: Mutex<Option<Suspend>>,
    asked: Mutex<Vec<String>>,
    feed: Mutex<Option<mpsc::UnboundedSender<Value>>>,
}
impl Sprites {
    fn with(held: impl IntoIterator<Item = (&'static str, Held)>) -> Arc<Self> {
        Arc::new(Self { held: Mutex::new(held.into_iter().collect()), ..Self::default() })
    }
    fn set(&self, name: &'static str, held: Held) {
        self.held.lock().unwrap().insert(name, held);
    }
    /// The requests since the last call, without the feed's.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

/// The module's network: the stand-in.
struct ToSprites(Arc<Sprites>);
#[async_trait]
impl Network for ToSprites {
    async fn fetch(&self, request: Request) -> Result<Response<Bytes>, String> {
        let path = request.url().path().strip_prefix("/v1/").unwrap().to_owned();
        self.0.asked.lock().unwrap().push(format!("{} {path}", request.method()));
        let parts: Vec<&str> = path.split('/').collect();
        let (status, body) = match (request.method(), &parts[..]) {
            (&Method::GET, ["sprites"]) => {
                let sprites: Vec<Value> = self.0.held.lock().unwrap().iter().map(|(name, held)| record(name, held.listed)).collect();
                (200, json!({"sprites": sprites, "next_continuation_token": null}))
            }
            (&Method::GET, ["sprites", name]) => self.0.held.lock().unwrap()[name].get.clone(),
            (&Method::GET, ["sprites", name, "policy", "network"]) => self.0.held.lock().unwrap()[name].policy.clone(),
            (&Method::POST, ["sprites", name, "suspend"]) => {
                let (after, status, body, told) = self.0.suspend.lock().unwrap().clone().unwrap();
                let feed = self.0.feed.lock().unwrap().clone().unwrap();
                let name = (*name).to_owned();
                tokio::spawn(async move {
                    let start = tokio::time::Instant::now();
                    for (at, status) in told {
                        tokio::time::sleep_until(start + Duration::from_millis(*at)).await;
                        let _ = feed.send(json!({"type": "sprite", "changed": ["status"], "sprite": record(&name, status)}));
                    }
                });
                sleep(Duration::from_millis(after)).await;
                (status, body)
            }
            asked => panic!("the stand-in does not answer {asked:?}"),
        };
        Ok(Response::builder().status(status).body(Bytes::from(body.to_string())).unwrap())
    }
    /// The changefeed: lines as the test sends them, until the sender goes.
    async fn open(&self, request: Request) -> Result<Response<ByteStream>, String> {
        assert!(request.url().path().ends_with("/changefeed"));
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let (feed, mut lines) = mpsc::unbounded_channel::<Value>();
        *self.0.feed.lock().unwrap() = Some(feed);
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                far.write_all(format!("{line}\n").as_bytes()).await.unwrap();
            }
        });
        Ok(Response::new(Box::new(near)))
    }
}
struct OverSprites(Arc<Sprites>);
#[async_trait]
impl Module for OverSprites {
    fn version(&self) -> &str {
        "test"
    }
    async fn configure(
        &self,
        name: &str,
        config: &ProviderConfiguration,
        _: Arc<dyn Network>,
    ) -> Result<Arc<dyn Provider>, ProtocolError> {
        SpritesModule.configure(name, config, Arc::new(ToSprites(self.0.clone()))).await
    }
}

/// drydockd over the stand-in, once it holds what the stand-in first lists.
async fn drydockd(sprites: &Arc<Sprites>) -> Runtime {
    let host = Runtime::new(Registry::from([("sprites".into(), Arc::new(OverSprites(sprites.clone())) as Arc<dyn Module>)]));
    let config = json!({"providers": {"sprites": {"module": "sprites", "settings": {}, "semantics": {"wait_seconds": 30}}}});
    host.configure(ConfigUpdate::Replace(serde_json::from_value(config).unwrap())).await.unwrap();
    host.credential("sprites", Secret::new("token")).await.unwrap();
    held(&host).await;
    sprites.asked();
    host
}
/// What drydockd holds, as a client that starts observing is told.
async fn held(host: &Runtime) -> Vec<Environment> {
    let mut records = ProviderApi::observe(host, None).await.unwrap();
    loop {
        if let Some(Ok(ObserveRecord::Snapshot { environments, unavailable_providers, .. })) = records.next().await
            && unavailable_providers.is_empty()
        {
            return environments;
        }
    }
}
fn row<'a>(rows: &'a [Environment], id: &str) -> &'a Environment {
    rows.iter().find(|row| row.id == id).unwrap_or_else(|| panic!("no {id} in {rows:?}"))
}

const STOPPED: fn(&str) -> Value = |status| json!({"type": "sprite_stopped", "name": "a", "status": status, "mode": "suspend"});

// As recorded: the feed tells of `warm_stopped` 12 ms before the suspend
// answers `suspended`, and of `suspended` 113 ms after. The suspend answers
// once drydockd holds the Sprite stopped with its memory, and one asked for
// again at once answers the same token without asking Sprites.
#[tokio::test(start_paused = true)]
async fn a_suspend_settles_once_the_sprite_kept_its_memory_and_repeats_freely() {
    let sprites = Sprites::with([("a", healthy("a"))]);
    *sprites.suspend.lock().unwrap() =
        Some((1141, 200, STOPPED("suspended"), &[(390, "stopping"), (1129, "warm_stopped"), (1254, "suspended")]));
    let host = drydockd(&sprites).await;
    let token = ProviderApi::suspend(&host, "sprites", "a").await.unwrap();
    assert!(
        matches!(row(&held(&host).await, "a").state, Observation::Stopped { kept: Some(Kept::Memory), .. }),
        "the suspend answered before the Sprite was suspended"
    );
    assert_eq!(ProviderApi::suspend(&host, "sprites", "a").await.unwrap(), token);
    assert_eq!(sprites.asked(), ["POST sprites/a/suspend"]);
}

// A suspend that did not keep the memory is never a success: not when
// Sprites says it warm-stopped the Sprite, nor when it says the Sprite is not
// running, nor when its feed stays at `warm_stopped` whatever it answered.
#[tokio::test(start_paused = true)]
async fn a_warm_stop_is_not_a_suspend() {
    const WARM: &[(u64, &str)] = &[(390, "stopping"), (1129, "warm_stopped")];
    for (status, body, told) in
        [(200, STOPPED("warm_stopped"), WARM), (422, json!({"error": "not_running"}), &[][..]), (200, STOPPED("suspended"), WARM)]
    {
        let sprites = Sprites::with([("a", healthy("a"))]);
        let answered = body.to_string();
        *sprites.suspend.lock().unwrap() = Some((1141, status, body, told));
        let host = drydockd(&sprites).await;
        let result = ProviderApi::suspend(&host, "sprites", "a").await;
        assert!(matches!(result, Err(Error::Protocol(_))), "{answered}: {result:?}");
    }
}

// A Sprite being deleted beside a healthy one. Sprites lists it as `deleting`
// while its rules answer 503 `sprite_unavailable`, 503 `cordoned`, then 404,
// all recorded: its row says it is being destroyed, with the egress drydockd
// held, and the healthy Sprite's row is as it was.
#[tokio::test(start_paused = true)]
async fn a_sprite_being_deleted_does_not_fail_the_list() {
    let gone = [(503, json!({"error": "sprite_unavailable"})), (503, json!({"error": "cordoned"})), (404, json!({"error": "not_found"}))];
    for policy in gone {
        // Its deletion seen by the list, or begun since, seen by a get only.
        for listed in ["deleting", "running"] {
            let sprites = Sprites::with([("a", healthy("a")), ("b", healthy("b"))]);
            let host = drydockd(&sprites).await;
            let before = ProviderApi::list(&host, "sprites").await.unwrap();
            assert!(row(&before, "b").egress == Enforcement::Enforced && row(&before, "b").egress_policy.is_some());
            sprites.asked();
            sprites.set("b", Held { listed, get: (200, record("b", "deleting")), policy: policy.clone() });
            let rows = ProviderApi::list(&host, "sprites").await.unwrap();
            if listed == "deleting" {
                assert_eq!(sprites.asked(), ["GET sprites", "GET sprites/a/policy/network"], "a deleting Sprite's rules are not read");
            }
            // The observer's own list, made when the feed opens again.
            *sprites.feed.lock().unwrap() = None;
            sleep(Duration::from_secs(5)).await;
            for rows in [rows, held(&host).await] {
                assert_eq!(rows.len(), 2, "{listed} {policy:?}");
                assert_eq!(row(&rows, "a").without_evidence(), row(&before, "a").without_evidence());
                let b = row(&rows, "b");
                assert_eq!(b.state, Observation::Transitioning { phase: TransitionPhase::Destroying });
                assert_eq!((&b.egress, &b.egress_policy), (&row(&before, "b").egress, &row(&before, "b").egress_policy));
            }
        }
    }
}

// A Sprite whose rules cannot be read is left out only when Sprites says the
// Sprite itself is gone. One that still exists and is not being deleted fails
// the list, a 404 for its rules included, rather than be left out or be given
// rules nobody read.
#[tokio::test(start_paused = true)]
async fn only_a_sprite_that_is_gone_is_left_out_of_the_list() {
    for policy in [(503, json!({"error": "cordoned"})), (404, json!({"error": "not_found"}))] {
        let sprites = Sprites::with([("a", healthy("a")), ("b", healthy("b"))]);
        let host = drydockd(&sprites).await;
        sprites.set("b", Held { listed: "running", get: (404, json!({"error": "sprite not found"})), policy: policy.clone() });
        let rows = ProviderApi::list(&host, "sprites").await.unwrap();
        assert_eq!(rows.iter().map(|row| &row.id).collect::<Vec<_>>(), ["a"]);
        for get in [(200, record("b", "running")), (503, json!({"error": "control_plane_unavailable"}))] {
            sprites.set("b", Held { listed: "running", get, policy: policy.clone() });
            assert!(ProviderApi::list(&host, "sprites").await.is_err(), "{policy:?}");
        }
    }
}
