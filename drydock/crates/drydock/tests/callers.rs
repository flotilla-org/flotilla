//! One drydockd used by several callers, over its own socket: what each sees
//! and may act on, and the memory they share. The Tender instances are real
//! daemons in this process, the vendor the reference module, whose instances
//! model a machine and the engines on it.
#![cfg(unix)]
#[path = "support/drydockd.rs"]
mod drydockd;
#[path = "support/engine.rs"]
mod engine;
#[path = "support/tender.rs"]
mod tender_support;
#[path = "support/uploads.rs"]
mod uploads;
use drydock::{
    api::Provisioned,
    client::{Client, Error, ProvisionError},
    config::Config,
    daemon::ProviderApi,
};
use drydock_protocol::*;
use drydockd::Drydock;
use engine::Engine;
use futures::StreamExt;
use hegel::generators as gs;
use serde_json::json;
use std::time::Duration;
use tender_support::{Tender, eventually, private_dir};

const GIB: u64 = 1 << 30;
const PATIENCE: Duration = Duration::from_secs(20);

/// A reference instance of drydock's own account, with these settings.
fn provider(name: &str, module: &str, parent: Option<&str>, settings: &str) -> String {
    let parent = parent.map_or(String::new(), |p| format!("parent={{instance='{p}', endpoint={{unix='/run/{name}.sock'}}}}\n"));
    format!("[providers.{name}]\nmodule='{module}'\nownership='owned_account'\n{parent}settings={{owned=true, {settings}}}\n")
}
fn limit(gib: u64) -> String {
    format!("machine_memory={{limit_bytes={}}}", gib * GIB)
}
/// `config` with these of its instances set to overcommit their machine.
fn overcommitting(mut config: String, names: &[&str]) -> String {
    for name in names {
        config = config.replace(&format!("[providers.{name}]\n"), &format!("[providers.{name}]\novercommit=true\n"));
    }
    config
}
/// A machine with this much memory and two engines on it, which believe the
/// machine has more.
fn machine(gib: u64) -> String {
    provider("box", "reference", None, &format!("carries=['unix'], {}", limit(gib)))
        + &provider("rootless", "engine", Some("box"), &limit(1000))
        + &provider("rootful", "engine", Some("box"), &limit(1000))
}

async fn prepared(client: &Client, provider: &str) -> Prepared {
    let request = json!({"image_digest": "sha256:i", "tools_digest": "sha256:t", "size": size(GIB)});
    let request: PrepareRequest = serde_json::from_value(request).unwrap();
    ProviderApi::prepare(client, provider, &request).await.unwrap()
}
fn size(memory_bytes: u64) -> Size {
    Size { cpus: 3., memory_bytes, disk_bytes: None }
}
async fn request(client: &Client, provider: &str, label: &str, memory_bytes: u64) -> ProvisionRequest {
    ProvisionRequest {
        label: label.into(),
        prepared: prepared(client, provider).await,
        size: size(memory_bytes),
        egress: EgressRequest::Open,
        ssh_public_key: Some("ssh-ed25519 AAAA test".into()),
        mounts: vec![],
        caller: None,
        devices: vec![],
        overcommit: None,
    }
}
async fn provision(client: &Client, provider: &str, label: &str, memory_bytes: u64) -> Result<Environment, ProvisionError> {
    let request = request(client, provider, label, memory_bytes).await;
    Ok(ProviderApi::provision(client, provider, &request).await?.into_inner())
}
/// [`provision`], asked about first: drydockd's answer is what the provision
/// then does, in the same words.
async fn provision_as_told(client: &Client, provider: &str, label: &str, memory_bytes: u64) -> Result<Environment, ProvisionError> {
    let ask = CanTakeRequest::from(&request(client, provider, label, memory_bytes).await);
    let told = client.can_take(provider, &ask).await.unwrap();
    let made = provision(client, provider, label, memory_bytes).await;
    match &made {
        Ok(_) => assert_eq!(told.answer, Answer::Yes, "{told:?}"),
        Err(ProvisionError {
            error: Error::Protocol(ProtocolError::QuotaExhausted { reason, .. } | ProtocolError::Refused { reason }),
            ..
        }) => {
            assert_eq!(told.answer, Answer::No, "{told:?}");
            assert_eq!(told.reason.as_ref(), Some(reason));
            let [refused] = &told.refusals[..] else { panic!("one refusal: {told:?}") };
            assert_eq!((refused.provider.as_str(), refused.dimension.as_str()), (provider, "memory"));
        }
        Err(_) => assert_eq!(told.answer, Answer::Unknown, "{told:?}"),
    }
    made
}
async fn listed(client: &Client, provider: &str) -> Vec<String> {
    let mut ids: Vec<String> = client.list(provider).await.unwrap().into_iter().map(|e| e.id).collect();
    ids.sort();
    ids
}
fn reason(error: Error) -> String {
    match error {
        Error::Protocol(ProtocolError::QuotaExhausted { reason, .. } | ProtocolError::Refused { reason }) => reason,
        other => panic!("not a refusal: {other:?}"),
    }
}
fn assert_missing<T: std::fmt::Debug>(verb: &str, result: Result<T, Error>) {
    let missing = matches!(&result, Err(Error::Protocol(ProtocolError::NotFound { missing: Some(Missing::Environment), .. })));
    assert!(missing, "{verb}: {result:?}");
}

