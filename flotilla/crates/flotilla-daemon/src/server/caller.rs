//! Who is calling. Every connection becomes a [`CommandCaller`] here, whatever socket or route it
//! came by, and what it changes is recorded as asked for by who this says it is (#5696).

use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::{fs, path::Path};

use std::sync::Arc;

use flotilla_address::{Address, Kind};
use flotilla_core::in_process::InProcessDaemon;
use flotilla_engine_messages::outside::{Connection, Conversation};
use flotilla_protocol::{By, CallerCrew, CallerHost, CallerProcess, CommandCaller, EnvironmentId, SessionOpen};
use rigging_process::running;

use super::{environment_sockets::SocketReach, CallerPerson};
use crate::fleet_members::FleetMembers;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PeerCredential {
    pid: Option<u32>,
    uid: u32,
}

impl PeerCredential {
    /// From the kernel's peer credentials as rigging-http-serve reports them.
    pub(super) fn from_kernel(uid: u32, pid: Option<i32>) -> Self {
        Self { pid: pid.and_then(|pid| u32::try_from(pid).ok()), uid }
    }
}

pub(super) fn socket_peer_credential(stream: &tokio::net::UnixStream) -> Option<PeerCredential> {
    let credentials = stream.peer_cred().ok()?;
    Some(PeerCredential { pid: credentials.pid().and_then(|pid| u32::try_from(pid).ok()), uid: credentials.uid() })
}

/// Another home's flotillad, calling for itself.
pub fn host_caller(host: CallerHost) -> CommandCaller {
    CommandCaller { host: Some(host), ..CommandCaller::default() }
}

/// A client on another home's account: the person that home's instance is listed for.
pub async fn home_account_caller(daemon: &Arc<InProcessDaemon>, host: CallerHost) -> CommandCaller {
    CommandCaller { by: FleetMembers::new(Arc::clone(daemon)).instance_by(&host.instance).await, ..host_caller(host) }
}

/// A person of the fleet, through one of their instances.
pub fn person_caller(person: CallerPerson) -> CommandCaller {
    CommandCaller { by: By::person(&person.person), via: Some(person.via), ..CommandCaller::default() }
}

/// A crew placed in the environment it calls from.
pub(super) fn crew_caller(daemon: &InProcessDaemon, crew: CallerCrew) -> CommandCaller {
    CommandCaller { by: daemon.crew_by(&crew), crew: Some(crew), ..CommandCaller::default() }
}

/// Someone holding a credential of the account this daemon runs as.
pub async fn account_caller(daemon: &Arc<InProcessDaemon>) -> CommandCaller {
    CommandCaller { by: FleetMembers::new(Arc::clone(daemon)).account_by().await, ..CommandCaller::default() }
}

/// Whom `host` calls for, as it says. A build before #5696 names a crew without its session.
pub(super) fn on_behalf_caller(daemon: &InProcessDaemon, host: CallerHost, on_behalf_of: CommandCaller) -> CommandCaller {
    let by = match (&on_behalf_of.by, &on_behalf_of.crew) {
        (By::NotKnown, Some(crew)) => daemon.crew_by(crew),
        (by, _) => by.clone(),
    };
    CommandCaller { by, crew: on_behalf_of.crew, via: on_behalf_of.via, ..host_caller(host) }
}

/// `caller` as the agent `agent` names, which runs the client that calls: its session, attached
/// while the connection is held. The agent works for the person it says, else for `caller`. It
/// grants nothing. A crew is known by its own session, and makes no second.
pub(super) async fn agent_caller(
    daemon: &Arc<InProcessDaemon>,
    caller: &CommandCaller,
    agent: SessionOpen,
) -> Result<(CommandCaller, Option<Connection>), String> {
    if caller.crew.is_some() {
        return Ok((caller.clone(), None));
    }
    let on_behalf_of = match &agent.on_behalf_of {
        Some(name) => Some(listed_person(&FleetMembers::new(daemon.clone()), name).await?),
        None => caller.by.address().filter(|address| address.kind() == Kind::Person),
    };
    let conversation = Conversation { harness: agent.harness, id: agent.conversation };
    let connection = daemon.message_primitives().connect_outside(conversation, on_behalf_of).await?;
    Ok((CommandCaller { by: By::known(&connection.address), ..caller.clone() }, Some(connection)))
}

