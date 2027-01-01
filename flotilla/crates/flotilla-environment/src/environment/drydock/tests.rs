//! The adapter against an in-memory drydock and vessel agent. Drydock's own
//! daemon, hosts and agent are exercised where the composition root's
//! implementation of the API lives.
use super::{memory::MemoryApi, *};
use crate::environment::agent::memory::{MemoryAgent, MemoryLink, TOOLS_IMAGE};
use crate::environment::registry_auth::{RegistryAuthMaterial, RegistryConfig};
use hegel::generators as gs;

struct Fixture {
    api: Arc<MemoryApi>,
    agent: Arc<MemoryAgent>,
    _directory: tempfile::TempDir,
    workspace: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join("workspace");
        let (api, _) = MemoryApi::new("memory", directory.path().join("agent.sock"));
        api.declaration.lock().unwrap().capabilities.workspace_root = workspace.display().to_string();
        Self { api, agent: MemoryAgent::new(), _directory: directory, workspace }
    }
    fn provider(&self) -> DrydockEnvironmentProvider {
        DrydockEnvironmentProvider::new(self.api.clone(), Arc::new(MemoryLink(self.agent.clone())), "memory".into(), "memory".into())
            .with_guest_homes(self.homes())
            .with_agent_timeout(Duration::from_secs(1))
    }
    /// Where a user its image gives no home gets one.
    fn homes(&self) -> PathBuf {
        self.workspace.with_file_name("homes")
    }
}

fn spec() -> flotilla_resources::EnvironmentSpec {
    flotilla_resources::EnvironmentSpec {
        cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
            devices: Vec::new(),
            probe_needs: Default::default(),
            image: format!("example.test/crew@sha256:{}", "a".repeat(64)),
            image_build_ref: None,
            size: flotilla_resources::CloudSandboxSize { cpus: 1, memory_bytes: 1024, disk_bytes: Some(1024) },
            lifetime_cap_seconds: None,
            mounts: Vec::new(),
            user: None,
            env: Default::default(),
            capture: None,
        }),
        ..Default::default()
    }
}

// Shim `drydock-declaration-untold`: a drydockd that tells of no change in a declaration is asked
// again every five seconds, however often its stream tells of something else.
#[tokio::test(start_paused = true)]
async fn a_busy_stream_puts_off_no_asking_again_of_a_drydockd_that_does_not_tell() {
    for (tells, expected) in [(false, 12), (true, 0)] {
        let (api, streams) = MemoryApi::new("memory", "/agent.sock".into());
        api.tells_declarations.store(tells, std::sync::atomic::Ordering::Relaxed);
        let records = futures::stream::unfold((), |()| async {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let record =
                wire::ObserveRecord::Snapshot { cursor: "c".into(), environments: Vec::new(), unavailable_providers: Default::default() };
            Some((Ok(record), ()))
        });
        assert!(streams.send(Box::pin(records)).await.is_ok());
        let hub = observations::Hub::of(observations::Connection::start(api), "memory");
        let mut declarations = hub.declarations();
        tokio::time::sleep(Duration::from_millis(500)).await;
        declarations.borrow_and_update();
        let mut ticks = 0;
        let _ = tokio::time::timeout(Duration::from_secs(60), async {
            while declarations.changed().await.is_ok() {
                ticks += 1;
            }
        })
        .await;
        assert_eq!(ticks, expected, "tells: {tells}");
    }
}

// The declared capabilities are reported only as far as this adapter
// implements them, its checkout its own choice rather than drydock's; an
// instance drydock does not serve is not ready.
#[tokio::test]
async fn readiness_and_capabilities_follow_the_declaration() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    assert_eq!(provider.capabilities(), None, "nothing is declared before drydock is asked");
    fixture.api.declaration.lock().unwrap().readiness = wire::Readiness::MissingCredential { reason: "no key".into() };
    assert!(matches!(provider.detect_readiness().await, ProviderReadiness::MissingCredential { .. }));
    fixture.api.declaration.lock().unwrap().readiness = wire::Readiness::Ready;
    assert_eq!(provider.detect_readiness().await, ProviderReadiness::Ready);
    let capabilities = provider.capabilities().expect("drydock declared the instance");
    assert_eq!(capabilities.checkout_strategies, vec![CheckoutStrategy::CloneInVessel]);
    assert_eq!(capabilities.egress_enforcement, EgressEnforcement::Advisory);
    let absent =
        DrydockEnvironmentProvider::new(fixture.api.clone(), Arc::new(MemoryLink(fixture.agent.clone())), "other".into(), "other".into());
    assert!(matches!(absent.detect_readiness().await, ProviderReadiness::MissingTool { reason } if reason.contains("absent")));
}

// An inventory handle describes its provider as drydock declares it, even from an instance that
// has not been asked anything yet.
#[tokio::test]
async fn an_inventory_handle_describes_what_drydock_declares() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();

    let fresh = fixture.provider();
    let listed = fresh.list().await.unwrap();
    let descriptor = listed[0].provider_descriptor().expect("a cloud backing describes its provider");
    assert_eq!((descriptor.host_version.as_str(), descriptor.module_version.as_deref()), ("memory-1", Some("module-1")));
    assert_eq!(Some(descriptor.capabilities), fresh.capabilities());
    assert_eq!(fresh.capabilities().unwrap().workspace_root, fixture.workspace);
}

// #6076: a drydockd older than the question does not know the route: neither a yes nor a no.
#[tokio::test]
async fn an_older_drydockd_does_not_say_whether_it_has_room() {
    let room = Fixture::new().provider().room(&RoomAsk::default()).await;
    assert!(matches!(&room, Room::Unknown { reason } if reason.contains("unknown route")), "{room:?}");
}

/// An observation stream that stands until the sender goes, as the connection to one drydockd does.
fn connection() -> (tokio::sync::oneshot::Sender<()>, wire::ObservationStream) {
    let (stands, gone) = tokio::sync::oneshot::channel::<()>();
    (stands, Box::pin(futures::stream::once(gone).filter_map(|_| async { None })))
}

// #6146: a drydockd replaced under a running flotillad is asked anew what it reports of room, whether
// the one before it knew the question or not, and a waiting crew tries again as it returns. One
// that does not know is not asked again until then.
#[tokio::test(start_paused = true)]
async fn each_connection_to_drydockd_asks_it_for_reports_of_room_again() {
    let (api, streams) = MemoryApi::new("memory", "/agent.sock".into());
    let provider = DrydockEnvironmentProvider::new(api.clone(), Arc::new(MemoryLink(MemoryAgent::new())), "memory".into(), "memory".into());
    let mut reports = provider.room_reports().unwrap();
    let mut told = async || {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        std::iter::from_fn(|| reports.try_recv().ok()).count()
    };
    let asked = || api.asked_room.load(std::sync::atomic::Ordering::Relaxed);

    let (older, stream) = connection();
    streams.send(stream).await.ok().unwrap();
    told().await;
    let before = asked();
    assert_eq!((told().await, asked()), (0, before), "one that does not know is left alone");

    let room = tokio::sync::broadcast::Sender::new(1);
    *api.room.lock().unwrap() = Some(room.clone());
    drop(older);
    let (newer, stream) = connection();
    streams.send(stream).await.ok().unwrap();
    assert_eq!(told().await, 1, "a newer one has returned");
    room.send(()).expect("it was asked for its reports");
    assert_eq!(told().await, 1, "and its report is heard");

    *api.room.lock().unwrap() = None;
    drop((room, newer));
    let (_older, stream) = connection();
    streams.send(stream).await.ok().unwrap();
    assert!(told().await > 0, "an older one has returned");
    let before = asked();
    assert_eq!((told().await, asked()), (0, before), "and is left alone");
}