// #4982: a caller is who the connection says, and has its own environments
// alone, on every route that takes an environment or shows one. The same
// label is each caller's own. It holds across a restart of drydockd, which
// keeps no store.
#[tokio::test(flavor = "multi_thread")]
async fn each_caller_has_its_own_environments() {
    let (home, one, two) = (Tender::start().await, Tender::start().await, Tender::start().await);
    for member in [&one, &two] {
        home.trust(member).await;
        member.trust(&home).await;
    }
    let config = format!(
        "[publication]\naudience=['{}', '{}']\n{}",
        one.fingerprint(),
        two.fingerprint(),
        provider(
            "a",
            "reference",
            None,
            "agent=false, pause=true, storage=[{kind='volume', attach=['provision', 'running'], read_only=true}]"
        )
    );
    let mut drydock = Drydock::start(&config, Some(&home)).await;
    let clients = [drydock.local(), one.client(&home).await, two.client(&home).await];
    let callers = ["local".to_owned(), format!("tender-{}", one.fingerprint()), format!("tender-{}", two.fingerprint())];
    let mut streams = vec![];
    for client in &clients {
        let mut stream = ProviderApi::observe(client, None).await.unwrap();
        assert!(matches!(stream.next().await, Some(Ok(ObserveRecord::Snapshot { environments, .. })) if environments.is_empty()));
        streams.push(stream);
    }
    let mut made = vec![];
    for (client, caller) in clients.iter().zip(&callers) {
        let row = provision(client, "a", "crew", GIB).await.unwrap();
        assert_eq!(row.caller.as_ref().map(Caller::to_string).as_ref(), Some(caller));
        made.push(row.id);
    }
    for (stream, own) in streams.iter_mut().zip(&made) {
        let next = tokio::time::timeout(PATIENCE, stream.next()).await.unwrap();
        let Some(Ok(ObserveRecord::Event { event })) = next else { panic!("{next:?}") };
        assert_eq!((&event.id, event.label.as_deref()), (own, Some("crew")));
    }
    for restarted in [false, true] {
        if restarted {
            drydock.stop().await;
            drydock.serve().await;
            for client in &clients {
                eventually("drydockd answers again", || async { client.hello().await.ok() }).await;
            }
        }
        for (n, client) in clients.iter().enumerate() {
            assert_eq!(listed(client, "a").await, [made[n].clone()]);
            assert_eq!(client.inspect("a", &made[n]).await.unwrap().id, made[n]);
            let mut stream = ProviderApi::observe(client, None).await.unwrap();
            let Some(Ok(ObserveRecord::Snapshot { environments, .. })) = stream.next().await else { panic!("no snapshot") };
            assert_eq!(environments.iter().map(|e| &e.id).collect::<Vec<_>>(), [&made[n]]);
        }
        for (n, client) in clients.iter().enumerate() {
            let other = &made[(n + 1) % made.len()];
            refused_everywhere(client, "a", other).await;
        }
    }
    for (client, id) in clients.iter().zip(&made) {
        client.destroy("a", id).await.unwrap();
        assert_eq!(listed(client, "a").await, Vec::<String>::new());
    }
}
/// Every route that takes an environment answers for `id` as for an absent one.
async fn refused_everywhere(client: &Client, p: &str, id: &str) {
    let command: ExecRequest = serde_json::from_value(json!({"command": ["true"]})).unwrap();
    let mount: Mount = serde_json::from_value(json!({"storage": {"kind": "volume", "name": "v"}, "target": "/v"})).unwrap();
    let file: GuestFile = serde_json::from_value(json!({"path": "/f", "mode": 420})).unwrap();
    let service = service::Service { program: "s".into(), ..Default::default() };
    let inward: InwardRequest = serde_json::from_value(json!({"target": {"unix": "/s"}})).unwrap();
    let outward: OutwardRequest = serde_json::from_value(json!({"guest": {"unix": "/s"}, "destination": {"unix": "/d"}})).unwrap();
    let capture: EgressCaptureRequest =
        serde_json::from_value(json!({"upstream": {"unix": "/p"}, "ca_pem": "x", "proxy_authorization": "u:s"})).unwrap();
    let api: &dyn ProviderApi = client;
    assert_missing("inspect", api.inspect(p, id).await);
    assert_missing("destroy", api.destroy(p, id).await);
    assert_missing("reach", api.reach(p, id).await);
    assert_missing("suspend", api.suspend(p, id).await);
    assert_missing("pause", api.pause(p, id).await);
    assert_missing("resume", api.resume(p, id, &serde_json::from_value(json!({"token": "t"})).unwrap()).await);
    assert_missing("export", api.export(p, id).await);
    assert_missing("relay", api.relay(p, id).await.map(drop));
    assert_missing("exec", api.exec(p, id, &command).await.map(drop));
    assert_missing("attach", api.attach(p, id, &mount).await.map(drop));
    assert_missing("detach", api.detach(p, id, "/v").await);
    assert_missing("put_file", api.put_file(p, id, &file, Default::default()).await);
    assert_missing("put_service", api.put_service(p, id, "s", &service).await.map(drop));
    assert_missing("service", api.service(p, id, "s").await);
    assert_missing("services", api.services(p, id).await);
    assert_missing("remove_service", api.remove_service(p, id, "s", None).await);
    assert_missing("put_inward", api.put_inward(p, id, "s", &inward).await.map(drop));
    assert_missing("inward", api.inward(p, id, "s").await);
    assert_missing("inwards", api.inwards(p, id).await);
    assert_missing("remove_inward", api.remove_inward(p, id, "s").await);
    assert_missing("put_outward", api.put_outward(p, id, "s", &outward).await.map(drop));
    assert_missing("outward", api.outward(p, id, "s").await);
    assert_missing("outwards", api.outwards(p, id).await);
    assert_missing("remove_outward", api.remove_outward(p, id, "s").await);
    assert_missing("put_egress", api.put_egress(p, id, &capture).await);
    assert_missing("egress", api.egress(p, id).await);
    assert_missing("remove_egress", api.remove_egress(p, id).await);
    let (status, body) = client.wire(reqwest::Method::POST, &["v1", "providers", p, "environments", id, "shell"], &[], None).await.unwrap();
    assert_eq!((status, body["missing"].as_str()), (404, Some("environment")), "shell: {body}");
}

