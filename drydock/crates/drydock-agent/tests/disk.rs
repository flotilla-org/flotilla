//! The room on a vessel's filesystems, with stand-in disks that fill and then
//! refuse the agent's writes as full ones do.
mod support;
use drydock_agent::{
    Agent, DiskReport, DiskWatch, ErrorKind, FileOptions, Filesystem, Holding, RESERVED_AGENT_DIRECTORY, Service, ServiceState,
    StandInDisk, TreeOptions,
};
use std::{path::PathBuf, sync::Arc, time::Duration};
use support::*;

const MIB: u64 = 1 << 20;

/// A vessel with everything on one disk, as a container has, and reserved
/// space on another.
struct Vessel {
    h: Harness,
    disk: Arc<StandInDisk>,
    reserved: Arc<StandInDisk>,
    workspace: PathBuf,
}
impl Vessel {
    async fn start() -> Self {
        let mut disks = None;
        let h = harness_with(false, "test-build", |guest, dir| {
            // The harness's directory is the vessel's; the reserved space is inside
            // it, as a mount would be.
            std::fs::create_dir_all(dir.join("reserved")).unwrap();
            std::fs::create_dir_all(dir.join("workspace")).unwrap();
            disks = Some((StandInDisk::new(dir, 100 * MIB), StandInDisk::new(dir.join("reserved"), 8 * MIB)));
            Agent::new(guest, "test-build".into(), dir.join("agent"))
                .with_reserved(Ok(dir.join("reserved")))
                .with_disk_period(Duration::from_millis(20))
        })
        .await;
        let (disk, reserved) = disks.unwrap();
        let workspace = h.dir.path().join("workspace");
        let watch = DiskWatch { workspace: Some(workspace.to_string_lossy().into()), low_percent: Some(20), low_bytes: Some(MIB) };
        let report = h.client.watch_disk(&watch).await.unwrap();
        assert_eq!(held(&report, Holding::Workspace).low, Some(false), "{report:?}");
        Self { h, disk, reserved, workspace }
    }
}
fn held(report: &DiskReport, holding: Holding) -> &Filesystem {
    report.filesystems.iter().find(|f| f.holds.contains(&holding)).unwrap_or_else(|| panic!("{holding:?} in {report:?}"))
}
/// The report once `check` holds for the workspace's filesystem.
async fn until(h: &Harness, check: impl Fn(&Filesystem) -> bool) -> Filesystem {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let report = h.client.disk().await.unwrap();
            let workspace = held(&report, Holding::Workspace);
            if check(workspace) {
                return workspace.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the report never said so")
}
/// The workspace crossings told so far, oldest first.
async fn told(h: &Harness) -> Vec<bool> {
    use http_body_util::BodyExt;
    let request = http::Request::get("/events").body(http_body_util::Full::new(bytes::Bytes::new())).unwrap();
    let mut body = h.raw.clone().send_request(request).await.unwrap().into_body();
    let mut text = Vec::new();
    // What is in the log comes at once; the stream then stays open.
    while let Ok(Some(Ok(frame))) = tokio::time::timeout(Duration::from_millis(200), body.frame()).await {
        text.extend_from_slice(&frame.into_data().unwrap_or_default());
    }
    String::from_utf8(text)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|record| record.to_string().contains("\"disk_space\"") && record.to_string().contains("\"workspace\""))
        .map(|record| record.to_string().contains("\"low\":true"))
        .collect()
}

