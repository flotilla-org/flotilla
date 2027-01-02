//! A large file put through drydockd's own interface: the real drydockd, its real host and a stand-in
//! vendor, with the reference provider compiled in, as a native library and as WebAssembly.
#![cfg(target_os = "linux")]
use axum::{Router, body::Body, extract::State, http::StatusCode, routing::put};
use bytes::Bytes;
use drydock::{
    api::{GUEST_FILE_LIMIT, ProviderApi},
    client::Client,
    local,
};
use drydock_protocol::*;
use drydock_provider::{Content, Pieces, Source};
use futures::{StreamExt, stream};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::process::{Child, Command};

/// What a put of the largest file may add to a process while it runs. One copy of the file would be
/// four times this.
const ROOM: u64 = GUEST_FILE_LIMIT / 4;

/// A file of any length: these bytes over and over. Their number is a prime, so that no piece of a
/// round size repeats the one before it.
static BYTES: LazyLock<Bytes> = LazyLock::new(|| (0..65521u32).map(|at| (at ^ (at >> 8)) as u8).collect());
fn from(at: u64) -> Bytes {
    BYTES.slice((at % BYTES.len() as u64) as usize..)
}
struct Repeated;
#[async_trait::async_trait]
impl Source for Repeated {
    async fn read(&self, start: u64, _: u64) -> std::io::Result<Pieces> {
        Ok(Box::pin(stream::iter(std::iter::successors(Some(from(start)), |_| Some(BYTES.clone())).map(Ok))))
    }
}
fn repeated(length: u64) -> Content {
    Content::read_from(Arc::new(Repeated), length)
}

/// What a vendor was sent since it was last asked.
#[derive(Debug, Default, PartialEq)]
struct Sent {
    length: u64,
    requests: u64,
    /// A byte was not the file's.
    wrong: bool,
}
type Vendor = Arc<Mutex<Sent>>;
async fn vendor() -> (Vendor, String) {
    async fn take(State(vendor): State<Vendor>, body: Body) -> StatusCode {
        vendor.lock().unwrap().requests += 1;
        let mut pieces = body.into_data_stream();
        while let Some(piece) = pieces.next().await {
            let Ok(mut piece) = piece else { return StatusCode::BAD_REQUEST };
            let mut sent = vendor.lock().unwrap();
            while !piece.is_empty() {
                let expected = from(sent.length);
                let got = piece.split_to(piece.len().min(expected.len()));
                sent.wrong |= got != expected[..got.len()];
                sent.length += got.len() as u64;
            }
        }
        StatusCode::OK
    }
    let vendor = Vendor::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/files", listener.local_addr().unwrap());
    let router = Router::new().route("/files", put(take)).with_state(vendor.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (vendor, url)
}

const COMPILED: &str = r#"{ as = "compiled" }"#;
const NATIVE: &str = r#"{ as = "native", file = "reference.so" }"#;
const WASM: &str = r#"{ as = "wasm", file = "reference.wasm", reach = ["127.0.0.1"] }"#;
/// How each instance's provider runs, and whether it reads the file to frame it itself.
const INSTANCES: [(&str, &str, bool); 6] = [
    ("compiled", COMPILED, false),
    ("compiled-frames", COMPILED, true),
    ("native", NATIVE, false),
    ("native-frames", NATIVE, true),
    ("wasm", WASM, false),
    ("wasm-frames", WASM, true),
];

fn host_program() -> PathBuf {
    std::path::absolute(std::env::var_os("DRYDOCK_TEST_HOST_BIN").expect("run by Buck, which builds the host")).unwrap()
}
async fn started(dir: &Path, vendor: &str) -> (Child, Client) {
    let files = dir.join("files");
    std::fs::create_dir(&files).unwrap();
    for (variable, file) in [("DRYDOCK_TEST_PART", "reference.so"), ("DRYDOCK_TEST_PART_WASM", "reference.wasm")] {
        let built = std::env::var_os(variable).expect("run by Buck, which builds the provider files");
        std::fs::copy(built, files.join(file)).unwrap();
    }
    let instance = |(name, run, frames)| {
        format!(
            "[providers.{name}]\nmodule = \"reference\"\ncredential = {{ env = \"PATH\" }}\nrun = {run}\n\
             settings = {{ files = {{ url = \"{vendor}\", frames = {frames} }} }}\n"
        )
    };
    let config = dir.join("drydock.toml");
    std::fs::write(&config, INSTANCES.map(instance).concat()).unwrap();
    let socket = dir.join("run").join("drydock.sock");
    let mut drydockd = Command::new(env!("CARGO_BIN_EXE_drydockd"))
        .arg("--config")
        .arg(config)
        .arg("--socket")
        .arg(&socket)
        .env("DRYDOCK_HOST_BIN", host_program())
        .env("DRYDOCK_TYPESCRIPT_HOST_BIN", dir.join("none"))
        .env("DRYDOCK_PYTHON_HOST_BIN", dir.join("none"))
        .env("DRYDOCK_PROVIDER_FILES", &files)
        .env("DRYDOCK_ROOT", dir.join("own"))
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let client = Client::local(local::api_endpoint(&socket)).unwrap().with_request_timeout(Duration::from_secs(60));
    let ready = async {
        loop {
            match client.providers().await {
                Ok(providers) if providers.iter().filter(|p| p.readiness == Readiness::Ready).count() == INSTANCES.len() => break,
                other => assert!(drydockd.try_wait().unwrap().is_none(), "drydockd ended: {other:?}"),
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), ready).await.expect("drydockd has every provider");
    (drydockd, client)
}
async fn environment(client: &Client, provider: &str) -> String {
    let size = Size { cpus: 1., memory_bytes: 1024, disk_bytes: None };
    let request = serde_json::json!({"size": size, "image_digest": "image", "tools_digest": "tools"});
    let prepared = client.prepare(provider, &serde_json::from_value(request).unwrap()).await.unwrap();
    let request = serde_json::json!({"label": "files", "prepared": prepared, "size": size});
    client.provision(provider, &serde_json::from_value(request).unwrap()).await.unwrap().into_inner().id
}

/// `field` of /proc's status of a process, in bytes.
fn memory(pid: u32, field: &str) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let value = status.lines().find_map(|line| line.strip_prefix(field)?.strip_prefix(':')).unwrap();
    value.trim().trim_end_matches(" kB").parse::<u64>().unwrap() << 10
}
/// The host of the drydockd in `dir`: the process that runs its program and was told of `dir`.
fn host(dir: &Path) -> u32 {
    let (program, dir) = (std::fs::canonicalize(host_program()).unwrap(), dir.to_str().unwrap());
    let runs = |pid: &u32| {
        std::fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|exe| exe == program)
            && std::fs::read_to_string(format!("/proc/{pid}/cmdline")).is_ok_and(|command| command.contains(dir))
    };
    let pids = std::fs::read_dir("/proc").unwrap().filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok());
    let found: Vec<u32> = pids.filter(runs).collect();
    let [host] = found[..] else { panic!("hosts: {found:?}") };
    host
}

