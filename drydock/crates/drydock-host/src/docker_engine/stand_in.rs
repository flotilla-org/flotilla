//! A Docker Engine's API, as far as making, watching, stopping and removing
//! containers: it stands in for the engine process, in the tests of drydock
//! and its embedding clients. Like Docker's, its list states no limits. It runs
//! no process but a vessel's agent, and that only where a test gives it
//! [`Agents`]: otherwise a provision ends with its container made and no agent
//! in it.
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
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    sync::{Semaphore, broadcast, watch},
};

const GIB: u64 = 1 << 30;

/// The vessel agents its containers run.
pub trait Agents: Send + Sync {
    /// Container `id`'s agent runs from now on, unless it does already.
    fn start(&self, id: &str);
    /// Every process of container `id` ends.
    fn end(&self, id: &str);
    /// The socket container `id`'s agent serves.
    fn socket(&self, id: &str) -> PathBuf;
}

/// How a container ends under what is asked of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Stopped,
    Removed,
    /// Its processes are killed, and its removal takes this long.
    Removing(Duration),
    /// Its processes are killed, and its removal ends just after its name is
    /// next refused to another.
    Lingering,
    /// Its processes are killed, and the engine states it running for this
    /// long still, before it is removed.
    Killed(Duration),
    /// As [`Self::Killed`], and the exits of its processes are never told.
    Untold(Duration),
}

