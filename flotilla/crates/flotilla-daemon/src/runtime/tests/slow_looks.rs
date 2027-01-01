//! Looks into a crew image that Docker answers late, and the starts that need what they find (#6152).

use super::*;
use crate::runtime::local_host::LocalHost;
use crate::runtime::tasks::spawn_local_fulfilment_probe_task;
use crate::testkits::engine::engine;
use flotilla_environment::environment::{
    command_image_cache, docker::DockerEnvironmentProvider, docker_image::HostImages, docker_vessels::DockerVessels,
};
use flotilla_protocol::{ConvoyStartIntent, StepStatus};
use flotilla_resources::{CapabilityFinding, CredentialGrant, Project, ProjectSpec, WorkflowTemplate};
use tokio::sync::watch;

const IMAGE: &str = "crew:test";
const KIND: &str = "docker-crew";

/// A Docker whose engine answers nothing while it is busy, and then what it was asked meanwhile.
/// Its crew image holds `claude`, and no other tool a probe looks for.
struct BusyDocker {
    answers: watch::Sender<bool>,
}

impl BusyDocker {
    fn new(answers: bool) -> Arc<Self> {
        Arc::new(Self { answers: watch::Sender::new(answers) })
    }

    fn answer(args: &[&str]) -> CommandOutput {
        let (stdout, exit_code) = match args {
            ["info", ..] => ("{}", 0),
            ["image", "inspect", "--format", ..] => ("[]", 0),
            ["image", "inspect", _] => (r#"[{"Id":"sha256:crew","RepoDigests":[]}]"#, 0),
            ["run", ..] if args.contains(&"claude") => ("2.0.0 (Claude Code)", 0),
            ["run", ..] => ("", 127),
            _ => ("", 0),
        };
        CommandOutput { stdout: stdout.into(), stderr: String::new(), exit_code: Some(exit_code) }
    }
}

#[async_trait]
impl CommandRunner for BusyDocker {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        self.run_output(cmd, args, cwd, label).await.map(|output| output.stdout)
    }
    async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        if cmd != "docker" {
            return Ok(CommandOutput { stdout: "Linux\n".into(), stderr: String::new(), exit_code: Some(0) });
        }
        self.answers.subscribe().wait_for(|answers| *answers).await.map_err(|error| error.to_string())?;
        Ok(Self::answer(args))
    }
    async fn exists(&self, _: &str, _: &[&str]) -> bool {
        true
    }
}

/// This host's Docker, set up to run vessels.
fn providers(docker: &Arc<BusyDocker>) -> Arc<ProviderRegistry> {
    let vessels = DockerVessels::parse(toml::toml! { slice = "crews.slice"
    memory_ceiling_gib = 8 })
    .expect("docker vessels");
    let provider = DockerEnvironmentProvider::new(docker.clone()).with_vessel_slice(Some(vessels));
    let mut registry = ProviderRegistry::new();
    let descriptor = ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "docker");
    registry.environment_providers.insert("docker", descriptor, Arc::new(provider));
    // Given to its vessels, so without one Docker runs none.
    let descriptor = ProviderDescriptor::named(ProviderCategory::TerminalPool, "cleat");
    registry.terminal_pools.insert("cleat", descriptor, Arc::new(FakeTerminalPool::new()));
    Arc::new(registry)
}

/// A daemon that beats and looks into the crew image through `docker`, with a project whose crew is
/// one Claude Code agent.
struct Host {
    daemon: Arc<InProcessDaemon>,
    id: String,
    tasks: Vec<JoinHandle<()>>,
    _dir: TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.tasks.iter().for_each(JoinHandle::abort);
    }
}

