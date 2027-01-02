//! The frozen upgrade path: hello, the resumable blob upload, activation and
//! confirmation, over plain HTTP/1.1, which every agent release serves the
//! same way. A released agent kept as a fixture is brought to the current
//! build by the current client, so a change that breaks the path fails here.
mod support;
use drydock_agent::{Agent, ArtifactSource, Client, Configuration, ErrorKind, Exec, Fetch, Platform, ProcessState, Unpack};
use drydock_transport::ByteStream;
use rigging_pinned_file::{Changed, PinnedFile};
use std::{
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};
use support::*;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The released agent named by `tests/fixtures/previous-agent.json` for this
/// platform, fetched from its tools image layer through an in-process agent's
/// own OCI fetch and kept in a store under Cargo's target directory, so a
/// later run reads it from the store's index. `DRYDOCK_PREVIOUS_AGENT` names
/// a local copy instead, for working offline; it must be that same release.
/// None on a platform the release was not built for.
async fn previous_agent() -> Option<Vec<u8>> {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/previous-agent.json")).expect("the previous-agent fixture is JSON");
    let platform = fixture["platforms"].get(Platform::current().to_string())?;
    let (layer, agent) = (platform["layer"].as_str().unwrap(), platform["agent"].as_str().unwrap());
    let binary = match std::env::var_os("DRYDOCK_PREVIOUS_AGENT") {
        Some(path) => std::fs::read(&path).unwrap_or_else(|e| panic!("DRYDOCK_PREVIOUS_AGENT {}: {e}", Path::new(&path).display())),
        None => {
            let store = Path::new(env!("CARGO_TARGET_TMPDIR")).join("previous-agent-store");
            let dir = tempfile::tempdir().unwrap();
            let (dialer, listener) = drydock_transport::memory();
            let fetcher = tokio::spawn(Agent::new(listener, "fetcher".into(), dir.path().join("agent")).with_store(store).run());
            let client = Client::connect(dialer.connect().await.unwrap(), "fetcher").await.unwrap();
            let source = ArtifactSource::Oci {
                registry: fixture["registry"].as_str().unwrap().into(),
                repository: fixture["repository"].as_str().unwrap().into(),
                credential: None,
            };
            let fetched = client.fetch_artifact(layer, &Fetch { sources: vec![source], unpack: Unpack::TarGz }).await.unwrap_or_else(|e| {
                panic!(
                    "fetch the previous release's agent ({}): {e}; set DRYDOCK_PREVIOUS_AGENT to a local copy to work offline",
                    fixture["release"]
                )
            });
            fetcher.abort();
            std::fs::read(fetched.artifact.path.join("opt/drydock/drydock-agent")).unwrap()
        }
    };
    assert_eq!(sha256(&binary), agent, "the previous agent is not the release the fixture names");
    Some(binary)
}

/// An agent installed as the tools layer installs it, started on `socket`.
fn vessel(dir: &Path, binary: &[u8]) -> (PathBuf, PathBuf, tokio::process::Child) {
    let install_dir = dir.join("opt/drydock");
    std::fs::create_dir_all(&install_dir).unwrap();
    let executable = install(&install_dir.join("drydock-agent"), binary);
    let socket = dir.join("agent.sock");
    let child = start_agent(&executable, &socket);
    (executable, socket, child)
}

