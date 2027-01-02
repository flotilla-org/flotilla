//! A Docker Engine that carries a crew host, through drydockd's API: what its
//! instance sets for every crew, and what the engine says of each.
#![cfg(unix)]
#[path = "support/drydockd.rs"]
mod drydockd;
#[allow(dead_code)]
#[path = "support/tender.rs"]
mod tender_support;
use drydock::{
    api::{ObservationStream, Provisioned},
    client::{Client, Error, ProvisionError},
    conformance::{self, Options, ResourceOptions, Scenario},
    daemon::ProviderApi,
};
use drydock_host::docker_engine::stand_in::{Agents, End, Engine};
use drydock_protocol::*;
use drydockd::Drydock;
use futures::StreamExt;
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tender_support::{eventually, private_dir};
use tokio::sync::Semaphore;

const GIB: u64 = 1 << 30;
const PATIENCE: Duration = Duration::from_secs(20);

/// drydockd with one instance on `engine`, whose settings are its endpoint and `settings`.
async fn over(engine: &Engine, settings: &str) -> (Drydock, tempfile::TempDir) {
    let dir = private_dir();
    let socket = dir.path().join("engine.sock");
    engine.serve(&socket);
    let config = format!("[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}', {settings}}}\n", socket.display());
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
        ..Default::default()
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

/// A `journalctl` that says `said` of the unit `docker-c0.scope`.
fn journalctl(dir: &Path, said: &str) -> PathBuf {
    let program = dir.join("journalctl");
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *' UNIT=docker-c0.scope '*) ;; *) exit 1;; esac\n\
         echo '{said}'\n"
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