/// The address of person `name` when the fleet's designation lists them, else why not.
async fn listed_person(members: &FleetMembers, name: &str) -> Result<Address, String> {
    let Some(people) = members.people().await? else {
        return Err(format!("`--for {name}`: this host holds no fleet designation, so no person is listed; leave `--for` out"));
    };
    if !people.iter().any(|person| person.name == name) {
        let listed = people.iter().map(|person| person.name.as_str()).collect::<Vec<_>>().join(", ");
        let listed = if listed.is_empty() { "nobody".to_owned() } else { listed };
        return Err(format!("`--for {name}`: the fleet's designation lists no person `{name}`; it lists {listed}"));
    }
    Address::root(Kind::Person, name).map_err(|error| format!("`--for {name}`: {error}"))
}

/// The process at the other end of a socket of this machine: [`resolve_main_caller`] says who it is.
pub(super) fn caller_from_peer(peer: Option<PeerCredential>) -> Result<CommandCaller, String> {
    let credentials = peer.ok_or("CallerIdentityUnavailable: socket peer credentials unavailable")?;
    #[cfg(target_os = "linux")]
    if credentials.pid.is_none() {
        return Err("CallerIdentityUnavailable: socket peer PID unavailable".into());
    }
    let process = credentials.pid.map(|pid| process_identity(pid, credentials.uid)).transpose()?;
    Ok(CommandCaller { by: By::NotKnown, process, ..CommandCaller::default() })
}

pub(super) fn missing_crew_message(action: &str) -> String {
    missing_crew_message_for_os(action, std::env::consts::OS)
}

fn missing_crew_message_for_os(action: &str, os: &str) -> String {
    if matches!(os, "linux" | "macos") {
        format!("{action} requires a calling crew session")
    } else {
        format!("{action} requires a calling crew session: peer identity unavailable on {os}")
    }
}

fn process_identity(pid: u32, uid: u32) -> Result<CallerProcess, String> {
    #[cfg(target_os = "linux")]
    let container = {
        let contents = fs::read_to_string(Path::new("/proc").join(pid.to_string()).join("cgroup"))
            .map_err(|error| format!("CallerIdentityUnavailable: cannot read peer cgroup: {error}"))?;
        container_from_cgroup(&contents)
    };
    #[cfg(not(target_os = "linux"))]
    let container = None;
    Ok(CallerProcess::builder()
        .pid(pid)
        .uid(uid)
        .maybe_executable(running::executable(pid))
        .argv(running::arguments(pid).unwrap_or_default())
        .maybe_container(container)
        .build())
}

/// The variables `peer` runs with. A call from the daemon's own process claims none: only a test
/// makes one, and the session that test runs in is not the caller it plays (#5530).
pub(super) fn claims_from_peer(peer: Option<PeerCredential>) -> HashMap<String, String> {
    peer.and_then(|peer| peer.pid).filter(|pid| *pid != std::process::id()).and_then(running::environment).unwrap_or_default()
}

/// The kernel peer evidence an environment socket may use. A forwarded
/// socket's peer is the controller's own ssh client: neither its credentials
/// nor its environment identify a crew, so only placement and in-band claims do.
///
/// Trust boundary: crews placed on one SSH host share its account, and
/// any process of that account can reach the owner-only forwarded socket and
/// claim any crew placed in that Environment (never one placed elsewhere).
/// They are mutually trusted, exactly as crews are on a host-direct daemon
/// host. With several crews and no claims, identity is ambiguous and refused.
pub(super) fn reach_evidence(reach: SocketReach, peer: Option<PeerCredential>) -> Option<PeerCredential> {
    match reach {
        SocketReach::Mounted => peer,
        SocketReach::Forwarded => None,
    }
}