// #6146: a drydockd that stated nothing of a vessel's resources may be replaced by one that does.
#[tokio::test(start_paused = true)]
async fn each_connection_to_drydockd_asks_it_for_a_vessels_resources_again() {
    let (api, streams) = MemoryApi::new("memory", "/agent.sock".into());
    let provider = DrydockEnvironmentProvider::new(api.clone(), Arc::new(MemoryLink(MemoryAgent::new())), "memory".into(), "memory".into());
    let (older, stream) = connection();
    streams.send(stream).await.ok().unwrap();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let request = wire::ProvisionRequest {
        label: "crew".into(),
        prepared: prepared.get::<Prepared>(&provider.owner).unwrap().prepared.clone(),
        size: wire::Size { cpus: 1., memory_bytes: 1024, disk_bytes: None },
        egress: wire::EgressRequest::Open,
        ssh_public_key: None,
        mounts: Vec::new(),
        devices: Vec::new(),
    };
    api.provision("memory", &request).await.unwrap();
    let handle = provider.list().await.unwrap().remove(0);
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(handle.observe().await.runtime, None);

    let stated = wire::Resources { memory_bytes: Some(7), ..Default::default() };
    api.environments.lock().unwrap().values_mut().for_each(|backing| backing.resources = Some(stated.clone()));
    assert_eq!(handle.resources().await, None, "the same drydockd is not asked again");
    drop(older);
    let (_newer, stream) = connection();
    streams.send(stream).await.ok().unwrap();
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(handle.resources().await.and_then(|resources| resources.memory_usage_bytes), Some(7));
}

// Prepare asks drydock directly, with no readiness read first, and reports drydock's refusal.
#[tokio::test]
async fn prepare_reports_drydocks_refusal() {
    let fixture = Fixture::new();
    fixture.api.declaration.lock().unwrap().readiness = wire::Readiness::MissingCredential { reason: "no key".into() };
    let error = fixture.provider().prepare(&spec(), &Default::default()).await.err().expect("drydock refuses");
    assert_eq!(error, EnvironmentProvisionError::Failed("drydock provider not ready: no key".into()));
    assert_eq!(fixture.api.prepares.lock().unwrap().len(), 1, "the refusal is drydock's, not a local check");
}

struct PullMaterial;
impl RegistryAuthMaterial for PullMaterial {
    fn config(&self) -> Result<RegistryConfig, String> {
        Err("drydock takes the credential with the request, never as a file".into())
    }
    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        request
    }
    fn basic(&self) -> Result<(String, String), String> {
        Ok(("puller".into(), "pull-secret".into()))
    }
}

fn pull_auth(repository: &str) -> Option<RegistryAuth> {
    Some(RegistryAuth::new(repository.into(), HostImageAction::ImagePull, Arc::new(PullMaterial)))
}

// A pull credential for the image's own repository goes to drydock with the prepare
// request, once per handle and never in a Debug rendering; one for another repository is
// refused before drydock is asked; without one, no credential is sent.
#[tokio::test]
async fn the_image_pull_credential_accompanies_its_own_image() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    provider.prepare(&spec(), &Default::default()).await.unwrap();
    let opts = PrepareOpts { prepared_auth: pull_auth("example.test/crew"), ..Default::default() };
    provider.prepare(&spec(), &opts).await.unwrap();
    assert!(provider.prepare(&spec(), &opts).await.is_err(), "a handle admits one operation");
    let foreign = PrepareOpts { prepared_auth: pull_auth("example.test/other"), ..Default::default() };
    assert!(provider.prepare(&spec(), &foreign).await.is_err(), "a credential for another repository");
    let prepares = fixture.api.prepares.lock().unwrap();
    assert_eq!(prepares.len(), 2);
    assert_eq!(prepares[0].image_pull, None);
    let credential = prepares[1].image_pull.as_ref().expect("pull credential");
    assert_eq!((credential.username.as_str(), credential.secret.as_str()), ("puller", "pull-secret"));
    assert!(!format!("{:?}", prepares[1]).contains("pull-secret"));
}

// Preparation names the link's tools image; provision is idempotent by label,
// recovery keeps opaque backing IDs, and repeated destroy is safe.
#[tokio::test]
async fn lifecycle_through_environment_provider() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    assert_eq!(prepared.get::<Prepared>(&provider.owner).unwrap().prepared.tools_digest, TOOLS_IMAGE);
    assert!(
        fixture.provider().provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.is_err(),
        "another instance's preparation"
    );
    let first = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
    assert!(first.created_for_setup());
    let second = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
    assert_eq!(first.backing_id(), second.backing_id());
    assert!(fixture.workspace.is_dir(), "set-up makes the workspace root");
    let descriptor = first.provider_descriptor().unwrap();
    assert_eq!((descriptor.host_version.as_str(), descriptor.module_version.as_deref()), ("memory-1", Some("module-1")));
    assert_eq!(descriptor.image_digest, spec().cloud_sandbox.unwrap().image);
    assert_eq!(first.local_image_id(), Some(format!("sha256:{}", "a".repeat(64)).as_str()));
    assert_eq!(
        provider.list_backings().await.unwrap(),
        vec![EnvironmentBacking { environment_id: EnvironmentId::new("crew"), backing_id: first.backing_id().into() }]
    );
    assert_eq!(first.observe().await.state, ObservationState::Running);
    provider.destroy(first.backing_id()).await.unwrap();
    provider.destroy(first.backing_id()).await.unwrap();
    assert!(provider.list_backings().await.unwrap().is_empty());
}

// A provider that declares a transparent proxy route can capture its vessels, whose egress is
// then put to drydock as the proxy's socket, its CA and the client's authorization; one that
// does not is refused, and never left running open.
#[tokio::test]
async fn a_vessel_is_captured_only_by_a_provider_that_declares_its_route() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let vessel = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
    let capture = EgressCapture {
        upstream: PathBuf::from("/run/purser/proxy.sock"),
        ca_pem: "-----BEGIN CERTIFICATE-----".into(),
        proxy_authorization: "client:secret".into(),
    };

    let undeclared = vessel.capture_egress(&capture).await;
    let undeclared_route = provider.capabilities().expect("declared").egress_route;
    fixture.api.declaration.lock().unwrap().capabilities.egress =
        Some(wire::EgressCapability { routes: vec![wire::EgressRoute::TransparentProxy] });
    provider.detect_readiness().await;
    let declared = vessel.capture_egress(&capture).await;

    assert!(undeclared.is_err());
    assert_ne!(undeclared_route, flotilla_protocol::provider::EgressRoute::TransparentProxy);
    assert_eq!(provider.capabilities().expect("declared").egress_route, flotilla_protocol::provider::EgressRoute::TransparentProxy);
    assert_eq!(declared, Ok(()));
    assert_eq!(
        fixture.api.egress.lock().unwrap().get(vessel.backing_id()),
        Some(&wire::EgressCaptureRequest {
            upstream: wire::EgressUpstream::Unix("/run/purser/proxy.sock".into()),
            ca_pem: "-----BEGIN CERTIFICATE-----".into(),
            proxy_authorization: "client:secret".into(),
        })
    );
}

