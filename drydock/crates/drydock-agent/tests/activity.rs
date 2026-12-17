//! Process activity through the typed client: real processes behind a real
//! agent that samples every few hundred milliseconds. Only Linux is observed.
#![cfg(target_os = "linux")]
mod support;
use drydock_agent::{Activity, Agent, Exec, ExecEvent, ProcessTree, Service};
use std::time::Duration;
use support::*;

const WAIT: Duration = Duration::from_secs(20);
const BUSY: &str = "while :; do :; done";

async fn sampling() -> Harness {
    harness_with(false, "test-build", |guest, dir| {
        Agent::new(guest, "test-build".into(), dir.join("agent")).with_activity_period(Duration::from_millis(200))
    })
    .await
}
/// The first sample after one taken after `after` in which `found` finds a tree.
async fn sample_with(h: &Harness, after: u64, found: impl Fn(&Activity) -> bool) -> Activity {
    tokio::time::timeout(WAIT, async {
        loop {
            let activity = h.client.activity().await.unwrap();
            assert!(activity.observed);
            if activity.sampled_at_ms.is_some_and(|at| at > after) && found(&activity) {
                return activity;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("no sample found the trees")
}
fn tree(activity: &Activity, by: impl Fn(&ProcessTree) -> bool) -> Option<&ProcessTree> {
    activity.trees.iter().find(|tree| by(tree))
}

// A tree spinning on the CPU used some within the window and is active as of
// that sample; a sleeping one, seen across the whole window, used none.
#[tokio::test]
async fn a_busy_tree_uses_cpu_in_the_window_and_a_sleeping_one_does_not() {
    let h = sampling().await;
    let busy = h.client.spawn(Exec::new("/bin/sh", ["-c", BUSY])).await.unwrap();
    let sleeping = h.client.spawn(Exec::new("sleep", ["60"])).await.unwrap();
    let both = |a: &Activity| [busy.id(), sleeping.id()].iter().all(|id| tree(a, |t| t.process.as_deref() == Some(id)).is_some());
    // Both were already in the sample before this one, so the window holds no start-up.
    let first = sample_with(&h, 0, both).await;
    let activity = sample_with(&h, first.sampled_at_ms.unwrap(), both).await;
    let busy_tree = tree(&activity, |t| t.pid == busy.pid()).unwrap();
    let sleeping_tree = tree(&activity, |t| t.pid == sleeping.pid()).unwrap();
    assert!(busy_tree.window_cpu_ms.unwrap() > 0, "{busy_tree:?}");
    assert_eq!(busy_tree.last_active_at_ms, activity.sampled_at_ms);
    assert_eq!(sleeping_tree.window_cpu_ms, Some(0), "{sleeping_tree:?}");
    assert_eq!(sleeping_tree.argv, ["sleep", "60"]);
    busy.remove().await.unwrap();
    sleeping.remove().await.unwrap();
}

// A service's tree names it. A process detached from one the agent started,
// as `nohup` leaves it, is a tree of its own once its starter exits, and
// names neither.
#[tokio::test]
async fn a_service_names_its_tree_and_a_detached_process_is_a_tree_of_its_own() {
    let h = sampling().await;
    let starter =
        h.client.spawn(Exec::new("/bin/sh", ["-c", &format!("nohup /bin/sh -c '{BUSY}' >/dev/null 2>&1 & echo $!")])).await.unwrap();
    let mut output = starter.output().await.unwrap();
    let Ok(Some(ExecEvent::Stdout(line))) = output.next().await else { panic!("the starter printed no PID") };
    let detached: u32 = std::str::from_utf8(&line).unwrap().trim().parse().unwrap();
    while !matches!(output.next().await, Ok(Some(ExecEvent::Exit(_)) | None) | Err(_)) {}
    let service = Service { program: "sleep".into(), args: vec!["60".into()], ..Service::default() };
    let service_pid = h.client.put_service("napper", &service).await.unwrap().pid;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let activity = sample_with(&h, now, |a| tree(a, |t| t.pid == service_pid).is_some()).await;
    let napper = tree(&activity, |t| t.pid == service_pid).unwrap();
    assert_eq!((napper.process.as_deref(), napper.service.as_deref()), (None, Some("napper")));
    let orphan = tree(&activity, |t| t.pid == detached).expect("the detached process is a tree");
    assert_eq!((orphan.process.as_deref(), orphan.service.as_deref(), orphan.processes), (None, None, 1));
    assert_eq!(orphan.argv, ["/bin/sh", "-c", BUSY]);
    assert!(tree(&activity, |t| t.pid == starter.pid()).is_none());
    rustix::process::kill_process(rustix::process::Pid::from_raw(detached as i32).unwrap(), rustix::process::Signal::KILL).unwrap();
    h.client.remove_service("napper", None).await.unwrap();
}

// A root whose name holds parentheses and spaces, which `/proc/<pid>/stat`
// prints unescaped, is still read as one tree.
#[tokio::test]
async fn a_root_named_with_parentheses_is_a_tree() {
    let h = sampling().await;
    // A script, whose process the kernel names after its file: a copied
    // binary may be a multi-call one that only runs under its own name.
    let program = h.vessel().join("nap) (1");
    std::fs::write(&program, "#!/bin/sh\nsleep 60\n").unwrap();
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let program = program.to_str().unwrap().to_owned();
    let napping = h.client.spawn(Exec::new(&program, Vec::<String>::new())).await.unwrap();
    let activity = sample_with(&h, 0, |a| tree(a, |t| t.pid == napping.pid()).is_some()).await;
    let napper = tree(&activity, |t| t.pid == napping.pid()).unwrap();
    assert_eq!((napper.process.as_deref(), &napper.argv[..]), (Some(napping.id()), &["/bin/sh".to_owned(), program][..]));
    napping.remove().await.unwrap();
}
