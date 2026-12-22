//! A Docker Engine that carries a crew host, through drydockd's API: what its
//! instance sets for every crew, and what the engine says of each.
#![cfg(unix)]
#[path = "support/drydockd.rs"]
mod drydockd;
#[path = "support/engine.rs"]
mod engine;
#[path = "support/tender.rs"]
mod tender_support;
use drydock::{
    client::{Client, Error},
    daemon::ProviderApi,
};
use drydock_protocol::*;
use drydockd::Drydock;
use engine::Engine;
use futures::StreamExt;
use serde_json::{Value, json};
use std::time::Duration;
use tender_support::{eventually, private_dir};

const GIB: u64 = 1 << 30;
const PATIENCE: Duration = Duration::from_secs(20);

/// drydockd with one instance on `engine`, whose settings are its endpoint and `settings`.
async fn over(engine: &Engine, settings: &str) -> (Drydock, tempfile::TempDir) {
    let dir = private_dir();
    let socket = dir.path().join("engine.sock");
    engine.serve(&socket);
    let config = format!(
        "[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}', {settings}}}\n",
        socket.display()
    );
    (Drydock::start(&config, None).await, dir)
}
/// Makes a crew's container of 3 GiB, and answers why it failed if it was not made.
async fn make(client: &Client, label: &str, mounts: Value) -> Option<Error> {
    let image = json!({"provider": "engine", "id": "sha256:i", "platform": {"os": "linux", "architecture": "amd64"},
        "image_digest": "i", "tools_digest": "t"});
    let ask = json!({"label": label, "prepared": image, "size": {"cpus": 1.0, "memory_bytes": 3 * GIB}, "mounts": mounts});
    let failure = ProviderApi::provision(client, "engine", &serde_json::from_value(ask).unwrap()).await.unwrap_err();
    (failure.left == Left::None).then_some(failure.error)
}

// #5158: every container runs in the slice and with the CPU weight the
// instance sets, and inspect says so, with its limits, its memory use, and
// whether it was killed for memory, which it may outlive. Without a setting
// the engine is asked for nothing, and what the engine leaves out is absent.
#[tokio::test(flavor = "multi_thread")]
async fn a_crew_runs_as_its_instance_says_and_reports_its_memory() {
    let engine = Engine { stats: json!({"memory_stats": {"usage": 2 * GIB}}), ..Default::default() };
    let (drydock, _dir) = over(&engine, "slice='crews.slice', cpu_shares=512").await;
    let client = drydock.local();
    assert!(make(&client, "crew", json!([])).await.is_none());
    let mut expected = Resources {
        memory_bytes: Some(2 * GIB),
        memory_limit_bytes: Some(3 * GIB),
        swap_limit_bytes: Some(0),
        cpu_shares: Some(512),
        slice: Some("crews.slice".into()),
        out_of_memory: None,
        exit_code: None,
    };
    for (state, killed, code) in [
        (json!({"Status": "running"}), None, None),
        (json!({"Status": "running", "OOMKilled": false, "ExitCode": 0}), Some(false), None),
        (json!({"Status": "running", "OOMKilled": true, "ExitCode": 0}), Some(true), None),
        (json!({"Status": "exited", "OOMKilled": true, "ExitCode": 137}), Some(true), Some(137)),
    ] {
        engine.becomes(0, state);
        (expected.out_of_memory, expected.exit_code) = (killed, code);
        // A container that has ended uses none, and the engine measures none.
        expected.memory_bytes = code.is_none().then_some(2 * GIB);
        assert_eq!(client.inspect("engine", "c0").await.unwrap().resources, Some(expected.clone()));
    }

    let engine = Engine::default();
    let (drydock, _dir) = over(&engine, "").await;
    assert!(make(&drydock.local(), "crew", json!([])).await.is_none());
    let limits = Resources { memory_limit_bytes: Some(3 * GIB), swap_limit_bytes: Some(0), ..Default::default() };
    assert_eq!(drydock.local().inspect("engine", "c0").await.unwrap().resources, Some(limits));
}

// #5158: an engine whose cgroup driver is not systemd has no slices, so an
// instance that names one gets no container there rather than one outside it.
#[tokio::test(flavor = "multi_thread")]
async fn a_slice_the_engine_cannot_use_is_refused() {
    let engine = Engine { info: json!({"CgroupDriver": "cgroupfs"}), ..Default::default() };
    let (drydock, _dir) = over(&engine, "slice='crews.slice'").await;
    let refused = make(&drydock.local(), "crew", json!([])).await;
    assert!(matches!(refused, Some(Error::Protocol(ProtocolError::Refused { .. }))), "{refused:?}");
    assert!(engine.containers.lock().unwrap().is_empty());
}

// drydock#382: where the engine remaps users, a mounted host path's owner is
// the one the guest sees, which the engine states of the path itself and not
// of what is in it. An engine that remaps nobody is not asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_remapping_engine_says_who_owns_a_mount() {
    for (options, owner) in [(json!(["name=rootless"]), Some(Owner { uid: 0, gid: 65534 })), (json!([]), None)] {
        let info = json!({"SecurityOptions": options, "CgroupDriver": "systemd"});
        let engine = Engine { info, owner: (0, 65534), ..Default::default() };
        let (drydock, _dir) = over(&engine, "").await;
        let mount = json!({"storage": {"kind": "host_path", "path": "/srv/work"}, "target": "/work", "read_only": false});
        let failure = make(&drydock.local(), "crew", json!([mount])).await;
        assert!(failure.is_none(), "{failure:?}");
        let mounts = drydock.local().inspect("engine", "c0").await.unwrap().mounts.unwrap();
        assert_eq!(mounts.iter().map(|m| m.owner).collect::<Vec<_>>(), [owner]);
    }
}

/// Waits for the engine's container to be reported stopped.
async fn stopped(records: &mut (impl StreamExt<Item = Result<ObserveRecord, Error>> + Unpin)) {
    let stopped = async {
        while let Some(record) = records.next().await {
            if let ObserveRecord::Event { event } = record.unwrap()
                && matches!(event.event, EventKind::Stopped { .. })
            {
                return;
            }
        }
        panic!("the observation ended");
    };
    tokio::time::timeout(PATIENCE, stopped).await.expect("a stopped event");
}

// drydock#363: a container's end is known when the engine tells of it, long
// before the next list; and one the engine's events never told of is found by
// the list, which still runs at the instance's own interval.
#[tokio::test(flavor = "multi_thread")]
async fn an_engines_events_are_followed_and_its_list_repairs_them() {
    for (poll_seconds, told) in [(86_400, true), (1, false)] {
        let engine = Engine::default();
        let (drydock, _dir) = over(&engine, &format!("poll_seconds={poll_seconds}")).await;
        let client = drydock.local();
        eventually("drydockd follows the engine", || async { engine.followed().then_some(()) }).await;
        assert!(make(&client, "crew", json!([])).await.is_none());
        let mut records = ProviderApi::observe(&client, None).await.unwrap();
        engine.becomes(0, json!({"Status": "exited", "ExitCode": 1}));
        if told {
            engine.tell(0, "die", json!({"exitCode": "1", "image": "i", "name": "n"}));
        }
        stopped(&mut records).await;
    }
}