// The agent is reached through the inward exposure of its socket, which the
// handle reports; tokens reach the agent's configuration, and re-adoption
// applies rotated ones to the same vessel.
#[tokio::test]
async fn the_agent_is_driven_through_an_inward_exposure() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let opts = |token: &str| ProvisionOpts { tokens: vec![("TOKEN".into(), token.into())], ..Default::default() };
    let handle = provider.provision(EnvironmentId::new("driven"), &prepared, opts("first")).await.unwrap();
    let agent = fixture.api.inward("memory", handle.backing_id(), "agent").await.unwrap();
    assert_eq!(agent.target, wire::InwardTarget::Unix("/run/drydock/agent.sock".into()));
    let wire::Local::Unix(local) = agent.local;
    let expected = AgentConnectionReport {
        provider: "memory".into(),
        module: "memory".into(),
        vessel: handle.backing_id().into(),
        endpoint: local,
        mode: "inward_exposure".into(),
    };
    assert_eq!(handle.provider_descriptor().unwrap().agent_connection, Some(expected));
    assert_eq!(handle.env_vars().await.unwrap().get("TOKEN").map(String::as_str), Some("first"));
    let adopted = provider.provision(EnvironmentId::new("driven"), &prepared, opts("rotated")).await.unwrap();
    assert_eq!(adopted.backing_id(), handle.backing_id());
    assert_eq!(adopted.env_vars().await.unwrap().get("TOKEN").map(String::as_str), Some("rotated"));
}

// A vessel's Cleat daemon is published from an inward exposure named for the daemon (#4401),
// standing on drydock's machine: a handover's new generation repoints the same exposure, and a
// daemon name drydock would refuse is named by its socket instead.
#[tokio::test]
async fn a_cleat_daemon_is_reached_through_an_exposure_named_for_it() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("crew"), &prepared, ProvisionOpts::default()).await.unwrap();
    let agent = handle.agent();
    let first = Path::new("/run/cleat/default@1/socket");
    let local = agent.cleat_socket("default", first).await.unwrap();
    let exposure = fixture.api.inward("memory", handle.backing_id(), "cleat-default").await.unwrap();
    assert_eq!(exposure.target, wire::InwardTarget::Unix(first.display().to_string()));
    assert_eq!(exposure.local, wire::Local::Unix(local.display().to_string()));
    let second = Path::new("/run/cleat/default@2/socket");
    assert_eq!(agent.cleat_socket("default", second).await.unwrap(), local, "the same exposure, repointed");
    let repointed = fixture.api.inward("memory", handle.backing_id(), "cleat-default").await.unwrap();
    assert_eq!(repointed.target, wire::InwardTarget::Unix(second.display().to_string()));
    agent.cleat_socket("crew lead", first).await.unwrap();
    let names: Vec<String> = fixture.api.inwards.lock().unwrap().keys().map(|(_, name)| name.clone()).collect();
    assert!(names.iter().any(|name| name.starts_with("cleat-") && name.len() == "cleat-".len() + 16), "{names:?}");
}

// #4173: the vessel environment flotilla reads is the provider's and its own
// declarations, never the agent's pipeline defaults for the processes it starts.
#[tokio::test]
async fn the_vessel_environment_omits_the_agent_process_defaults() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let mut spec = spec();
    spec.cloud_sandbox.as_mut().unwrap().env = BTreeMap::from([("TERM".to_string(), "xterm-ghostty".to_string())]);
    let prepared = provider.prepare(&spec, &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("baseline"), &prepared, ProvisionOpts::default()).await.unwrap();
    let environment = handle.env_vars().await.unwrap();
    assert_eq!(environment.get("TERM").map(String::as_str), Some("xterm-ghostty"), "a declared value is kept");
    for name in ["CI", "GIT_TERMINAL_PROMPT", "NO_COLOR", "PAGER", "GIT_PAGER", "DEBIAN_FRONTEND"] {
        assert!(!environment.contains_key(name), "{name} is the agent's process default, not the vessel's");
    }
}

// An agent that stops answering makes a running vessel Unknown, never Gone,
// until it answers again.
#[tokio::test]
async fn an_unanswering_agent_is_unknown() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("recovery"), &prepared, Default::default()).await.unwrap();
    fixture.agent.stop();
    assert!(matches!(handle.observe().await.state, ObservationState::Unknown { .. }));
    fixture.agent.restart();
    assert_eq!(handle.observe().await.state, ObservationState::Running);
}

// A vessel is stopped and started as its module suspends and resumes, with memory kept or not. One
// stopped before this daemon started is started only where its id is its token.
#[tokio::test]
async fn a_vessel_is_stopped_and_started_where_its_module_can() {
    for (suspends, token_is_id) in [(false, false), (true, false), (true, true)] {
        let fixture = Fixture::new();
        {
            let mut declaration = fixture.api.declaration.lock().unwrap();
            declaration.capabilities.suspend_resume = suspends;
            declaration.capabilities.semantics.token_is_id = token_is_id;
        }
        let provider = fixture.provider();
        let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
        let handle = provider.provision(EnvironmentId::new("lost"), &prepared, Default::default()).await.unwrap();
        let id = handle.backing_id().to_owned();
        assert!(handle.power().is_none(), "nothing says that memory is kept");
        assert!(handle.removal_command().is_some_and(|command| command.ends_with(&format!(" {id}"))));

        assert_eq!(handle.start().await.is_ok(), token_is_id, "suspends {suspends}: no token is held");
        assert_eq!(handle.stop().await.is_ok(), suspends);
        assert_eq!(handle.start().await.is_ok(), suspends);
        let mut expected = Vec::new();
        expected.extend(token_is_id.then(|| format!("resume {id} {id}")));
        expected.extend(suspends.then(|| [format!("suspend {id}"), format!("resume {id} token-of-{id}")]).into_iter().flatten());
        assert_eq!(*fixture.api.power.lock().unwrap(), expected, "suspends {suspends}, token is id {token_is_id}");
    }
}

