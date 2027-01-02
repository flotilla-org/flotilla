//! A Docker Engine's API, as far as making, watching and removing containers:
//! it stands in for the engine process. Like Docker's, its list states no
//! limits, and it takes no process to run, so a provision ends with its
//! container made and no agent in it.
#![allow(dead_code)]
use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    http::{Method, StatusCode, request::Parts},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::{Semaphore, broadcast};

const GIB: u64 = 1 << 30;

#[derive(Clone)]
pub struct Engine {
    /// Each container as its inspect answers.
    pub containers: Arc<Mutex<Vec<Value>>>,
    /// The architecture it runs and its image is for.
    pub arch: &'static str,
    /// What `/info` states beside the machine's size and its limits; null for
    /// an engine that does not answer it yet.
    pub info: Value,
    /// What a container's `/stats` answers.
    pub stats: Value,
    /// The user and group that own every path mounted, as an archive states them.
    pub owner: (u64, u64),
    /// A delete is answered, the container already gone, once one is free.
    pub deletes: Arc<Semaphore>,
    /// How many of the next starts it fails, leaving the container made and not started.
    pub failed_starts: Arc<Mutex<usize>>,
    /// The step of a provision, `start` or `exec`, at which its container goes, and whether that
    /// removes it or only stops it.
    pub goes: Option<(&'static str, bool)>,
    pub events: broadcast::Sender<String>,
}
impl Default for Engine {
    fn default() -> Self {
        let info = json!({"SecurityOptions": [], "CgroupDriver": "systemd"});
        Self {
            containers: Default::default(),
            arch: "amd64",
            info,
            stats: json!({}),
            owner: (0, 0),
            deletes: Arc::new(Semaphore::new(64)),
            failed_starts: Default::default(),
            goes: None,
            events: broadcast::channel(64).0,
        }
    }
}
impl Engine {
    /// Serves until the task is aborted, as when the engine stops.
    pub fn serve(&self, socket: &Path) -> tokio::task::JoinHandle<()> {
        let app =
            axum::Router::new().fallback(|State(engine): State<Engine>, request: Request| engine.answer(request)).with_state(self.clone());
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() })
    }
    /// Whether anyone follows its events.
    pub fn followed(&self) -> bool {
        self.events.receiver_count() > 0
    }
    /// Changes a container's state, as the engine does by itself.
    pub fn becomes(&self, n: usize, state: Value) {
        self.containers.lock().unwrap()[n]["State"] = state;
    }
    /// Tells whoever follows the engine's events that `action` befell the container.
    pub fn tell(&self, n: usize, action: &str, words: Value) {
        self.send(&self.containers.lock().unwrap()[n], action, words);
    }
    fn send(&self, container: &Value, action: &str, mut attributes: Value) {
        attributes.as_object_mut().unwrap().extend(container["Config"]["Labels"].as_object().unwrap().clone());
        let at = chrono::Utc::now().timestamp_nanos_opt().unwrap();
        let event =
            json!({"Type": "container", "Action": action, "Actor": {"ID": container["Id"], "Attributes": attributes}, "timeNano": at});
        let _ = self.events.send(format!("{event}\n"));
    }
    async fn answer(self, request: Request) -> Response {
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        let response = self.respond(&parts, &body);
        if parts.method == Method::DELETE {
            self.deletes.acquire().await.unwrap().forget();
        }
        response
    }
    fn respond(&self, parts: &Parts, body: &[u8]) -> Response {
        let path: Vec<&str> = parts.uri.path().trim_start_matches("/v1.44").trim_start_matches('/').split('/').collect();
        let mut held = self.containers.lock().unwrap();
        let at = |held: &[Value], id: &str| held.iter().position(|c| c["Id"] == id || c["Name"] == id);
        let missing = || (StatusCode::NOT_FOUND, Json(json!({"message": "No such container"}))).into_response();
        if let (Some((step, removed)), ["containers", id, asked]) = (self.goes, &path[..])
            && step == *asked
            && let Some(n) = at(&held, id)
        {
            if removed {
                held.remove(n);
                return missing();
            }
            held[n]["State"] = json!({"Status": "exited", "ExitCode": 137});
            return (StatusCode::CONFLICT, Json(json!({"message": "container is not running"}))).into_response();
        }
        match (parts.method.as_str(), &path[..]) {
            ("GET", ["version"]) => Json(json!({"Os": "linux", "Arch": self.arch})).into_response(),
            ("GET", ["info"]) if self.info.is_null() => {
                (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"message": "starting"}))).into_response()
            }
            ("GET", ["info"]) => {
                let mut info = json!({"NCPU": 8, "MemTotal": 10 * GIB, "ContainersRunning": held.len(),
                    "MemoryLimit": true, "CpuCfsQuota": true, "SwapLimit": true});
                info.as_object_mut().unwrap().extend(self.info.as_object().unwrap().clone());
                // It leaves them out of an answer to an API version from before it had them.
                if parts.uri.path().starts_with("/v1.44/") {
                    info.as_object_mut().unwrap().remove("DiscoveredDevices");
                }
                Json(info).into_response()
            }
            ("GET", ["events"]) => {
                let events = futures::stream::unfold(self.events.subscribe(), |mut events| async move {
                    let event = events.recv().await.ok()?;
                    Some((Ok::<_, std::io::Error>(event), events))
                });
                Body::from_stream(events.boxed()).into_response()
            }
            ("POST", ["images", "create"]) => StatusCode::OK.into_response(),
            ("GET", ["images", ..]) => Json(json!({"Id": "sha256:i", "Os": "linux", "Architecture": self.arch})).into_response(),
            ("GET", ["containers", "json"]) => {
                let row = |c: &Value| {
                    json!({"Id": c["Id"], "ImageID": "sha256:i", "State": c["State"]["Status"], "Labels": c["Config"]["Labels"],
                        "HostConfig": {"NetworkMode": "bridge"}})
                };
                Json(held.iter().map(row).collect::<Vec<_>>()).into_response()
            }
            ("POST", ["containers", "create"]) => {
                let query = parts.uri.query().unwrap();
                let name = query.split('&').find_map(|pair| pair.strip_prefix("name=")).unwrap();
                if at(&held, name).is_some() {
                    return (StatusCode::CONFLICT, Json(json!({"message": "name in use"}))).into_response();
                }
                let asked: Value = serde_json::from_slice(body).unwrap();
                let id = format!("c{}", held.len());
                let mounts = asked["HostConfig"]["Mounts"].as_array().cloned().unwrap_or_default();
                let mounts: Vec<Value> = mounts
                    .iter()
                    .map(|m| json!({"Type": m["Type"], "Source": m["Source"], "Destination": m["Target"], "RW": m["ReadOnly"] != true}))
                    .collect();
                held.push(json!({"Id": id, "Name": name, "Image": "sha256:i", "State": {"Status": "created"}, "Mounts": mounts,
                    "Config": {"Labels": asked["Labels"], "Env": asked["Env"]}, "HostConfig": asked["HostConfig"]}));
                self.send(held.last().unwrap(), "create", json!({}));
                (StatusCode::CREATED, Json(json!({"Id": id, "Warnings": []}))).into_response()
            }
            ("POST", ["containers", id, "start"]) => {
                let n = at(&held, id).unwrap();
                let mut failed = self.failed_starts.lock().unwrap();
                if *failed > 0 {
                    *failed -= 1;
                    return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message": "not started"}))).into_response();
                }
                if held[n]["State"]["Status"] == "running" {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                held[n]["State"] = json!({"Status": "running"});
                self.send(&held[n], "start", json!({}));
                StatusCode::NO_CONTENT.into_response()
            }
            ("GET", ["containers", id, "json"]) => at(&held, id).map_or_else(missing, |n| Json(held[n].clone()).into_response()),
            ("GET", ["containers", _, "stats"]) => Json(self.stats.clone()).into_response(),
            // A directory's archive: itself, then what is in it, whoever owns that.
            ("GET", ["containers", _, "archive"]) => {
                let mut archive = tar::Builder::new(vec![]);
                let mut entry = |path: &str, kind, (uid, gid)| {
                    let mut header = tar::Header::new_gnu();
                    header.set_entry_type(kind);
                    header.set_uid(uid);
                    header.set_gid(gid);
                    header.set_size(0);
                    archive.append_data(&mut header, path, std::io::empty()).unwrap();
                };
                entry("work/", tar::EntryType::Directory, self.owner);
                entry("work/file", tar::EntryType::Regular, (7, 7));
                archive.into_inner().unwrap().into_response()
            }
            ("DELETE", ["containers", id]) => match at(&held, id) {
                Some(n) => {
                    self.send(&held.remove(n), "destroy", json!({}));
                    StatusCode::NO_CONTENT.into_response()
                }
                None => missing(),
            },
            // The agent's upload, which ends the provision with its container made.
            ("POST", ["containers", _, "exec"]) => {
                (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message": "no exec here"}))).into_response()
            }
            other => panic!("the engine was asked {other:?}"),
        }
    }
}