#[tokio::test]
async fn a_large_file_takes_no_more_memory_than_a_small_one() {
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").unwrap();
    let (vendor, url) = vendor().await;
    let (drydockd, client) = started(dir.path(), &url).await;
    let drydockd = drydockd.id().unwrap();
    let processes = [("drydockd", drydockd), ("drydock-host", host(dir.path()))];
    let file = GuestFile { path: "/opt/tool".into(), mode: 0o755 };
    let mut over = Vec::new();
    for (provider, _, frames) in INSTANCES {
        let id = environment(&client, provider).await;
        let put = async |length: u64| {
            client.put_file(provider, &id, &file, repeated(length)).await.unwrap();
            let requests = if frames { length.div_ceil(64 << 10) } else { 1 };
            assert_eq!(std::mem::take(&mut *vendor.lock().unwrap()), Sent { length, requests, wrong: false }, "{provider}");
        };
        // Makes the buffers that every put has.
        put(1 << 20).await;
        let before = processes.map(|(_, pid)| {
            // Starts the process's peak again from what it has now.
            std::fs::write(format!("/proc/{pid}/clear_refs"), "5").unwrap();
            memory(pid, "VmRSS")
        });
        put(GUEST_FILE_LIMIT).await;
        for ((name, pid), before) in processes.into_iter().zip(before) {
            let more = |field| memory(pid, field).saturating_sub(before) >> 10;
            let (peak, after) = (more("VmHWM"), more("VmRSS"));
            eprintln!("{provider}: {name} had {} KiB; at its peak {peak} KiB more, and {after} KiB more after", before >> 10);
            if peak << 10 > ROOM {
                over.push((provider, name, peak));
            }
        }
    }
    assert!(over.is_empty(), "KiB more: {over:?}");

    let error = client.put_file("wasm", "any", &file, repeated(GUEST_FILE_LIMIT + 1)).await.unwrap_err();
    assert!(error.to_string().contains("over"), "{error}");
    assert_eq!(*vendor.lock().unwrap(), Sent::default());
}