// A refusal to adopt a backing this label already names keeps that backing
// for the next attempt; any other refusal fails the provision.
#[tokio::test]
async fn a_refused_adoption_is_retried_and_keeps_the_backing() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    *fixture.api.refuse_provision.lock().unwrap() =
        Some((wire::ProtocolErrorKind::Refused, "no key for this backing".into(), wire::Left::None));
    let fresh = provider.provision(EnvironmentId::new("survivor"), &prepared, Default::default()).await.err().expect("refused");
    assert!(matches!(&fresh, EnvironmentProvisionError::Failed(message) if message.contains("no key for this backing")), "{fresh}");
    *fixture.api.refuse_provision.lock().unwrap() = None;
    let first = provider.provision(EnvironmentId::new("survivor"), &prepared, Default::default()).await.unwrap();
    *fixture.api.refuse_provision.lock().unwrap() =
        Some((wire::ProtocolErrorKind::Refused, "no key for this backing".into(), wire::Left::None));
    let failure = fixture.provider().provision(EnvironmentId::new("survivor"), &prepared, Default::default()).await;
    assert!(failure.is_err(), "another instance's preparation");
    let restarted = fixture.provider();
    let prepared = restarted.prepare(&spec(), &Default::default()).await.unwrap();
    let failure = restarted.provision(EnvironmentId::new("survivor"), &prepared, Default::default()).await.err().expect("refused");
    assert!(
        matches!(&failure, EnvironmentProvisionError::RetryAdoption(reason) if reason.contains("no key for this backing")),
        "{failure}"
    );
    assert!(fixture.api.inspect("memory", first.backing_id()).await.is_ok());
}

// A failed provision names what drydock says it left at the vendor.
#[tokio::test]
async fn a_failed_provision_names_what_it_left() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let left = wire::Left::Made { provider: "memory".into(), id: "vendor-7".into() };
    *fixture.api.refuse_provision.lock().unwrap() = Some((wire::ProtocolErrorKind::Refused, "quota".into(), left));
    let failure = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.err().expect("refused");
    assert!(matches!(&failure, EnvironmentProvisionError::Failed(message) if message.contains("vendor-7")), "{failure}");
}

// #5956: drydock's word on why an environment it made did not come up is told from no answer: of
// one that stopped, asking again brings only a refusal of its label.
#[tokio::test]
async fn an_environment_made_that_did_not_come_up_is_told_from_no_answer() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let made = wire::Left::Made { provider: "memory".into(), id: "vendor-7".into() };
    for (left, not_up) in [(made, true), (wire::Left::Unknown, false)] {
        let why = "agent exited during startup".to_owned();
        *fixture.api.refuse_provision.lock().unwrap() = Some((wire::ProtocolErrorKind::Unavailable, why.clone(), left));
        let failure = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.err().expect("unavailable");
        assert_eq!(matches!(failure, EnvironmentProvisionError::NotUp(_)), not_up, "{failure:?}");
        assert_eq!(matches!(failure, EnvironmentProvisionError::Unanswered(_)), !not_up, "{failure:?}");
        assert!(failure.to_string().contains(&why), "{failure}");
    }
}

// An inventory snapshot collected before creation must not override direct
// inspection of a live backing.
#[tokio::test]
async fn stale_snapshot_absence_is_confirmed_by_inspect() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("snapshot-race"), &prepared, Default::default()).await.unwrap();
    let backing = fixture.api.inspect("memory", handle.backing_id()).await.unwrap();
    let adopted = provider.handle(backing, spec().cloud_sandbox.unwrap().image, BTreeMap::new(), None).unwrap();
    *adopted.watch.state.write().unwrap() = Some(ObservationState::Gone { cause: Some(GoneCause::MissingOnList) });
    assert!(matches!(adopted.observe().await.state, ObservationState::Running));
    fixture.api.environments.lock().unwrap().clear();
    assert_eq!(adopted.observe().await.state, ObservationState::Gone { cause: Some(GoneCause::MissingOnList) });
}

// The lab service is a named outward exposure at its own name in the guest;
// re-adoption leaves a standing one as it is.
#[tokio::test]
async fn the_lab_service_is_a_named_outward_exposure() {
    let fixture = Fixture::new();
    let provider = fixture.provider().with_lab_reach(Some(("lab.internal".into(), 3000))).with_guest_lab_port(8443);
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("lab"), &prepared, Default::default()).await.unwrap();
    let lab = fixture.api.outward("memory", handle.backing_id(), "lab").await.unwrap();
    assert_eq!(lab.guest, wire::Guest::Name { name: LAB_HOSTNAME.into(), port: 8443 });
    assert_eq!(lab.destination, wire::OutwardDestination::Tcp("lab.internal:3000".into()));
    // A marker no put would keep: re-adoption leaves the standing exposure alone.
    let marker = wire::ExposureError { code: wire::ExposureErrorCode::Refused, reason: "standing".into() };
    let key = (handle.backing_id().to_owned(), "lab".to_owned());
    fixture.api.outwards.lock().unwrap().get_mut(&key).unwrap().error = Some(marker.clone());
    provider.provision(EnvironmentId::new("lab"), &prepared, Default::default()).await.unwrap();
    assert_eq!(fixture.api.outwards.lock().unwrap()[&key].error, Some(marker));
}

// Claude Code's hooks reach flotillad at an origin of its own in the vessel (#5159). A vessel on this machine's own
// filesystem is offered none, as the name would be the machine's.
#[tokio::test]
async fn flotillad_is_served_over_http_at_a_name_in_the_vessel() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("hooks"), &prepared, Default::default()).await.unwrap();
    let agent = handle.agent();
    let origin = agent.serve_controller_http(Path::new("/run/flotilla/hooks.sock")).await.unwrap().expect("an origin");
    let standing = fixture.api.outward("memory", handle.backing_id(), "flotillad-http").await.unwrap();
    let wire::Guest::Name { name, port } = &standing.guest else { panic!("a guest name: {standing:?}") };
    assert_eq!(origin, format!("http://{name}:{port}"));
    assert_eq!(standing.destination, wire::OutwardDestination::Unix("/run/flotilla/hooks.sock".into()));
    fixture.api.declaration.lock().unwrap().capabilities.host_filesystem = true;
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let local = provider.provision(EnvironmentId::new("local"), &prepared, Default::default()).await.unwrap();
    assert_eq!(local.agent().serve_controller_http(Path::new("/run/flotilla/hooks.sock")).await.unwrap(), None);
}