// #5669: systemd-oomd kills a container without its engine knowing why, so
// inspect says what the journal of the engine's machine does. That machine is this one, or the parent's,
// which is asked in the engine's place. Another container's kill is not this one's.
#[tokio::test(flavor = "multi_thread")]
async fn a_crew_killed_by_systemd_oomd_says_so() {
    let killed = |unit: &str| format!("Killed /crews.slice/{unit} due to memory pressure for /crews.slice being 60.51% > 50.00%");
    for (on_a_parent, unit) in [(false, "docker-c0.scope"), (true, "docker-c0.scope"), (false, "docker-c1.scope")] {
        let engine = Engine::default();
        let dir = private_dir();
        let socket = dir.path().join("engine.sock");
        engine.serve(&socket);
        let program = journalctl(dir.path(), &killed(unit));
        // Each module's own reader is given only where it is the one to be asked.
        let (box_reader, engine_reader) = if on_a_parent { (Some(program.clone()), None) } else { (None, Some(program.clone())) };
        let modules: drydock_host::module::Registry = [
            (
                "local".to_owned(),
                Arc::new(drydock_host::local::LocalModule { journalctl: box_reader }) as Arc<dyn drydock_host::module::Module>,
            ),
            ("docker_engine".to_owned(), Arc::new(drydock_host::docker_engine::DockerEngineModule { journalctl: engine_reader })),
        ]
        .into();
        let config = if on_a_parent {
            format!(
                "[providers.box]\nmodule='local'\nsettings={{root='{}', agent='{}'}}\n\
                 [providers.engine]\nmodule='docker_engine'\nparent={{instance='box', endpoint={{unix='{}'}}}}\n",
                dir.path().join("box").display(),
                program.display(),
                socket.display()
            )
        } else {
            format!("[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}'}}\n", socket.display())
        };
        let drydock = Drydock::start_with(&config, None, modules).await;
        assert!(make(&drydock.local(), "crew", json!([])).await.is_none());
        let ended = json!({"Status": "exited", "OOMKilled": false, "ExitCode": 137, "FinishedAt": chrono::Utc::now().to_rfc3339()});
        engine.becomes(0, ended);
        let stated = drydock.local().inspect("engine", "c0").await.unwrap().resources.unwrap();
        let expected = (unit == "docker-c0.scope").then(|| killed(unit));
        assert_eq!(stated.killed_unit.as_deref(), Some("docker-c0.scope"));
        assert_eq!((stated.out_of_memory, stated.exit_code), (Some(false), Some(137)), "on a parent: {on_a_parent}");
        assert_eq!(stated.oomd_kill, expected);
    }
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
// of what is in it. A rootless engine states the guest's ids; one with
// userns-remap its machine's, so none is reported, nor by an engine that
// remaps nobody.
#[tokio::test(flavor = "multi_thread")]
async fn a_remapping_engine_says_who_owns_a_mount() {
    let owner = |uid, gid| Some(Owner { uid, gid });
    for (option, stated, seen) in [
        ("name=rootless", (0, 0), owner(0, 0)),
        ("name=rootless", (1000, 65534), owner(1000, 65534)),
        ("name=userns", (231072, 231072), None),
        ("name=seccomp", (0, 0), None),
    ] {
        let info = json!({"SecurityOptions": [option], "CgroupDriver": "systemd"});
        let engine = Engine { info, owner: stated, ..Default::default() };
        let (drydock, _dir) = over(&engine, "").await;
        let mount = json!({"storage": {"kind": "host_path", "path": "/srv/work"}, "target": "/work", "read_only": false});
        let failure = make(&drydock.local(), "crew", json!([mount])).await;
        assert!(failure.is_none(), "{failure:?}");
        let mounts = drydock.local().inspect("engine", "c0").await.unwrap().mounts.unwrap();
        assert_eq!(mounts.iter().map(|m| m.owner).collect::<Vec<_>>(), [seen], "{option} {stated:?}");
    }
}

// #5802: drydockd says of an engine only what the engine says now. One that
// starts after drydockd, or takes another's place, is ready together with its
// platform and its user mapping, and never before it has stated both. Until
// then a prepare is refused as one to try again.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_starts_after_drydockd_is_declared_as_it_is() {
    let dir = private_dir();
    let socket = dir.path().join("engine.sock");
    let config = format!("[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}'}}\n", socket.display());
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    let pinned = |name: &str| format!("{name}@sha256:{}", "0".repeat(64));
    let request: PrepareRequest = serde_json::from_value(json!({"image_digest": pinned("i"), "tools_digest": pinned("t"),
        "size": {"cpus": 1.0, "memory_bytes": GIB}}))
    .unwrap();
    let options = |option: &str| json!({"SecurityOptions": [option], "CgroupDriver": "systemd"});
    for (arch, option, remaps) in [("arm64", "name=rootless", true), ("amd64", "name=seccomp", false)] {
        // The engine's socket answers before the engine can say everything.
        let starting = Engine { arch, info: Value::Null, ..Default::default() }.serve(&socket);
        eventually("the provider is not ready", || async {
            (client.provider("engine").await.unwrap().readiness != Readiness::Ready).then_some(())
        })
        .await;
        let refused = ProviderApi::prepare(&client, "engine", &request).await;
        assert!(matches!(refused, Err(Error::Protocol(ProtocolError::Unavailable { .. }))), "{refused:?}");
        starting.abort();
        std::fs::remove_file(&socket).unwrap();
        let refused = ProviderApi::prepare(&client, "engine", &request).await;
        assert!(matches!(refused, Err(Error::Protocol(ProtocolError::Unavailable { .. }))), "{refused:?}");

        let serving = Engine { arch, info: options(option), ..Default::default() }.serve(&socket);
        // At once, whatever drydockd last knew.
        let platform = Platform::new("linux", arch);
        assert_eq!(ProviderApi::prepare(&client, "engine", &request).await.unwrap().platform, platform);
        let now = (vec![platform], Some(remaps));
        eventually("the provider is ready", || async {
            let declared = client.provider("engine").await.unwrap();
            let stated = (declared.capabilities.platforms, declared.capabilities.remaps_users);
            (declared.readiness == Readiness::Ready).then(|| assert_eq!(stated, now))
        })
        .await;
        serving.abort();
        std::fs::remove_file(&socket).unwrap();
    }

    // One engine for another between two looks: ready throughout.
    let first = Engine::default().serve(&socket);
    eventually("the first engine is ready", || async {
        (client.provider("engine").await.unwrap().readiness == Readiness::Ready).then_some(())
    })
    .await;
    first.abort();
    std::fs::remove_file(&socket).unwrap();
    let _second = Engine { arch: "arm64", info: options("name=userns"), ..Default::default() }.serve(&socket);
    eventually("the second engine is declared", || async {
        let c = client.provider("engine").await.unwrap().capabilities;
        (c.platforms == [Platform::new("linux", "arm64")] && c.remaps_users == Some(true)).then_some(())
    })
    .await;
}