// A caller is never what a client says, and a connection from a name Tender
// does not know is nobody's.
#[tokio::test(flavor = "multi_thread")]
async fn a_caller_is_only_who_the_connection_says() {
    let home = Tender::start().await;
    let drydock = Drydock::start(&provider("a", "reference", None, ""), Some(&home)).await;
    let local = drydock.local();
    let claimed = ProvisionRequest { caller: Some(Caller::Tender("f00".into())), ..request(&local, "a", "x", GIB).await };
    reason(ProviderApi::provision(&local, "a", &claimed).await.unwrap_err().error);
    assert_eq!(listed(&local, "a").await, Vec::<String>::new());

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let socket = tokio::net::UnixSocket::new_stream().unwrap();
    socket.bind(drydock.dir.path().join("somebody")).unwrap();
    let mut stream = socket.connect(&drydock.socket).await.unwrap();
    stream.write_all(b"GET /v1/hello HTTP/1.1\r\nHost: drydock\r\n\r\n").await.unwrap();
    let mut answer = String::new();
    // The connection ends with the refusal.
    tokio::time::timeout(PATIENCE, stream.read_to_string(&mut answer)).await.unwrap().unwrap();
    assert!(answer.starts_with("HTTP/1.1 403 "), "{answer}");
}

// #4982: an environment made before callers were recorded has none, said as
// such. It is the local caller's, who made all of them, to see and destroy,
// and its label still names it; a Tender caller sees nothing of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_environment_from_before_is_the_local_callers() {
    let (home, away) = (Tender::start().await, Tender::start().await);
    home.trust(&away).await;
    away.trust(&home).await;
    let config = format!("[publication]\naudience=['{}']\n{}", away.fingerprint(), provider("a", "reference", None, ""));
    let drydock = Drydock::start(&config, Some(&home)).await;
    let (local, remote) = (drydock.local(), away.client(&home).await);
    let before = provision(&drydock.vendor(), "a", "crew", GIB).await.unwrap().id;
    let row = client_row(&local, &before).await;
    assert_eq!((row.label.as_deref(), &row.caller), (Some("crew"), &None));
    assert_eq!(provision(&local, "a", "crew", GIB).await.unwrap().id, before);
    refused_everywhere(&remote, "a", &before).await;
    assert_ne!(provision(&remote, "a", "crew", GIB).await.unwrap().id, before);
    local.destroy("a", &before).await.unwrap();
    assert_eq!(listed(&local, "a").await, Vec::<String>::new());
    assert_eq!(listed(&remote, "a").await.len(), 1);
}
async fn client_row(client: &Client, id: &str) -> Environment {
    client.list("a").await.unwrap().into_iter().find(|e| e.id == id).unwrap()
}

// #4982: the publication reaches the audience the configuration names and no
// other member, is made again when Tender starts again, and ends with drydockd.
#[tokio::test(flavor = "multi_thread")]
async fn drydockd_publishes_itself_to_its_configured_audience() {
    let (mut home, one, two) = (Tender::start().await, Tender::start().await, Tender::start().await);
    for member in [&one, &two] {
        home.trust(member).await;
        member.trust(&home).await;
    }
    let config = format!("[publication]\naudience=['{}']\n{}", one.fingerprint(), provider("a", "reference", None, ""));
    let mut drydock = Drydock::start(&config, Some(&home)).await;
    one.client(&home).await;
    let entry = home.published().await.unwrap();
    assert_eq!(entry.endpoint.as_deref(), Some(drydock.socket.as_path()));
    assert!(entry.needs_caller);
    let audience: Vec<String> = entry.publication.audience.iter().map(|f| f.0.clone()).collect();
    assert_eq!(audience, [one.fingerprint()]);

    home.restart().await;
    eventually("published again", || home.published()).await;
    drydock.stop().await;
    assert!(home.published().await.is_none());
}