/// Add a client's in-band claims to the kernel-peer claims. Either source can
/// only narrow placement, so the two must agree on any variable both carry.
pub(super) fn combine_claims(
    mut peer: HashMap<String, String>,
    in_band: &std::collections::BTreeMap<String, String>,
) -> Result<HashMap<String, String>, String> {
    for key in flotilla_protocol::CREW_CLAIM_VARIABLES {
        let Some(claim) = in_band.get(key) else { continue };
        match peer.get(key) {
            Some(existing) if existing != claim => {
                return Err(format!("CallerIdentityMismatch: in-band {key} disagrees with the peer process"));
            }
            _ => {
                peer.insert(key.to_string(), claim.clone());
            }
        }
    }
    Ok(peer)
}

/// Claims can only narrow identities already established by placement.
pub(super) fn check_claims(crews: Vec<CallerCrew>, claims: &HashMap<String, String>) -> Result<CallerCrew, String> {
    if crews.is_empty() {
        return Err("EnvironmentIdentityUnavailable: no placed crew".into());
    }
    let mut matching = crews.into_iter().filter(|crew| {
        [
            ("FLOTILLA_NAMESPACE", Some(crew.namespace.as_str())),
            ("FLOTILLA_CONVOY", Some(crew.convoy.as_str())),
            ("FLOTILLA_VESSEL", Some(crew.vessel.as_str())),
            ("FLOTILLA_CREW_ROLE", Some(crew.role.as_str())),
            ("FLOTILLA_CREW_ID", Some(crew.crew_id.as_str())),
            ("FLOTILLA_TERMINAL_SESSION", crew.terminal_session.as_deref()),
        ]
        .into_iter()
        .all(|(key, actual)| claims.get(key).is_none_or(|claim| Some(claim.as_str()) == actual))
    });
    let crew = matching.next().ok_or("CallerIdentityMismatch: claims disagree with placed crew identity")?;
    if matching.next().is_some() {
        return Err("CallerIdentityAmbiguous: multiple placed crew sessions".into());
    }
    Ok(crew)
}

#[derive(Debug)]
pub(super) struct CallerResolution {
    pub caller: CommandCaller,
    pub transport_bound: bool,
}

fn legacy_crew_identity(environment: &HashMap<String, String>) -> Option<CallerCrew> {
    Some(
        CallerCrew::builder()
            .namespace(environment.get("FLOTILLA_NAMESPACE")?.clone())
            .convoy(environment.get("FLOTILLA_CONVOY")?.clone())
            .vessel(environment.get("FLOTILLA_VESSEL")?.clone())
            .role(environment.get("FLOTILLA_CREW_ROLE")?.clone())
            .crew_id(environment.get("FLOTILLA_CREW_ID")?.clone())
            .maybe_terminal_session(environment.get("FLOTILLA_TERMINAL_SESSION").cloned())
            .build(),
    )
}

/// Read kernel mount evidence independently of controller adoption readiness.
#[cfg(target_os = "linux")]
pub(super) fn mountinfo(pid: u32) -> Result<String, String> {
    fs::read_to_string(Path::new("/proc").join(pid.to_string()).join("mountinfo"))
        .map_err(|error| format!("CallerIdentityUnavailable: cannot read peer mounts: {error}"))
}

#[cfg(not(target_os = "linux"))]
pub(super) fn mountinfo(_pid: u32) -> Result<String, String> {
    Err("CallerIdentityUnavailable: container mount evidence unavailable".into())
}

