//! drydockd's hosts end with it, with what they started. The host is the real one, behind a wrapper
//! that first starts a child, which connects to the test so that the test sees its end.
use drydock::{api::ProviderApi, client::Client, local};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    net::{TcpListener, TcpStream},
    process::{Child, Command},
};

const HOLD: &str = "DRYDOCK_TEST_HOLD";
const WITHIN: Duration = Duration::from_secs(30);

/// Not a test of its own: the host's child, connected until it ends.
#[test]
fn hold() {
    let Some(address) = std::env::var_os(HOLD) else { return };
    let mut test = std::net::TcpStream::connect(address.to_str().unwrap()).unwrap();
    let _ = std::io::Read::read(&mut test, &mut [0]);
}

async fn soon<T>(what: &str, event: impl Future<Output = T>) -> T {
    tokio::time::timeout(WITHIN, event).await.unwrap_or_else(|_| panic!("not within {WITHIN:?}: {what}"))
}
/// Waits for the process at the other end of `connection` to end.
async fn ended(what: &str, mut connection: impl AsyncRead + Unpin) {
    // Windows resets the connection of a process it ends.
    if let Ok(read) = soon(what, connection.read(&mut [0])).await {
        assert_eq!(read, 0, "{what}");
    }
}

/// The host drydockd is told to run.
fn wrapper(dir: &Path) -> PathBuf {
    let (name, script) = if cfg!(windows) {
        ("host.cmd", "@echo off\r\nstart /b \"\" \"%TEST_BIN%\" hold --exact --nocapture\r\n\"%REAL_HOST%\" %*\r\n")
    } else {
        ("host.sh", "#!/bin/sh\n\"$TEST_BIN\" hold --exact --nocapture &\nexec \"$REAL_HOST\" \"$@\"\n")
    };
    let path = dir.join(name);
    std::fs::write(&path, script).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
    path
}
fn real_host() -> PathBuf {
    let host = std::env::var_os("DRYDOCK_TEST_HOST_BIN")
        .filter(|value| !value.is_empty())
        .map(|host| std::path::absolute(host).unwrap())
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_BIN_EXE_drydockd")).with_file_name(format!("drydock-host{}", std::env::consts::EXE_SUFFIX))
        });
    assert!(host.is_file(), "{} is missing: run this test with Buck, which builds it", host.display());
    host
}

/// drydockd, serving, with a supervised host; and a connection to each of that host and its child.
async fn started(dir: &Path) -> (Child, impl AsyncRead + Unpin + use<>, TcpStream) {
    let test = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = dir.join("drydock.toml");
    std::fs::write(&config, "[providers.reference]\nmodule = \"reference\"\ncredential = { env = \"PATH\" }\n").unwrap();
    let socket = dir.join("run").join("drydock.sock");
    let drydockd = Command::new(env!("CARGO_BIN_EXE_drydockd"))
        .arg("--config")
        .arg(&config)
        .arg("--socket")
        .arg(&socket)
        .env("DRYDOCK_HOST_BIN", wrapper(dir))
        .env("DRYDOCK_TYPESCRIPT_HOST_BIN", dir.join("none"))
        .env("DRYDOCK_PYTHON_HOST_BIN", dir.join("none"))
        .env("TEST_BIN", std::env::current_exe().unwrap())
        .env("REAL_HOST", real_host())
        .env(HOLD, test.local_addr().unwrap().to_string())
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    // drydockd first runs the host to ask what it can do, and ends it.
    let (asked, _) = soon("the host asked what it can do", test.accept()).await.unwrap();
    ended("that host's child ends", asked).await;
    let (child, _) = soon("the supervised host", test.accept()).await.unwrap();
    let api = Client::local(local::api_endpoint(&socket)).unwrap();
    // On Unix its socket is bound before its hosts start, so this waits there for the answer. On
    // Windows its pipe comes after them, and nothing says when.
    #[cfg(windows)]
    soon("drydockd has its pipe", async {
        while api.providers().await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    soon("drydockd serves", api.providers()).await.unwrap();
    let endpoint = local::endpoint(&dir.join("run").join("hosts"), "rust");
    #[cfg(unix)]
    let host = tokio::net::UnixStream::connect(endpoint).await.unwrap();
    #[cfg(windows)]
    let host = loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(&endpoint) {
            // ERROR_PIPE_BUSY: between one connection and the server's next instance.
            Err(error) if error.raw_os_error() == Some(231) => tokio::time::sleep(Duration::from_millis(20)).await,
            opened => break opened.unwrap(),
        }
    };
    (drydockd, host, child)
}
fn scratch() -> tempfile::TempDir {
    // Short: a Unix socket's path is.
    let builder = tempfile::Builder::new().prefix("dd.").to_owned();
    if cfg!(unix) { builder.tempdir_in("/tmp") } else { builder.tempdir() }.unwrap()
}

#[tokio::test]
async fn a_host_and_its_child_end_with_a_drydockd_killed_outright() {
    let dir = scratch();
    let (mut drydockd, host, child) = started(dir.path()).await;
    drydockd.kill().await.unwrap();
    ended("the host ends", host).await;
    ended("the host's child ends", child).await;
}

// A drydockd that is asked to stop has no host left when it exits.
#[cfg(unix)]
#[tokio::test]
async fn a_stopped_drydockd_leaves_no_host() {
    let dir = scratch();
    let (mut drydockd, host, child) = started(dir.path()).await;
    // SAFETY: the pid is our live child's.
    assert_eq!(unsafe { libc::kill(drydockd.id().unwrap() as i32, libc::SIGTERM) }, 0);
    assert!(soon("drydockd exits", drydockd.wait()).await.unwrap().success());
    ended("the host ends", host).await;
    ended("the host's child ends", child).await;
}

// With the guardian killed too, nothing is left to end the host: the next drydockd does, and has
// one of its own.
#[cfg(unix)]
#[tokio::test]
async fn a_host_left_by_two_kills_ends_with_the_next_drydockd() {
    let dir = scratch();
    let (mut drydockd, host, child) = started(dir.path()).await;
    let processes = Command::new("ps").args(["-A", "-o", "pid=,ppid=,args="]).output().await.unwrap();
    let mine = drydockd.id().unwrap().to_string();
    let guardians: Vec<i32> = String::from_utf8_lossy(&processes.stdout)
        .lines()
        .filter(|line| line.contains("helper-guardian") && line.split_whitespace().nth(1) == Some(&mine))
        .map(|line| line.split_whitespace().next().unwrap().parse().unwrap())
        .collect();
    let [guardian] = guardians[..] else { panic!("guardians of {mine}: {guardians:?}") };
    // SAFETY: the pid is that of a child its live parent has not waited for.
    assert_eq!(unsafe { libc::kill(guardian, libc::SIGKILL) }, 0);
    drydockd.kill().await.unwrap();

    let _next = started(dir.path()).await;
    ended("the host left ends", host).await;
    ended("its child ends", child).await;
}
