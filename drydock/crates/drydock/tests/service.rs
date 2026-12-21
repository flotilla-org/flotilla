//! drydockd as a service manager runs it: started on a socket it is handed, told ready, reloading
//! and stopping over the notify socket, reloading its own configuration on SIGHUP.
#![cfg(target_os = "linux")]
use drydock::{api::ProviderApi, client::Client};
use std::{
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::Stdio,
};
#[path = "../../drydock-host/tests/support/local.rs"]
mod local;

fn providers(names: &[&str]) -> String {
    names.iter().map(|name| format!("[providers.{name}]\nmodule = \"reference\"\ncredential = {{ env = \"PATH\" }}\n")).collect()
}

/// The service manager's side: the API socket it holds, and the notify socket it hears on.
struct Manager {
    notify: tokio::net::UnixDatagram,
    daemon: tokio::process::Child,
}

impl Manager {
    /// Start drydockd as socket activation does: `socket` bound here and passed as descriptor 3,
    /// `LISTEN_PID` naming the process it execs into.
    fn start(dir: &Path, config: &Path, socket: &Path, host: &Path) -> Self {
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        let notify_path = dir.join("notify");
        let notify = tokio::net::UnixDatagram::bind(&notify_path).unwrap();
        let fd = listener.as_raw_fd();
        let mut command = std::process::Command::new("sh");
        command
            .args(["-c", "export LISTEN_PID=$$ LISTEN_FDS=1; exec \"$0\" \"$@\"", env!("CARGO_BIN_EXE_drydockd")])
            .arg("--config")
            .arg(config)
            .arg("--socket")
            .arg(socket)
            .arg("--external-host")
            .arg(host)
            .env("NOTIFY_SOCKET", &notify_path)
            .stdin(Stdio::null());
        // SAFETY: dup2 and fcntl are async-signal-safe and touches only the child's descriptor table.
        unsafe {
            command.pre_exec(move || {
                // dup2 onto itself leaves close-on-exec set.
                let passed = if fd == 3 { libc::fcntl(3, libc::F_SETFD, 0) } else { libc::dup2(fd, 3) };
                if passed < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
            });
        }
        let daemon = tokio::process::Command::from(command).spawn().unwrap();
        drop(listener);
        Self { notify, daemon }
    }

    /// The next state drydockd tells; its exit before then fails the test.
    async fn heard(&mut self) -> String {
        let mut buffer = vec![0; 4096];
        tokio::select! {
            received = self.notify.recv(&mut buffer) => String::from_utf8(buffer[..received.unwrap()].to_vec()).unwrap(),
            status = self.daemon.wait() => panic!("drydockd exited: {status:?}"),
        }
    }

    fn signal(&self, signal: i32) {
        // SAFETY: the pid is our live child's.
        assert_eq!(unsafe { libc::kill(self.daemon.id().unwrap() as i32, signal) }, 0);
    }
}

async fn listed(socket: &Path) -> Vec<String> {
    Client::local(socket).unwrap().providers().await.unwrap().into_iter().map(|declaration| declaration.provider).collect()
}

// Reloading keeps the process and its socket: a configuration that reads replaces the running one;
// one that does not is refused, with its reason, and the running one keeps serving.
#[tokio::test]
async fn drydockd_serves_its_passed_socket_and_reloads_its_own_configuration() {
    let dir = tempfile::Builder::new().prefix("dd.").tempdir_in("/tmp").unwrap();
    let (host, task) = local::reference(dir.path()).await;
    let config = dir.path().join("drydock.toml");
    std::fs::write(&config, providers(&["demo"])).unwrap();
    let run = dir.path().join("run");
    drydock::local::private_dir(&run).unwrap();
    let socket = run.join("drydock.sock");
    let mut manager = Manager::start(dir.path(), &config, &socket, &host);
    let pid = manager.daemon.id();

    assert_eq!(manager.heard().await, "READY=1");
    assert_eq!(listed(&socket).await, ["demo"]);

    std::fs::write(&config, providers(&["demo", "second"])).unwrap();
    manager.signal(libc::SIGHUP);
    assert!(manager.heard().await.starts_with("RELOADING=1\nMONOTONIC_USEC="));
    assert_eq!(manager.heard().await, "READY=1");
    assert_eq!(listed(&socket).await, ["demo", "second"]);
    assert_eq!(manager.daemon.id(), pid, "a reload keeps the process");

    std::fs::write(&config, "[providers.broken]\n").unwrap();
    manager.signal(libc::SIGHUP);
    assert!(manager.heard().await.starts_with("RELOADING=1"));
    let refused = manager.heard().await;
    assert!(
        refused.starts_with("STATUS=reload refused: invalid provider TOML configuration") && refused.ends_with("\nREADY=1"),
        "{refused}"
    );
    assert_eq!(listed(&socket).await, ["demo", "second"]);

    manager.signal(libc::SIGTERM);
    assert_eq!(manager.heard().await, "STOPPING=1");
    assert!(manager.daemon.wait().await.unwrap().success());
    assert!(socket.exists(), "the socket is the service manager's to remove");
    task.abort();
}

// The check fleet-install runs before a roll reads the configuration as a start does, and starts nothing.
#[tokio::test]
async fn check_reads_the_configuration_and_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("drydock.toml");
    let socket = dir.path().join("run").join("drydock.sock");
    let check = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_drydockd"))
            .arg("--config")
            .arg(&config)
            .arg("--socket")
            .arg(&socket)
            .arg("--check")
            .output()
            .unwrap()
    };
    std::fs::write(&config, providers(&["demo"])).unwrap();
    assert!(check().status.success());
    std::fs::write(&config, "[providers.broken]\n").unwrap();
    let refused = check();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("invalid provider TOML configuration"), "{refused:?}");
    assert!(!dir.path().join("run").exists(), "the check made drydockd's run directory");
}
