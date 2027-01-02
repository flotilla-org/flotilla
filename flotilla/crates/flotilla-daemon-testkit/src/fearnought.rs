//! A host with Fearnought on its PATH: the server and its test feeder, built from the commit the
//! workspace locks, found by the host's discovery as a real host's PATH probe finds them.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

use async_trait::async_trait;
use flotilla_discovery_api::{EnvironmentAssertion, HostDetector, NoAnswer};
use flotilla_protocol::agent_choice::{FEARNOUGHT, FEARNOUGHT_PROGRAMS};
use flotilla_provider_runtime::{CommandRunner, EnvVars};
use tokio::sync::watch;

const TEST_FEEDER: &str = "fearnought-test-feeder";
const SDK_FEEDER: &str = "fearnought-claude-sdk-feeder";
const ACP_FEEDER: &str = "fearnought-acp-feeder";
/// Where the host has Claude Code.
pub const CLAUDE: &str = "/usr/bin/claude";

/// The built `fearnought` and `fearnought-test-feeder`, by program name: those Buck built for the
/// test, named in `FEARNOUGHT_TEST_BIN` and `FEARNOUGHT_TEST_FEEDER_BIN`, or under Cargo built
/// once per process.
pub fn binaries() -> &'static [(String, PathBuf)] {
    static BUILT: OnceLock<Vec<(String, PathBuf)>> = OnceLock::new();
    BUILT.get_or_init(|| {
        let given = [("fearnought", "FEARNOUGHT_TEST_BIN"), ("fearnought-test-feeder", "FEARNOUGHT_TEST_FEEDER_BIN")]
            .into_iter()
            // Buck's paths are relative to the tree's root; the daemon starts them from elsewhere.
            .map(|(name, variable)| {
                let given = std::env::var_os(variable).filter(|value| !value.is_empty())?;
                Some((name.to_owned(), std::path::absolute(given).expect("an absolute path")))
            })
            .collect::<Option<Vec<_>>>();
        if let Some(given) = given {
            return given;
        }
        let cargo = std::env::var_os("CARGO").expect("Cargo runs the tests that build Fearnought");
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let output = Command::new(cargo)
            .args([
                "build",
                "--locked",
                "--message-format=json",
                "-p",
                "fearnought",
                "--bin",
                "fearnought",
                "--bin",
                "fearnought-test-feeder",
            ])
            .arg("--manifest-path")
            .arg(&manifest)
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "build fearnought: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|message| {
                let executable = message.get("executable")?.as_str()?;
                let name = message.get("target")?.get("name")?.as_str()?;
                Some((name.to_owned(), PathBuf::from(executable)))
            })
            .collect()
    })
}

/// The host's PATH probe for Fearnought's programs, finding the built ones.
pub struct OnPath {
    /// Whether the feeders are there beside the server. The real harnesses' are stood in for by the
    /// test feeder.
    pub feeders: bool,
    /// Whether the test feeder is looked for by a [`PathProbe`] instead.
    pub late: bool,
    /// Claude Code's feeder, where a test runs one.
    pub claude_feeder: Option<PathBuf>,
    /// OpenCode's feeder, where a test runs one.
    pub opencode_feeder: Option<PathBuf>,
    /// The server there, where it is not the built one.
    pub server: Option<PathBuf>,
}

#[async_trait]
impl HostDetector for OnPath {
    async fn detect(&self, _runner: &dyn CommandRunner, _env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        let built = |name: &str| binaries().iter().find(|(built, _)| built == name).map(|(_, path)| path.clone());
        let claude = |name: &str| self.claude_feeder.clone().filter(|_| name == SDK_FEEDER);
        let opencode = |name: &str| self.opencode_feeder.clone().filter(|_| name == ACP_FEEDER);
        let server = |name: &str| self.server.clone().filter(|_| name == FEARNOUGHT);
        let stand_in =
            |name| server(name).or_else(|| built(name)).or_else(|| claude(name)).or_else(|| opencode(name)).unwrap_or_else(test_feeder);
        Ok(FEARNOUGHT_PROGRAMS
            .into_iter()
            .filter(|name| self.feeders || *name == FEARNOUGHT)
            .filter(|name| !self.late || *name != TEST_FEEDER)
            .map(|name| EnvironmentAssertion::binary(name, stand_in(name)))
            .collect())
    }
}

/// The built test feeder.
fn test_feeder() -> PathBuf {
    binaries().iter().find(|(name, _)| name == TEST_FEEDER).map(|(_, path)| path.clone()).expect("the test feeder is built")
}