// The released agent answers hello over HTTP/1.1, takes the current build as
// a resumable blob, activates it and re-execs in the same process, and the
// candidate it becomes is confirmed: hello through confirm, then the current
// wire on the same connection. A second contact finds the current build and
// uploads nothing.
#[tokio::test]
async fn a_released_agent_is_upgraded_from_hello_through_confirm() {
    let Some(previous) = previous_agent().await else {
        eprintln!("no previous release of the agent for {}; skipping", Platform::current());
        return;
    };
    let current = agent_binary();
    assert_ne!(sha256(&previous), sha256(&current));
    let dir = tempfile::tempdir().unwrap();
    let (executable, socket, mut child) = vessel(dir.path(), &previous);
    let pid = child.id();
    drop(connect(&socket, "").await);
    let client = Client::connect_current(|| dial(&socket), &Platform::current(), &current[..], Duration::from_secs(30)).await.unwrap();
    assert!(client.is_compatible());
    assert_eq!(client.hello().fingerprint, sha256(&current));
    assert!(!client.hello().probation, "the candidate is confirmed");
    client.configure(Configuration::default()).await.unwrap();
    assert_eq!(std::fs::read(&executable).unwrap(), current, "confirmation installs the current build");
    assert_eq!(std::fs::read(executable.with_extension("prev")).unwrap(), previous);
    assert_eq!(child.id(), pid, "the agent re-execs in place");
    assert!(child.try_wait().unwrap().is_none());
    let boot = client.hello().boot_id.clone();
    drop(client);
    let again = Client::connect_current(|| dial(&socket), &Platform::current(), &current[..], Duration::from_secs(10)).await.unwrap();
    assert_eq!(again.hello().boot_id, boot, "a matching hello needs no upgrade");
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// The released agent takes the packed build as it takes any: it activates the digest of the file it was
// sent, and what then answers in the same process, and is confirmed and installed, is the agent packed in
// it. A second contact sends nothing, as hello is compared with that agent and not with the file.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_released_agent_is_upgraded_to_a_packed_build() {
    let Some(previous) = previous_agent().await else {
        eprintln!("no previous release of the agent for {}; skipping", Platform::current());
        return;
    };
    let packed = packed_agent();
    let dir = tempfile::tempdir().unwrap();
    let build = PinnedFile::new(dir.path().join("build"));
    std::fs::write(build.path(), &packed).unwrap();
    let (executable, socket, mut child) = vessel(dir.path(), &previous);
    let pid = child.id();
    drop(connect(&socket, "").await);
    let client = Client::connect_current(|| dial(&socket), &Platform::current(), &build, Duration::from_secs(30)).await.unwrap();
    assert!(client.is_compatible() && !client.hello().probation);
    assert_eq!(client.hello().fingerprint, becomes(&packed));
    client.configure(Configuration::default()).await.unwrap();
    assert_eq!(sha256(&std::fs::read(&executable).unwrap()), becomes(&packed), "confirmation installs the agent, not the packed file");
    assert_eq!(std::fs::read(executable.with_extension("prev")).unwrap(), previous);
    assert_eq!(child.id(), pid, "the agent re-execs in place");
    assert!(child.try_wait().unwrap().is_none());
    assert_eq!(leftovers(executable.parent().unwrap(), "drydock-agent.upgrade"), [""; 0]);
    let boot = client.hello().boot_id.clone();
    drop(client);
    let again = Client::connect_current(|| dial(&socket), &Platform::current(), &packed[..], Duration::from_secs(10)).await.unwrap();
    assert_eq!(again.hello().boot_id, boot, "a matching hello needs no upgrade");
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

/// A process that touches `done` once `gate` exists.
fn gated(gate: &Path, done: &Path) -> Exec {
    shell(&format!("while test ! -f '{}'; do sleep 0.01; done; touch '{}'", gate.display(), done.display()))
}

// Activation drains: the agent starts no more processes and waits for the
// running ones to exit before it re-execs, up to the limit the request
// gives. One that outlives the limit is named in the reply, and keeps running
// across the re-exec without its handle.
#[tokio::test]
async fn drain_waits_for_running_processes_and_reports_those_past_the_limit() {
    let binary = agent_binary();
    let dir = tempfile::tempdir().unwrap();
    let (_, socket, mut child) = vessel(dir.path(), &binary);
    let client = connect(&socket, &sha256(&binary)).await;
    let mut candidate = binary.clone();
    candidate.extend_from_slice(b"drained candidate");
    let digest = sha256(&candidate);
    client.upload(&digest, candidate.len() as u64, std::io::Cursor::new(candidate.clone())).await.unwrap();
    let (gate, marker) = (dir.path().join("gate"), dir.path().join("finished"));
    let short = client.spawn(gated(&gate, &marker)).await.unwrap();
    let observer = connect(&socket, &sha256(&binary)).await;
    let activation = tokio::spawn(async move { client.activate_upgrade_draining(&digest, Duration::from_secs(20)).await });
    // While draining, the agent refuses to start anything new.
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match observer.spawn(Exec::new("true", [""; 0])).await {
                Err(error) => break error,
                Ok(process) => {
                    let _ = process.remove().await;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    })
    .await
    .expect("a draining agent must refuse new processes");
    assert_eq!(kind(&refused), ErrorKind::Conflict, "{refused}");
    assert!(observer.process(short.id()).await.unwrap().info().await.unwrap().state == ProcessState::Running);
    assert!(!activation.is_finished(), "the reply waits for the running process");
    std::fs::write(&gate, []).unwrap();
    let activated = activation.await.unwrap().unwrap();
    assert!(marker.exists(), "the process ran to its end before the re-exec");
    assert_eq!(activated.running, vec![]);
    drop(observer);
    let upgraded = connect_compatible(&socket, &sha256(&candidate)).await;
    upgraded.confirm_upgrade().await.unwrap();
    let mut newer = candidate.clone();
    newer.extend_from_slice(b"past the limit");
    let digest = sha256(&newer);
    upgraded.upload(&digest, newer.len() as u64, std::io::Cursor::new(newer.clone())).await.unwrap();
    let (release, survivor) = (dir.path().join("release"), dir.path().join("survivor"));
    let long = upgraded.spawn(gated(&release, &survivor)).await.unwrap();
    let started = Instant::now();
    let activated = tokio::time::timeout(Duration::from_secs(20), upgraded.activate_upgrade_draining(&digest, Duration::from_millis(300)))
        .await
        .expect("the drain ends at its limit")
        .unwrap();
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert_eq!(activated.sha256, digest);
    assert_eq!(activated.running.len(), 1, "{activated:?}");
    assert_eq!((activated.running[0].id.as_str(), activated.running[0].program.as_str()), (long.id(), "/bin/sh"));
    drop(upgraded);
    let newest = connect_compatible(&socket, &sha256(&newer)).await;
    assert!(newest.processes().await.unwrap().is_empty(), "handles end with the agent that held them");
    std::fs::write(&release, []).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !survivor.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a process past the drain limit keeps running across the re-exec");
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// The hello fields of the frozen path keep their names and meanings over
// plain HTTP/1.1, as curl sees them. Fields can be added; these stay.
#[tokio::test]
async fn hello_keeps_its_fields_over_http1() {
    let binary = agent_binary();
    let dir = tempfile::tempdir().unwrap();
    let (_, socket, mut child) = vessel(dir.path(), &binary);
    drop(connect(&socket, "").await);
    let output = tokio::process::Command::new("curl")
        .args(["--silent", "--show-error", "--fail", "--http1.1", "--unix-socket"])
        .arg(&socket)
        .arg("http://agent/hello")
        .output()
        .await
        .expect("curl is required");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let hello: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(hello["fingerprint"], sha256(&binary));
    assert!(hello["features"].as_array().is_some_and(|f| f.iter().all(serde_json::Value::is_string)), "{hello}");
    let platform = Platform::current();
    assert_eq!(hello["platform"], serde_json::json!({"os": platform.os, "architecture": platform.architecture}));
    assert!(hello["boot_id"].as_str().is_some_and(|id| id.len() == 32), "{hello}");
    assert_eq!(hello["probation"], false);
    // The current wire on an HTTP/1.1 connection is an explicit upgrade.
    let output = tokio::process::Command::new("curl")
        .args(["--silent", "--http1.1", "--unix-socket"])
        .arg(&socket)
        .arg("http://agent/control")
        .output()
        .await
        .unwrap();
    let refusal: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((refusal["operation"].as_str(), refusal["status"].as_u64()), (Some("control.upgrade"), Some(400)), "{refusal}");
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// An upgrade cut off partway leaves an incomplete upload of the build; the
// next contact continues it from the offset the agent reports, over the
// frozen path, rather than being refused or starting again.
#[tokio::test]
async fn the_next_contact_resumes_a_partial_upload() {
    let current = agent_binary();
    let mut older = current.clone();
    older.extend_from_slice(b"older agent");
    let dir = tempfile::tempdir().unwrap();
    let (executable, socket, mut child) = vessel(dir.path(), &older);
    let client = connect(&socket, "").await;
    let digest = sha256(&current);
    let half = current.len() / 2;
    let _ = client.upload(&digest, current.len() as u64, std::io::Cursor::new(current[..half].to_vec())).await;
    assert_eq!(client.upload_offset(&digest).await.unwrap(), (half as u64, false));
    drop(client);
    let upgraded = Client::connect_current(|| dial(&socket), &Platform::current(), &current[..], Duration::from_secs(30)).await.unwrap();
    assert_eq!(upgraded.hello().fingerprint, digest);
    assert_eq!(std::fs::read(&executable).unwrap(), current);
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

/// A connection that counts what is written to it, keeping its start, and breaks once `limit` bytes
/// have been.
struct Cut {
    stream: tokio::net::UnixStream,
    limit: usize,
    written: Arc<Mutex<Written>>,
}
#[derive(Default)]
struct Written {
    bytes: usize,
    start: Vec<u8>,
}
impl AsyncRead for Cut {
    fn poll_read(mut self: Pin<&mut Self>, context: &mut Context<'_>, buffer: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}
impl AsyncWrite for Cut {
    fn poll_write(mut self: Pin<&mut Self>, context: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let left = self.limit - self.written.lock().unwrap().bytes;
        if left == 0 {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        let wrote = ready!(Pin::new(&mut self.stream).poll_write(context, &bytes[..bytes.len().min(left)]))?;
        let mut written = self.written.lock().unwrap();
        written.bytes += wrote;
        if written.start.len() < 4096 {
            written.start.extend_from_slice(&bytes[..wrote]);
        }
        Poll::Ready(Ok(wrote))
    }
    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

// A build sent from its file: an upload whose connection breaks partway is continued from what the
// agent holds, sending only the rest, and states its length as every released agent has been sent it.
#[tokio::test]
async fn an_upload_from_a_file_continues_where_its_connection_broke() {
    let current = agent_binary();
    let older = [current.as_slice(), b"older agent"].concat();
    let dir = tempfile::tempdir().unwrap();
    let build = PinnedFile::new(dir.path().join("build"));
    std::fs::write(build.path(), &current).unwrap();
    let (executable, socket, mut child) = vessel(dir.path(), &older);
    drop(connect(&socket, "").await);
    let attempt = async |limit| {
        let written = Arc::new(Mutex::new(Written::default()));
        let open = async || {
            let stream = tokio::net::UnixStream::connect(&socket).await?;
            Ok(Box::new(Cut { stream, limit, written: written.clone() }) as ByteStream)
        };
        let connected = Client::connect_current(open, &Platform::current(), &build, Duration::from_secs(30)).await;
        let written = std::mem::take(&mut *written.lock().unwrap());
        (connected, written.bytes, String::from_utf8_lossy(&written.start).to_lowercase())
    };
    let (broken, _, start) = attempt(current.len() / 2).await;
    assert!(broken.is_err());
    assert!(start.contains(&format!("\r\ncontent-length: {}\r\n", current.len())) && !start.contains("transfer-encoding"), "{start}");
    let held = connect(&socket, "").await.upload_offset(&sha256(&current)).await.unwrap();
    assert!(!held.1 && held.0 > current.len() as u64 / 4, "{held:?}");

    let rest = current.len() - held.0 as usize;
    let (connected, sent, start) = attempt(usize::MAX).await;
    assert_eq!(connected.unwrap().hello().fingerprint, sha256(&current));
    assert!(start.contains(&format!("\r\ncontent-length: {rest}\r\n")) && !start.contains("transfer-encoding"), "{start}");
    assert!((rest..rest + 16_384).contains(&sent), "{sent} bytes sent for the {rest} the agent did not hold");
    assert!(std::fs::read(&executable).unwrap() == current);
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}

// A build whose file changes under the host: the upload fails naming the file, having sent only bytes
// that were the build's, and the agent stays as it was. The file put back, the upload goes on from there.
#[tokio::test]
async fn a_build_whose_file_changed_is_never_sent() {
    let current = agent_binary();
    let older = [current.as_slice(), b"older agent"].concat();
    let dir = tempfile::tempdir().unwrap();
    let build = PinnedFile::new(dir.path().join("build"));
    std::fs::write(build.path(), &current).unwrap();
    build.contents().await.unwrap();
    let (executable, socket, mut child) = vessel(dir.path(), &older);
    drop(connect(&socket, "").await);
    let upgrade = async || Client::connect_current(|| dial(&socket), &Platform::current(), &build, Duration::from_secs(30)).await;
    let replace = |contents: &[u8]| {
        let other = dir.path().join("other");
        std::fs::write(&other, contents).unwrap();
        std::fs::rename(other, build.path()).unwrap();
    };
    let held = async || connect(&socket, "").await.upload_offset(&sha256(&current)).await.unwrap();

    replace(&older);
    let error = upgrade().await.err().unwrap();
    assert!(Changed::is(&error) && error.to_string().contains(&build.path().display().to_string()), "{error}");
    assert_eq!(held().await, (0, false));

    let mut edited = current.clone();
    let half = current.len() / 2;
    edited[half] ^= 1;
    replace(&edited);
    let error = upgrade().await.err().unwrap();
    assert!(Changed::is(&error), "{error}");
    let (sent, complete) = held().await;
    assert!(!complete && sent <= half as u64, "{sent} of {half} unchanged bytes");
    assert_eq!(connect(&socket, "").await.hello().fingerprint, sha256(&older));
    assert!(std::fs::read(&executable).unwrap() == older);

    replace(&current);
    assert_eq!(upgrade().await.unwrap().hello().fingerprint, sha256(&current));
    assert!(std::fs::read(&executable).unwrap() == current);
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