// #5445: Tender publishes any scope but the instance's own for a grant alone. A
// refusal leaves drydockd serving its own machine and nobody else, so hello
// says it, naming the scope and Tender's reason; a grant and Tender's next start
// publish it. A publication without a scope is the instance's own.
#[tokio::test(flavor = "multi_thread")]
async fn hello_says_how_the_publication_stands() {
    let (mut home, away) = (Tender::start().await, Tender::start().await);
    home.trust(&away).await;
    let publication = |scope: &str| format!("[publication]\naudience=['{}']\n{scope}", away.fingerprint());
    let stands = async |drydock: &Drydock, state: fn(&PublicationState) -> bool| {
        let client = drydock.local();
        eventually("the publication stands", || async { client.hello().await.ok()?.publication.filter(|p| state(&p.state)) }).await
    };
    let published = |state: &PublicationState| *state == PublicationState::Published;

    let drydock = Drydock::start(&publication("scope='drydock:rehearsal'"), Some(&home)).await;
    let refused = stands(&drydock, |state| matches!(state, PublicationState::Failed { .. })).await;
    assert_eq!((refused.scope.as_deref(), refused.name.as_str()), (Some("drydock:rehearsal"), "drydock/api"));
    let PublicationState::Failed { reason } = refused.state else { unreachable!() };
    assert!(reason.contains("403") && reason.contains("denied"), "{reason}");
    assert!(home.published().await.is_none());

    let grant = format!("[[grant]]\ngrantee='{}'\nscope='drydock:rehearsal'\n", home.fingerprint());
    std::fs::create_dir_all(&home.paths.config).unwrap();
    std::fs::write(home.paths.config.join("config.toml"), grant).unwrap();
    home.restart().await;
    stands(&drydock, published).await;
    assert!(home.published().await.is_some());

    let own = Drydock::start(&publication(""), Some(&home)).await;
    assert_eq!(stands(&own, published).await.scope, Some(format!("tender/{}", home.fingerprint())));
    let unpublished = Drydock::start("", Some(&home)).await;
    assert_eq!(unpublished.local().hello().await.unwrap().publication, None);

    // A Tender that can name no caller lets nobody in, and hello says why.
    let deep = Tender::start_too_deep().await;
    let unnamed = Drydock::start(&publication(""), Some(&deep)).await;
    let refused = stands(&unnamed, |state| matches!(state, PublicationState::Failed { .. })).await;
    let PublicationState::Failed { reason } = refused.state else { unreachable!() };
    assert!(reason.contains("runtime directory is too long"), "{reason}");
    assert!(deep.published().await.is_none());
    // Another look at the same publication says the same.
    use std::os::unix::fs::PermissionsExt;
    let control = tender_types::paths::control_socket(&deep.paths.runtime);
    std::fs::set_permissions(control, std::fs::Permissions::from_mode(0o600)).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    let state = unnamed.local().hello().await.unwrap().publication.unwrap().state;
    assert!(matches!(state, PublicationState::Failed { .. }), "{state:?}");
}