/// Writes in `dir` a stand-in for Claude Code's feeder: the test feeder, on the thread that
/// feeder's arguments name.
pub fn claude_feeder(dir: &Path) -> PathBuf {
    let path = dir.join(SDK_FEEDER);
    let script = format!(
        r#"#!/bin/sh
for arg; do
    case "$before" in --session | --session-id) thread=$arg ;; esac
    before=$arg
done
exec '{}' --thread "$thread"
"#,
        test_feeder().display()
    );
    write_program(&path, &script)
}

/// Writes in `dir` a test feeder that runs the shell command `command` as it starts, as a harness
/// runs its agent's.
pub fn feeder_running(dir: &Path, command: &str) -> PathBuf {
    write_program(&dir.join(TEST_FEEDER), &format!("#!/bin/sh\n{command}\nexec '{}' \"$@\"\n", test_feeder().display()))
}

/// Writes in `dir` a stand-in for OpenCode's feeder: the test feeder, on the session its arguments
/// name or else a new one. It adds the key it was given, and its home, to [`opencode_starts`], and
/// leaves OpenCode's sessions in the home with no log of them, as a feeder before #6072 did. While
/// [`opencode_loads_fail`] has files, a start that continues a session takes one away and exits, as
/// one whose load of the session was cut off.
pub fn opencode_feeder(dir: &Path) -> PathBuf {
    let path = dir.join(ACP_FEEDER);
    let script = format!(
        r#"#!/bin/sh
thread=ses_new
for arg; do
    case "$before" in --thread) thread=$arg resumes=yes ;; --home) home=$arg ;; --key-file) key=$(cat "$arg") || exit ;; esac
    before=$arg