// What the engine states of a vessel's resources reaches the observation, at each one, though its
// state comes from events; a figure the engine does not state is absent, never derived (#5159).
#[hegel::test]
fn stated_resources_are_observed_and_unstated_ones_stay_absent(tc: hegel::TestCase) {
    let stated = wire::Resources {
        memory_bytes: tc.draw(gs::optional(gs::integers::<u64>())),
        memory_limit_bytes: tc.draw(gs::optional(gs::integers::<u64>())),
        swap_limit_bytes: tc.draw(gs::optional(gs::integers::<u64>())),
        cpu_shares: tc.draw(gs::optional(gs::integers::<u64>())),
        out_of_memory: tc.draw(gs::optional(gs::booleans())),
        exit_code: tc.draw(gs::optional(gs::integers::<i64>())),
        oomd_kill: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (observed, unreported) = runtime.block_on(async {
        let fixture = Fixture::new();
        let provider = fixture.provider();
        let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
        let handle = provider.provision(EnvironmentId::new("resources"), &prepared, Default::default()).await.unwrap();
        let mut backing = fixture.api.inspect("memory", handle.backing_id()).await.unwrap();
        backing.resources = Some(stated.clone());
        fixture.api.environments.lock().unwrap().insert(backing.id.clone(), backing.clone());
        let handle = provider.handle(backing, spec().cloud_sandbox.unwrap().image, BTreeMap::new(), None).unwrap();
        *handle.watch.state.write().unwrap() = Some(ObservationState::Running);
        let observed = handle.observe().await.runtime.expect("a runtime observation");
        // An engine that states none for a running vessel leaves none observed.
        fixture.api.environments.lock().unwrap().values_mut().for_each(|backing| backing.resources = None);
        (observed, handle.observe().await.runtime)
    });
    assert_eq!(unreported, None);
    let limits = observed.memory_limits.as_ref();
    assert_eq!(limits.map(|limits| limits.memory_bytes).or(observed.memory_limit_bytes), stated.memory_limit_bytes);
    assert_eq!(limits.map(|limits| limits.swap_bytes), stated.memory_limit_bytes.and(stated.swap_limit_bytes));
    assert_eq!(observed.memory_usage_bytes, stated.memory_bytes);
    assert_eq!(observed.memory_observed_at.is_some(), stated.memory_bytes.is_some());
    assert_eq!(observed.configured_limits.and_then(|limits| limits.cpu_shares), stated.cpu_shares.map(|shares| shares as usize));
    assert_eq!((observed.out_of_memory, observed.exit_code, observed.termination), (stated.out_of_memory, stated.exit_code, None));
}

// #5669: a vessel systemd-oomd killed ended for that, with the journal's words and the time its
// engine states, whatever the engine itself makes of the exit.
#[tokio::test]
async fn a_kill_by_systemd_oomd_is_how_the_vessel_ended() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let handle = provider.provision(EnvironmentId::new("killed"), &prepared, Default::default()).await.unwrap();
    let mut backing = fixture.api.inspect("memory", handle.backing_id()).await.unwrap();
    let said = "Killed /crews.slice/docker-c0.scope due to memory pressure for /crews.slice being 60.51% > 50.00%";
    backing.state = wire::Observation::Stopped { cause: None };
    backing.timestamp = Some("2026-12-22T10:00:00Z".into());
    backing.resources = Some(wire::Resources { exit_code: Some(137), oomd_kill: Some(said.into()), ..Default::default() });
    fixture.api.environments.lock().unwrap().insert(backing.id.clone(), backing);
    let observed = handle.observe().await;
    assert_eq!(observed.state, ObservationState::Stopped { cause: None });
    let runtime = observed.runtime.expect("a runtime observation");
    assert_eq!(runtime.ending().as_deref(), Some("killed: out of memory (systemd-oomd on its host); exit code 137; signal 9"));
    let termination = runtime.termination.expect("its termination");
    assert_eq!((termination.finished_at.as_str(), termination.evidence.as_deref()), ("2026-12-22T10:00:00Z", Some(said)));
}

// Every terminal provider cause maps to Gone; a lifetime cap must never look
// resumable. Generate all causes and arbitrary process exit codes.
#[hegel::test]
fn terminal_observations_are_gone(tc: hegel::TestCase) {
    let code = tc.draw(gs::integers::<i32>());
    let causes = [
        wire::GoneCause::LifetimeCapReached,
        wire::GoneCause::EvictedByProvider,
        wire::GoneCause::HostOutOfMemory,
        wire::GoneCause::VmmExited { code },
        wire::GoneCause::GuestPoweredOff,
        wire::GoneCause::DestroyedAtProvider,
        wire::GoneCause::MissingOnList,
        wire::GoneCause::DestroyedByRequest,
        wire::GoneCause::ParentGone { provider: "parent".into(), environment: "vessel".into() },
    ];
    let index = tc.draw(gs::integers::<usize>().min_value(0).max_value(causes.len() - 1));
    let mapped = observation(wire::Observation::Gone { cause: Some(causes[index].clone()) });
    assert!(matches!(mapped, ObservationState::Gone { .. }));
    assert_eq!(
        observation(wire::Observation::Gone { cause: Some(wire::GoneCause::LifetimeCapReached) }),
        ObservationState::Gone { cause: Some(GoneCause::LifetimeCapReached) }
    );
    assert_eq!(
        observation(wire::Observation::Unknown { reason: wire::UnknownReason::HostUnreachable }),
        ObservationState::Unknown { reason: UnknownReason::HostUnreachable }
    );
}

// A size's disk crosses the wire as drydock's optional disk: whatever disk the
// request states arrives as stated, and a grant that states none decodes as
// not known, never as 0. The generator spans absent, 0, 1 and u64::MAX.
#[hegel::test]
fn an_unstated_disk_is_not_known(tc: hegel::TestCase) {
    let disk = tc.draw(gs::optional(gs::integers::<u64>()));
    let memory = tc.draw(gs::integers::<u64>());
    let mut json = serde_json::json!({"cpus": 1.5, "memory_bytes": memory});
    if let Some(disk) = disk {
        json["disk_bytes"] = disk.into();
    }
    let size: wire::Size = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(size.disk_bytes, disk);
    assert_eq!(serde_json::to_value(&size).unwrap(), json);
}

// A sandbox provisions asking drydock for the disk its size states, as stated:
// a size without a disk asks for none. The generator spans no disk, 1 and u64::MAX.
#[hegel::test]
fn a_sandbox_asks_drydock_for_the_disk_its_size_states(tc: hegel::TestCase) {
    let disk = tc.draw(gs::optional(gs::integers::<u64>().min_value(1)));
    let mut spec = spec();
    spec.cloud_sandbox.as_mut().unwrap().size.disk_bytes = disk;
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    runtime.block_on(async {
        let prepared = provider.prepare(&spec, &Default::default()).await.unwrap();
        provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
    });
    assert_eq!(fixture.api.prepares.lock().unwrap()[0].size.disk_bytes, disk);
    assert_eq!(fixture.api.provisions.lock().unwrap()[0].size.disk_bytes, disk);
}

// A disk of 0 is refused before drydock is asked; no disk is said by asking for none.
#[tokio::test]
async fn a_zero_disk_is_refused() {
    let mut spec = spec();
    spec.cloud_sandbox.as_mut().unwrap().size.disk_bytes = Some(0);
    let fixture = Fixture::new();
    let error = fixture.provider().prepare(&spec, &Default::default()).await.err().expect("refused");
    assert_eq!(error, EnvironmentProvisionError::Failed("cloud sandbox size must be positive".into()));
    assert!(fixture.api.prepares.lock().unwrap().is_empty());
}

/// A provider's refusal reaches the operator with drydock's own description.
#[test]
fn a_protocol_error_keeps_the_providers_explanation() {
    let error = ApiError::Protocol {
        kind: wire::ProtocolErrorKind::Other,
        reason: "provider daytona operation provision".into(),
        description: "internal: provider daytona operation provision; Total memory limit exceeded".into(),
    };
    assert_eq!(api_error(error), "drydock provider internal: provider daytona operation provision; Total memory limit exceeded");
    assert_eq!(
        api_error(ApiError::NotReady("missing credential: no key".into())),
        "drydock provider not ready: missing credential: no key"
    );
}

const fn user(uid: u32, gid: u32) -> flotilla_resources::EnvironmentUser {
    flotilla_resources::EnvironmentUser { uid, gid }
}