#[derive(Clone)]
struct Made {
    id: String,
    provider: &'static str,
    gib: u64,
}
// #6076: what drydockd says it would take is what it takes.
// #4982: the environments on a machine never hold more than its memory, by
// whichever instance they were made and whatever that instance believes the
// machine has. A provision is refused exactly when it does not fit, naming
// what is free and what was asked, and a destroy frees its memory; a
// suspended environment keeps it. Each instance's quota says what its own
// environments hold. CPUs are ceilings and are never refused.
// #5158: an instance that says it overcommits is never refused for memory,
// and the others on its machine still count all it handed out.
// Any of the instances may overcommit. Sizes 1..=6 GiB on 10 GiB draw exact fits, overflows and an empty machine.
#[hegel::test]
fn a_machines_memory_is_never_handed_out_twice(tc: hegel::TestCase) {
    const LIMIT: u64 = 10;
    let names = ["box", "rootless", "rootful"];
    let over: Vec<&str> = names.into_iter().filter(|_| tc.draw(gs::integers::<u8>().min_value(0).max_value(3)) == 0).collect();
    let steps: Vec<(usize, u64, usize)> = (0..tc.draw(gs::integers::<usize>().min_value(1).max_value(12)))
        .map(|_| {
            let provider = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
            (provider, tc.draw(gs::integers::<u64>().min_value(1).max_value(6)), tc.draw(gs::integers::<usize>().min_value(0).max_value(9)))
        })
        .collect();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    runtime.block_on(async {
        let drydock = Drydock::start(&overcommitting(machine(LIMIT), &over), None).await;
        let client = drydock.local();
        let mut made: Vec<Made> = vec![];
        for (step, (provider, gib, act)) in steps.into_iter().enumerate() {
            let used: u64 = made.iter().map(|m| m.gib).sum();
            match act {
                0..=2 if !made.is_empty() => {
                    let gone = made.swap_remove(act % made.len());
                    client.destroy(gone.provider, &gone.id).await.unwrap();
                }
                3 if !made.is_empty() => {
                    client.suspend(made[0].provider, &made[0].id).await.unwrap();
                }
                _ => {
                    let provider = names[provider];
                    match provision_as_told(&client, provider, &format!("crew-{step}"), gib * GIB).await {
                        Ok(row) => {
                            assert!(used + gib <= LIMIT || over.contains(&provider), "{gib} GiB beside {used}");
                            made.push(Made { id: row.id, provider, gib });
                        }
                        Err(failure) => {
                            assert!(used + gib > LIMIT && !over.contains(&provider), "{gib} GiB beside {used}: {:?}", failure.error);
                            assert_eq!(failure.left, Left::None);
                            let reason = reason(failure.error);
                            assert!(
                                reason.contains(&format!("{} GiB", LIMIT.saturating_sub(used))) && reason.contains(&format!("{gib} GiB")),
                                "{reason}"
                            );
                        }
                    }
                }
            }
            for name in names {
                let own: Vec<&Made> = made.iter().filter(|m| m.provider == name).collect();
                let quota = client.quota(name).await.unwrap();
                let row = |kind| quota.resources.iter().find(|r| r.key.resource == kind).unwrap().clone();
                let (cpu, memory) = (row(ResourceKind::Cpu), row(ResourceKind::Memory));
                assert_eq!(cpu.in_use, Some(3. * own.len() as f64));
                assert_eq!(memory.in_use, Some((own.iter().map(|m| m.gib).sum::<u64>() * GIB) as f64));
                assert_eq!(memory.limit, Some((LIMIT * GIB) as f64));
            }
        }
    });
}

// #4982: provisions under way hold their memory, so of several at once only
// those that fit succeed, and one repeated for its label is one environment.
#[tokio::test(flavor = "multi_thread")]
async fn provisions_at_once_never_share_the_last_memory() {
    for round in 0..8 {
        let drydock = Drydock::start(&machine(10), None).await;
        let client = drydock.local();
        let asks = (0..9).map(|n| {
            let (client, provider) = (&client, ["box", "rootless", "rootful"][n % 3]);
            async move { provision(client, provider, &format!("crew-{n}"), 4 * GIB).await }
        });
        let answers = futures::future::join_all(asks).await;
        assert_eq!(answers.iter().filter(|a| a.is_ok()).count(), 2, "round {round}: {answers:?}");
        let first = answers.iter().position(Result::is_ok).unwrap();
        let provider = ["box", "rootless", "rootful"][first % 3];
        let label = format!("crew-{first}");
        let again = (0..3).map(|_| provision(&client, provider, &label, 4 * GIB));
        for row in futures::future::join_all(again).await {
            assert_eq!(row.unwrap().id, answers[first].as_ref().unwrap().id);
        }
    }
}

// #4982: a machine that grants its environment the whole of itself can be
// placed on when empty, whatever its slice allows and whatever size is asked,
// and then holds nothing else; nor is it placed beside anything.
#[tokio::test(flavor = "multi_thread")]
async fn a_whole_machine_is_one_environments() {
    let whole = format!("carries=['unix'], machine_memory={{limit_bytes={}, whole=true}}", 10 * GIB);
    let config = provider("box", "reference", None, &whole) + &provider("rootless", "engine", Some("box"), &limit(1000));
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    // The size the module grants is the machine's own, more than the slice's.
    let vessel = provision_as_told(&client, "box", "vessel", 16 * GIB).await.unwrap().id;
    for provider in ["box", "rootless"] {
        reason(provision_as_told(&client, provider, "beside", 1).await.unwrap_err().error);
    }
    client.destroy("box", &vessel).await.unwrap();
    let container = provision_as_told(&client, "rootless", "container", 1).await.unwrap().id;
    reason(provision_as_told(&client, "box", "vessel", GIB).await.unwrap_err().error);
    client.destroy("rootless", &container).await.unwrap();
    provision_as_told(&client, "box", "vessel", GIB).await.unwrap();
}

// flotilla#6089: a size the machine could never hold is refused as that, not
// as a quota to wait on.
#[tokio::test(flavor = "multi_thread")]
async fn a_size_the_machine_could_never_hold_is_not_a_quota() {
    let drydock = Drydock::start(&machine(10), None).await;
    let client = drydock.local();
    let refused = |failure: ProvisionError| match failure.error {
        Error::Protocol(error) => error,
        other => panic!("not a protocol refusal: {other:?}"),
    };
    let never = refused(provision(&client, "box", "huge", 11 * GIB).await.unwrap_err());
    assert!(matches!(&never, ProtocolError::Refused { reason } if reason.contains("could never fit")), "{never:?}");
    let first = provision(&client, "box", "one", 10 * GIB).await.unwrap().id;
    let full = refused(provision(&client, "box", "two", GIB).await.unwrap_err());
    let ProtocolError::QuotaExhausted { refusals, .. } = &full else { panic!("{full:?}") };
    let [refusal] = refusals.as_slice() else { panic!("{refusals:?}") };
    assert_eq!((refusal.provider.as_str(), refusal.dimension.as_str()), ("box", "memory"));
    assert_eq!((refusal.asked, refusal.free), (Some(GIB), Some(0)));
    assert_eq!(refusal.reason, "memory: 0 GiB free, 1 GiB asked");
    client.destroy("box", &first).await.unwrap();
}