done
echo "$key $home" >> '{}'
mkdir -p "$home/data/opencode" && : >> "$home/data/opencode/opencode.db"
if [ "$resumes" ]; then
    for failing in '{}'/*; do
        [ -e "$failing" ] && rm "$failing" && echo 'the load was cut off' >&2 && exit 1
    done
fi
exec '{}' --thread "$thread"
"#,
        opencode_starts(dir).display(),
        opencode_loads_fail(dir).display(),
        test_feeder().display()
    );
    write_program(&path, &script)
}

/// Where the stand-in for OpenCode's feeder in `dir` writes a line for each of its starts.
pub fn opencode_starts(dir: &Path) -> PathBuf {
    dir.join("opencode-starts")
}

/// The directory with a file for each load of a session that the stand-in for OpenCode's feeder in
/// `dir` is to fail.
pub fn opencode_loads_fail(dir: &Path) -> PathBuf {
    dir.join("opencode-loads-fail")
}

/// What the host's PATH probe for a program answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProbeAnswer {
    /// None: the host is too loaded to finish it.
    Unanswered,
    Found,
    Absent,
}

/// The host's PATH probe for one program, which answers as a test says at the time.
pub struct PathProbe {
    program: &'static str,
    path: PathBuf,
    answer: watch::Receiver<ProbeAnswer>,
}

impl PathProbe {
    pub fn test_feeder(answer: watch::Receiver<ProbeAnswer>) -> Self {
        Self { program: TEST_FEEDER, path: test_feeder(), answer }
    }

    /// OpenCode's, there, which no test runs.
    pub fn opencode() -> Self {
        Self { program: "opencode", path: "/usr/bin/opencode".into(), answer: watch::channel(ProbeAnswer::Found).1 }
    }

    /// cleat's, there, which no test runs.
    pub fn cleat() -> Self {
        Self { program: "cleat", path: "/usr/bin/cleat".into(), answer: watch::channel(ProbeAnswer::Found).1 }
    }

    /// Claude Code's, which no test runs.
    pub fn claude(answer: watch::Receiver<ProbeAnswer>) -> Self {
        Self { program: "claude", path: CLAUDE.into(), answer }
    }
}

#[async_trait]
impl HostDetector for PathProbe {
    fn binary(&self) -> Option<&str> {
        Some(self.program)
    }

    async fn detect(&self, _runner: &dyn CommandRunner, _env: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        match *self.answer.borrow() {
            ProbeAnswer::Unanswered => Err(NoAnswer("the host is loaded".into())),
            ProbeAnswer::Found => Ok(vec![EnvironmentAssertion::binary(self.program, self.path.clone())]),
            ProbeAnswer::Absent => Ok(Vec::new()),
        }
    }
}

/// Ends the Fearnought servers a test daemon's host left running under `state`, as their host
/// going does, and returns once they have ended.
pub fn stop_servers(state: &Path) {
    let Ok(servers) = std::fs::read_dir(state.join("fearnought")) else { return };
    servers.flatten().for_each(|server| stop_server(&server.path()));
}

/// Ends the Fearnought server started in `dir`, if one runs, and returns once it has ended: the
/// directory records its process, and holds the locks beside its sockets, which it keeps until it
/// stops serving.
pub fn stop_server(dir: &Path) {
    let Ok(pid) = std::fs::read_to_string(dir.join("pid")) else { return };
    let locks = ["s.lock", "c.lock"].map(|lock| std::fs::File::open(dir.join(lock)));
    if Command::new("kill").arg(pid.trim()).status().is_ok_and(|status| status.success()) {
        for lock in locks.into_iter().flatten() {
            let _ = lock.lock();
        }
    }
}

/// The control socket of the vessel's server whose conversations are at `conversations` on this
/// host: beside it under a host-direct vessel, drydock's exposures and the dummy vendor's forwards.
pub fn control_socket(conversations: &Path) -> PathBuf {
    match conversations.extension().and_then(|extension| extension.to_str()) {
        Some("sock") => conversations.with_file_name("fearnought-control.sock"),
        Some(_) => conversations.with_extension("c"),
        None => conversations.with_file_name("c"),
    }
}

/// Makes the running server whose sockets are `conversations` and `control` one an older build
/// started (before #5547): it serves everything at `conversations` and has no control socket. The
/// server behind it goes on, its sockets moved aside. Dropped, it leaves `conversations` answering
/// nothing.
pub struct OneSocket(tokio::task::JoinHandle<()>);

impl OneSocket {
    pub fn of(conversations: &Path, control: &Path) -> Self {
        let aside = [conversations, control].map(|socket| {
            let mut aside = socket.as_os_str().to_owned();
            aside.push("-aside");
            let aside = PathBuf::from(aside);
            std::fs::rename(socket, &aside).expect("move a socket aside");
            aside
        });
        let listener = tokio::net::UnixListener::bind(conversations).expect("the one socket");
        Self(tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(carry(stream, aside.clone()));
            }
        }))
    }
}

impl Drop for OneSocket {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Carries a connection to the socket that serves the path its first request names.
async fn carry(mut from: tokio::net::UnixStream, [conversations, control]: [PathBuf; 2]) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut head = Vec::new();
    while !head.contains(&b'\n') {
        if !from.read_buf(&mut head).await.is_ok_and(|read| read > 0) {
            return;
        }
    }
    let path = String::from_utf8_lossy(&head).split(' ').nth(1).unwrap_or_default().to_owned();
    let socket = if path.starts_with("/feeders") { control } else { conversations };
    let Ok(mut to) = tokio::net::UnixStream::connect(socket).await else { return };
    if to.write_all(&head).await.is_ok() {
        let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
    }
}

/// Writes in `dir` a stand-in for a `fearnought` older than this flotilla: `serve` takes no
/// `--control-socket`. Run as anything but its help, it leaves the file `ran` beside it.
pub fn older_fearnought(dir: &Path) -> PathBuf {
    let ran = dir.join("ran");
    let script = format!(
        r#"#!/bin/sh
if [ "$*" = "serve --help" ]; then echo 'Usage: fearnought serve --socket <PATH>'; exit; fi
: >'{}'
exit 2
"#,
        ran.display()
    );
    write_program(&dir.join(FEARNOUGHT), &script)
}

/// Writes `script` as the program `path`, by a child: a process another test starts meanwhile
/// would inherit a file open here, and a file open for writing cannot be run.
fn write_program(path: &Path, script: &str) -> PathBuf {
    let written = Command::new("sh").args(["-c", r#"printf %s "$2" >"$1" && chmod 755 "$1""#, "sh"]).arg(path).arg(script).status();
    assert!(written.is_ok_and(|status| status.success()), "write {}", path.display());
    path.to_owned()
}

/// Fearnought's feeders directory: the one Buck gives the test in `FEARNOUGHT_TEST_FEEDERS`, or
/// under Cargo the one in the checkout of the commit the workspace locks.
pub fn feeders() -> &'static Path {
    static FEEDERS: OnceLock<PathBuf> = OnceLock::new();
    FEEDERS.get_or_init(|| {
        if let Some(feeders) = std::env::var_os("FEARNOUGHT_TEST_FEEDERS").filter(|value| !value.is_empty()) {
            return std::path::absolute(feeders).expect("an absolute path");
        }
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let output = Command::new(std::env::var_os("CARGO").expect("Cargo runs the tests that read Fearnought's feeders"))
            .args(["metadata", "--locked", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .output()
            .expect("cargo runs");
        assert!(output.status.success(), "cargo metadata: {}", String::from_utf8_lossy(&output.stderr));
        let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).expect("metadata");
        let packages = metadata["packages"].as_array().expect("packages");
        let server = packages.iter().find(|package| package["name"] == "fearnought").expect("fearnought is locked");
        let manifest = PathBuf::from(server["manifest_path"].as_str().expect("a manifest"));
        // crates/fearnought/Cargo.toml in the repository's checkout.
        manifest.ancestors().nth(3).expect("the checkout").join("feeders")
    })
}
