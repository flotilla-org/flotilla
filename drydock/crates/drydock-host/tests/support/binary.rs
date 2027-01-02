//! The drydock-host binary on its own, with a folder that holds the reference provider's files.
#![allow(dead_code)]
use crate::local;
use drydock::{HostConnection, client::Client};
use drydock_protocol::Run;
use std::{path::PathBuf, process::Stdio};
use tokio::io::{AsyncBufReadExt, BufReader};

pub struct Binary {
    pub dir: tempfile::TempDir,
    pub process: tokio::process::Child,
    pub client: Client,
    pub connection: HostConnection,
}
impl Binary {
    /// On Unix over loopback TCP with its bearer; on Windows over its named
    /// pipe, which only this account may open.
    pub async fn start() -> Self {
        let dir = local::private_dir();
        std::fs::create_dir(dir.path().join("files")).unwrap();
        for (run, variable, _) in forms() {
            let (Run::Native { file } | Run::Wasm { file, .. }) = run else { unreachable!() };
            std::fs::write(dir.path().join("files").join(file), part(variable)).unwrap();
        }
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_drydock-host"));
        command
            .env("DRYDOCK_PROVIDER_FILES", dir.path().join("files"))
            .env("DRYDOCK_ROOT", dir.path().join("own"))
            .env("RUST_LOG", "info")
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        let (process, connection, client) = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            drop(listener);
            let token_file = dir.path().join("token");
            let mut process = command.args(["--tcp", &url["http://".len()..], "--token-file"]).arg(&token_file).spawn().unwrap();
            serving(&mut process).await;
            let bearer = drydock_protocol::Secret::new(tokio::fs::read_to_string(&token_file).await.unwrap().trim());
            let client = Client::external(&url, bearer).unwrap();
            (process, HostConnection::External { url, token_file }, client)
        };
        #[cfg(windows)]
        let (process, connection, client) = {
            let pipe = local::endpoint(dir.path(), "host");
            let mut process = command.arg("--pipe").arg(&pipe).spawn().unwrap();
            serving(&mut process).await;
            let client = Client::local(&pipe).unwrap();
            (process, HostConnection::ExternalUnix { path: pipe }, client)
        };
        Self { dir, process, client, connection }
    }
    pub fn file(&self, run: &Run) -> PathBuf {
        let (Run::Native { file } | Run::Wasm { file, .. }) = run else { panic!("compiled in") };
        self.dir.path().join("files").join(file)
    }
}
/// Returns when the host's log says that it takes connections, and passes its log on.
async fn serving(process: &mut tokio::process::Child) {
    let mut log = BufReader::new(process.stderr.take().unwrap()).lines();
    while let Some(line) = log.next_line().await.unwrap() {
        eprintln!("{line}");
        if line.ends_with(drydock_host::SERVING) {
            tokio::spawn(async move {
                while let Ok(Some(line)) = log.next_line().await {
                    eprintln!("{line}");
                }
            });
            return;
        }
    }
    panic!("drydock-host ended before it served");
}
/// The provider file Buck built and named in `variable`.
pub fn part(variable: &str) -> Vec<u8> {
    std::fs::read(std::env::var_os(variable).expect("run by Buck, which builds the provider files")).unwrap()
}
pub fn native() -> Run {
    Run::Native { file: "reference".into() }
}
pub fn wasm() -> Run {
    serde_json::from_value(serde_json::json!({"as": "wasm", "file": "reference.wasm"})).unwrap()
}
/// How a provider file runs, and the variables that name its first and second version.
pub fn forms() -> Vec<(Run, &'static str, &'static str)> {
    vec![
        (native(), "DRYDOCK_TEST_PART", "DRYDOCK_TEST_PART_SECOND"),
        // Nothing builds one there yet (buck2/gen_first_party.py).
        #[cfg(not(windows))]
        (wasm(), "DRYDOCK_TEST_PART_WASM", "DRYDOCK_TEST_PART_WASM_SECOND"),
    ]
}