// flotilla#6089: a caller refused for room hears when another caller's
// environment ends, which its own observation never shows it, and is told the
// provider it asked of and nothing about whose it was.
#[tokio::test(flavor = "multi_thread")]
async fn room_made_by_another_caller_is_reported() {
    let (home, one) = (Tender::start().await, Tender::start().await);
    home.trust(&one).await;
    one.trust(&home).await;
    let config = format!("[publication]\naudience=['{}']\n{}", one.fingerprint(), machine(10));
    let drydock = Drydock::start(&config, Some(&home)).await;
    let (local, other) = (drydock.local(), one.client(&home).await);
    let theirs = provision(&other, "rootless", "theirs", 10 * GIB).await.unwrap().id;
    let mut room = ProviderApi::room(&local).await.unwrap();
    assert!(provision(&local, "rootful", "mine", GIB).await.is_err());
    other.destroy("rootless", &theirs).await.unwrap();
    let freed = tokio::time::timeout(PATIENCE, room.next()).await.unwrap().unwrap().unwrap();
    assert!(!freed.provider.is_empty());
    provision(&local, "rootful", "mine", GIB).await.unwrap();
}

// #4982: memory that cannot be read is said, never counted as none: a size
// the vendor does not state, and an instance on the machine that does not
// answer. A module with no machine of ours has nothing to refuse by.
#[tokio::test(flavor = "multi_thread")]
async fn memory_that_cannot_be_read_refuses_and_says_so() {
    let unsized_box = format!("carries=['unix'], unsized_environments=true, {}", limit(10));
    let config = provider("box", "reference", None, &unsized_box)
        + &provider("rootless", "engine", Some("box"), &limit(1000))
        + &provider("cloud", "reference", None, "unsized_environments=true");
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    let first = provision_as_told(&client, "box", "one", GIB).await.unwrap().id;
    let said = reason(provision_as_told(&client, "rootless", "two", GIB).await.unwrap_err().error);
    assert!(said.contains(&first), "{said}");
    let quota = client.quota("box").await.unwrap();
    assert!(quota.resources.iter().all(|row| row.in_use.is_none()), "{quota:?}");
    for label in ["one", "two"] {
        provision(&client, "cloud", label, 1000 * GIB).await.unwrap();
    }

    let fault = "fault={kind='unavailable', reason='the engine is down'}";
    let down = machine(10) + &provider("broken", "engine", Some("box"), &format!("{fault}, {}", limit(1000)));
    let drydock = Drydock::start(&down, None).await;
    let failure = provision_as_told(&drydock.local(), "box", "one", GIB).await.unwrap_err();
    assert_eq!(failure.left, Left::None);
    assert!(failure.error.to_string().contains("broken"), "{}", failure.error);
}

// #6076: a question holds nothing: however often it is asked, the provision
// after it has the room. It counts what else its client means to put there,
// and says of a refusal whether anything ending would change it.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_holds_nothing_and_counts_its_clients_own() {
    let drydock = Drydock::start(&machine(10), None).await;
    let client = drydock.local();
    let beside = |gibs: &[u64]| gibs.iter().map(|gib| Beside { size: size(gib * GIB), devices: vec![] }).collect::<Vec<_>>();
    let ask = |gib: u64, others: &[u64]| CanTakeRequest {
        label: None,
        size: size(gib * GIB),
        devices: vec![],
        overcommit: None,
        beside: beside(others),
        caller: None,
    };
    let told = async |ask: CanTakeRequest| {
        let told = client.can_take("box", &ask).await.unwrap();
        (told.answer, told.lasting)
    };
    for _ in 0..3 {
        assert_eq!(told(ask(10, &[])).await, (Answer::Yes, false));
    }
    assert!(client.list("box").await.unwrap().is_empty());
    assert_eq!(told(ask(6, &[4])).await, (Answer::Yes, false));
    assert_eq!(told(ask(6, &[3, 2])).await, (Answer::No, true));
    assert_eq!(told(ask(11, &[])).await, (Answer::No, true));
    provision(&client, "rootless", "crew", 6 * GIB).await.unwrap();
    assert_eq!(told(ask(6, &[])).await, (Answer::No, false));
    let full = serde_json::to_value(client.can_take("box", &ask(6, &[])).await.unwrap().refusals).unwrap();
    let refusal =
        json!({"provider": "box", "dimension": "memory", "asked": 6 * GIB, "free": 4 * GIB, "reason": "memory: 4 GiB free, 6 GiB asked"});
    assert_eq!(full, json!([refusal]));
    assert_eq!(told(ask(2, &[2])).await, (Answer::Yes, false));
    // One that is there has its room already.
    let there = CanTakeRequest::from(&request(&client, "rootless", "crew", 6 * GIB).await);
    assert_eq!(client.can_take("rootless", &there).await.unwrap().answer, Answer::Yes);
    let refused = CanTakeRequest { overcommit: Some(Overcommit::Times(2.)), ..ask(1, &[]) };
    assert_eq!(told(refused).await, (Answer::No, true));
    assert!(matches!(client.can_take("absent", &ask(1, &[])).await, Err(Error::Protocol(ProtocolError::NotFound { .. }))));
}