/// A process run in a container.
#[derive(Clone)]
pub struct Exec {
    pub container: String,
    pub argv: Vec<String>,
    exit: Option<i64>,
}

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
    /// Which container ends at a step of its provision, how many steps come
    /// before, and how. The steps are its start, each process made and run in
    /// it, the file put in it, and each piece of what its agent says.
    pub ends: Arc<Mutex<Option<(String, usize, End)>>>,
    /// What it fails, of which container: its `start`, or the making of a process in it, `exec`.
    pub fails: Arc<Mutex<BTreeSet<(&'static str, &'static str)>>>,
    /// The containers whose agents' streams carry nothing.
    pub silent: Arc<Mutex<BTreeSet<&'static str>>>,
    /// Runs its containers' agents.
    pub agents: Option<Arc<dyn Agents>>,
    /// The processes run so far.
    pub execs: Arc<Mutex<Vec<Exec>>>,
    /// How many containers it ever made, which names the next.
    pub made: Arc<AtomicUsize>,
    /// Bumped as a container ends, which cuts the streams of its processes.
    pub cut: watch::Sender<u64>,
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
            deletes: Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
            ends: Default::default(),
            fails: Default::default(),
            silent: Default::default(),
            agents: None,
            execs: Default::default(),
            made: Default::default(),
            cut: watch::channel(0).0,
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
    /// Ends container `id` as if from outside, telling of it as the engine does.
    pub fn end(&self, id: &str, end: End) {
        let mut held = self.containers.lock().unwrap();
        let Some(n) = held.iter().position(|c| c["Id"] == id) else { return };
        let later = match end {
            End::Stopped => {
                self.stopped(&mut held[n], 137);
                return;
            }
            End::Removed => {
                self.stopped(&mut held[n], 137);
                self.send(&held.remove(n), "destroy", json!({}));
                return;
            }
            End::Removing(takes) => {
                self.stopped(&mut held[n], 137);
                held[n]["State"] = json!({"Status": "removing"});
                takes
            }
            End::Lingering => {
                self.stopped(&mut held[n], 137);
                held[n]["State"] = json!({"Status": "removing", "Lingers": true});
                return;
            }
            End::Killed(takes) | End::Untold(takes) => {
                held[n]["Killed"] = json!(true);
                held[n]["Untold"] = json!(matches!(end, End::Untold(_)));
                self.ended(id);
                takes
            }
        };
        let (engine, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            tokio::time::sleep(later).await;
            engine.end(&id, End::Removed);
        });
    }
    /// Whether anything runs in container `id`.
    fn runs(&self, id: &str) -> bool {
        self.containers.lock().unwrap().iter().any(|c| c["Id"] == id && c["State"]["Status"] == "running" && c["Killed"] != true)
    }
    /// Every process of container `id` ended.
    fn ended(&self, id: &str) {
        if let Some(agents) = &self.agents {
            agents.end(id);
        }
        self.cut.send_modify(|ended| *ended += 1);
    }
    fn stopped(&self, container: &mut Value, code: i64) {
        if !matches!(container["State"]["Status"].as_str(), Some("created" | "running")) {
            return;
        }
        container["State"] = json!({"Status": "exited", "ExitCode": code, "OOMKilled": false});
        self.ended(container["Id"].as_str().unwrap());
        self.send(container, "die", json!({"exitCode": code.to_string()}));
    }
    async fn answer(self, mut request: Request) -> Response {
        let upgrade = request.headers().contains_key("upgrade").then(|| hyper::upgrade::on(&mut request));
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, 64 << 20).await.unwrap();
        let path = parts.uri.path().trim_start_matches("/v1.44/").to_owned();
        let (container, asked) = match path.split('/').collect::<Vec<_>>()[..] {
            ["containers", id, asked] => (id.to_owned(), asked),
            ["exec", n, "start"] => (self.execs.lock().unwrap()[n.parse::<usize>().unwrap()].container.clone(), "run"),
            _ => (String::new(), ""),
        };
        if self.fails.lock().unwrap().contains(&(container.as_str(), asked)) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message": format!("no {asked} now")}))).into_response();
        }
        let end = match parts.method {
            Method::POST | Method::PUT if ["start", "exec", "run", "archive"].contains(&asked) => self.ending(&container),
            _ => None,
        };
        if let Some(end) = end {
            self.end(&container, end);
            if (asked, end) == ("start", End::Stopped) {
                return (StatusCode::CONFLICT, Json(json!({"message": "container did not start"}))).into_response();
            }
        }
        match (asked, upgrade) {
            ("run", Some(upgrade)) => {
                let n = path.split('/').nth(1).unwrap().parse().unwrap();
                tokio::spawn(async move { self.run(n, upgrade.await.unwrap()).await });
                (StatusCode::SWITCHING_PROTOCOLS, [("connection", "upgrade"), ("upgrade", "tcp")]).into_response()
            }
            _ => {
                let response = self.respond(&parts, &body);
                if parts.method == Method::DELETE {
                    self.deletes.acquire().await.unwrap().forget();
                }
                response
            }
        }
    }
    /// How container `id` ends at this step, which is counted.
    fn ending(&self, id: &str) -> Option<End> {
        let mut ends = self.ends.lock().unwrap();
        let (_, before, end) = ends.as_mut().filter(|(ending, ..)| ending == id)?;
        let end = *end;
        if let Some(fewer) = before.checked_sub(1) {
            *before = fewer;
            return None;
        }
        *ends = None;
        Some(end)
    }
    /// Runs exec `n` on `connection`, its output framed as the engine frames it, unless its container ended.
    async fn run(self, n: usize, connection: hyper::upgrade::Upgraded) {
        let mut cut = self.cut.subscribe();
        let Exec { container, argv, .. } = self.execs.lock().unwrap()[n].clone();
        let (mut from, mut to) = tokio::io::split(hyper_util::rt::TokioIo::new(connection));
        let framed = |said: &[u8]| [&[1, 0, 0, 0][..], &(said.len() as u32).to_be_bytes(), said].concat();
        let has = |word: &str| argv.iter().any(|arg| arg.contains(word));
        let ran = async {
            let agents = self.agents.as_ref().expect("an exec is made only where agents run");
            if has("--bridge") && self.silent.lock().unwrap().contains(container.as_str()) {
                std::future::pending().await
            } else if has("--bridge") {
                let Ok(agent) = UnixStream::connect(agents.socket(&container)).await else { return 1 };
                let (mut said, mut told) = agent.into_split();
                let asks = async {
                    let _ = tokio::io::copy(&mut from, &mut told).await;
                    let _ = told.shutdown().await;
                    std::future::pending().await
                };
                let answers = async {
                    let mut piece = vec![0; 1 << 16];
                    while let Ok(read @ 1..) = said.read(&mut piece).await {
                        if let Some(end) = self.ending(&container) {
                            self.end(&container, end);
                            break;
                        }
                        if to.write_all(&framed(&piece[..read])).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! { _ = answers => {}, () = asks => {} }
            } else if has("--supervise") {
                agents.start(&container);
            } else if has("mkdir") {
                let _ = to.write_all(&framed(argv.last().unwrap().as_bytes())).await;
            } else if has("test -x") {
                // A container started again has the agent that was put in it.
                let _ = to.write_all(&framed(b"present")).await;
            }
            0
        };
        let ended = async { while cut.changed().await.is_ok() && self.runs(&container) {} };
        let exit = if !self.runs(&container) {
            drop(ran);
            137
        } else {
            tokio::select! { exit = ran => exit, () = ended => 137 }
        };
        self.execs.lock().unwrap()[n].exit = Some(exit);
        let _ = to.shutdown().await;
    }
    fn respond(&self, parts: &Parts, body: &[u8]) -> Response {
        let path: Vec<&str> = parts.uri.path().trim_start_matches("/v1.44").trim_start_matches('/').split('/').collect();
        let mut held = self.containers.lock().unwrap();
        let at = |held: &[Value], id: &str| held.iter().position(|c| c["Id"] == id || c["Name"] == id);
        let missing = || (StatusCode::NOT_FOUND, Json(json!({"message": "No such container"}))).into_response();
        let conflict = |message: &str| (StatusCode::CONFLICT, Json(json!({"message": message}))).into_response();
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
                if let Some(n) = at(&held, name) {
                    if held[n]["State"]["Lingers"] == true {
                        self.send(&held.remove(n), "destroy", json!({}));
                    }
                    return conflict("name in use");
                }
                let asked: Value = serde_json::from_slice(body).unwrap();
                let id = format!("c{}", self.made.fetch_add(1, Ordering::Relaxed));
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
                let Some(n) = at(&held, id) else { return missing() };
                if held[n]["State"]["Status"] == "running" {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                if held[n]["State"]["Status"] == "removing" {
                    return conflict("container is marked for removal and cannot be started");
                }
                held[n]["State"] = json!({"Status": "running"});
                self.send(&held[n], "start", json!({}));
                StatusCode::NO_CONTENT.into_response()
            }
            ("POST", ["containers", id, "stop"]) => {
                let Some(n) = at(&held, id) else { return missing() };
                if held[n]["State"]["Status"] != "running" {
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                // Its `sleep` takes the engine's SIGTERM.
                self.stopped(&mut held[n], 143);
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
                    self.stopped(&mut held[n], 137);
                    self.send(&held.remove(n), "destroy", json!({}));
                    StatusCode::NO_CONTENT.into_response()
                }
                None => missing(),
            },
            // The agent's upload, which ends the provision with its container made where none can run.
            ("POST", ["containers", id, "exec"]) => match at(&held, id) {
                None => missing(),
                Some(n) if held[n]["State"]["Status"] != "running" => conflict("container is not running"),
                Some(_) if self.agents.is_none() => {
                    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message": "no exec here"}))).into_response()
                }
                Some(n) => {
                    let asked: Value = serde_json::from_slice(body).unwrap();
                    let argv = asked["Cmd"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap().to_owned()).collect();
                    let mut execs = self.execs.lock().unwrap();
                    execs.push(Exec { container: held[n]["Id"].as_str().unwrap().to_owned(), argv, exit: None });
                    (StatusCode::CREATED, Json(json!({"Id": (execs.len() - 1).to_string()}))).into_response()
                }
            },
            ("GET", ["exec", n, "json"]) => {
                let exec = self.execs.lock().unwrap()[n.parse::<usize>().unwrap()].clone();
                // The engine forgets a container's processes with it.
                match at(&held, &exec.container) {
                    Some(n) => Json({
                        let exit = exec.exit.filter(|_| held[n]["Untold"] != true);
                        json!({"Running": exit.is_none(), "ExitCode": exit})
                    })
                    .into_response(),
                    None => missing(),
                }
            }
            ("PUT", ["containers", id, "archive"]) => at(&held, id).map_or_else(missing, |_| StatusCode::OK.into_response()),
            other => panic!("the engine was asked {other:?}"),
        }
    }
}