impl Host {
    async fn over(docker: &Arc<BusyDocker>) -> Self {
        let dir = TempDir::new().expect("tempdir");
        fs::write(dir.path().join("daemon.toml"), "machine_id = \"slow-looks\"\n").expect("daemon config");
        let config = Arc::new(ConfigStore::with_base(dir.path()));
        let daemon = in_memory_daemon(Vec::new(), Arc::clone(&config)).await;
        engine(&daemon);
        let id = daemon.local_host_id().expect("local host id").to_string();
        let profile = own_host_profile(&daemon, true);
        let health = RuntimeHealth::default();
        let reads = daemon.resource_reads();
        let kind = FulfilmentKindSpec::builder()
            .host_ref(id.clone())
            .pool("fake-terminals".into())
            .realisation(FulfilmentRealisation::DockerPerVessel { image: Some(IMAGE.into()) })
            .build();
        reads.keyed::<FulfilmentKind>().create(NAMESPACE, &empty_meta(KIND), kind).await.expect("kind");
        let mut workflow = flotilla_resources::single_agent_workflow_spec();
        // What Claude Code is drawn for.
        workflow.vessels[0].crew[0].source =
            CrewSource::Agent { selector: Selector::for_capability("review"), prompt: None, brief_template: None };
        reads.keyed::<WorkflowTemplate>().create(NAMESPACE, &empty_meta("lone"), workflow).await.expect("workflow");
        let project = ProjectSpec::builder().display_name("Slow".to_owned()).default_workflow_ref("lone".to_owned()).build();
        reads.keyed::<Project>().create(NAMESPACE, &empty_meta("slow"), project).await.expect("project");

        // The account its agent uses, held here.
        let token = dir.path().join("claude-a.token");
        fs::write(&token, "a placeholder\n").expect("token");
        let account = serde_json::json!({
            "consumer": { "adapter": "claude-oauth", "account_email": "claude-a@example.invalid" },
            "lifecycle": "static",
            "source": { "kind": "file", "path": token },
        });
        let account = serde_json::from_value(account).expect("credential");
        reads.keyed::<CredentialSpec>().create(NAMESPACE, &empty_meta("claude-a"), account).await.expect("credential");
        let grant = serde_json::json!({ "credentials": ["claude-a"], "selector": { "projects": ["slow"] } });
        let grant = serde_json::from_value(grant).expect("grant");
        reads.keyed::<CredentialGrant>().create(NAMESPACE, &empty_meta("accounts"), grant).await.expect("grant");
        let credentials = CredentialStore::new(
            crate::kind_reads::credential_reads(&reads),
            NAMESPACE,
            Arc::new(TestEnvVars::new([("HOME", dir.path().display().to_string())])),
            EnvironmentBag::new(),
            Arc::new(ProcessCommandRunner),
            config.state_dir().as_path().to_path_buf(),
        );
        apply_host_heartbeat_with_credentials(&daemon, NAMESPACE, &profile, Some(&credentials), &test_health_identity(), &health)
            .await
            .expect("heartbeat");

        let images = HostImages { instance: "docker".into(), cache: command_image_cache(docker.clone()), builder: None };
        let host = LocalHost::published(providers(docker), profile, Some(images), Default::default()).subscribe();
        let beat = spawn_heartbeat_task_with_credentials(
            Arc::clone(&daemon),
            NAMESPACE.to_owned(),
            host.clone(),
            Arc::new(Some(Arc::new(credentials))),
            test_health_identity(),
            health.clone(),
            Duration::from_secs(20),
        );
        let scratch = dir.path().join("probe");
        let look = spawn_local_fulfilment_probe_task(
            Arc::clone(&daemon),
            NAMESPACE.to_owned(),
            host,
            None,
            scratch,
            health.host_observations.clone(),
        );
        Self { daemon, id, tasks: vec![beat, look], _dir: dir }
    }

    async fn facts(&self) -> Option<FulfilmentFacts> {
        let host = self.daemon.resource_reads().keyed::<FleetHost>().get(NAMESPACE, &self.id).await.expect("host");
        host.status?.fulfilment_facts.get(KIND).cloned()
    }

    fn start(&self) -> JoinHandle<CommandValue> {
        let daemon = Arc::clone(&self.daemon);
        let intent = ConvoyStartIntent::builder()
            .project_ref("slow".to_owned())
            .name("a-start".to_owned())
            .placement_policy(KIND.to_owned())
            .build();
        tokio::spawn(async move { daemon.start_convoy(intent).await })
    }
}

type FleetHost = flotilla_resources::Host;

// Behaviour: a look into the crew image that hangs leaves what the image holds unknown, so a start
// that needs it is not refused: it says what it waits for, however long that is, and goes on at once
// when Docker answers.
#[tokio::test(start_paused = true)]
async fn a_start_waits_for_a_look_into_its_image_that_hangs() {
    let docker = BusyDocker::new(false);
    let host = Host::over(&docker).await;
    let mut events = host.daemon.subscribe();
    let start = host.start();
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    assert!(!start.is_finished(), "the start was answered before Docker was: {:?}", start.await);
    let facts = host.facts().await.expect("facts");
    let claude = facts.unknown("harness:claude-code").expect("whether claude is there is unknown");
    assert_eq!(claude.reason, CapabilityFinding::UNANSWERED);

    let mut told = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let DaemonEvent::CommandStepUpdate { description, status: StepStatus::Started, .. } = event {
            told.push(description);
        }
    }
    assert!(told.iter().any(|told| told.starts_with("waiting for host ") && told.contains("agent `claude-code`")), "{told:?}");

    let answered = tokio::time::Instant::now();
    docker.answers.send_replace(true);
    let started = start.await.expect("start");
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    assert!(answered.elapsed() < Duration::from_secs(1), "the start went on {:?} after Docker answered", answered.elapsed());
}

// Behaviour: a look that hangs takes nothing from what was known of the same image, so a start goes
// on at once on that.
#[tokio::test(start_paused = true)]
async fn what_was_known_of_an_image_holds_while_a_look_hangs() {
    let docker = BusyDocker::new(true);
    let host = Host::over(&docker).await;
    wait_until(|| async { host.facts().await.is_some_and(|facts| facts.harnesses.contains_key("claude-code")) }).await;
    let known = host.facts().await;
    docker.answers.send_replace(false);
    tokio::time::sleep(Duration::from_secs(20 * 60)).await;
    let still = host.facts().await.expect("facts");
    assert_eq!((still.harnesses, still.capabilities), known.map(|known| (known.harnesses, known.capabilities)).expect("facts"));
}