// #6076: at a vendor the answer is the vendor's own figures, and where it
// reports none, or none can be read, it is neither yes nor no.
#[tokio::test(flavor = "multi_thread")]
async fn a_vendors_room_is_what_it_reports_and_otherwise_unknown() {
    let row = |resource: &str, region: &str, unit: &str, in_use: u64, limit: u64| {
        format!("{{key={{resource='{resource}', region='{region}'}}, unit='{unit}', in_use={in_use}.0, limit={limit}.0}}")
    };
    let memory = |free: [u64; 2]| {
        let [here, there] =
            [("here", free[0]), ("there", free[1])].map(|(region, free)| row("memory", region, "By", (8 - free) * GIB, 8 * GIB));
        format!("quota={{resources=[{here}, {there}]}}")
    };
    let cases = [
        ("open", "agent=false".to_owned(), Answer::Unknown, None),
        ("down", "fault={kind='unavailable', reason='the vendor is down'}".into(), Answer::Unknown, None),
        ("few", "quota={concurrency_in_use=19, concurrency_limit=20}".into(), Answer::Yes, None),
        ("many", "quota={concurrency_in_use=20, concurrency_limit=20}".into(), Answer::No, Some("20 of its 20")),
        // One region with room is enough.
        ("regions", memory([1, 6]), Answer::Yes, None),
        ("full", memory([1, 2]), Answer::No, Some("2 GiB of memory free and 4 GiB")),
    ];
    let config: String = cases.iter().map(|(name, settings, ..)| provider(name, "reference", None, settings)).collect();
    let drydock = Drydock::start(&config, None).await;
    let client = drydock.local();
    let ask: CanTakeRequest = serde_json::from_value(json!({"size": size(4 * GIB)})).unwrap();
    for (name, _, answer, why) in cases {
        let told = client.can_take(name, &ask).await.unwrap();
        assert_eq!(told.answer, answer, "{name}: {told:?}");
        let said = told.reason.clone().unwrap_or_default();
        assert!(said.contains(why.unwrap_or_default()) && said.is_empty() == (answer == Answer::Yes), "{name}: {told:?}");
    }
}

// The audience is who may use drydockd, so one that names nobody, or names
// someone in a form Tender would never match, is a mistake to report at start.
// glue: one parser check, by example.
#[test]
fn a_publication_names_its_audience_by_fingerprint() {
    let parse = |audience: &str| Config::parse(&format!("[publication]\naudience=[{audience}]\n"));
    assert!(parse(&format!("'{}'", "a1".repeat(32))).is_ok());
    for audience in ["", "'feta'", &format!("'{}'", "A1".repeat(32))] {
        assert!(parse(audience).is_err(), "{audience}");
    }
    assert!(Config::parse("[publication]\n").is_err());
}

// #4982, on an engine: the caller, and the memory each container holds, are
// what the engine keeps, so a drydockd and a host that never saw them made
// read them back. A container without a limit holds an amount nobody knows.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_keeps_who_has_what() {
    let (home, away) = (Tender::start().await, Tender::start().await);
    home.trust(&away).await;
    away.trust(&home).await;
    let dir = private_dir();
    let engine = Engine::default();
    engine.serve(&dir.path().join("engine.sock"));
    let config = format!(
        "[publication]\naudience=['{}']\n[providers.engine]\nmodule='docker_engine'\nsettings={{endpoint='unix://{}'}}\n",
        away.fingerprint(),
        dir.path().join("engine.sock").display()
    );
    let asks = |label: &str, gib: u64| {
        let image = json!({"provider": "engine", "id": "sha256:i", "platform": {"os": "linux", "architecture": "amd64"},
            "image_digest": "i", "tools_digest": "t"});
        let ask = json!({"label": label, "prepared": image, "size": size(gib * GIB), "ssh_public_key": "ssh-ed25519 AAAA"});
        serde_json::from_value::<ProvisionRequest>(ask).unwrap()
    };
    let mut made = vec![];
    for restarted in [false, true] {
        let mut drydock = Drydock::start(&config, Some(&home)).await;
        let clients = [drydock.local(), away.client(&home).await];
        if !restarted {
            for (client, gib) in clients.iter().zip([3, 4]) {
                // Launching the agent is another test's: what the vendor keeps is this one's.
                let _ = ProviderApi::provision(client, "engine", &asks("crew", gib)).await;
                made.push(listed(client, "engine").await);
            }
        }
        for ((client, own), gib) in clients.iter().zip(&made).zip([3, 4]) {
            assert_eq!(&listed(client, "engine").await, own);
            assert_eq!(client.inspect("engine", &own[0]).await.unwrap().granted_size, Some(size(gib * GIB)));
        }
        let quota = clients[0].quota("engine").await.unwrap();
        let memory = quota.resources.iter().find(|r| r.key.resource == ResourceKind::Memory).unwrap();
        assert_eq!((memory.in_use, memory.limit), (Some((7 * GIB) as f64), Some((10 * GIB) as f64)));
        for client in &clients {
            let said = reason(ProviderApi::provision(client, "engine", &asks("more", 4)).await.unwrap_err().error);
            assert!(said.contains("3 GiB") && said.contains("4 GiB"), "{said}");
        }
        drydock.stop().await;
    }
    assert!(made.iter().all(|own| own.len() == 1) && made[0] != made[1], "{made:?}");

    engine.containers.lock().unwrap()[1]["HostConfig"]["Memory"] = json!(0);
    let drydock = Drydock::start(&config, Some(&home)).await;
    let said = reason(ProviderApi::provision(&drydock.local(), "engine", &asks("more", 1)).await.unwrap_err().error);
    // It is another caller's, whose environments are not named.
    assert!(!said.contains(&made[1][0]) && said.contains("another caller's"), "{said}");
}

