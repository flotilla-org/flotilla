//! The real server, run as its binary, and a client of it.
#![allow(dead_code)]

use std::env::var;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::id;
use std::process::{Child, Command, Stdio};
#[cfg(windows)]
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use fearnought_client::{Endpoint, Post, PostStatus, Route, Update, Wake, Watch};
use reqwest::{Method, Request, Url};
use rigging_http_client::{http_channel_label, HttpClient, ReqwestHttpClient};
use serde_json::{from_slice, json, to_value, to_vec, Value};
use tokio::runtime::Builder;

pub const SERVER: &str = env!("CARGO_BIN_EXE_fearnought");

/// Cargo sets this one for the tests only as they run, not as they build.
pub fn test_feeder_path() -> String {
    var("CARGO_BIN_EXE_fearnought-test-feeder").expect("cargo names the test feeder")
}
pub const WITHIN: Duration = Duration::from_secs(10);

/// A `--feeder` command line running the test feeder with `args`.
pub fn test_feeder(args: &str) -> String {
    format!("\"{}\" {args}", test_feeder_path())
}

pub struct Served {
    child: Child,
    command: Command,
    pub socket: PathBuf,
    /// Its control socket, or where it would be, for a server started without one.
    pub control: PathBuf,
    /// The sockets' directory, which goes once the server in it is stopped.
    #[cfg(unix)]
    _dir: tempfile::TempDir,
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Short, for macOS's 104-byte socket paths, and its owner's alone, as the server asks of a socket's
/// directory.
#[cfg(unix)]
pub fn private_dir() -> tempfile::TempDir {
    use std::fs::{set_permissions, Permissions};
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::Builder::new().prefix("fn-").tempdir().unwrap();
    set_permissions(dir.path(), Permissions::from_mode(0o700)).unwrap();
    dir
}

#[cfg(windows)]
fn endpoint() -> PathBuf {
    static STARTED: AtomicU32 = AtomicU32::new(0);
    PathBuf::from(format!(r"\\.\pipe\fearnought-test-{}-{}", id(), STARTED.fetch_add(1, Ordering::Relaxed)))
}

/// `command`'s server, once it says it is serving.
fn serving(command: &mut Command) -> Child {
    let mut child = command.spawn().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    assert!(line.starts_with("fearnought: serving on"), "the server didn't start: {line:?}");
    child
}

impl Served {
    /// Ends the server as a crash does.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Serves again where a killed server did.
    pub fn restart(&mut self) {
        self.child = serving(&mut self.command);
    }

    /// The server, once it says it is serving, with `feeders` and `flags`.
    pub fn start(feeders: &[String], flags: &[&str]) -> Served {
        Served::start_with(feeders, flags, &[])
    }

    /// As [`Served::start`], with no control socket named.
    pub fn uncontrolled(feeders: &[String]) -> Served {
        Served::spawn(feeders, &[], &[], false)
    }

    /// As [`Served::start`], with `env` set for the server and its feeders.
    pub fn start_with(feeders: &[String], flags: &[&str], env: &[(&str, &str)]) -> Served {
        Served::spawn(feeders, flags, env, true)
    }

    fn spawn(feeders: &[String], flags: &[&str], env: &[(&str, &str)], controlled: bool) -> Served {
        #[cfg(unix)]
        let dir = private_dir();
        #[cfg(unix)]
        let (socket, control) = (dir.path().join("s.sock"), dir.path().join("c.sock"));
        #[cfg(windows)]
        let (socket, control) = (endpoint(), endpoint());
        let mut command = Command::new(SERVER);
        command.arg("serve").arg("--socket").arg(&socket).args(flags).envs(env.iter().copied());
        if controlled {
            command.arg("--control-socket").arg(&control);
        }
        for feeder in feeders {
            command.arg("--feeder").arg(feeder);
        }
        let child = serving(command.stdout(Stdio::piped()));
        Served {
            child,
            command,
            socket,
            control,
            #[cfg(unix)]
            _dir: dir,
        }
    }

    pub fn endpoint(&self) -> Endpoint {
        Endpoint::open(&Route::Local(self.socket.clone())).unwrap()
    }

    pub fn get(&self, path: &str) -> (u16, Value) {
        self.call(Method::GET, path, None)
    }

    pub fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(Method::POST, path, Some(body))
    }