/// The next event `wanted` picks, and those before it.
async fn until(records: &mut ObservationStream, wanted: impl Fn(&Event) -> bool) -> (Event, Vec<Event>) {
    let mut before = vec![];
    let found = async {
        while let Some(record) = records.next().await {
            if let ObserveRecord::Event { event } = record.unwrap() {
                if wanted(&event) {
                    return event;
                }
                before.push(event);
            }
        }
        panic!("the observation ended");
    };
    let event = tokio::time::timeout(PATIENCE, found).await.expect("the event");
    (event, before)
}
fn stopped(event: &Event) -> bool {
    matches!(event.event, EventKind::Stopped { .. })
}
fn gone(event: &Event) -> bool {
    matches!(event.event, EventKind::Gone { .. })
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
        until(&mut records, stopped).await;
    }
}

// The engine tells of a container's end before it answers the destroy that
// made it. The end is reported once, when the answer has said it was asked
// for; one nobody asked drydock for has no cause.
#[tokio::test(flavor = "multi_thread")]
async fn a_destroy_is_the_requests_though_the_engine_tells_of_it_first() {
    let engine = Engine { deletes: Arc::new(Semaphore::new(0)), ..Default::default() };
    let (drydock, _dir) = over(&engine, "poll_seconds=86400").await;
    let client = drydock.local();
    eventually("drydockd follows the engine", || async { engine.followed().then_some(()) }).await;
    for label in ["crew", "other"] {
        assert!(make(&client, label, json!([])).await.is_none());
    }
    let mut records = ProviderApi::observe(&client, None).await.unwrap();
    let destroying = tokio::spawn(async move { client.destroy("engine", "c0").await });
    eventually("the container goes", || async { (engine.containers.lock().unwrap().len() == 1).then_some(()) }).await;
    // An event after it on the same stream, so drydockd has read of the end.
    engine.tell(0, "die", json!({"exitCode": "1"}));
    let (_, before) = until(&mut records, stopped).await;
    assert!(!before.iter().any(gone), "{before:?}");
    engine.deletes.add_permits(1);
    destroying.await.unwrap().unwrap();
    let (event, _) = until(&mut records, gone).await;
    assert_eq!((event.id.as_str(), &event.event), ("c0", &EventKind::Gone { cause: Some(GoneCause::DestroyedByRequest) }));

    engine.tell(0, "destroy", json!({}));
    let (event, _) = until(&mut records, gone).await;
    assert_eq!((event.id.as_str(), &event.event), ("c1", &EventKind::Gone { cause: None }));
}

/// Runs these conformance scenarios, and answers each check that failed.
async fn failing(client: &Client, provider: &str, scenarios: &[Scenario], options: Value) -> Vec<String> {
    let mut run = json!({"scenarios": scenarios, "echo_relay": false, "timeouts": {"probe_seconds": 1}, "request": {
        "label": "conformance", "size": {"cpus": 1.0, "memory_bytes": GIB}, "prepared": {"provider": provider, "id": "p",
            "platform": {"os": "linux", "architecture": "amd64"}, "image_digest": format!("crew@sha256:{}", "0".repeat(64)),
            "tools_digest": format!("tools@sha256:{}", "0".repeat(64))}}});
    run.as_object_mut().unwrap().extend(options.as_object().unwrap().clone());
    let options: Options = serde_json::from_value(run).unwrap();
    let report = conformance::run(client, provider, &options).await;
    assert!(!report.checks.is_empty());
    report.checks.into_iter().filter(|check| !check.passed).map(|check| check.name).collect()
}