/// Every process the vessel ran, but the look-up of its image's user, ran as one user, returned.
fn ran_as(fixture: &Fixture) -> flotilla_resources::EnvironmentUser {
    let users = fixture.agent.users();
    let mut users = users.iter().skip_while(|user| user.is_none());
    let crew = users.next().copied().flatten().expect("a process as the vessel's user");
    assert!(users.all(|user| *user == Some(crew)), "every process runs as one user: {:?}", fixture.agent.users());
    crew
}

/// Provisions a vessel, captured or open, whose checkouts are mounted as `owner`'s, on an engine
/// that keeps users as they are; returns whom it runs as and what it mounted.
async fn crew(fixture: &Fixture, captured: bool, owner: Option<flotilla_resources::EnvironmentUser>) -> Result<Vec<String>, String> {
    fixture.api.declaration.lock().unwrap().capabilities.remaps_users = Some(false);
    let provider = fixture.provider();
    let mut input = spec();
    let sandbox = input.cloud_sandbox.as_mut().expect("cloud sandbox");
    sandbox.capture = captured.then(|| "purser:lab".into());
    sandbox.user = owner;
    sandbox.mounts = owner.iter().map(|_| checkout()).collect();
    let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
    let vessel = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.map_err(|error| error.to_string())?;
    vessel.runner().run("true", &[], Path::new("/"), &flotilla_provider_runtime::ChannelLabel::Default).await.unwrap();
    Ok(vessel.provider_descriptor().expect("descriptor").mounted)
}

fn checkout() -> flotilla_resources::EnvironmentMount {
    flotilla_resources::EnvironmentMount {
        source_path: "/srv/checkouts/crew".into(),
        target_path: "/srv/checkouts/crew".into(),
        mode: flotilla_resources::EnvironmentMountMode::Rw,
    }
}

// A vessel without mounts, captured or open, runs as the user its image declares, named or
// numbered as an image may, and its workspace is that user's even where the image ships it.
#[tokio::test]
async fn a_vessel_runs_as_its_images_declared_user() {
    // `daemon` is user and group 1 on every host these tests run on.
    let declared =
        [("2001:2002", user(2001, 2002)), ("4000000001", user(4_000_000_001, 0)), ("daemon", user(1, 1)), ("2001:daemon", user(2001, 1))];
    for captured in [false, true] {
        for (declared, expected) in declared {
            let fixture = Fixture::new();
            std::fs::create_dir(&fixture.workspace).unwrap();
            *fixture.api.image_user.lock().unwrap() = Some(declared.into());
            assert_eq!(crew(&fixture, captured, None).await, Ok(Vec::new()));
            assert_eq!(ran_as(&fixture), expected, "{declared}, captured {captured}");
            assert_eq!(fixture.agent.directory_owner(&fixture.workspace), Some(expected), "{declared}");
        }
    }
}

// A directory a launch starts in is made the vessel's user's wherever it is, and stays the host's
// where the vessel shares the host's filesystem.
#[tokio::test]
async fn a_vessels_user_is_given_a_directory_outside_its_workspace() {
    for host_filesystem in [false, true] {
        let fixture = Fixture::new();
        fixture.api.declaration.lock().unwrap().capabilities.host_filesystem = host_filesystem;
        let mut input = spec();
        input.cloud_sandbox.as_mut().unwrap().user = Some(user(501, 20));
        let provider = fixture.provider();
        let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
        let vessel = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
        let shipped = fixture.workspace.with_file_name("shipped");
        std::fs::create_dir(&shipped).unwrap();
        vessel.agent().own_dir(&shipped).await.unwrap();
        assert_eq!(fixture.agent.directory_owner(&shipped), (!host_filesystem).then_some(user(501, 20)));
        let missing = fixture.workspace.with_file_name("home").join("checkouts");
        vessel.agent().own_dir(&missing).await.unwrap();
        assert!(missing.is_dir());
        assert_eq!(fixture.agent.directory_owner(&missing), Some(user(501, 20)));
    }
}

// A vessel, captured or open, runs as its mounts' owner. Mounts only root could work in are left
// unmet, so it clones, as its image's user.
#[tokio::test]
async fn a_vessel_runs_as_its_mounts_owner_unless_that_is_root() {
    for captured in [false, true] {
        let fixture = Fixture::new();
        assert_eq!(crew(&fixture, captured, Some(user(501, 20))).await, Ok(vec![checkout().target_path]));
        assert_eq!(ran_as(&fixture), user(501, 20), "captured {captured}");
        let fixture = Fixture::new();
        assert_eq!(crew(&fixture, captured, Some(user(0, 0))).await, Ok(Vec::new()));
        assert_eq!(ran_as(&fixture), user(1234, 1234), "captured {captured}");
    }
}