    /// A POST given up on after `within`.
    pub fn post_within(&self, path: &str, body: Value, within: Duration) -> Result<(u16, Value), String> {
        self.send(Method::POST, path, Some(body), Some(within))
    }

    pub fn delete(&self, path: &str) -> (u16, Value) {
        self.call(Method::DELETE, path, None)
    }

    fn call(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        self.send(method, path, body, None).unwrap()
    }

    /// What the server answers on `socket`, one of its two.
    pub fn ask(&self, socket: &Path, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        send(socket, method, path, body, None).unwrap()
    }

    /// On the socket that serves `path`: feeders' control on its own.
    fn send(&self, method: Method, path: &str, body: Option<Value>, within: Option<Duration>) -> Result<(u16, Value), String> {
        let socket = if path.starts_with("/feeders") { &self.control } else { &self.socket };
        send(socket, method, path, body, within)
    }

    /// Waits for `done` to hold of what `path` answers.
    pub fn until(&self, path: &str, what: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WITHIN;
        loop {
            let (_, value) = self.get(path);
            if done(&value) {
                return value;
            }
            assert!(Instant::now() < deadline, "no {what}: {value:#}");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn send(socket: &Path, method: Method, path: &str, body: Option<Value>, within: Option<Duration>) -> Result<(u16, Value), String> {
    let client = ReqwestHttpClient::local(socket).unwrap();
    let mut request = Request::new(method.clone(), Url::parse("http://agent/").unwrap().join(path).unwrap());
    if let Some(body) = body {
        request.headers_mut().insert("content-type", "application/json".parse().unwrap());
        *request.body_mut() = Some(to_vec(&body).unwrap().into());
    }
    *request.timeout_mut() = within;
    let label = http_channel_label(method.as_str(), path);
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let response = runtime.block_on(client.execute(request, &label))?;
    let value = from_slice(response.body()).unwrap_or_else(|_| Value::from(String::from_utf8_lossy(response.body()).into_owned()));
    Ok((response.status().as_u16(), value))
}

/// A watch and everything it has delivered so far.
pub struct Watcher {
    pub watch: Watch,
    woken: mpsc::Receiver<()>,
    pub seen: Vec<Update>,
}

impl Watcher {
    pub fn open(endpoint: &Endpoint, thread: &str) -> Watcher {
        let (wake, woken) = waker();
        let watch = endpoint.watch(thread, wake);
        Watcher { watch, woken, seen: vec![] }
    }

    pub fn until(&mut self, what: &str, done: impl Fn(&[Update]) -> bool) {
        let deadline = Instant::now() + WITHIN;
        loop {
            self.seen.extend(self.watch.take());
            if done(&self.seen) {
                return;
            }
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_else(|| panic!("no {what}: {:#?}", self.seen));
            let _ = self.woken.recv_timeout(left);
        }
    }

    /// The events seen, as JSON.
    pub fn events(&self) -> Vec<Value> {
        self.seen.iter().filter_map(|u| if let Update::Event(e) = u { to_value(e).ok() } else { None }).collect()
    }

    pub fn until_event(&mut self, what: &str, matches: impl Fn(&Value) -> bool) -> Value {
        self.until(what, |seen| seen.iter().any(|u| matches!(u, Update::Event(e) if to_value(e).is_ok_and(|e| matches(&e)))));
        self.events().into_iter().find(|e| matches(e)).unwrap()
    }
}

pub fn settle(post: Post) -> PostStatus {
    let deadline = Instant::now() + WITHIN;
    while post.status() == PostStatus::Sending && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    post.status()
}

pub fn prompt(endpoint: &Endpoint, thread: &str, text: &str) -> PostStatus {
    let body = json!({"messages": [{"id": format!("m-{text}"), "role": "user", "content": text}]});
    settle(endpoint.post(&format!("/threads/{thread}/run"), body.to_string().into_bytes()))
}

pub fn is_text(text: &str) -> impl Fn(&Value) -> bool + '_ {
    move |e| e["type"] == "TextMessageContent" && e["delta"] == text
}

/// A wake for a client call, and what it signals.
pub fn waker() -> (Wake, mpsc::Receiver<()>) {
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    (
        Arc::new(move || {
            let _ = wake.lock().unwrap().send(());
        }),
        woken,
    )
}