// #5158: conformance fails an instance whose environments are not in the slice
// it names or have another weight, whose engine keeps quiet about a kill for
// memory, or that places what its machine has no memory for, unless it says it
// overcommits; and an overcommitting one that refuses.
#[tokio::test(flavor = "multi_thread")]
async fn conformance_holds_an_instance_to_its_machine_settings() {
    let provider = |name: &str, more: &str| {
        format!(
            "[providers.{name}]\nmodule='reference'\nownership='owned_account'\n{more}\nsettings={{owned=true, fixture=true, \
             machine_memory={{limit_bytes={}}}, resources={{slice='crews.slice', cpu_shares=512}}}}\n",
            10 * GIB
        )
    };
    let drydock = Drydock::start(&(provider("strict", "") + &provider("over", "overcommit=true")), None).await;
    let client = drydock.local();
    let probe = |command: &[&str]| ResourceOptions {
        slice: Some("crews.slice".into()),
        cpu_shares: Some(512),
        out_of_memory_probe: Some(ExecRequest { command: command.iter().map(|word| word.to_string()).collect(), user: None }),
        overcommit: Some(false),
    };
    let kills = probe(&["drydock-fixture", "out_of_memory"]);
    for (name, resources, expected) in [
        ("strict", kills.clone(), vec![]),
        ("over", ResourceOptions { overcommit: Some(true), ..kills.clone() }, vec![]),
        ("strict", ResourceOptions { overcommit: Some(true), ..kills.clone() }, vec!["machine_memory"]),
        ("over", kills.clone(), vec!["machine_memory"]),
        ("strict", ResourceOptions { slice: Some("other.slice".into()), ..kills.clone() }, vec!["resources"]),
        ("strict", ResourceOptions { cpu_shares: Some(1024), ..kills.clone() }, vec!["resources"]),
        ("strict", probe(&["echo", "nothing"]), vec!["out_of_memory"]),
    ] {
        let failed = failing(&client, name, &[Scenario::Resources], json!({"resources": resources})).await;
        assert_eq!(failed, expected, "{name} {resources:?}");
        assert!(client.list(name).await.unwrap().is_empty());
    }
}

// drydock#382: conformance fails a remapping engine that reports another
// owner of the mount than the one the run names. The host's own API, since
// this engine runs no agent for drydockd.
#[tokio::test(flavor = "multi_thread")]
async fn conformance_checks_who_owns_a_mount() {
    let info = json!({"SecurityOptions": ["name=rootless"], "CgroupDriver": "systemd"});
    let engine = Engine { info, ..Default::default() };
    let (drydock, _dir) = over(&engine, "").await;
    let storage = json!([{"kind": "host_path", "path": "/srv/work"}]);
    for (uid, expected) in [(0, vec![]), (1000, vec!["storage_host_path".to_owned()])] {
        let options = json!({"storage": storage, "storage_owner": {"uid": uid, "gid": 0}});
        assert_eq!(failing(&drydock.vendor(), "engine", &[Scenario::Storage], options).await, expected);
    }
}

// flotilla#5673: a provision that ends between making its container and starting it leaves one that
// never ran. The next provision of its label starts that container, and makes no second one.
#[tokio::test(flavor = "multi_thread")]
async fn a_container_made_and_never_started_is_started_by_the_next_provision() {
    let engine = Engine { failed_starts: Arc::new(Mutex::new(1)), ..Default::default() };
    let (drydock, _dir) = over(&engine, "").await;
    let client = drydock.local();
    let status = || engine.containers.lock().unwrap().iter().map(|c| c["State"]["Status"].clone()).collect::<Vec<_>>();
    make(&client, "crew", json!([])).await;
    assert_eq!(status(), ["created"]);
    make(&client, "crew", json!([])).await;
    assert_eq!(status(), ["running"], "the container it had made");

    // One the engine did not give its limits was refused by its maker, and stays unstarted.
    engine.becomes(0, json!({"Status": "created"}));
    engine.containers.lock().unwrap()[0]["HostConfig"]["Memory"] = json!(0);
    let refused = make(&client, "crew", json!([])).await;
    assert!(refused.is_none(), "its container is left: {refused:?}");
    assert_eq!(status(), ["created"], "and not started");
}

/// Agents that serve nobody: a provision and a resume end with the agent's start.
struct Silent;
impl Agents for Silent {
    fn start(&self, _: &str) {}
    fn end(&self, _: &str) {}
    fn socket(&self, _: &str) -> PathBuf {
        "/nonexistent".into()
    }
}
fn crewed() -> Engine {
    Engine { agents: Some(Arc::new(Silent)), ..Default::default() }
}
/// A container made for the label `crew`, with its agent in it.
async fn made(client: &Client) -> Result<Environment, ProvisionError> {
    let image = json!({"provider": "engine", "id": "sha256:i", "platform": {"os": "linux", "architecture": "amd64"},
        "image_digest": "i", "tools_digest": "t"});
    let ask = json!({"label": "crew", "prepared": image, "size": {"cpus": 1.0, "memory_bytes": GIB}});
    ProviderApi::provision(client, "engine", &serde_json::from_value(ask).unwrap()).await.map(Provisioned::into_inner)
}