// #5209: provisions of one label take turns through the agent's upload and
// start, so two at once are one creation and one environment that exists,
// whether or not the module keeps labels to one environment itself. Another
// label's provision waits for neither. The clock is paused: each sleep ends
// once drydockd and its host, both in this process, have nothing left to do,
// so by the last the second provision has gone as far as it can.
#[tokio::test(start_paused = true)]
async fn provisions_of_one_label_take_turns_through_the_agents_start() {
    for exclusive in [true, false] {
        let uploads = uploads::Uploads::default();
        let config = provider("a", "uploads", None, &format!("agent=true, exclusive_label={exclusive}"));
        let modules = [("uploads".to_owned(), std::sync::Arc::new(uploads.clone()) as _)].into();
        let drydock = Drydock::start_with(&config, None, modules).await;
        let clients = [drydock.local(), drydock.local()];
        let crew = request(&clients[0], "a", "crew", GIB).await;
        let both = futures::future::join_all(clients.iter().map(|client| ProviderApi::provision(client, "a", &crew)));
        let meanwhile = async {
            uploads.begun.acquire().await.unwrap().forget();
            for _ in 0..1000 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let other = provision(&clients[0], "a", "other", GIB).await.unwrap();
            uploads.release.add_permits(1);
            other.id
        };
        let (both, other) = tokio::join!(both, meanwhile);
        let both: Vec<_> = both.into_iter().map(|made| made.unwrap()).collect();
        let created = both.iter().filter(|made| matches!(made, Provisioned::Created(_))).count();
        let ids: Vec<_> = both.into_iter().map(|made| made.into_inner().id).collect();
        assert_eq!((created, &ids[0]), (1, &ids[1]), "exclusive_label={exclusive}");
        assert_ne!(ids[0], other);
    }
}

// #5276: a client that hangs up during the agent's upload leaves nothing a
// retry could take for the agent, though its executable is half written and
// the vendor may write the rest at any time. The retry of the label answers
// the same environment with a whole agent started, as does one after the late
// write, and what the first upload left is gone. The clock is paused, as above.
#[tokio::test(start_paused = true)]
async fn a_retry_never_starts_an_agent_whose_upload_was_cut_off() {
    let uploads = uploads::Uploads::default();
    let config = provider("a", "uploads", None, "agent=true, exclusive_label=true");
    let modules = [("uploads".to_owned(), std::sync::Arc::new(uploads.clone()) as _)].into();
    let drydock = Drydock::start_with(&config, None, modules).await;
    let leaving = drydock.local();
    let crew = request(&leaving, "a", "crew", GIB).await;
    tokio::select! {
        made = ProviderApi::provision(&leaving, "a", &crew) => panic!("the upload is still open: {made:?}"),
        begun = uploads.begun.acquire() => begun.unwrap().forget(),
    }
    drop(leaving);
    let client = drydock.local();
    let left = ProviderApi::list(&client, "a").await.unwrap();
    let [left] = &left[..] else { panic!("one environment: {left:?}") };

    let retry = async || match ProviderApi::provision(&client, "a", &crew).await.unwrap() {
        Provisioned::Existing(environment) => environment.id,
        Provisioned::Created(made) => panic!("a second environment: {made:?}"),
    };
    assert_eq!(retry().await, left.id);
    assert_eq!(uploads.files(&left.id), ["drydock-agent"]);
    uploads.release.add_permits(1);
    uploads.ended.acquire_many(2).await.unwrap().forget();
    assert_eq!(retry().await, left.id);
    assert_eq!(uploads.files(&left.id), ["drydock-agent"]);
}