/// The `HOME` a process of `vessel`'s sees, as its environment reports it and as a process does.
async fn home_of(vessel: &EnvironmentHandle) -> PathBuf {
    let reported = vessel.env_vars().await.unwrap().remove("HOME").expect("a home");
    let seen = vessel.agent().run_command("sh", &["-c", r#"touch "$HOME/written" && printf %s "$HOME""#]).await.unwrap();
    assert_eq!(seen.into_result("sh").unwrap(), reported);
    reported.into()
}

/// The spec of a vessel whose checkout is mounted as uid 1002's.
fn mounted_as_1002() -> flotilla_resources::EnvironmentSpec {
    let mut input = spec();
    let sandbox = input.cloud_sandbox.as_mut().unwrap();
    sandbox.user = Some(user(1002, 1003));
    sandbox.mounts = vec![checkout()];
    input
}

// A crew that runs as its mounts' owner, a uid its image does not know or whose home there it
// cannot write to, is given a home of its own: when it is made, asked for again, and adopted by a
// restarted flotillad, whether or not the agent restarted and lost its configuration.
#[tokio::test]
async fn a_user_without_a_home_in_the_image_is_given_one() {
    // This test may itself be root, who can write to `/`.
    let root = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/proc/self").unwrap()) == 0;
    for unusable in ["/", "/nonexistent"].into_iter().skip(usize::from(root)) {
        let fixture = Fixture::new();
        fixture.api.declaration.lock().unwrap().capabilities.remaps_users = Some(false);
        fixture.agent.image_gives_home(unusable);
        let provider = fixture.provider();
        let input = mounted_as_1002();
        let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
        let id = EnvironmentId::new("crew");
        let made = fixture.homes().join("1002");
        let vessel = provider.provision(id.clone(), &prepared, Default::default()).await.unwrap();
        assert_eq!(home_of(&vessel).await, made);
        assert_eq!(fixture.agent.directory_owner(&made), Some(user(1002, 1003)));
        let again = provider.provision(id.clone(), &prepared, Default::default()).await.unwrap();
        assert_eq!(home_of(&again).await, made);
        let launched = flotilla_resources::environment_records::LaunchFacts {
            provider_descriptor: vessel.provider_descriptor(),
            ..Default::default()
        };
        for restarted in [false, true] {
            if restarted {
                fixture.agent.restart();
            }
            let adopted = fixture.provider().adopt(&id, &input, &launched).await.unwrap();
            assert_eq!(home_of(&adopted).await, made, "agent restarted: {restarted}");
        }
    }
}

// A home the crew's user can write to is the one it keeps, be it its image's or its spec's,
// and an adopted vessel's spec still says which.
#[tokio::test]
async fn a_user_keeps_a_home_it_can_write_to() {
    let fixture = Fixture::new();
    fixture.api.declaration.lock().unwrap().capabilities.remaps_users = Some(false);
    let [image, chosen] = ["image-home", "chosen-home"].map(|name| fixture.workspace.with_file_name(name));
    for home in [&image, &chosen] {
        std::fs::create_dir(home).unwrap();
    }
    fixture.agent.image_gives_home(&image);
    let provider = fixture.provider();
    for (id, chosen, expected) in [("image", None, &image), ("chosen", Some(&chosen), &chosen)] {
        let mut input = mounted_as_1002();
        input.cloud_sandbox.as_mut().unwrap().env.extend(chosen.map(|home| ("HOME".into(), home.display().to_string())));
        let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
        let vessel = provider.provision(EnvironmentId::new(id), &prepared, Default::default()).await.unwrap();
        assert_eq!(&home_of(&vessel).await, expected);
        fixture.agent.restart();
        let launched = flotilla_resources::environment_records::LaunchFacts {
            provider_descriptor: vessel.provider_descriptor(),
            ..Default::default()
        };
        let adopted = fixture.provider().adopt(&EnvironmentId::new(id), &input, &launched).await.unwrap();
        assert_eq!(&home_of(&adopted).await, expected);
        fixture.agent.restart();
    }
    assert!(!fixture.homes().exists(), "none is made");
}

// A crew that can be given no home it can write to is refused, naming its uid and its image,
// and its vessel is destroyed: a home its spec names is not replaced, and one may fail to be made.
#[tokio::test]
async fn a_user_that_can_be_given_no_home_is_refused() {
    for chosen in [Some("/nonexistent"), None] {
        let fixture = Fixture::new();
        fixture.api.declaration.lock().unwrap().capabilities.remaps_users = Some(false);
        fixture.agent.image_gives_home("/nonexistent");
        std::fs::write(fixture.homes(), "in the way").unwrap();
        let provider = fixture.provider();
        let mut input = mounted_as_1002();
        input.cloud_sandbox.as_mut().unwrap().env.extend(chosen.map(|home| ("HOME".into(), home.into())));
        let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
        let refused = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.err().expect("no home");
        let error = refused.to_string();
        let image = input.cloud_sandbox.unwrap().image;
        assert!(error.contains(&format!("uid 1002 of image {image}")), "{error}");
        assert_eq!(error.contains("HOME is set to `/nonexistent`"), chosen.is_some(), "{error}");
        assert!(fixture.api.environments.lock().unwrap().is_empty(), "destroyed");
    }
}

// An image that declares no user, declares root or a user it lacks, or whose declaration drydock
// does not report fails its vessel, captured or open, saying which it was and naming the image.
// The vessel is destroyed, having run nothing for a crew.
#[tokio::test]
async fn a_vessel_without_a_declared_unprivileged_user_is_refused() {
    let cases = [
        (None, "`memory` module does not report"),
        (Some(""), "declares none"),
        (Some("root"), "`root`, which is root"),
        (Some("0:1234"), "`0:1234`, which is root"),
        (Some("no-such-user"), "`no-such-user`, which it has no account for"),
        (Some("2001:no-such-group"), "`2001:no-such-group`, which it has no account for"),
    ];
    for captured in [false, true] {
        for (declared, reason) in cases {
            let fixture = Fixture::new();
            *fixture.api.image_user.lock().unwrap() = declared.map(Into::into);
            let error = crew(&fixture, captured, None).await.expect_err("no user");
            let image = spec().cloud_sandbox.unwrap().image;
            assert!(error.contains(reason) && error.contains(&image), "{declared:?}: {error}");
            assert!(fixture.api.environments.lock().unwrap().is_empty(), "{declared:?}: destroyed");
            assert!(fixture.agent.users().len() <= 1, "{declared:?}: nothing runs but the look-up");
        }
    }
}

// A vessel on its host's own filesystem runs no image: it keeps its agent's user, and leaves the
// directory it works in as it was.
#[tokio::test]
async fn a_vessel_on_the_host_filesystem_keeps_its_agents_user() {
    let fixture = Fixture::new();
    std::fs::create_dir(&fixture.workspace).unwrap();
    fixture.api.declaration.lock().unwrap().capabilities.host_filesystem = true;
    *fixture.api.image_user.lock().unwrap() = None;
    let made = crew(&fixture, false, None).await;
    // The stand-in vessel is this host, whose user may be root.
    match std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&fixture.workspace).unwrap()) {
        0 => assert!(made.unwrap_err().contains("never runs as root")),
        _ => {
            made.unwrap();
            assert!(fixture.agent.users().iter().all(Option::is_none), "{:?}", fixture.agent.users());
            assert_eq!(fixture.agent.directory_owner(&fixture.workspace), None);
        }
    }
}

// #5666: a set-up step whose answer is lost costs the new vessel nothing: it is kept, and the next
// try sets up the same one.
#[tokio::test]
async fn a_lost_answer_in_set_up_keeps_the_new_vessel_for_the_next_try() {
    let fixture = Fixture::new();
    let provider = fixture.provider().with_lab_reach(Some(("lab.internal".into(), 3000))).with_guest_lab_port(8443);
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    *fixture.api.lost_outwards.lock().unwrap() = 1;
    let id = EnvironmentId::new("vessel");
    let lost = provider.provision(id.clone(), &prepared, Default::default()).await.err().expect("no answer");
    assert!(matches!(&lost, EnvironmentProvisionError::Unanswered(why) if why.contains("connection reset")), "{lost:?}");
    let kept = fixture.api.list("memory").await.unwrap();
    assert_eq!(kept.len(), 1, "the new vessel is kept");
    let handle = provider.provision(id, &prepared, Default::default()).await.expect("the next try");
    assert_eq!(handle.backing_id(), kept[0].id);
    assert_eq!(fixture.api.list("memory").await.unwrap().len(), 1);
}

// #5672: a new vessel whose agent stops answering during set-up is kept, and the next try sets it up.
#[tokio::test(start_paused = true)]
async fn an_agent_that_gives_no_answer_in_set_up_keeps_the_new_vessel() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let id = EnvironmentId::new("vessel");
    fixture.agent.stop();
    let lost = provider.provision(id.clone(), &prepared, Default::default()).await.err().expect("no agent answers");
    assert!(matches!(&lost, EnvironmentProvisionError::Unanswered(_)), "{lost:?}");
    let kept = fixture.api.list("memory").await.unwrap();
    assert_eq!(kept.len(), 1, "the new vessel is kept");
    fixture.agent.restart();
    let handle = provider.provision(id, &prepared, Default::default()).await.expect("the next try");
    assert_eq!(handle.backing_id(), kept[0].id);
}