fn environment_socket_is_mounted(environment: &EnvironmentId, mounts: &str) -> Result<bool, String> {
    if mounts.trim().is_empty() {
        return Err("CallerIdentityUnavailable: empty peer mount table".into());
    }
    let directory = super::environment_sockets::directory_name(environment);
    for line in mounts.lines() {
        let (fields, _) = line.split_once(" - ").ok_or("CallerIdentityUnavailable: malformed peer mount table")?;
        let fields: Vec<_> = fields.split_whitespace().collect();
        if fields.len() < 6 {
            return Err("CallerIdentityUnavailable: malformed peer mount fields".into());
        }
        // Docker's immutable bind mount source is the daemon-created dedicated
        // directory. The main socket used the daemon run directory instead.
        let source = std::path::Path::new(fields[3]).file_name().and_then(|name| name.to_str()).unwrap_or_default();
        if fields[4] == flotilla_environment::environment::CONTAINED_DAEMON_SOCKET_DIRECTORY && source == directory {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) async fn resolve_main_caller(
    daemon: &Arc<InProcessDaemon>,
    mut caller: CommandCaller,
    claims: &HashMap<String, String>,
    mounts: Option<&str>,
) -> Result<CallerResolution, String> {
    let Some(container) = caller.process.as_ref().and_then(|process| process.container.as_ref()) else {
        // Host-direct has no isolation boundary and is explicitly out of scope.
        // Preserve its existing variable-derived identity, without a new override.
        caller.crew = legacy_crew_identity(claims);
        caller.by = match (&caller.crew, &caller.process) {
            (Some(crew), _) => daemon.crew_by(crew),
            // SAFETY: geteuid has no preconditions and does not mutate process state.
            (None, Some(process)) if process.uid == unsafe { libc::geteuid() } => FleetMembers::new(Arc::clone(daemon)).account_by().await,
            (None, _) => By::NotKnown,
        };
        return Ok(CallerResolution { caller, transport_bound: false });
    };
    let mounts = mounts.ok_or("CallerIdentityUnavailable: peer mount evidence unavailable")?;
    // The container is the backing a contained environment of this home was realised under.
    let reads = daemon.lifecycle_reads();
    let live = tokio::task::spawn_blocking(flotilla_schema::reads::carry(move || reads.environments()?.live_readable()))
        .await
        .map_err(|error| format!("CallerIdentityUnavailable: {error}"))?
        .map_err(|error| format!("CallerIdentityUnavailable: {error}"))?;
    // Host-direct records cannot establish container authority.
    let mut environments =
        live.into_iter().filter(|environment| environment.spec.docker.is_some() && environment.identity() == Some(container.as_str()));
    let environment = environments.next().ok_or("CallerIdentityUnavailable: container has no placed environment")?;
    if environments.next().is_some() {
        return Err("CallerIdentityAmbiguous: container maps to multiple environments".into());
    }
    let environment = EnvironmentId::new(environment.name);
    if !environment_socket_is_mounted(&environment, mounts)? {
        return Err("CallerIdentityMismatch: container has no matching environment socket mount".into());
    }
    let crews = super::environment_connection::environment_crews(daemon, &environment).await?;
    let crew = check_claims(crews, claims)?;
    caller = CommandCaller { process: caller.process, ..crew_caller(daemon, crew) };
    Ok(CallerResolution { caller, transport_bound: true })
}

#[cfg(target_os = "linux")]
fn container_from_cgroup(contents: &str) -> Option<String> {
    // The outermost container is the provisioned vessel and socket trust
    // boundary; nested Docker-in-Docker IDs cannot select a different vessel.
    contents.lines().flat_map(|line| line.split('/').skip(1)).find_map(|component| {
        let without_scope = component.strip_suffix(".scope").unwrap_or(component);
        let candidate = without_scope
            .strip_prefix("docker-")
            .or_else(|| without_scope.strip_prefix("cri-containerd-"))
            .or_else(|| without_scope.strip_prefix("libpod-"))
            .unwrap_or(without_scope);
        (candidate.len() == 64 && candidate.bytes().all(|byte| byte.is_ascii_hexdigit())).then(|| candidate.to_ascii_lowercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // #3618: forwarded sockets never take crew evidence from the kernel peer,
    // whose process is the controller's own ssh client.
    #[test]
    fn forwarded_sockets_discard_kernel_peer_evidence() {
        let peer = PeerCredential::from_kernel(1000, Some(42));
        assert_eq!(reach_evidence(SocketReach::Mounted, Some(peer)), Some(peer));
        assert_eq!(reach_evidence(SocketReach::Forwarded, Some(peer)), None);
        assert!(claims_from_peer(reach_evidence(SocketReach::Forwarded, Some(PeerCredential::from_kernel(0, Some(1))))).is_empty());
    }

    // #3618: in-band claims add to kernel-peer claims but can never contradict
    // them, and unknown variables are not carried.
    #[hegel::test]
    fn in_band_claims_narrow_and_never_contradict_peer_claims(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let key = flotilla_protocol::CREW_CLAIM_VARIABLES[tc.draw(gs::integers::<usize>().min_value(0).max_value(5))];
        let peer_value = tc.draw(gs::sampled_from(vec![None, Some("a"), Some("b")]));
        let in_band_value = tc.draw(gs::sampled_from(vec![None, Some("a"), Some("b")]));
        let peer: HashMap<String, String> = peer_value.map(|value| (key.to_string(), value.to_string())).into_iter().collect();
        let mut in_band: std::collections::BTreeMap<String, String> =
            in_band_value.map(|value| (key.to_string(), value.to_string())).into_iter().collect();
        in_band.insert("PATH".into(), "/forged".into());
        let combined = combine_claims(peer, &in_band);
        match (peer_value, in_band_value) {
            (Some(peer), Some(claim)) if peer != claim => {
                assert!(combined.expect_err("contradiction").starts_with("CallerIdentityMismatch:"));
            }
            (peer, claim) => {
                let combined = combined.expect("consistent claims");
                assert_eq!(combined.get(key).map(String::as_str), peer.or(claim));
                assert!(!combined.contains_key("PATH"));
            }
        }
    }

    // Every field independently rejects forged and empty claims; absence and
    // matching claims accept exactly one placed session, never duplicates.
    #[hegel::test]
    fn claims_only_narrow_placed_identity(tc: hegel::TestCase) {
        use hegel::generators as gs;
        let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(4));
        let crew = CallerCrew::builder()
            .namespace("ns".into())
            .convoy("convoy".into())
            .vessel("vessel".into())
            .role("coder".into())
            .crew_id("crew".into())
            .terminal_session("session".into())
            .build();
        for (key, value) in [
            ("FLOTILLA_NAMESPACE", "ns"),
            ("FLOTILLA_CONVOY", "convoy"),
            ("FLOTILLA_VESSEL", "vessel"),
            ("FLOTILLA_CREW_ROLE", "coder"),
            ("FLOTILLA_CREW_ID", "crew"),
            ("FLOTILLA_TERMINAL_SESSION", "session"),
        ] {
            for claim in [None, Some(value), Some("forged"), Some("")] {
                let claims = claim.map(|value| HashMap::from([(key.into(), value.into())])).unwrap_or_default();
                assert_eq!(
                    check_claims(vec![crew.clone(); count], &claims).is_ok(),
                    count == 1 && (claim.is_none() || claim == Some(value))
                );
            }
        }
    }

    // Unavailable kernel evidence must refuse, never downgrade a container to host.
    #[cfg(target_os = "linux")]
    #[test]
    fn missing_peer_cgroup_refuses_identity() {
        assert!(caller_from_peer(Some(PeerCredential { pid: Some(u32::MAX), uid: 0 }))
            .unwrap_err()
            .starts_with("CallerIdentityUnavailable:"));
        assert!(caller_from_peer(None).is_err());
        assert!(mountinfo(u32::MAX).unwrap_err().starts_with("CallerIdentityUnavailable:"));
    }

    #[test]
    fn unsupported_platform_refusal_explains_missing_peer_identity() {
        assert_eq!(
            missing_crew_message_for_os("artifact put", "freebsd"),
            "artifact put requires a calling crew session: peer identity unavailable on freebsd"
        );
        assert_eq!(
            missing_crew_message_for_os("artifact get", "freebsd"),
            "artifact get requires a calling crew session: peer identity unavailable on freebsd"
        );
        for os in ["linux", "macos"] {
            assert_eq!(missing_crew_message_for_os("artifact put", os), "artifact put requires a calling crew session");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn extracts_container_id_from_cgroup() {
        let id = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        for path in [
            format!("/system.slice/docker-{id}.scope"),
            format!("/docker/{id}/nested"),
            format!("/kubepods/cri-containerd-{id}.scope/child"),
            format!("/libpod-{id}.scope"),
        ] {
            assert_eq!(container_from_cgroup(&format!("0::{path}\n")), Some(id.to_string()));
        }
        assert_eq!(container_from_cgroup(&format!("0::/docker/{}\n", id.to_ascii_uppercase())), Some(id.into()));
        assert_eq!(container_from_cgroup("0::/user.slice/host.scope\n"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn child_socket_peer_exposes_claims_without_crew_authority() {
        use std::{os::unix::net::UnixListener, process::Command, thread, time::Duration};

        let directory = flotilla_test_support::TestSocketDir::new();
        let path = directory.socket_path("peer.sock");
        let listener = UnixListener::bind(&path).expect("bind unix socket");
        let mut child = Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "server::caller::tests::connect_as_crew_child", "--nocapture"])
            .env("FLOTILLA_TEST_SOCKET", &path)
            .env("FLOTILLA_NAMESPACE", "test-namespace")
            .env("FLOTILLA_CONVOY", "test-convoy")
            .env("FLOTILLA_VESSEL", "test-vessel")
            .env("FLOTILLA_CREW_ROLE", "coder")
            .env("FLOTILLA_CREW_ID", "test-crew")
            .env("FLOTILLA_TERMINAL_SESSION", "test-terminal")
            .spawn()
            .expect("spawn crew child");
        let (stream, _) = listener.accept().expect("accept crew child");
        // The child is a real process, alive in real time: it must outlast this wait.
        thread::sleep(Duration::from_millis(650));
        assert!(child.try_wait().expect("check crew child").is_none(), "crew child must remain alive until identity is read");
        stream.set_nonblocking(true).expect("set nonblocking");
        let stream = tokio::net::UnixStream::from_std(stream).expect("tokio stream");
        let peer = socket_peer_credential(&stream).expect("peer credentials");
        assert_eq!(peer.pid, Some(child.id()));
        let caller = caller_from_peer(Some(peer)).expect("peer identity");
        let process = caller.process.expect("peer process identity");
        assert_eq!(process.pid, child.id());
        assert!(process.executable.is_some());
        assert!(!process.argv.is_empty());
        assert!(caller.crew.is_none(), "variables never create crew identity");
        let claims = claims_from_peer(socket_peer_credential(&stream));
        let crew = check_claims(
            vec![CallerCrew::builder()
                .namespace("test-namespace".into())
                .convoy("test-convoy".into())
                .vessel("test-vessel".into())
                .role("coder".into())
                .crew_id("test-crew".into())
                .terminal_session("test-terminal".into())
                .build()],
            &claims,
        )
        .expect("matching claims");
        assert_eq!(crew.namespace, "test-namespace");
        assert_eq!(crew.convoy, "test-convoy");
        assert_eq!(crew.vessel, "test-vessel");
        assert_eq!(crew.role, "coder");
        assert_eq!(crew.crew_id, "test-crew");
        drop(stream);
        assert!(child.wait().expect("wait for crew child").success());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn connect_as_crew_child() {
        use std::{io::Read, os::unix::net::UnixStream};

        let Ok(path) = std::env::var("FLOTILLA_TEST_SOCKET") else { return };
        let mut stream = UnixStream::connect(path).expect("connect to test listener");
        let mut byte = [0];
        assert_eq!(stream.read(&mut byte).expect("wait for parent to finish"), 0);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn unix_socket_peer_credentials_identify_the_connecting_process() {
        let directory = flotilla_test_support::TestSocketDir::new();
        let path = directory.socket_path("peer.sock");
        let listener = tokio::net::UnixListener::bind(&path).expect("bind unix socket");
        let connect = tokio::net::UnixStream::connect(&path);
        let (accepted, connected) = tokio::join!(listener.accept(), connect);
        let (stream, _) = accepted.expect("accept unix peer");
        connected.expect("connect unix peer");

        let caller = caller_from_peer(socket_peer_credential(&stream)).expect("peer identity");
        let process = caller.process.expect("peer process identity");
        assert_eq!(process.pid, std::process::id());
        assert_eq!(process.uid, unsafe { libc::geteuid() });
        assert!(process.executable.is_some());
        assert!(!process.argv.is_empty());
    }
}