// flotilla-org/flotilla#6194, #6260: a container that goes at any step of being made and given its
// agent refused nothing, so another may be made: the provision says it is unavailable. So it is while
// the engine is still removing it, and where it only tells later that the container ended. The next
// provision of its label makes another as soon as the name is free. One that only did not start is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_container_that_goes_at_any_step_of_being_made_is_unavailable() {
    const SOON: Duration = Duration::from_millis(300);
    for end in [End::Stopped, End::Removed, End::Removing(SOON), End::Killed(SOON)] {
        let mut steps = 0;
        loop {
            let case = format!("{end:?} at step {steps}");
            let engine = Engine { ends: Arc::new(Mutex::new(Some((steps, end)))), ..crewed() };
            let (drydock, _dir) = over(&engine, "").await;
            let client = drydock.local();
            let first = made(&client).await;
            if engine.ends.lock().unwrap().is_some() {
                first.unwrap_or_else(|failed| panic!("{case}: no step is left: {failed:?}"));
                break;
            }
            // One killed as it starts, or as a process is only made, may be up before it goes.
            if let Err(failed) = first {
                let unavailable = matches!(failed.error, Error::Protocol(ProtocolError::Unavailable { .. }));
                assert_eq!(unavailable, (steps, end) != (0, End::Stopped), "{case}: {failed:?}");
                assert!(matches!(failed.left, Left::Made { .. }), "{case}: {failed:?}");
            } else {
                assert!(matches!(end, End::Killed(_)), "{case}: it came up");
            }
            if end != End::Stopped {
                let another = eventually("another is made", || async {
                    match made(&client).await {
                        Ok(made) if made.id != "c0" => Some(made),
                        Ok(_) => None,
                        Err(failed) => {
                            assert!(matches!(failed.error, Error::Protocol(ProtocolError::Unavailable { .. })), "{case}: {failed:?}");
                            None
                        }
                    }
                })
                .await;
                assert_eq!(another.state, Observation::Running, "{case}");
            }
            steps += 1;
        }
        assert_eq!(steps, 8, "{end:?}: its start, its agent's directory, file, place and start");
    }
}

// flotilla-org/flotilla#6260: the instance declares that it stops and starts a container, keeping its
// files and nothing that ran. One started again runs drydock's agent and none of what ran before. Each
// is done once, whoever did it, and a drydockd that restarted since knows how to start it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_container_is_started_with_its_agent_alone() {
    let engine = crewed();
    let (mut drydock, _dir) = over(&engine, "").await;
    let client = drydock.local();
    let declared = client.provider("engine").await.unwrap().capabilities;
    assert!(declared.suspend_resume && declared.semantics.token_is_id);
    assert_eq!(declared.suspend_preserves_memory, Some(false));
    made(&client).await.unwrap();
    eventually("drydockd follows the engine", || async { engine.followed().then_some(()) }).await;

    engine.end("c0", End::Stopped);
    drydock.stop().await;
    drydock.serve().await;
    let client = drydock.local();
    let before = engine.execs.lock().unwrap().len();
    let token = ResumeToken { token: Secret::new("c0") };
    for again in [false, true] {
        client.resume("engine", "c0", &token).await.unwrap();
        assert_eq!(client.inspect("engine", "c0").await.unwrap().state, Observation::Running, "again: {again}");
    }
    let ran: Vec<String> = engine.execs.lock().unwrap()[before..].iter().map(|exec| exec.argv.join(" ")).collect();
    assert!(!ran.is_empty() && ran.iter().all(|ran| ran.contains("test -x") || ran.contains("--supervise")), "{ran:?}");

    for again in [false, true] {
        assert_eq!(client.suspend("engine", "c0").await.unwrap(), token, "again: {again}");
        assert!(matches!(client.inspect("engine", "c0").await.unwrap().state, Observation::Stopped { .. }), "again: {again}");
    }
    assert_eq!(engine.containers.lock().unwrap().len(), 1, "its files are kept");
    client.destroy("engine", "c0").await.unwrap();
    assert!(engine.containers.lock().unwrap().is_empty());
}