/// Provisions a vessel asking for its checkout as `owner`'s, the answer to its making lost, and
/// asks again: what the second answer says is mounted, and every vessel drydock then holds.
async fn made_with_its_answer_lost(fixture: &Fixture, owner: flotilla_resources::EnvironmentUser) -> (Vec<String>, Vec<wire::Environment>) {
    let provider = fixture.provider();
    let mut input = spec();
    let sandbox = input.cloud_sandbox.as_mut().expect("cloud sandbox");
    sandbox.user = Some(owner);
    sandbox.mounts = vec![checkout()];
    let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
    *fixture.api.lost_provisions.lock().unwrap() = 1;
    let id = EnvironmentId::new("crew");
    let lost = provider.provision(id.clone(), &prepared, Default::default()).await.err().expect("no answer");
    assert!(matches!(lost, EnvironmentProvisionError::Unanswered(_)), "{lost:?}");
    let vessel = provider.provision(id, &prepared, Default::default()).await.expect("the next try");
    vessel.agent().run_command("true", &[]).await.expect("a process in the vessel");
    let held = fixture.api.environments.lock().unwrap().values().cloned().collect();
    (vessel.provider_descriptor().expect("descriptor").mounted, held)
}

// #5673: a vessel found again after its answer was lost, whose crew could not work in its mounts, is
// made without them as one just made is: it holds no mount its record leaves out.
#[tokio::test]
async fn a_vessel_found_again_with_mounts_no_crew_could_use_is_made_without_them() {
    let fixture = Fixture::new();
    fixture.api.declaration.lock().unwrap().capabilities.remaps_users = Some(false);
    let (mounted, held) = made_with_its_answer_lost(&fixture, user(0, 0)).await;
    assert_eq!(mounted, Vec::<String>::new());
    assert_eq!(held.iter().map(|vessel| vessel.mounts.clone()).collect::<Vec<_>>(), [Some(Vec::new())]);
}

// #5673: a vessel found again by its label is listed without its mounts. On an engine that remaps
// users only an inspect says who owns them, and usable ones are kept.
#[tokio::test]
async fn a_vessel_found_again_keeps_the_mounts_its_crew_can_use() {
    let fixture = Fixture::new();
    fixture.api.declaration.lock().unwrap().capabilities.remaps_users = Some(true);
    *fixture.api.mounts_owner.lock().unwrap() = Some(user(501, 20));
    let (mounted, held) = made_with_its_answer_lost(&fixture, user(1000, 1000)).await;
    assert_eq!(mounted, [checkout().target_path]);
    assert_eq!((held.len(), held[0].id.as_str()), (1, "backing-1"), "the vessel first made");
    assert_eq!(ran_as(&fixture), user(501, 20));
}

// #5673: a vessel an earlier try made without mounts holds none, whatever the engine says of its
// users by the next try.
#[tokio::test]
async fn a_vessel_made_without_its_mounts_is_not_recorded_with_them() {
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let mut input = spec();
    let cloud = input.cloud_sandbox.as_mut().unwrap();
    cloud.mounts = vec![checkout()];
    cloud.user = Some(user(501, 20));
    let prepared = provider.prepare(&input, &Default::default()).await.unwrap();
    for remaps_users in [None, Some(false)] {
        fixture.api.declaration.lock().unwrap().capabilities.remaps_users = remaps_users;
        let vessel = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
        assert_eq!(vessel.provider_descriptor().unwrap().mounted, Vec::<String>::new(), "{remaps_users:?}");
    }
}

// #5672: drydock keeps trying what it cannot set up in a vessel it does not reach, so only what the
// vessel refused is a refusal.
#[tokio::test]
async fn a_vessel_drydock_cannot_reach_yet_refuses_nothing() {
    use wire::ExposureErrorCode::{NotRunning, Refused, Unresolved, VesselUnreachable};
    let fixture = Fixture::new();
    fixture.api.declaration.lock().unwrap().capabilities.egress =
        Some(wire::EgressCapability { routes: vec![wire::EgressRoute::TransparentProxy] });
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let vessel = provider.provision(EnvironmentId::new("crew"), &prepared, Default::default()).await.unwrap();
    let capture = EgressCapture {
        upstream: PathBuf::from("/run/purser/proxy.sock"),
        ca_pem: "-----BEGIN CERTIFICATE-----".into(),
        proxy_authorization: "client:secret".into(),
    };
    for (code, refused) in [(NotRunning, false), (VesselUnreachable, false), (Refused, true), (Unresolved, true)] {
        *fixture.api.unready.lock().unwrap() = Some(wire::ExposureError { code, reason: "not set up".into() });
        let captured = vessel.capture_egress(&capture).await.unwrap_err();
        let socket = Path::new("/run/crew.sock");
        let exposed = vessel.agent().forward_controller_socket(socket, None, socket).await.unwrap_err();
        for error in [captured, exposed] {
            assert_eq!(matches!(error, VesselError::Refused(_)), refused, "{code:?}: {error:?}");
        }
    }
}

// #5975: work is given the whole of its device, by the amount where the instance holds one to a
// limit; a look at it takes a little once its memory is known, and until then the whole, which is
// how drydock finds it. Work asked for during a look is made once the look's vessel is gone.
#[tokio::test(start_paused = true)]
async fn work_has_the_whole_device_and_waits_for_a_look_to_end() {
    const CARD: &str = "example/card=0";
    let fixture = Fixture::new();
    let provider = fixture.provider();
    let prepared = provider.prepare(&spec(), &Default::default()).await.unwrap();
    let opts = |device_use| ProvisionOpts { devices: vec![CARD.into()], device_use, ..Default::default() };
    let make = |name: &str, device_use| provider.provision(EnvironmentId::new(name), &prepared, opts(device_use));
    let asked = || fixture.api.provisions.lock().unwrap().last().unwrap().devices[0].memory_bytes;
    let total = 24 << 30;
    let choices = |hold: &str| {
        let stated = serde_json::json!({"hold": {"default": hold, "allow": []}, "overcommit": {"default": false, "most": false}});
        Some(serde_json::from_value::<wire::DeviceChoices>(stated).unwrap())
    };
    for (memory_bytes, device_choices, work, look) in [
        (None, choices("limit"), None, None),
        // An older drydockd's offer, of an instance that sets nothing.
        (Some(total), None, None, None),
        // What an instance that sets nothing states now.
        (Some(total), choices("count"), None, Some(LOOK_BYTES)),
        (Some(total), choices("limit"), Some(total), Some(LOOK_BYTES)),
    ] {
        {
            let mut declaration = fixture.api.declaration.lock().unwrap();
            declaration.devices = vec![wire::OfferedDevice { name: CARD.into(), memory_bytes }];
            declaration.device_choices = device_choices;
        }
        make("work", DeviceUse::Work).await.unwrap().destroy().await.unwrap();
        assert_eq!(asked(), work);
        make("look", DeviceUse::Look).await.unwrap().destroy().await.unwrap();
        assert_eq!(asked(), look);
    }
    assert_eq!(provider.offered_devices(), Some(vec![CARD.to_owned()]));

    let look = make("look", DeviceUse::Look).await.unwrap();
    let mut work = Box::pin(make("work", DeviceUse::Work));
    assert!(tokio::time::timeout(Duration::from_secs(3600), &mut work).await.is_err(), "made during the look");
    look.destroy().await.unwrap();
    work.await.unwrap();
}