// The facts are statvfs's own, a filesystem that holds several things is
// there once, and an agent given no reserved space says so and why.
#[tokio::test]
async fn sizes_are_those_of_the_real_filesystems() {
    let h = harness_with(false, "test-build", |guest, dir| {
        Agent::new(guest, "test-build".into(), dir.join("agent")).with_reserved(Err("this vessel has none".into()))
    })
    .await;
    let workspace = h.vessel();
    let watch = DiskWatch { workspace: Some(workspace.to_string_lossy().into()), ..DiskWatch::default() };
    let report = h.client.watch_disk(&watch).await.unwrap();
    assert!(report.read_at_ms.is_some());
    let stat = rustix::fs::statvfs(&workspace).unwrap();
    assert_eq!(held(&report, Holding::Workspace).size_bytes, Some(stat.f_blocks * stat.f_frsize));
    for holding in [Holding::Root, Holding::Workspace, Holding::AgentState] {
        let row = held(&report, holding);
        assert!(row.size_bytes.unwrap() >= row.used_bytes.unwrap() + row.free_bytes.unwrap(), "{row:?}");
        assert_eq!(report.filesystems.iter().filter(|f| f.holds.contains(&holding)).count(), 1);
    }
    let reserved = report.reserved.unwrap();
    assert_eq!((reserved.path, reserved.reason.as_deref()), (None, Some("this vessel has none")));
    let relative = DiskWatch { workspace: Some("work".into()), ..watch.clone() };
    assert_eq!(h.client.watch_disk(&relative).await.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    assert!(h.client.watch_disk(&DiskWatch { low_percent: Some(101), ..watch }).await.is_err());
}

// A disk that fills is told of once, before it is full, and told of again
// once it has room; while its size can't be read it is unknown, not zero.
#[tokio::test]
async fn a_filling_disk_warns_before_it_is_full() {
    let v = Vessel::start().await;
    let mut crossings = v.h.client.disk_crossings();
    crossings.borrow_and_update();
    v.disk.fill(70 * MIB).unwrap();
    until(&v.h, |f| f.used_bytes == Some(70 * MIB)).await;
    assert_eq!(told(&v.h).await, [] as [bool; 0]);

    v.disk.fill(15 * MIB).unwrap();
    tokio::time::timeout(Duration::from_secs(10), crossings.changed()).await.expect("a crossing").unwrap();
    let low = until(&v.h, |f| f.low == Some(true)).await;
    assert_eq!((low.size_bytes, low.free_bytes, low.low_below_bytes), (Some(100 * MIB), Some(15 * MIB), Some(20 * MIB)));
    assert_eq!(low.holds, [Holding::Workspace, Holding::AgentState]);

    v.disk.set_readable(false);
    let unknown = until(&v.h, |f| f.error.is_some()).await;
    assert_eq!((unknown.size_bytes, unknown.used_bytes, unknown.free_bytes, unknown.low), (None, None, None, None));
    v.disk.set_readable(true);
    until(&v.h, |f| f.low == Some(true)).await;
    assert_eq!(told(&v.h).await, [true], "an unreadable disk is no crossing");

    v.disk.empty(50 * MIB);
    until(&v.h, |f| f.low == Some(false)).await;
    assert_eq!(told(&v.h).await, [true, false]);
}

// With the workspace full, as a build leaves it, nothing more is written
// there, whichever way it comes, while a credential goes to the reserved path
// and a service is started, found and stopped by its record there.
#[tokio::test]
async fn the_reserved_path_takes_writes_while_the_workspace_is_full() {
    let v = Vessel::start().await;
    let reserved = PathBuf::from(v.h.client.disk().await.unwrap().reserved.unwrap().path.expect("reserved space"));
    v.disk.fill(v.disk.free()).unwrap();
    let options = FileOptions { mode: Some(0o600), ..FileOptions::default() };
    let full = |error: std::io::Error| assert_eq!(kind(&error), ErrorKind::StorageFull, "{error}");

    let old = v.workspace.join("credential");
    std::fs::write(&old, "old").unwrap();
    full(v.h.client.write_bytes(&old, "new", &options).await.unwrap_err());
    assert_eq!(std::fs::read(&old).unwrap(), b"old", "a refused write changes nothing");
    full(v.h.client.upload(&sha256(b"blob"), 4, &b"blob"[..]).await.unwrap_err());
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(5);
    header.set_mode(0o644);
    tar.append_data(&mut header, "file", &b"bytes"[..]).unwrap();
    let archive = tar.into_inner().unwrap();
    let tree = TreeOptions { sha256: sha256(&archive), ..TreeOptions::default() };
    full(v.h.client.unpack(&v.workspace.join("tree"), std::io::Cursor::new(archive), &tree).await.unwrap_err());
    assert_eq!(v.disk.free(), 0, "what was refused took nothing");

    let credential = reserved.join("credential");
    v.h.client.write_bytes(&credential, "secret", &options).await.unwrap();
    assert_eq!(std::fs::read(&credential).unwrap(), b"secret");
    assert!(v.reserved.free() < 8 * MIB);

    // The disk has no room for its log, so its output is lost, not the service.
    let service = Service { program: "/bin/sleep".into(), args: vec!["600".into()], ..Service::default() };
    let started = v.h.client.put_service("sleeper", &service).await.unwrap();
    assert!(reserved.join(RESERVED_AGENT_DIRECTORY).join("services/sleeper.json").exists());
    assert_eq!(v.h.client.services().await.unwrap(), std::slice::from_ref(&started));
    assert_eq!(v.h.client.put_service("sleeper", &service).await.unwrap().pid, started.pid, "it is found by its record");
    let stopped = v.h.client.remove_service("sleeper", None).await.unwrap();
    assert!(matches!(stopped.state, ServiceState::Exited { .. }));
    assert!(v.h.client.services().await.unwrap().is_empty());

    // The reserved space is as finite as any.
    v.reserved.fill(v.reserved.free()).unwrap();
    full(v.h.client.write_bytes(&credential, "newer", &options).await.unwrap_err());
}

// A record outlives the reserved space, which a reboot empties, and an older
// one left on the disk never passes for a service that could not be recorded
// there.
#[tokio::test]
async fn a_service_record_is_on_the_disk_too_when_it_has_room() {
    let v = Vessel::start().await;
    let own = v.h.dir.path().join("reserved").join(RESERVED_AGENT_DIRECTORY).join("services/job.json");
    let service = |argument: &str| Service { program: "/bin/sleep".into(), args: vec![argument.into()], ..Service::default() };
    let first = v.h.client.put_service("job", &service("600")).await.unwrap();
    std::fs::remove_file(&own).unwrap();
    assert_eq!(v.h.client.service("job").await.unwrap().pid, first.pid);
    v.h.client.remove_service("job", None).await.unwrap();

    v.h.client.put_service("job", &service("0")).await.unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while v.h.client.service("job").await.unwrap().state == ServiceState::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    v.disk.fill(v.disk.free()).unwrap();
    let second = v.h.client.put_service("job", &service("601")).await.unwrap();
    assert_eq!(v.h.client.service("job").await.unwrap().pid, second.pid);
    std::fs::remove_file(&own).unwrap();
    let error = v.h.client.service("job").await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "the first service's record is not taken for the second's");
    rustix::process::kill_process(rustix::process::Pid::from_raw(second.pid as i32).unwrap(), rustix::process::Signal::KILL).unwrap();
}
