//! #3981: a cloud vessel is provisioned through the generic provider path and
//! reaches launch on its vessel and access layers alone. The drydock stand-in is
//! drydock's daemon, as flotillad embeds it, over a real host with the reference
//! module, whose vessels declare an agent reached over SSH, and drydock's
//! in-process gateway, which serves a real agent under that reach's forwarding
//! rules. The stand-in vessel is this host, so guest paths land here.
use flotilla_resources::convoy_reads;
use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
};

use super::*;
use ::drydock::{
    agent::stand_in::Gateway,
    daemon::{AgentBuilds, Daemon, HostOption, Seams},
};
use flotilla_discovery_api::{HostDetector, NoAnswer, ProviderCategory, ProviderDescriptor};
use flotilla_environment::environment::{
    drydock::{api as dd, DrydockEnvironmentProvider, ProviderApi},
    EnvironmentProvisionError, EnvironmentTool, EnvironmentToolAsset, EnvironmentToolAssetAccess, EnvironmentToolAssetKind,
    InstanceCapture, DAEMON_SOCKET_ENV,
};
use sha2::Digest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::environment_tools::{
    EnvironmentToolContext, EnvironmentToolFactory, EnvironmentToolProviderKind, DOCKER_PROVIDER_KIND, SSH_HOST_PROVIDER_KIND,
};
#[cfg(target_os = "linux")]
use crate::runtime::fearnought::FearnoughtServers;
use crate::runtime::purser::{testing::start_purser, Purser};
use crate::server::environment_sockets::{directory_name, EnvironmentSocketRegistry, EnvironmentSocketService, SocketReach};

const BUILD: &[u8] = b"drydock launch scenario agent";

/// The drydockd the stand-in is, by the publication naming it.
fn lab() -> flotilla_protocol::provider::PublicationId {
    flotilla_protocol::provider::PublicationId { scope: "drydock:lab".into(), name: "drydock/api".into() }
}

/// The size and image the stand-in's vessel is asked for.
fn stand_in_size() -> flotilla_resources::CloudSandboxSize {
    flotilla_resources::CloudSandboxSize { cpus: 1, memory_bytes: 1024, disk_bytes: Some(1024) }
}
fn stand_in_image() -> String {
    format!("example.test/crew@sha256:{}", "a".repeat(64))
}

// Acceptance (#3981 contracts 1 and 2): a cloud-sandbox Environment, as the
// vessel reconciler writes it, is provisioned by its own provider through the
// generic environment runtime. Whether the provider's SSH server refuses reverse
// forwards (Daytona's gateway) or permits them, the vessel layer lands through
// the drydock agent: the generation's tools on the vessel's own PATH, the
// provider's environment kept, and the crew socket, which reaches this
// environment's own socket here. A crew aboard then launches through the real
// launch path with its home and skills from the access layer, and explain shows
// how the agent is reached: through drydock's exposure, over the link drydock chose.
#[tokio::test(start_paused = true)]
async fn cloud_vessel_reaches_launch_through_the_generic_provider_path() {
    // The provider declares the vessel's PATH, or the image keeps its own (here, this host's).
    for declared_path in [Some("/opt/image/bin:/usr/bin:/bin"), None] {
        launch_through_the_provider_path(declared_path, true).await;
    }
}

// #3909: an operator's cloud image need not carry a harness. Where the vessel's
// interior discovery finds none, the access layer delivers the pinned harness
// through the vessel's agent, and the crew launches that one.
#[tokio::test(start_paused = true)]
async fn a_cloud_image_without_a_harness_launches_the_pinned_one() {
    launch_through_the_provider_path(None, false).await;
}

async fn launch_through_the_provider_path(declared_path: Option<&str>, harness_in_image: bool) {
    let mut stand_in = stand_in(declared_path, harness_in_image).await;
    let env_id = stand_in.env_id.clone();
    let root = stand_in.root().to_path_buf();
    // #4163: provisioned through the environment runtime the Environment controller realises
    // launches with; the launch is then recorded Ready with the facts it reported.
    let provisioning =
        held(DockerControllerRuntime { state: Arc::clone(&stand_in.state) }.provision_environment(env_id.as_str(), &stand_in.spec))
            .await
            .expect("a drydock vessel is provisioned");
    let flotilla_provisioning::reconcilers::EnvironmentProvisioning::Cloud(cloud) = provisioning else {
        panic!("a cloud sandbox is provisioned as one")
    };
    let handle = stand_in.handle().await.expect("provisioned handle");
    assert_eq!(cloud.backing_id, handle.backing_id());
    assert_eq!(Some(cloud.image_ref.as_str()), stand_in.spec.cloud_sandbox.as_ref().map(|cloud| cloud.image.as_str()));
    assert_eq!(cloud.provider_descriptor.instance, "stand-in");
    engine_environments(&stand_in.state.daemon).ready(
        env_id.as_str(),
        &cloud.backing_id,
        flotilla_resources::environment_records::LaunchFacts {
            image_ref: Some(cloud.image_ref.clone()),
            provider_descriptor: Some(*cloud.provider_descriptor.clone()),
            ..Default::default()
        },
    );

    // The vessel layer: the generation's CLI is on the vessel's own PATH beside
    // the provider's environment, and the socket the vessel's environment names
    // reaches this environment's socket.
    let commands = handle.agent().commands();
    let shell = |script: String| {
        let commands = Arc::clone(&commands);
        async move { held(commands.run("sh", &["-c", &script], Path::new("/"), &ChannelLabel::Default)).await.expect("vessel command") }
    };
    let tools = root.join("vessel/opt/flotilla/bin");
    let own_path = declared_path.map(str::to_string).unwrap_or_else(|| std::env::var("PATH").expect("host PATH"));
    assert_eq!(shell("printf %s \"$PATH\"".into()).await, format!("{}:{own_path}", tools.display()));
    assert_eq!(shell("printf %s \"$LANG\"".into()).await, "C.UTF-8", "the provider's environment is kept");
    assert_eq!(shell("command -v flotilla".into()).await.trim(), tools.join("flotilla").display().to_string());
    let guest_socket = PathBuf::from(shell(format!("printf %s \"${DAEMON_SOCKET_ENV}\"")).await);
    let (environment, reach, received) = held(async {
        let mut guest = tokio::net::UnixStream::connect(&guest_socket).await.expect("guest crew socket");
        guest.write_all(b"crew").await.expect("guest write");
        let (environment, reach, mut controller) = stand_in.crew_connections.recv().await.expect("crew connection");
        let mut received = [0; 4];
        controller.read_exact(&mut received).await.expect("controller read");
        (environment, reach, received)
    })
    .await;
    assert_eq!((environment, reach), (env_id.clone(), SocketReach::Forwarded), "the vessel's own forwarded socket");
    assert_eq!(&received, b"crew");

    let session = TerminalLaunchRequest {
        session: "terminal-demo-work-coder".into(),
        environment: env_id.to_string(),
        vessel: Some(stand_in.vessel.clone()),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: root.join("skill-source").display().to_string(),
        env: BTreeMap::new(),
        source: TerminalLaunchSource::Agent {
            capability: "code".to_string(),
            adapter: Some("claude-code".to_string()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
        },
    };
    if !harness_in_image {
        seed_pinned_harness(&root.join("vessel"), "claude-code");
    }
    let started = held(TerminalControllerRuntime { state: Arc::clone(&stand_in.state) }.ensure_session(
        &requested(&session),
        &starting(&session),
        &[],
    ))
    .await
    .expect("launch");

    let home = flotilla_resources::account_access::requester_home(
        Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE),
        &stand_in.convoy,
        "coder",
        "claude",
    );
    let recorded = started.facts.agent.expect("an agent's launch");
    assert_eq!(recorded.home.as_deref(), home.to_str(), "the launch records the home its harness runs with");
    let version = match harness_in_image {
        true => Some(IMAGE_CLAUDE_VERSION),
        false => flotilla_resources::stdlib::stdlib_harness_pins().get("claude-code").map(String::as_str),
    };
    assert_eq!(recorded.version.as_deref(), version, "the launch records the version of the harness it runs");
    let launched = stand_in
        .pool
        .ensured
        .lock()
        .await
        .iter()
        .find_map(|launch| launch.env_vars.iter().find(|(name, _)| name == "CLAUDE_CONFIG_DIR").map(|(_, home)| PathBuf::from(home)));
    assert_eq!(launched.as_ref(), Some(&home), "launch uses the home the access layer delivered");
    // #3663: the home's skills link resolves into the agent's content cache.
    assert!(fs::symlink_metadata(home.join("skills")).expect("skills link").file_type().is_symlink());
    assert!(fs::read_to_string(home.join("skills/research/SKILL.md")).expect("pushed skill").contains("name: research"));
    let deliveries = flotilla_projections::read_projections::access_delivery_evidence(
        &*stand_in.surface.listed::<flotilla_resources::AccessDelivery>(),
        stand_in.state.daemon.lifecycle_reads().as_ref(),
        NAMESPACE,
        &stand_in.convoy,
    )
    .await
    .expect("deliveries");
    let [delivery] = deliveries.as_slice() else { panic!("one access delivered: {deliveries:?}") };
    assert_eq!(Path::new(&delivery.home), home);
    let mechanisms = delivery.needs.iter().map(|need| (need.need.as_str(), need.mechanism.as_str())).collect::<BTreeMap<_, _>>();
    assert_eq!(mechanisms.get("home"), Some(&"agent-push"));
    assert_eq!(mechanisms.get("skills"), Some(&"agent-push"));
    let command = stand_in.pool.ensured.lock().await.iter().map(|launch| launch.command.clone()).collect::<Vec<_>>().join("\n");
    let delivered = home.join(".flotilla/harness/bin/claude");
    if harness_in_image {
        assert_eq!(mechanisms.get("harness"), None, "an image's own harness is used");
        assert!(!command.contains(&delivered.display().to_string()), "{command}");
    } else {
        assert_eq!(mechanisms.get("harness"), Some(&"agent-fetch(digest)"));
        assert!(command.contains(&delivered.display().to_string()), "the delivered harness is launched: {command}");
    }
    // #4173: the crew runs with its declared environment and no login shell, so
    // its command hooks find `flotilla` on the declared PATH, and its Bash tool
    // runs in a declared bash.
    let ensured = stand_in.pool.ensured.lock().await;
    let [launch] = ensured.as_slice() else { panic!("one launch") };
    assert!(launch.declared, "a cloud crew launches with its declared environment");
    let shell = launch.env_vars.iter().find(|(name, _)| name == "CLAUDE_CODE_SHELL").map(|(_, shell)| shell.as_str());
    assert!(shell.is_some_and(|shell| shell.starts_with('/') && shell.ends_with("/bash")), "{shell:?}");
    drop(ensured);
    let settings = fs::read_to_string(root.join("skill-source/.flotilla/claude-settings.json")).expect("settings overlay");
    let settings: serde_json::Value = serde_json::from_str(&settings).expect("parse settings");
    assert_eq!(settings["hooks"]["Stop"][0]["hooks"][0]["command"], "flotilla hook claude-code stop");
    let connection = delivery.agent_connection.as_ref().expect("explain shows drydock's report");
    assert_eq!((connection.provider.as_str(), connection.mode.as_str()), ("stand-in", "inward_exposure"));
    assert_eq!(connection.vessel, handle.backing_id());
    held(handle.destroy()).await.expect("destroy");
}

/// The text of the OpenCode Go key the stand-in's crew is bound to.
const GO_KEY: &str = "go-key-material";

/// Binds the stand-in's crew to an OpenCode Go key, beside its Claude account.
async fn bind_go_key(stand_in: &StandIn) {
    let key = stand_in.root().join("go-key");
    fs::write(&key, format!("{GO_KEY}\n")).expect("key");
    let spec = serde_json::json!({
        "consumer": { "adapter": "agent-service-key", "service": "opencode-go", "account": "ops@example.invalid" },
        "lifecycle": "static",
        "source": { "kind": "file", "path": key },
    });
    let credentials = stand_in.surface.keyed::<CredentialSpec>();
    credentials.create(NAMESPACE, &empty_meta("go-key"), serde_json::from_value(spec).expect("credential")).await.expect("declared");
    let access = ("opencode", flotilla_agent::account_access::OPENCODE_GO);
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    let binding = super::launch_support::pending_binding_of(access, &stand_in.convoy, "coder", "go-key", "ops@example.invalid", now);
    stand_in.state.daemon.account_records().open(NAMESPACE, vec![binding]).await.expect("bound");
}

/// Delivers the access layer of the stand-in's crew running `adapter`, and returns the file its
/// variable `file` names.
async fn delivered_account(stand_in: &StandIn, adapter: &str, file: &str) -> PathBuf {
    use super::super::{
        access_layer::{deliver_access, AccessLaunch},
        account_access::AccountLaunch,
    };
    let access = stand_in.state.daemon.discovery_runtime().account_declarations().access(adapter).cloned();
    let launch = AccessLaunch {
        account: AccountLaunch {
            namespace: NAMESPACE,
            convoy: &stand_in.convoy,
            role: "coder",
            env_ref: stand_in.env_id.as_str(),
            ssh_host: false,
        },
        vessel_ref: &stand_in.vessel,
        adapter,
        access: access.as_ref(),
        carries_harness: true,
    };
    let agent = stand_in.handle().await.expect("provisioned handle").agent();
    let delivered = held(deliver_access(&stand_in.state, &launch, agent)).await.expect("delivered");
    let named = delivered.environment.into_iter().find(|(name, _)| name == file).expect("the file's variable").1;
    let family = if adapter == "opencode" { "opencode" } else { "claude" };
    let own = flotilla_resources::account_access::requester_material(Path::new(""), &stand_in.convoy, "coder", family);
    let named = PathBuf::from(named);
    assert!(named.parent().is_some_and(|dir| dir.ends_with(&own)), "the crew's own material: {}", named.display());
    named
}

// Behaviour (#5945): an OpenCode crew in an uncaptured drydock vessel has its key as it does in a
// directly made one, 0600 in its own material.
#[tokio::test(start_paused = true)]
async fn an_opencode_crew_has_its_key_in_a_drydock_vessel() {
    use std::os::unix::fs::PermissionsExt;
    let stand_in = stand_in(None, true).await;
    bind_go_key(&stand_in).await;
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect("provisioned");

    let file = delivered_account(&stand_in, "opencode", flotilla_agent::account_access::OPENCODE_KEY_FILE_ENV).await;

    assert_eq!(fs::read_to_string(&file).expect("the key").trim(), GO_KEY);
    assert_eq!(fs::metadata(&file).expect("metadata").permissions().mode() & 0o777, 0o600);
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// Behaviour (#5945): a captured vessel holds a placeholder for each account, and purser writes each
// family's credential on that family's destination alone, in the headers its harness sends. A
// restarted flotillad, whose purser controller holds nothing, puts both back as it captures the
// vessel again.
#[tokio::test(start_paused = true)]
async fn purser_writes_each_familys_account_on_its_own_requests() {
    use purser_types::Form;
    let mut stand_in = stand_in(None, true).await;
    bind_go_key(&stand_in).await;
    let (_running, endpoints) = held(start_purser(stand_in.root(), "purser")).await;
    let env_id = stand_in.env_id.clone();
    let controller = |stand_in: &mut StandIn| {
        let (purser, fixed) = Purser::fixed("controller");
        fixed.lock().expect("fixed endpoints").insert("fleet".into(), endpoints.clone());
        Arc::get_mut(&mut stand_in.state).expect("the only holder").purser = Some(purser.clone());
        purser
    };
    let written = |to: &str, name: &str, form: Form| (to.to_owned(), name.to_owned(), form);
    let claude = [written("api.anthropic.com:443", "authorization", Form::Bearer)];
    let opencode = [
        written("opencode.ai:443", "authorization", Form::Bearer),
        written("opencode.ai:443", "x-api-key", Form::Raw),
        written("opencode.ai:443", "x-goog-api-key", Form::Raw),
    ];

    let purser = controller(&mut stand_in);
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    held(runtime.provision_environment(env_id.as_str(), &stand_in.spec)).await.expect("provisioned");
    drop(runtime);
    held(purser.capture(env_id.as_str(), "fleet", &[], None, async |_| Ok(()))).await.expect("captured");
    for (adapter, file) in [
        ("claude-code", flotilla_agent::account_access::CLAUDE_OAUTH_TOKEN_FILE_ENV),
        ("opencode", flotilla_agent::account_access::OPENCODE_KEY_FILE_ENV),
    ] {
        let file = delivered_account(&stand_in, adapter, file).await;
        assert_eq!(fs::read_to_string(&file).expect("the copy"), flotilla_credentials::capture::PLACEHOLDER, "{adapter}");
    }
    assert_eq!(purser.writes("fleet", "oauth-secret-material").await, claude);
    assert_eq!(purser.writes("fleet", GO_KEY).await, opencode);
    let (held_before, bound_before) = purser.held("fleet").await;
    assert!(held_before.contains(&"controller/claude-claude-max@api.anthropic.com:443".to_owned()), "{held_before:?}");

    let restarted = controller(&mut stand_in);
    held(restarted.capture(env_id.as_str(), "fleet", &[], None, async |_| Ok(()))).await.expect("captured again");
    held(super::super::account_access::recapture_accounts(&stand_in.state, env_id.as_str())).await.expect("put back");
    assert_eq!(restarted.writes("fleet", "oauth-secret-material").await, claude);
    assert_eq!(restarted.writes("fleet", GO_KEY).await, opencode);
    assert_eq!(restarted.held("fleet").await, (held_before, bound_before));
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// #5897: a container's agent unpacks a crew's skills as root, and the crew is the user its image
// declares. The archive flotilla builds, unpacked by the real agent, is read and run by a user who
// does not own it, and that user cannot change it. The stand-in vessel has one user, so the reader
// is another of this host's: where this test may not become one it checks the modes alone, except
// on CI's Linux runners, which can.
#[tokio::test(start_paused = true)]
async fn skills_unpacked_by_the_agent_are_read_and_not_changed_by_another_user() {
    use std::os::unix::fs::PermissionsExt;
    let stand_in = stand_in(None, true).await;
    let provisioning = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    held(provisioning.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect("a drydock vessel");
    let handle = stand_in.handle().await.expect("provisioned handle");
    let file = |path: &str, executable, contents: &str| flotilla_credentials::ArchiveFile {
        path: path.into(),
        executable,
        contents: contents.into(),
    };
    let archive = flotilla_credentials::SkillArchive::build(vec![
        file("research/SKILL.md", false, "name: research\n"),
        file("research/scripts/run", true, "#!/bin/sh\necho ran\n"),
    ])
    .expect("archive");
    let staged = archive.to_temp_file().expect("staged archive");
    let link = stand_in.root().join("skills");
    held(async {
        handle.agent().push_artifact(&archive.sha256, &staged, flotilla_resources::PinUnpack::TarGz).await.expect("pushed");
        handle.agent().link_artifact(&link, &archive.sha256, Path::new("")).await.expect("linked");
    })
    .await;
    let entry = fs::read_link(&link).expect("skills link");

    for (path, mode) in
        [("", 0o555), ("research", 0o555), ("research/SKILL.md", 0o444), ("research/scripts", 0o555), ("research/scripts/run", 0o555)]
    {
        assert_eq!(fs::metadata(entry.join(path)).expect("unpacked").permissions().mode() & 0o7777, mode, "{path:?}");
    }

    // This test's root is private, as a container's directories above the store are not.
    for directory in entry.ancestors().skip(1).take_while(|directory| directory.starts_with(stand_in.root())) {
        let mode = fs::metadata(directory).expect("above the store").permissions().mode();
        fs::set_permissions(directory, fs::Permissions::from_mode(mode | 0o011)).expect("searchable");
    }
    let Some(mut other) = another_user() else { return };
    let script = r#"cd "$1" || exit 1
[ "$(id -u)" != "$2" ] || { echo "the reader owns the skills" >&2; exit 1; }
cat research/SKILL.md && research/scripts/run || exit 1
for change in ': > research/new' 'echo more >> research/SKILL.md' 'chmod u+w research/SKILL.md' 'rm -f research/SKILL.md'; do
  if sh -c "$change" 2>/dev/null; then echo "allowed: $change" >&2; exit 1; fi
done"#;
    let owner = this_user();
    let owner = owner.split(':').next().expect("uid");
    let output = other.args(["sh", "-c", script, "sh"]).arg(&entry).arg(owner).output().expect("the other user's shell");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "name: research\nran\n");
}

/// A command that runs its arguments as a user of this host other than this test's, where the
/// test may: as root it drops to one, and otherwise it needs a sudo that asks nothing.
fn another_user() -> Option<std::process::Command> {
    use std::os::unix::process::CommandExt;
    if this_user().starts_with("0:") {
        let mut command = std::process::Command::new("env");
        command.uid(65534).gid(65534);
        return Some(command);
    }
    let sudo = || {
        let mut command = std::process::Command::new("sudo");
        command.args(["-n", "-u", "nobody", "--"]);
        command
    };
    if sudo().arg("true").output().is_ok_and(|output| output.status.success()) {
        return Some(sudo());
    }
    assert!(!(cfg!(target_os = "linux") && std::env::var_os("CI").is_some()), "CI's Linux runners let a test run a command as nobody");
    eprintln!("modes checked alone: this test may not run a command as another user");
    None
}

// #5159, #4377: a Codex crew in a drydock vessel runs in its requester's own home on the login its
// binding names: the home links a read-only copy, without the refresh token, that lies off the
// durable home. A login file the crew removed or wrote over there is a link again at its next
// launch, and a new login replaces the copy in the running vessel.
#[tokio::test(start_paused = true)]
async fn a_codex_crew_in_a_drydock_vessel_holds_its_bindings_login_and_follows_its_rotation() {
    use std::os::unix::fs::PermissionsExt;
    let stand_in = stand_in(None, true).await;
    let root = stand_in.root().to_path_buf();
    let env_id = stand_in.env_id.clone();
    let provisioning = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    let provisioned = held(provisioning.provision_environment(env_id.as_str(), &stand_in.spec)).await.expect("a drydock vessel");
    let flotilla_provisioning::reconcilers::EnvironmentProvisioning::Cloud(cloud) = provisioned else { panic!("a cloud sandbox") };
    engine_environments(&stand_in.state.daemon).ready(
        env_id.as_str(),
        &cloud.backing_id,
        flotilla_resources::environment_records::LaunchFacts {
            image_ref: Some(cloud.image_ref.clone()),
            provider_descriptor: Some(*cloud.provider_descriptor.clone()),
            ..Default::default()
        },
    );
    let (convoy, vessel) = freeze_crew(&stand_in.state.daemon, "codex-crew", "coder", "codex", Vec::new()).await;
    stand_in.guest.convoys.lock().expect("convoys").push(convoy.clone());
    let login = root.join("logins/codex.json");
    super::launch_support::bind_codex_login(&stand_in.state.daemon, &convoy, "coder", "codex-box-a", &login).await;
    let session = TerminalLaunchRequest {
        session: "terminal-codex-crew-work-coder".to_string(),
        environment: env_id.to_string(),
        vessel: Some(vessel),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: root.join("skill-source").display().to_string(),
        env: BTreeMap::new(),
        source: TerminalLaunchSource::Agent {
            capability: "code".to_string(),
            adapter: Some("codex".to_string()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
        },
    };
    let terminals = TerminalControllerRuntime { state: Arc::clone(&stand_in.state) };
    held(terminals.ensure_session(&requested(&session), &starting(&session), &[])).await.expect("launch");

    let home = flotilla_resources::account_access::requester_home(
        Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE),
        &convoy,
        "coder",
        "codex",
    );
    let launched = stand_in.pool.ensured.lock().await.iter().flat_map(|launch| launch.env_vars.clone()).collect::<BTreeMap<_, _>>();
    assert_eq!(launched.get("CODEX_HOME").map(String::as_str), home.to_str(), "the crew runs in the home its login is in");
    let held_login = || {
        let copy = fs::read_link(home.join("auth.json")).expect("a link to its login");
        assert!(!copy.starts_with(&home), "off the durable home: {copy:?}");
        assert_eq!(fs::metadata(&copy).expect("its login").permissions().mode() & 0o777, 0o400, "a crew never rewrites it");
        super::launch_support::codex_login_held(&fs::read_to_string(home.join("auth.json")).expect("its login"))
    };
    assert_eq!(held_login(), "access-one");
    super::launch_support::write_codex_login(&login, "access-two");
    held(super::super::account_access::reconcile_place_provisions(&stand_in.state, NAMESPACE)).await.expect("place pass");
    assert_eq!(held_login(), "access-two");
    fs::remove_file(home.join("auth.json")).expect("the crew logs out");
    fs::write(home.join("auth.json"), "a login of the crew's own").expect("the crew logs in");
    held(terminals.ensure_session(&requested(&session), &starting(&session), &[])).await.expect("relaunch");
    assert_eq!(held_login(), "access-two", "it starts on its binding's login");
    held(stand_in.handle().await.expect("its handle").destroy()).await.expect("destroy");
}

// A drydock kind's vessel is made by the provider it names, of the drydockd this flotillad
// drives: the host advertises that provider under the drydockd's publication, admission places
// the kind there, and drydock grants the vessel the kind's size and runs its digest image.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_is_made_by_its_named_provider_at_its_size_and_image() {
    use flotilla_resources::{
        FulfilmentKind, FulfilmentKindSpec, FulfilmentRealisation, HostSpec, HostStatus, InputMeta, PlacementImageSource,
        ENVIRONMENT_PROVIDERS_CAPABILITY,
    };
    let mut stand_in = stand_in(None, true).await;
    let mut registry = ProviderRegistry::new();
    let provider: Arc<dyn flotilla_environment::environment::EnvironmentProvider> = stand_in.provider.clone();
    registry.environment_providers.insert(
        "stand-in",
        flotilla_discovery_api::ProviderDescriptor::named(flotilla_discovery_api::ProviderCategory::EnvironmentProvider, "stand-in"),
        provider,
    );
    let advertised = held(registry.environment_providers.advertisements()).await;
    let [advertisement] = advertised.as_slice() else { panic!("one provider: {advertised:?}") };
    assert_eq!((advertisement.instance.as_str(), advertisement.drydock.as_ref()), ("stand-in", Some(&lab())));

    let engine = flotilla_provisioning_testkit::EngineReads::open("drydock-launch");
    let status = HostStatus {
        capabilities: [(ENVIRONMENT_PROVIDERS_CAPABILITY.into(), serde_json::to_value(&advertised).expect("advertisements"))]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    engine.put_host_at_its_home("feta", &HostSpec { display_name: "feta".into(), ..Default::default() }, Some(&status)).await;
    let size = flotilla_resources::CloudSandboxSize { cpus: 2, memory_bytes: 2048, disk_bytes: Some(4096) };
    let realisation = FulfilmentRealisation::Drydock {
        drydock: lab(),
        provider: "stand-in".into(),
        image: Some(PlacementImageSource::Literal(stand_in_image())),
        size: size.clone(),
    };
    let kind = engine
        .keyed::<FulfilmentKind>()
        .create(
            "flotilla",
            &InputMeta::builder().name("drydock".into()).build(),
            FulfilmentKindSpec::builder().host_ref(String::new()).pool("drydock".into()).realisation(realisation).build(),
        )
        .await
        .expect("drydock kind");
    let hosts = engine.listed();
    let target = flotilla_admission::support::placement_target_host(&*hosts, "flotilla", &kind).await.expect("placed");
    assert_eq!(target.reference.as_str(), "feta", "the host driving the drydockd");
    let instance = flotilla_admission::support::provider_instance(&kind).expect("named provider");
    let frozen = flotilla_admission::support::frozen_provider(&*hosts, "flotilla", &kind).await.expect("frozen provider");
    assert_eq!(frozen.workspace_root, Some(advertisement.capabilities.workspace_root.display().to_string()));

    // The environment the vessel asks for, as the crew writes it from the decision and the kind.
    stand_in.spec.provider_address = Some(format!("account:{instance}/provider:{instance}").parse().expect("provider address"));
    let drydock = stand_in.spec.cloud_sandbox.as_mut().expect("drydock spec");
    drydock.size = size.clone();
    drydock.image = stand_in_image();
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    let provisioning = held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect("provision");
    let flotilla_provisioning::reconcilers::EnvironmentProvisioning::Cloud(cloud) = provisioning else {
        panic!("a drydock vessel is provisioned as a cloud sandbox")
    };
    assert_eq!(
        (cloud.provider_descriptor.instance.as_str(), cloud.provider_descriptor.image_digest.as_str()),
        ("stand-in", stand_in_image().as_str())
    );
    let made =
        held(::drydock::api::ProviderApi::inspect(&*stand_in.drydock, "stand-in", &cloud.backing_id)).await.expect("drydock's vessel");
    let granted = made.granted_size.expect("granted size");
    assert_eq!((granted.cpus, granted.memory_bytes, granted.disk_bytes), (f64::from(size.cpus), size.memory_bytes, size.disk_bytes));
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

/// A host worktree and its main repository's Git directory, below the stand-in's root, and
/// their owner here.
fn host_worktree(stand_in: &StandIn) -> ([PathBuf; 2], flotilla_resources::EnvironmentUser) {
    use std::os::unix::fs::MetadataExt;
    let worktree = stand_in.root().join("worktree");
    let git = stand_in.root().join("main/.git");
    fs::create_dir_all(&worktree).expect("worktree");
    fs::create_dir_all(&git).expect("main git directory");
    let metadata = fs::metadata(&worktree).expect("worktree metadata");
    ([worktree, git], flotilla_resources::EnvironmentUser { uid: metadata.uid(), gid: metadata.gid() })
}

/// Provisions the stand-in's vessel asking to mount `paths`, each at its own path, as `owner`;
/// returns the cloud sandbox made and the mounts drydock reports of it.
async fn provision_mounting(
    stand_in: &mut StandIn,
    paths: &[PathBuf],
    owner: flotilla_resources::EnvironmentUser,
) -> (flotilla_provisioning::reconcilers::CloudProvisioning, Vec<(String, String)>) {
    try_provision_mounting(stand_in, paths, owner).await.expect("provision")
}

async fn try_provision_mounting(
    stand_in: &mut StandIn,
    paths: &[PathBuf],
    owner: flotilla_resources::EnvironmentUser,
) -> Result<(flotilla_provisioning::reconcilers::CloudProvisioning, Vec<(String, String)>), EnvironmentProvisionError> {
    let at_its_own_path = |path: &PathBuf| flotilla_resources::EnvironmentMount {
        source_path: path.display().to_string(),
        target_path: path.display().to_string(),
        mode: flotilla_resources::EnvironmentMountMode::Rw,
    };
    let drydock = stand_in.spec.cloud_sandbox.as_mut().expect("drydock spec");
    drydock.mounts = paths.iter().map(at_its_own_path).collect();
    drydock.user = Some(owner);
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    let provisioning = held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await?;
    let flotilla_provisioning::reconcilers::EnvironmentProvisioning::Cloud(cloud) = provisioning else {
        panic!("a drydock vessel is provisioned as a cloud sandbox")
    };
    let made =
        held(::drydock::api::ProviderApi::inspect(&*stand_in.drydock, "stand-in", &cloud.backing_id)).await.expect("drydock's vessel");
    let mounted = made.mounts.expect("the reference module reports mounts");
    let mounted = mounted.iter().map(|mounted| (mounted.mount.target.clone(), mounted.mount.storage.to_string())).collect();
    Ok((cloud, mounted))
}

/// What `id -u`:`id -g` prints in the stand-in's vessel, run in `cwd`.
/// The name and home in `uid`'s passwd entry, as `id` and the shell's tilde read it.
fn login(uid: u32) -> (String, String) {
    let run = |script: String| {
        let out = std::process::Command::new("/bin/sh").arg("-c").arg(script).output().expect("sh");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).expect("utf-8").trim().to_string()
    };
    let name = run(format!("id -un {uid}"));
    let home = run(format!("eval echo ~{name}"));
    (name, home)
}

async fn vessel_user(stand_in: &StandIn, cwd: &Path) -> Result<String, String> {
    let commands = stand_in.handle().await.expect("provisioned handle").agent().commands();
    held(commands.run("sh", &["-c", "printf %s:%s \"$(id -u)\" \"$(id -g)\""], cwd, &ChannelLabel::Default)).await
}

// A drydock vessel whose provider mounts host paths, on an engine that keeps users as they are,
// is given its host worktree and the main repository's Git directory, each at its own path, and
// runs its processes as the worktree's owner; its launch records what was mounted.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_mounts_its_host_worktree_and_runs_as_its_owner() {
    let mut stand_in = stand_in_with(None, true, false, Some(", remaps_users=false")).await;
    held(stand_in.provider.detect_readiness()).await;
    let capabilities = stand_in.provider.capabilities().expect("declared");
    assert_eq!(capabilities.storage_host.as_deref(), Some("feta"), "the provider advertises its storage host");
    let (paths, owner) = host_worktree(&stand_in);
    let (cloud, mounted) = provision_mounting(&mut stand_in, &paths, owner).await;
    let paths = paths.map(|path| path.display().to_string());
    assert_eq!(mounted, paths.iter().map(|path| (path.clone(), format!("host_path {path}"))).collect::<Vec<_>>());
    assert_eq!(
        flotilla_resources::VesselStorage::of(&cloud.provider_descriptor),
        flotilla_resources::VesselStorage::HostWorktree { mounted: paths.to_vec() }
    );
    let ran = vessel_user(&stand_in, Path::new(&paths[0])).await;
    assert_eq!(ran.expect("a process in the worktree"), format!("{}:{}", owner.uid, owner.gid));
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// On an engine that remaps users, a drydock vessel runs as the unprivileged user the engine
// reports owning its mounts, whoever owns them on their host.
#[tokio::test(start_paused = true)]
async fn on_an_engine_that_remaps_users_a_drydock_vessel_runs_as_the_owner_it_reports() {
    let this = this_user();
    let (uid, gid) = this.split_once(':').expect("uid:gid");
    let engine = format!(", remaps_users=true, storage_owner={{uid={uid}, gid={gid}}}");
    let mut stand_in = stand_in_with(None, true, false, Some(&engine)).await;
    let (paths, _) = host_worktree(&stand_in);
    let on_the_host = flotilla_resources::EnvironmentUser { uid: 100_000, gid: 100_000 };
    let (_, mounted) = provision_mounting(&mut stand_in, &paths, on_the_host).await;
    assert_eq!(mounted.len(), 2, "{mounted:?}");
    assert_eq!(vessel_user(&stand_in, &paths[0]).await.expect("a process in the worktree"), this);
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// Where only root could work in its mounts, or nobody is known to own them, a drydock vessel is
// made again without them, to clone in, and runs as the user its image declares.
#[tokio::test(start_paused = true)]
async fn a_drydock_vessel_whose_mounts_no_crew_could_use_is_made_without_them() {
    let root = flotilla_resources::EnvironmentUser { uid: 0, gid: 0 };
    let engines = [
        (", remaps_users=true, storage_owner={uid=0, gid=0}", None),
        (", remaps_users=true", None),
        ("", None),
        (", remaps_users=false", Some(root)),
    ];
    for (engine, owner) in engines {
        let mut stand_in = stand_in_with(None, true, false, Some(engine)).await;
        let (paths, here) = host_worktree(&stand_in);
        let (cloud, mounted) = provision_mounting(&mut stand_in, &paths, owner.unwrap_or(here)).await;
        assert_eq!(mounted, Vec::new(), "{engine}");
        assert_eq!(flotilla_resources::VesselStorage::of(&cloud.provider_descriptor), flotilla_resources::VesselStorage::Cloned);
        let vessels = held(::drydock::api::ProviderApi::list(&*stand_in.drydock, "stand-in")).await.expect("drydock's vessels");
        assert_eq!(vessels.len(), 1, "the vessel made with its mounts is gone");
        assert_eq!(vessel_user(&stand_in, stand_in.root()).await.expect("a process"), this_user());
        held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
    }
}

// An environment whose image declares no user a crew may run as fails with the cause its convoy
// is explained by: it tells apart an image that declares none, one that declares root and a
// drydock module that does not report it, and names the image. Nothing is left running.
#[tokio::test(start_paused = true)]
async fn an_environment_whose_image_declares_no_crew_user_fails_naming_the_image() {
    for (declared, reason) in [(Some(""), "declares none"), (Some("root"), "which is root"), (None, "does not report")] {
        let stand_in = stand_in_declaring(declared).await;
        let daemon = &stand_in.state.daemon;
        let (controller, _backings) = controlling_environments(&stand_in);
        let environments = engine_environments(daemon);
        let reading = || environments.environments.get(stand_in.env_id.as_str(), None).expect("read").map(|record| record.reading);
        settled("the launches are spent", || async { matches!(reading(), Some(LifecycleReading::Exhausted { .. })) }).await;
        let Some(LifecycleReading::Exhausted { cause, .. }) = reading() else { unreachable!() };
        assert!(cause.contains(reason) && cause.contains(&stand_in_image()), "{declared:?}: {cause}");
        assert!(held(stand_in.provider.list_backings()).await.expect("inventory").is_empty(), "{declared:?}: nothing is left running");
        controller.abort();
    }
}

// #4165: a provider whose vessels run on the host's own filesystem (drydock's
// `local` module) cannot take a container's fixed `/opt/flotilla`: the vessel
// layer lands below the vessel's own writable prefix, with its cleat state, and
// the vessel's environment names them and the crew socket.
#[tokio::test(start_paused = true)]
async fn a_vessel_on_the_host_filesystem_takes_its_layer_below_its_own_prefix() {
    let stand_in = stand_in_with(None, true, true, None).await;
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect("provision");
    let handle = stand_in.handle().await.expect("provisioned handle");
    let agent = handle.agent();
    let digest = format!("{:x}", sha2::Sha256::digest(stand_in.env_id.as_str().as_bytes()));
    let prefix = held(agent.writable_base()).await.expect("writable base").join("vessel-layers").join(&digest[..16]);
    let commands = agent.commands();
    let shell = |script: &str| {
        let (commands, script) = (Arc::clone(&commands), script.to_string());
        async move { held(commands.run("sh", &["-c", &script], Path::new("/"), &ChannelLabel::Default)).await.expect("vessel command") }
    };
    let own_path = std::env::var("PATH").expect("host PATH");
    let path = shell("printf %s \"$PATH\"").await;
    assert!(path.starts_with(&format!("{}:", prefix.join("bin").display())), "the layer comes first: {path}");
    assert!(path.ends_with(&format!(":{own_path}")), "the vessel's own PATH is kept: {path}");
    assert_eq!(shell("command -v flotilla").await.trim(), prefix.join("bin/flotilla").display().to_string());
    assert_eq!(shell("printf %s \"$CLEAT_RUNTIME_DIR\"").await, prefix.join("cleat").display().to_string());
    assert!(!stand_in.root().join("vessel/opt/flotilla").exists(), "nothing at the container layout");
    let guest_socket = PathBuf::from(shell(&format!("printf %s \"${DAEMON_SOCKET_ENV}\"")).await);
    tokio::net::UnixStream::connect(&guest_socket).await.expect("guest crew socket");
    held(handle.destroy()).await.expect("destroy");
}

// #4750: a drydock container vessel whose processes run as the user its image declares starts its
// crew's terminal session, and cleat, running as that user, creates its runtime root where the
// vessel's environment names it. That is below the vessel's own writable prefix, which its agent
// made for that user, not the contained tools' fixed `/var/lib/flotilla/cleat`, which only the
// built-in Docker route mounts and nothing in a drydock vessel makes the user's.
#[tokio::test(start_paused = true)]
async fn a_drydock_container_vessel_running_as_its_images_user_starts_its_crews_terminal_session() {
    use std::os::unix::fs::MetadataExt;
    let stand_in = stand_in(None, true).await;
    let root = stand_in.root().to_path_buf();
    // The stand-in vessel is this host, whose user here is the one its image declares.
    let metadata = fs::metadata(&root).expect("root metadata");
    let user = flotilla_resources::EnvironmentUser { uid: metadata.uid(), gid: metadata.gid() };
    let env_id = stand_in.env_id.clone();
    let provisioning =
        held(DockerControllerRuntime { state: Arc::clone(&stand_in.state) }.provision_environment(env_id.as_str(), &stand_in.spec))
            .await
            .expect("a drydock vessel is provisioned");
    let flotilla_provisioning::reconcilers::EnvironmentProvisioning::Cloud(cloud) = provisioning else {
        panic!("a cloud sandbox is provisioned as one")
    };
    assert!(!cloud.provider_descriptor.capabilities.host_filesystem, "a container vessel");
    engine_environments(&stand_in.state.daemon).ready(
        env_id.as_str(),
        &cloud.backing_id,
        flotilla_resources::environment_records::LaunchFacts {
            image_ref: Some(cloud.image_ref.clone()),
            provider_descriptor: Some(*cloud.provider_descriptor.clone()),
            ..Default::default()
        },
    );
    let handle = stand_in.handle().await.expect("provisioned handle");
    assert_eq!(vessel_user(&stand_in, &root).await.expect("a process"), format!("{}:{}", user.uid, user.gid));

    let session = TerminalLaunchRequest {
        session: "terminal-demo-work-coder".into(),
        environment: env_id.to_string(),
        vessel: Some(stand_in.vessel.clone()),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: root.join("skill-source").display().to_string(),
        env: BTreeMap::new(),
        source: TerminalLaunchSource::Agent {
            capability: "code".to_string(),
            adapter: Some("claude-code".to_string()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
        },
    };
    held(TerminalControllerRuntime { state: Arc::clone(&stand_in.state) }.ensure_session(&requested(&session), &starting(&session), &[]))
        .await
        .expect("the crew's terminal session starts");
    assert_eq!(stand_in.pool.ensured.lock().await.len(), 1, "one launch");

    // Cleat, launched in the vessel with its environment and as its user, creates its runtime
    // root and keeps its state there, as `cleat launch` does before its daemon starts.
    let commands = handle.agent().commands();
    let created = held(commands.run(
        "sh",
        &[
            "-c",
            "mkdir -p \"$CLEAT_RUNTIME_DIR/default\" && : > \"$CLEAT_RUNTIME_DIR/default/daemon.pid\" && printf %s \"$CLEAT_RUNTIME_DIR\"",
        ],
        Path::new("/"),
        &ChannelLabel::Default,
    ))
    .await;
    let runtime_root = PathBuf::from(created.expect("cleat creates its runtime root as the vessel's user"));
    let digest = format!("{:x}", sha2::Sha256::digest(env_id.as_str().as_bytes()));
    let base = held(handle.agent().writable_base()).await.expect("writable base");
    assert_eq!(runtime_root, base.join("vessel-layers").join(&digest[..16]).join("cleat"), "below the vessel's own prefix");
    let owner = fs::metadata(&runtime_root).expect("runtime root");
    assert_eq!((owner.uid(), owner.gid()), (user.uid, user.gid), "the vessel's user owns cleat's state");
    // Cleat finds its recognizers, and the harness its configuration, below the home its
    // environment names: the vessel user's own, from its passwd entry, never the agent's.
    let identity = held(commands.run(
        "sh",
        &["-c", "printf '%s|%s|%s' \"${HOME-}\" \"${USER-}\" \"${LOGNAME-}\""],
        Path::new("/"),
        &ChannelLabel::Default,
    ))
    .await
    .expect("a process as the vessel's user");
    let (name, home) = login(user.uid);
    assert_eq!(identity, format!("{home}|{name}|{name}"), "the vessel user's login identity, not the agent's");
    held(handle.destroy()).await.expect("destroy");
}

// #4703: a vessel's environment that drydock made but the adapter refused a handle for (here, a
// drydock that records no platform) is kept, failed, rather than given up. Abandoning its convoy
// ends the vessel, and the environment's own release destroys what drydock made by provider and
// name alone; the record ends only once the reference module no longer holds the environment. One an
// earlier build named, without its home, may be another home's on the same drydock, and is left.
#[tokio::test(start_paused = true)]
async fn an_environment_refused_a_handle_is_destroyed_by_its_release_when_its_convoy_is_abandoned() {
    use flotilla_admission::reconcilers::vessel_requests::{EngineConvoyWorks, VesselRequests};

    let stand_in = stand_in_refusing_handles().await;
    let daemon = &stand_in.state.daemon;
    let name = stand_in.env_id.as_str();
    let environments = engine_environments(daemon);
    let earlier = "env-earlier-work-1";
    environments.request(earlier, &stand_in.spec, Some(stand_in.vessel.as_str()));
    let (running, _backings) = controlling_environments(&stand_in);
    let reading = |name: &str| environments.environments.get(name, None).expect("read").map(|record| record.reading);
    let backings = || async {
        let backings = held(stand_in.provider.list_backings()).await.expect("drydock's inventory");
        backings.into_iter().map(|backing| backing.environment_id.to_string()).collect::<BTreeSet<_>>()
    };

    for name in [name, earlier] {
        settled("the launch failed", || async { matches!(reading(name), Some(LifecycleReading::Exhausted { .. })) }).await;
        let Some(LifecycleReading::Exhausted { cause, .. }) = reading(name) else { unreachable!() };
        assert!(cause.contains("guest platform unknown"), "{cause}");
    }
    let made = BTreeSet::from([name.to_owned(), earlier.to_owned()]);
    assert_eq!(backings().await, made, "drydock made each environment before its handle was refused");

    let convoy = convoy_reads::held(daemon.lifecycle_reads().as_ref(), &stand_in.convoy).expect("convoy");
    daemon.convoy_engine_path().abandon(&convoy.launch, "abandoned").await.expect("abandoned");
    let requests = VesselRequests::new(
        Arc::new(EngineConvoyWorks::new(daemon.lifecycle_reads(), Default::default())),
        daemon.lifecycle_reads(),
        flotilla_protocol::CanonicalHostId::resolved(daemon.local_host_id().expect("this host").as_str()),
    );
    let pass = requests.sync_once(flotilla_resources::clock::now()).await.expect("the vessel requester's pass");
    assert_eq!(pass.released, std::slice::from_ref(&stand_in.vessel), "the abandoned convoy's vessel is released");

    for name in [name, earlier] {
        settled("the environment released", || async { reading(name) == Some(LifecycleReading::Released) }).await;
    }
    assert_eq!(backings().await, BTreeSet::from([earlier.to_owned()]), "only the one known for this home's is destroyed");
    running.abort();
}

// #5666: a crew whose image takes longer to pull than a read may take still starts, and once: one
// prepare, one provision, one environment and one session.
#[tokio::test(start_paused = true)]
async fn a_crew_starts_once_when_its_images_first_pull_is_slow() {
    const PULL: u64 = 90;
    let (stand_in, wire) = stand_in_over(vec![("prepare", Fate::Slow(Duration::from_secs(PULL)))]).await;
    let environments = engine_environments(&stand_in.state.daemon);
    let name = stand_in.env_id.as_str();
    let reading = || environments.environments.get(name, None).expect("read").map(|record| record.reading);
    let (running, _backings) = controlling_environments(&stand_in);

    // The call holds the paused clock (`busy`), so the test moves it.
    wire.slow.notified().await;
    for second in 0..PULL {
        assert!(!matches!(reading(), Some(LifecycleReading::Exhausted { .. })), "given up {second} s into the pull: {:?}", reading());
        tokio::time::advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    settled("the environment runs", || async { matches!(reading(), Some(LifecycleReading::Ready { .. })) }).await;

    let session = TerminalLaunchRequest {
        session: "terminal-demo-work-coder".into(),
        environment: name.to_owned(),
        vessel: Some(stand_in.vessel.clone()),
        role: "coder".to_string(),
        pool: "fake-terminals".to_string(),
        cwd: stand_in.root().display().to_string(),
        env: BTreeMap::new(),
        source: TerminalLaunchSource::Agent {
            capability: "code".to_string(),
            adapter: Some("claude-code".to_string()),
            model: None,
            brief: flotilla_resources::TerminalBrief {
                artifact_digest: None,
                path: ".flotilla/briefs/coder.md".to_string(),
                content: "Implement the issue.".to_string(),
                copies: Vec::new(),
            },
        },
    };
    held(TerminalControllerRuntime { state: Arc::clone(&stand_in.state) }.ensure_session(&requested(&session), &starting(&session), &[]))
        .await
        .expect("the crew's terminal session starts");
    assert_eq!(stand_in.pool.ensured.lock().await.len(), 1, "one launch");
    assert_eq!((wire.asked("prepare"), wire.asked("provision")), (1, 1), "asked once");
    assert_eq!(held(stand_in.provider.list_backings()).await.expect("inventory").len(), 1, "one environment");
    running.abort();
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// #6146: a drydockd older than its reports of room is replaced by a newer one while a crew waits, the
// machine full, and flotillad runs on. The newer one is asked for them, so room another caller makes
// there starts the crew.
#[tokio::test(start_paused = true)]
async fn a_waiting_crew_hears_of_room_from_a_drydockd_updated_under_flotillad() {
    let full = format!(", machine_memory={{limit_bytes={}}}", stand_in_size().memory_bytes);
    let mut stand_in = stand_in_with(None, true, false, Some(&full)).await;
    let (socket, behind) = (stand_in.root().join("drydockd.sock"), stand_in.root().join("behind.sock"));
    let (drydock, path) = (stand_in.drydock.clone(), behind.clone());
    let serving = tokio::spawn(async move { drydock.serve(&path, std::future::pending()).await.expect("drydock serves") });
    let outside = ::drydock::client::Client::local(&behind).expect("another caller");
    settled("drydock serves", || async { ::drydock::api::ProviderApi::hello(&outside).await.is_ok() }).await;
    let theirs = held(made_by_another(&outside)).await;

    let older = Drydockd::at(&socket, &behind, false);
    let client = ::drydock::client::Client::local(&socket).expect("flotillad's client");
    stand_in.restart_over(flotilla_drydock::api::provider_api(Arc::new(client)));
    let environments = engine_environments(&stand_in.state.daemon);
    let record = || environments.environments.get(stand_in.env_id.as_str(), None).expect("read").expect("its environment");
    let refused = || older.refused.load(Ordering::SeqCst);
    let (running, _backings) = controlling_environments(&stand_in);
    come("the older drydockd knows no reports of room", || older.unknown.load(Ordering::SeqCst) > 0).await;
    come("drydock has no room", || refused() > 0).await;
    assert!(matches!(record().reading, LifecycleReading::InProgress), "{:?}", record().reading);

    drop(older);
    let newer = Drydockd::at(&socket, &behind, true);
    come("the crew asks again as drydockd returns", || newer.refused.load(Ordering::SeqCst) > 0).await;
    let asked = newer.refused.load(Ordering::SeqCst);
    for _ in 0..5 {
        pass().await;
    }
    assert_eq!(newer.refused.load(Ordering::SeqCst), asked, "and not again without a report");
    assert!(matches!(record().reading, LifecycleReading::InProgress), "{:?}", record().reading);

    held(::drydock::api::ProviderApi::destroy(&outside, "stand-in", &theirs)).await.expect("another caller's vessel ends");
    come("the crew starts", || matches!(record().reading, LifecycleReading::Ready { .. })).await;
    running.abort();
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
    serving.abort();
}

/// Waits, a bounded number of passes, until `holds`.
async fn come(what: &str, holds: impl Fn() -> bool) {
    for _ in 0..1000 {
        if holds() {
            return;
        }
        pass().await;
    }
    panic!("{what}");
}

/// Lets a second of virtual time pass, with real time for what comes over drydock's sockets
/// unasked, which the paused clock does not wait for.
async fn pass() {
    tokio::time::sleep(Duration::from_secs(1)).await;
    tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(10))).await.expect("a pause");
}

/// Fills the stand-in's machine with a vessel another caller makes, and gives its id.
async fn made_by_another(drydock: &::drydock::client::Client) -> String {
    use ::drydock::api::{ProviderApi, Provisioned};
    let size = serde_json::json!({ "cpus": 1.0, "memory_bytes": stand_in_size().memory_bytes });
    let prepare = serde_json::json!({ "image_digest": "sha256:i", "tools_digest": "sha256:t", "size": size });
    let prepare = serde_json::from_value(prepare).expect("a prepare");
    let prepared = ProviderApi::prepare(drydock, "stand-in", &prepare).await.expect("prepared");
    let provision = serde_json::json!({ "label": "another", "prepared": prepared, "size": size, "egress": { "mode": "open" } });
    let provision = serde_json::from_value(provision).expect("a provision");
    match ProviderApi::provision(drydock, "stand-in", &provision).await.expect("provisioned") {
        Provisioned::Created(made) | Provisioned::Existing(made) => made.id,
    }
}

/// One drydockd at flotillad's socket, until it is dropped and its connections with it: the next
/// serves the same machine, as the drydock behind them does.
struct Drydockd {
    /// The provisions it had no room for.
    refused: Arc<std::sync::atomic::AtomicUsize>,
    /// The askings for reports of room it did not know.
    unknown: Arc<std::sync::atomic::AtomicUsize>,
    _serving: tokio::task::JoinSet<()>,
}

impl Drydockd {
    const ROOM: &'static [u8] = b"GET /v1/room ";
    const PROVISION: &'static [u8] = b"POST /v1/providers/stand-in/environments ";

    /// One that `reports_room`, or does not know that route, as before #6123.
    fn at(socket: &Path, behind: &Path, reports_room: bool) -> Self {
        let _ = fs::remove_file(socket);
        let listener = tokio::net::UnixListener::bind(socket).expect("drydockd's socket");
        let refused = Arc::<std::sync::atomic::AtomicUsize>::default();
        let unknown = Arc::<std::sync::atomic::AtomicUsize>::default();
        let (behind, counted) = (behind.to_owned(), (refused.clone(), unknown.clone()));
        let mut serving = tokio::task::JoinSet::new();
        serving.spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            while let Ok((caller, _)) = listener.accept().await {
                let drydock = tokio::net::UnixStream::connect(&behind).await.expect("the drydock behind");
                connections.spawn(Self::carry(caller, drydock, reports_room, counted.clone()));
            }
        });
        Self { refused, unknown, _serving: serving }
    }

    /// Carries one connection, whose client writes a request's head at once, the last one answered.
    async fn carry(
        mut caller: tokio::net::UnixStream,
        mut drydock: tokio::net::UnixStream,
        reports_room: bool,
        (refused, unknown): (Arc<std::sync::atomic::AtomicUsize>, Arc<std::sync::atomic::AtomicUsize>),
    ) {
        let (mut asked, mut answered) = (vec![0; 1 << 16], vec![0; 1 << 16]);
        let mut provisioning = false;
        loop {
            tokio::select! {
                read = caller.read(&mut asked) => {
                    let Ok(length @ 1..) = read else { return };
                    let request = &mut asked[..length];
                    if request.starts_with(Self::ROOM) && !reports_room {
                        // A route of the same length that drydock does not know, refused in its words.
                        request[..Self::ROOM.len()].copy_from_slice(b"GET /v1/none ");
                        unknown.fetch_add(1, Ordering::SeqCst);
                    }
                    provisioning |= request.starts_with(Self::PROVISION);
                    if drydock.write_all(request).await.is_err() {
                        return;
                    }
                }
                read = drydock.read(&mut answered) => {
                    let Ok(length @ 1..) = read else { return };
                    if std::mem::take(&mut provisioning) && !answered.starts_with(b"HTTP/1.1 2") {
                        refused.fetch_add(1, Ordering::SeqCst);
                    }
                    if caller.write_all(&answered[..length]).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

// #5666: an answer that is lost, of the prepare or of the provision, is no failure of the crew.
// Asked again, drydock answers with the environment it made.
#[tokio::test(start_paused = true)]
async fn an_environment_whose_answer_was_lost_is_found_again() {
    let (stand_in, wire) = stand_in_over(vec![("prepare", Fate::Lost), ("provision", Fate::Lost)]).await;
    let environments = engine_environments(&stand_in.state.daemon);
    let reading = || environments.environments.get(stand_in.env_id.as_str(), None).expect("read").map(|record| record.reading);
    let (running, _backings) = controlling_environments(&stand_in);
    settled("the environment runs", || async { matches!(reading(), Some(LifecycleReading::Ready { .. })) }).await;
    assert_eq!((wire.asked("prepare"), wire.asked("provision")), (3, 2));
    assert_eq!(held(stand_in.provider.list_backings()).await.expect("inventory").len(), 1, "never a second environment");
    running.abort();
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// #5672: an answer lost while the vessel layer is set up is no failure of the crew either. The new
// vessel is kept, and the next try sets the layer up in it.
#[tokio::test(start_paused = true)]
async fn an_answer_lost_in_the_vessel_layer_keeps_the_vessel_for_the_next_try() {
    let (stand_in, wire) = stand_in_over(vec![("outward", Fate::Lost)]).await;
    let environments = engine_environments(&stand_in.state.daemon);
    let reading = || environments.environments.get(stand_in.env_id.as_str(), None).expect("read").map(|record| record.reading);
    let (running, _backings) = controlling_environments(&stand_in);
    settled("the attempts end", || async {
        matches!(reading(), Some(LifecycleReading::Ready { .. } | LifecycleReading::Exhausted { .. }))
    })
    .await;
    assert!(matches!(reading(), Some(LifecycleReading::Ready { .. })), "{:?}", reading());
    assert_eq!(wire.asked("provision"), 2);
    let made = held(stand_in.provider.list_backings()).await.expect("inventory");
    assert_eq!(made.iter().map(|backing| backing.backing_id.as_str()).collect::<Vec<_>>(), ["environment-1"], "the vessel first made");
    running.abort();
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// #5672: a captured vessel whose capture got no answer is kept, and captured by the next try. A
// refused capture of a vessel just made discards it.
#[tokio::test(start_paused = true)]
async fn an_answer_lost_in_the_egress_capture_keeps_the_vessel_for_the_next_try() {
    for (fate, kept) in [(Fate::Lost, true), (Fate::Refused, false)] {
        let (mut stand_in, wire) = stand_in_over(vec![("egress", fate), ("egress", Fate::Refused)]).await;
        let (purser, fixed) = Purser::fixed("controller");
        let (_running, endpoints) = held(start_purser(stand_in.root(), "purser")).await;
        fixed.lock().expect("fixed endpoints").insert("fleet".into(), endpoints);
        Arc::get_mut(&mut stand_in.state).expect("the only holder").purser = Some(purser);
        stand_in.spec.cloud_sandbox.as_mut().expect("a cloud sandbox").capture = Some("fleet".into());
        let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
        let error = held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect_err("not captured");
        assert_eq!(matches!(error, EnvironmentProvisionError::Unanswered(_)), kept, "{error:?}");
        assert!(error.to_string().starts_with("capture the vessel's egress through purser `fleet`: "), "{error}");
        assert_eq!(held(stand_in.provider.list_backings()).await.expect("inventory").len(), usize::from(kept));
        if kept {
            held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect_err("refused");
            assert_eq!(wire.asked("egress"), 2);
            let made = held(stand_in.provider.list_backings()).await.expect("inventory");
            assert_eq!(made.iter().map(|backing| backing.backing_id.as_str()).collect::<Vec<_>>(), ["environment-1"]);
        }
    }
}

// #5829: a purser that gives no answer while a new vessel is captured costs it nothing: the next try
// takes that vessel past purser, with a client that reaches the private hosts its instance declares
// (#6047). The stand-in declares no egress route, so drydock then refuses the capture.
#[tokio::test(start_paused = true)]
async fn a_purser_answer_lost_in_the_capture_keeps_the_vessel_for_the_next_try() {
    let (mut stand_in, wire) = stand_in_over(vec![("egress", Fate::Slow(Duration::from_secs(1)))]).await;
    let capture = InstanceCapture { purser: "fleet".into(), private: vec!["cache.lab:9092".into()] };
    stand_in.restart_with(stand_in_provider(wire.api(), stand_in.root()).with_capture(Some(capture)));
    let (purser, fixed) = Purser::fixed("controller");
    let (lost, endpoints) = held(start_purser(stand_in.root(), "lost")).await;
    held(lost.stop()).await.expect("the first purser stops");
    fixed.lock().expect("fixed endpoints").insert("fleet".into(), endpoints);
    Arc::get_mut(&mut stand_in.state).expect("the only holder").purser = Some(purser.clone());
    stand_in.spec.cloud_sandbox.as_mut().expect("a cloud sandbox").capture = Some("fleet".into());
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };

    let error = held(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec)).await.expect_err("not captured");
    assert!(matches!(error, EnvironmentProvisionError::Unanswered(_)), "{error:?}");
    assert!(purser.clients("fleet").await.is_empty());
    let (_running, endpoints) = held(start_purser(stand_in.root(), "back")).await;
    fixed.lock().expect("fixed endpoints").insert("fleet".into(), endpoints);
    let capturing = async {
        wire.slow.notified().await;
        let made = stand_in.provider.list_backings().await.expect("inventory");
        let clients = purser.clients("fleet").await;
        // The call holds the paused clock (`busy`), so the test moves it.
        tokio::time::advance(Duration::from_secs(1)).await;
        (made, clients)
    };
    let (captured, (made, clients)) =
        held(async { tokio::join!(runtime.provision_environment(stand_in.env_id.as_str(), &stand_in.spec), capturing) }).await;

    let refused = captured.expect_err("the stand-in captures nothing").to_string();
    assert!(refused.contains("transparent_proxy egress route"), "{refused}");
    assert_eq!(made.iter().map(|backing| backing.backing_id.as_str()).collect::<Vec<_>>(), ["environment-1"], "the vessel first made");
    let client = clients.get(&format!("controller/{}", stand_in.env_id)).expect("the vessel's client");
    assert_eq!(client.private, ["cache.lab:9092"]);
}

// #5666: a pull that fails is one failure, not asked again; answers that never come end too, after
// the kind's limit. Both say why.
#[tokio::test(start_paused = true)]
async fn a_failed_pull_fails_once_and_lost_answers_end() {
    let limit =
        <flotilla_provisioning::stored::environment::EnvironmentKind as flotilla_state_machines::machines::lifecycle::LifecycleKind>::policy()
            .max_failures as usize;
    for (fates, asked, why) in
        [(vec![("prepare", Fate::Refused)], 1, "manifest unknown"), (vec![("prepare", Fate::Lost); 10], limit, "drydock gave no answer: ")]
    {
        let (stand_in, wire) = stand_in_over(fates).await;
        let environments = engine_environments(&stand_in.state.daemon);
        let reading = || environments.environments.get(stand_in.env_id.as_str(), None).expect("read").map(|record| record.reading);
        let (running, _backings) = controlling_environments(&stand_in);
        settled("the environment failed", || async { matches!(reading(), Some(LifecycleReading::Exhausted { .. })) }).await;
        // Past every backoff, nothing more is asked.
        tokio::time::sleep(Duration::from_secs(10)).await;
        let Some(LifecycleReading::Exhausted { cause, .. }) = reading() else { panic!("{:?}", reading()) };
        assert!(cause.contains(why), "{cause}");
        assert_eq!((wire.asked("prepare"), wire.asked("provision")), (asked, 0));
        running.abort();
    }
}

// #3981: a vessel layer that fails discards a vessel this provision created,
// with its crew socket, and retains a vessel it adopted, with its socket, for
// the retry.
#[tokio::test(start_paused = true)]
async fn a_failed_vessel_layer_discards_only_a_vessel_it_created() {
    let stand_in = stand_in(None, true).await;
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    let name = stand_in.env_id.as_str();
    let provider = held(stand_in.state.provider_for_environment(name)).await.expect("provider");
    let socket = stand_in.root().join("sockets").join(directory_name(&stand_in.env_id));

    stand_in.refuse_tools.store(true, Ordering::SeqCst);
    let created = held(runtime.provision_environment(name, &stand_in.spec)).await.expect_err("tools refused");
    assert!(matches!(created, EnvironmentProvisionError::Failed(_)), "{created:?}");
    assert!(held(provider.list()).await.expect("vessels").is_empty(), "the vessel it created is destroyed");
    assert!(!socket.exists(), "with its crew socket");

    stand_in.refuse_tools.store(false, Ordering::SeqCst);
    held(runtime.provision_environment(name, &stand_in.spec)).await.expect("provision");
    stand_in.refuse_tools.store(true, Ordering::SeqCst);
    let adopted = held(runtime.provision_environment(name, &stand_in.spec)).await.expect_err("tools refused");
    assert!(matches!(adopted, EnvironmentProvisionError::RetryAdoption(_)), "{adopted:?}");
    assert_eq!(held(provider.list()).await.expect("vessels").len(), 1, "the vessel it adopted is retained");
    assert!(socket.exists(), "with its crew socket");

    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// A flotillad that starts beside a running vessel takes it back as it is, though its image was
// composed and what is stored names only the build. Whether it has the last
// one's tools or a newer generation, the vessel keeps its settings and its crew reaches the new
// flotillad on the socket it knows; only the tools that differ are sent, a newer generation
// beside the last one and selected in its place. An adoption that fails says why, and keeps the
// vessel for the next.
#[tokio::test(start_paused = true)]
async fn a_restarted_flotillad_takes_back_its_vessel_and_sends_only_what_differs() {
    use std::os::unix::fs::MetadataExt;
    let mut stand_in = stand_in(Some("/opt/image/bin:/usr/bin:/bin"), true).await;
    let env_id = EnvironmentId::new(format!("{}-composed", stand_in.env_id));
    stand_in.env_id = env_id.clone();
    stand_in.guest.env_id = env_id.clone();
    let mut stored = stand_in.spec.clone();
    let composed = stored.cloud_sandbox.as_mut().expect("a cloud sandbox");
    composed.image = String::new();
    composed.image_build_ref = Some(demand_image_build(&stand_in).await);
    engine_environments(&stand_in.state.daemon).request(env_id.as_str(), &stored, Some(stand_in.vessel.as_str()));
    let runtime = DockerControllerRuntime { state: Arc::clone(&stand_in.state) };
    let provisioned = held(runtime.provision_environment(env_id.as_str(), &stand_in.spec)).await.expect("provision");
    drop(runtime);
    let flotilla_provisioning::reconcilers::EnvironmentProvisioning::Cloud(cloud) = provisioned else { panic!("a cloud sandbox") };
    let launched = flotilla_resources::environment_records::LaunchFacts {
        image_ref: Some(cloud.image_ref.clone()),
        provider_descriptor: Some(*cloud.provider_descriptor.clone()),
        ..Default::default()
    };
    engine_environments(&stand_in.state.daemon).ready(env_id.as_str(), &cloud.backing_id, launched);
    let agent = stand_in.handle().await.expect("provisioned handle").agent();
    held(agent.extend_environment(BTreeMap::from([("SET_ABOARD".into(), "kept".into())]))).await.expect("a setting");
    let layer = stand_in.root().join("vessel/opt/flotilla");
    let (cli, tools) = (layer.join("bin/flotilla"), layer.join("tools"));
    let inode = |path: &Path| fs::symlink_metadata(path).expect("a tool").ino();
    let settings = |agent: Arc<dyn flotilla_environment::environment::VesselAgent>| async move {
        let script = format!("printf '%s\n' \"$PATH\" \"$LANG\" \"$SET_ABOARD\" \"${DAEMON_SOCKET_ENV}\" \"$CLEAT_RUNTIME_DIR\"");
        held(agent.commands().run("sh", &["-c", &script], Path::new("/"), &ChannelLabel::Default)).await.expect("vessel command")
    };
    let (first, second) = ("1".repeat(64), "2".repeat(64));
    let set = settings(agent).await;
    let sent = [inode(&cli), inode(&tools.join(&first).join("cleat"))];

    for generation in [&first, &second] {
        generation.clone_into(&mut stand_in.generation.lock().expect("generation"));
        stand_in.restart();
        stand_in.refuse_tools.store(true, Ordering::SeqCst);
        let refused = held(reconcile_provisioned_environments(&stand_in.state, NAMESPACE)).await.expect_err("tools refused");
        assert!(refused.contains("the generation's tools are refused"), "{refused}");
        assert!(stand_in.handle().await.is_none(), "not taken back yet");
        stand_in.refuse_tools.store(false, Ordering::SeqCst);
        held(reconcile_provisioned_environments(&stand_in.state, NAMESPACE)).await.expect("the vessel is taken back");

        let handle = stand_in.handle().await.expect("the vessel's handle");
        assert_eq!(handle.backing_id(), cloud.backing_id, "the vessel it had");
        assert!(stand_in.state.daemon.environment_registry_for_environment(&env_id).is_some(), "registered");
        assert_eq!(settings(handle.agent()).await, set, "the vessel's settings");
        let guest = PathBuf::from(set.lines().nth(3).expect("the crew socket"));
        let connected = held(async {
            let _guest = tokio::net::UnixStream::connect(&guest).await.expect("guest crew socket");
            stand_in.crew_connections.recv().await.map(|(environment, reach, _)| (environment, reach))
        });
        assert_eq!(connected.await, Some((env_id.clone(), SocketReach::Forwarded)), "its crew reaches the new flotillad");
        assert_eq!(fs::read_link(tools.join("current")).expect("current"), Path::new(generation), "its tools are selected");
        assert_eq!(fs::read_to_string(tools.join("current/cleat")).expect("cleat"), *generation);
        assert_eq!(inode(&tools.join(&first).join("cleat")), sent[1], "a version the vessel had is not sent again");
        assert_eq!(inode(&cli) == sent[0], *generation == first, "only a new version sends the tool's files");
    }

    held(stand_in.handle().await.expect("its handle").destroy()).await.expect("destroy");
}

/// Demands an image build at this home, as admitting a crew on a composed image does, and names it.
async fn demand_image_build(stand_in: &StandIn) -> String {
    use flotilla_resources::{ImageBuildReservation, ImageBuildSpec, ImageDelivery, ImageLayerSource, ImageLayerSpec, ImageLayerTier};
    let host = stand_in.state.daemon.local_host_id().expect("this host").to_string();
    let hosts = stand_in.surface.keyed::<flotilla_resources::Host>();
    hosts.create(NAMESPACE, &empty_meta(&host), Default::default()).await.expect("the builder host");
    let base = ImageLayerSpec::builder()
        .name("base-ubuntu-24.04".into())
        .version("1.0.0".into())
        .tier(ImageLayerTier::Base)
        .source(ImageLayerSource::Installation)
        .from(format!("ubuntu@sha256:{}", "a".repeat(64)))
        .fragment("FROM ${BASE}\n".into())
        .probe("true".into())
        .build();
    let spec = ImageBuildSpec::builder()
        .identity(flotilla_resources::image_identity(std::slice::from_ref(&base)))
        .architecture("amd64".into())
        .layers(vec![base])
        .host_ref(host.clone())
        .delivery(ImageDelivery::Local)
        .reservation(ImageBuildReservation { cpu: 1, disk_bytes: 1 })
        .build();
    let planned = flotilla_admission::image_build::PlannedImageBuild { name: spec.resource_name(), spec };
    let demanded = flotilla_admission::image_build::demand_planned_builds(stand_in.state.daemon.lifecycle_reads(), &[planned]).await;
    demanded.expect("the image build is demanded").remove(0)
}

// #4401: a provisioned vessel's Cleat daemon is published from the inward exposure drydock keeps
// for it on this machine, and the Binding computed from its identity reaches the daemon inside
// the vessel, before and after an update of Cleat there.
#[tokio::test(start_paused = true)]
async fn a_provisioned_vessels_cleat_daemon_is_published_through_its_exposure() {
    use super::cleat_publications::{cleat_daemon, default_socket, greets, launch, publication, TestTender};
    use crate::runtime::{
        cleat_publications::{carried, CleatPublisher},
        health::RuntimeHealth,
    };

    let stand_in = stand_in(None, true).await;
    held(DockerControllerRuntime { state: Arc::clone(&stand_in.state) }.provision_environment(stand_in.env_id.as_str(), &stand_in.spec))
        .await
        .expect("provision");
    // The stand-in vessel is this host, so the daemon's guest socket is a path here.
    let guest_root = stand_in.root().join("cleat");
    let _daemon = cleat_daemon(&guest_root.join("default@1").join("socket"), b"cleat in the vessel");
    let _next = cleat_daemon(&guest_root.join("default@2").join("socket"), b"cleat after its update");
    let guest = default_socket(&guest_root, "default@1");
    let mut tender = TestTender::start(&stand_in.root().join("t")).await;
    let own = tender.scope().await.owner().expect("an instance").0;
    super::front_door_publication::designate(&stand_in.state.daemon, vec![own]).await;
    let members = crate::fleet_members::FleetMembers::new(Arc::clone(&stand_in.state.daemon));
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), "kiwi", members, RuntimeHealth::default());

    held(publisher.pass(&carried([launch(1, stand_in.env_id.as_str(), &guest_root, "default@1")], "kiwi"), None, &stand_in.state)).await;
    let (_, entry) = tender.listed(&publication()).await;
    let endpoint = entry.expect("published").endpoint.expect("its own socket");
    assert_ne!(endpoint, guest, "published from drydock's exposure, not the guest path");
    assert_eq!(endpoint.file_name().and_then(|name| name.to_str()), Some("cleat-default.sock"), "the exposure named for the daemon");
    let binding = tender_types::paths::binding_path(&tender.paths.runtime, &publication());
    held(greets(&tender.paths.runtime, &binding, b"cleat in the vessel")).await;
    // A Cleat update in the vessel moves its sessions to the next generation (#4811): the same
    // exposure reaches it, with nothing published again.
    default_socket(&guest_root, "default@2");
    held(greets(&tender.paths.runtime, &binding, b"cleat after its update")).await;

    tender.stop().await;
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

/// Asks the server at `socket`: the status and body of its answer.
async fn ask(socket: &Path, method: reqwest::Method, path: &str, body: Option<serde_json::Value>) -> (u16, String) {
    let client = flotilla_provider_runtime::ReqwestHttpClient::local(socket).expect("a client");
    let mut request = reqwest::Request::new(method, format!("http://fearnought{path}").parse().expect("url"));
    if let Some(body) = body {
        request.headers_mut().insert(reqwest::header::CONTENT_TYPE, reqwest::header::HeaderValue::from_static("application/json"));
        *request.body_mut() = Some(body.to_string().into());
    }
    let answer = held(flotilla_provider_runtime::HttpClient::execute(&client, request, &ChannelLabel::Default)).await.expect("an answer");
    (answer.status().as_u16(), String::from_utf8_lossy(answer.body()).into_owned())
}

// Behaviour (#5547): a crew aboard a provisioned vessel runs on the vessel's own Fearnought
// server, whose two sockets drydock carries here apart. The published one reads and joins its
// conversation and knows no route that controls feeders; the control one is its owner's alone, in
// the vessel and here, is in no publication, and is what the daemon starts, messages, replaces and
// ends the feeder by. A server an older build started, with one socket, is never a silent failure:
// a message and a stop each say which crew it is and that an older build started it. Nor is a
// `fearnought` in the vessel older than this flotilla: no server is started with it, and the launch
// is refused for good, saying where it is and what to do, before anything there is touched.
#[tokio::test(start_paused = true)]
async fn a_provisioned_vessels_feeders_are_controlled_on_a_socket_that_is_not_published() {
    use super::cleat_publications::TestTender;
    use crate::runtime::{
        cleat_publications::{carried_servers, CleatPublisher},
        fearnought::{channel, run_turn, FearnoughtServers},
        health::RuntimeHealth,
        primitives::Channel,
        terminal::TerminalDeliveryOutcome,
    };
    use flotilla_daemon_testkit::fearnought::{binaries, control_socket, older_fearnought, stop_server, OneSocket};
    use flotilla_provisioning::engine::{
        feeder_actuator::{FeederLiveness, FeederProvider as _},
        terminal_actuator::AfterFailure,
    };
    use flotilla_resources::{feeder_records::FeederRecord, TerminalBrief};
    use reqwest::Method;
    use std::os::unix::fs::PermissionsExt as _;

    /// Ends the vessel's server however the test ends.
    struct Stopped(PathBuf);
    impl Drop for Stopped {
        fn drop(&mut self) {
            stop_server(&self.0);
            flotilla_test_support::remove_dir(&self.0);
        }
    }

    // The vessel's image has the server and its feeder on its PATH.
    let programs = TempDir::short("fn-").expect("a directory");
    for (name, built) in binaries() {
        std::os::unix::fs::symlink(built, programs.path().join(name)).expect("a program");
    }
    let path = format!("{}:{}", programs.path().display(), std::env::var("PATH").expect("PATH"));
    let stand_in = stand_in(Some(&path), true).await;
    let state = &stand_in.state;
    held(DockerControllerRuntime { state: Arc::clone(state) }.provision_environment(stand_in.env_id.as_str(), &stand_in.spec))
        .await
        .expect("provision");
    let base = held(stand_in.handle().await.expect("its handle").agent().writable_base()).await.expect("its base");
    let guest = base.join("fearnought").join(&format!("{:x}", sha2::Sha256::digest(stand_in.vessel.as_bytes()))[..16]);
    let _stopped = Stopped(guest.clone());

    let sessions = Arc::clone(state.daemon.message_primitives().sessions());
    let launch = |number: u8| {
        let name = format!("feeder-{}-coder#{number}", stand_in.vessel);
        let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
        sessions.ensure_crew(&name, state.daemon.lifecycle_reads().as_ref(), Some(&stand_in.vessel), "coder", now).expect("its session");
        FeederRecord {
            home: "kiwi".into(),
            environment: stand_in.env_id.as_str().into(),
            environment_home: "kiwi".into(),
            vessel: stand_in.vessel.clone(),
            cwd: stand_in.root().join("skill-source").display().to_string(),
            agent_session: Some(name.clone()),
            harness: "dummy".into(),
            model: None,
            shape: "feeder".into(),
            brief: TerminalBrief { path: "AGENTS.md".into(), content: "the brief".into(), artifact_digest: None, copies: Vec::new() },
            requested_at: flotilla_resources::clock::now(),
            since: flotilla_resources::clock::now(),
            reading: flotilla_protocol::LifecycleReading::InProgress,
            waiting: None,
            agent: None,
            name,
        }
    };
    let servers = FearnoughtServers::new(Arc::clone(state), Arc::new(flotilla_provider_runtime::ProcessCommandRunner));
    let start = async |number| {
        let mut record = launch(number);
        let started = held(servers.launch(&record)).await.expect("the feeder starts");
        record.reading = flotilla_protocol::LifecycleReading::Ready { identity: started.feeder.clone() };
        (record, started.feeder)
    };
    let tell = async |record: &FeederRecord, text: &str| {
        let Channel::Fearnought { socket, thread, mode } = held(channel(state, record)).await? else { panic!("a feeder's channel") };
        let told = held(run_turn((&state.feeder_runs, Arc::default()), &socket, &thread, text, text, mode, None)).await;
        assert!(matches!(told, TerminalDeliveryOutcome::Confirmed), "{told:?}");
        let page = format!("/threads/{thread}/events?before={}&limit=500", u64::MAX);
        settled("its agent answers", || async { ask(&socket, Method::GET, &page, None).await.1.contains(&format!("echo: {text}")) }).await;
        Ok::<_, String>(thread)
    };

    let (first, feeder) = start(1).await;
    let thread = tell(&first, "a second message").await.expect("it is messaged");

    let mut tender = TestTender::start(&stand_in.root().join("t")).await;
    let own = tender.scope().await.owner().expect("an instance").0;
    super::front_door_publication::designate(&state.daemon, vec![own]).await;
    let members = crate::fleet_members::FleetMembers::new(Arc::clone(&state.daemon));
    let publisher = CleatPublisher::new(Ok(tender.paths.runtime.clone()), "kiwi", members, RuntimeHealth::default());
    held(publisher.pass(&carried_servers([first.clone()]), None, state)).await;
    let listed = tender.publications().await;
    let [server] = &listed[..] else { panic!("one publication: {listed:?}") };
    let id = tender_types::PublicationId::new(format!("vessel/{}", stand_in.vessel), "agent-view/fearnought");
    assert_eq!((&server.publication.id, server.publication.label.0.as_str()), (&id, "agent-view"));
    let published = server.endpoint.clone().expect("its own socket");
    assert_eq!(published.file_name().and_then(|name| name.to_str()), Some("fearnought.sock"), "the exposure named fearnought");
    let control = control_socket(&published);
    for socket in [&control, &guest.join("c")] {
        let mode = fs::metadata(socket).expect("a control socket").permissions().mode();
        assert_eq!(mode & 0o077, 0, "{} is its owner's alone", socket.display());
    }
    let added = json!({ "argv": ["true"] });
    for (method, path, body) in [
        (Method::GET, "/feeders".to_owned(), None),
        (Method::POST, "/feeders".to_owned(), Some(added)),
        (Method::DELETE, format!("/feeders/{feeder}"), None),
    ] {
        assert_eq!(ask(&published, method.clone(), &path, body).await.0, 404, "{method} {path}");
    }
    let joined = json!({ "messages": [{ "id": "joined", "role": "user", "content": "from a View" }] });
    assert_eq!(ask(&published, Method::POST, &format!("/threads/{thread}/run"), Some(joined)).await.0, 202);
    let page = format!("/threads/{thread}/events?before={}&limit=500", u64::MAX);
    settled("the View reads its answer", || async { ask(&published, Method::GET, &page, None).await.1.contains("echo: from a View") })
        .await;

    // Its feeder is replaced: stopped, it is seen to have exited, and the next launch takes its place.
    assert_eq!(ask(&control, Method::DELETE, &format!("/feeders/{feeder}"), None).await.0, 200);
    let seen = held(servers.liveness(&first, &feeder)).await;
    assert!(matches!(seen, FeederLiveness::Exited(_)), "{seen:?}");
    let (second, feeder) = start(2).await;
    tell(&second, "a third message").await.expect("the next feeder is messaged");

    // An older build's server, as this build finds it.
    let older = OneSocket::of(&guest.join("s"), &guest.join("c"));
    let named = [format!("vessel {} was started by an older build of flotilla", stand_in.vessel), "its crew coder ".to_owned()];
    let unsaid = tell(&second, "a fourth message").await.expect_err("it cannot be messaged");
    let unstopped = held(servers.stop(&second, &feeder)).await.expect_err("it cannot be stopped");
    let seen = held(servers.liveness(&second, &feeder)).await;
    let FeederLiveness::Unavailable(unseen) = &seen else { panic!("it is not lost: {seen:?}") };
    for said in [&unsaid, &unstopped, unseen] {
        assert!(named.iter().all(|part| said.contains(part)), "{said}");
    }
    drop(older);
    for socket in ["s", "c"] {
        fs::rename(guest.join(format!("{socket}-aside")), guest.join(socket)).expect("this build's server again");
    }

    held(servers.stop(&second, &feeder)).await.expect("it is stopped");
    assert!(!guest.exists(), "its server went with its last feeder");

    // The vessel turns out to have an older `fearnought`, and holds what an older server left: its
    // files, and a harness that outlived it.
    fs::remove_file(programs.path().join("fearnought")).expect("remove the built server");
    let older = older_fearnought(programs.path());
    fs::create_dir_all(&guest).expect("the server's directory");
    ["s", "c", "log"].iter().for_each(|left| fs::write(guest.join(left), left).expect("what it left"));
    let mut harness = std::process::Command::new("sleep");
    let mut harness = harness.arg("600").env("FLOTILLA_FEARNOUGHT_SERVER", &guest).spawn().expect("a harness it left");
    let refused = held(servers.launch(&launch(3))).await;
    let running = harness.try_wait().expect("the harness is asked").is_none();
    harness.kill().and_then(|()| harness.wait()).expect("end the harness");
    let refused = refused.expect_err("no server can be started");
    assert_eq!(refused.next, AfterFailure::GiveUp, "{refused:?}");
    for part in [&stand_in.vessel, &older.display().to_string(), "older than this flotilla", "new vessel"] {
        assert!(refused.message.contains(part), "{refused:?}");
    }
    assert!(running && !programs.path().join("ran").exists(), "nothing was ended or started");
    assert!(["s", "c", "log"].iter().all(|left| guest.join(left).exists()), "nothing was removed");
    tender.stop().await;
    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

/// A vessel whose image has Fearnought and preludes, its feeders' display a process one of them
/// starts where it does not run, as the `display-x11` layer's does.
#[cfg(target_os = "linux")]
struct Preluded {
    servers: FearnoughtServers,
    /// The vessel's server's directory.
    dir: PathBuf,
    stand_in: StandIn,
    image: TempDir,
}

#[cfg(target_os = "linux")]
impl Preluded {
    async fn start() -> Self {
        use flotilla_daemon_testkit::fearnought::{binaries, feeder_running};

        let image = TempDir::short("fp-").expect("a directory");
        let root = image.path().display().to_string();
        let (_, server) = binaries().iter().find(|(name, _)| name == "fearnought").expect("the server is built");
        std::os::unix::fs::symlink(server, image.path().join("fearnought")).expect("the server");
        feeder_running(image.path(), &format!("sh -c 'echo \"$FLOTILLA_TEST_DISPLAY\"' >>'{root}/seen'"));
        fs::create_dir(image.path().join("prelude.d")).expect("the preludes' directory");
        let display = format!(
            r#"state=$(sed -n 's/^State:[[:space:]]*//p' "/proc/$(cat '{root}/display')/status") 2>/dev/null || :
case "$state" in '' | [ZX]*)
    sleep 600 &
    echo $! >'{root}/display' ;;
esac
FLOTILLA_TEST_DISPLAY=$(cat '{root}/display')
export FLOTILLA_TEST_DISPLAY
"#
        );
        fs::write(image.path().join("prelude.d/50-display.sh"), display).expect("a prelude");

        let path = format!("{root}:{}", std::env::var("PATH").expect("PATH"));
        let mut stand_in = stand_in(Some(&path), true).await;
        let preludes = image.path().join("prelude.d").display().to_string();
        stand_in.spec.cloud_sandbox.as_mut().expect("a sandbox").env.insert("FLOTILLA_PRELUDE_DIR".into(), preludes);
        let state = Arc::clone(&stand_in.state);
        held(DockerControllerRuntime { state: Arc::clone(&state) }.provision_environment(stand_in.env_id.as_str(), &stand_in.spec))
            .await
            .expect("provision");
        let base = held(stand_in.handle().await.expect("its handle").agent().writable_base()).await.expect("its base");
        let dir = base.join("fearnought").join(&format!("{:x}", sha2::Sha256::digest(stand_in.vessel.as_bytes()))[..16]);
        let servers = FearnoughtServers::new(state, Arc::new(flotilla_provider_runtime::ProcessCommandRunner));
        Self { servers, dir, stand_in, image }
    }

    /// Launches the crew's feeder the `number`th time: its record, as the server runs it, or why not.
    async fn launch(&self, number: u8) -> Result<flotilla_resources::feeder_records::FeederRecord, String> {
        use flotilla_provisioning::engine::feeder_actuator::FeederProvider as _;

        let mut record = super::environments::feeder_record(self.stand_in.env_id.as_str(), "dummy", "feeder");
        record.name = format!("feeder-{}-coder#{number}", self.stand_in.vessel);
        record.vessel = self.stand_in.vessel.clone();
        record.cwd = self.stand_in.root().join("skill-source").display().to_string();
        let started = held(self.servers.launch(&record)).await.map_err(|refused| refused.message)?;
        record.reading = flotilla_protocol::LifecycleReading::Ready { identity: started.feeder };
        Ok(record)
    }

    /// Stops the vessel's last feeder, and its server with it.
    async fn stop(&self, record: &flotilla_resources::feeder_records::FeederRecord) {
        use flotilla_provisioning::engine::feeder_actuator::FeederProvider as _;

        held(self.servers.stop(record, record.feeder_id().expect("it runs"))).await.expect("it is stopped");
        assert!(!self.dir.exists(), "its server went with its last feeder");
    }

    /// Kills the vessel's server outright, and returns once it is gone.
    fn lose_server(&self) {
        let lock = fs::File::open(self.dir.join("s.lock")).expect("the lock it holds while it serves");
        kill(&fs::read_to_string(self.dir.join("pid")).expect("its process id"));
        lock.lock().expect("it is gone");
    }

    /// The display a prelude last started.
    fn display(&self) -> String {
        fs::read_to_string(self.image.path().join("display")).unwrap_or_default().trim().to_owned()
    }

    /// The display each feeder's command found in its environment, in the order they started.
    fn seen(&self) -> Vec<String> {
        fs::read_to_string(self.image.path().join("seen")).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

#[cfg(target_os = "linux")]
impl Drop for Preluded {
    fn drop(&mut self) {
        flotilla_daemon_testkit::fearnought::stop_server(&self.dir);
        flotilla_test_support::remove_dir(&self.dir);
        if runs(&self.display()) {
            kill(&self.display());
        }
    }
}

/// Kills process `pid` outright.
#[cfg(target_os = "linux")]
fn kill(pid: &str) {
    assert!(std::process::Command::new("kill").args(["-KILL", pid.trim()]).status().expect("kill").success(), "process {pid:?} ran");
}

/// Whether process `pid` runs: one that has exited, though nothing has collected it, does not.
#[cfg(target_os = "linux")]
fn runs(pid: &str) -> bool {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    status.lines().find_map(|line| line.strip_prefix("State:")).is_some_and(|state| !state.trim().starts_with(['Z', 'X']))
}

// Behaviour (#6222): a vessel's server starts after the image's preludes, as its terminal crews'
// agents do, and a feeder's commands have what they export. What one leaves running outlives the
// start and a lost server, whose successor's preludes find it, or start another where it is gone
// too. It ends as the server is stopped, unless a terminal crew aboard, which found it there, goes on.
#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn a_vessels_server_has_its_images_preludes_and_what_they_leave_running() {
    use flotilla_daemon_testkit::engine::runtime_terminals;
    use flotilla_provisioning_testkit::TerminalsFixture;

    let vessel = Preluded::start().await;
    vessel.launch(1).await.expect("the feeder starts");
    let first = vessel.display();
    assert!(runs(&first), "the display outlives the start");
    assert_eq!(vessel.seen(), [first.as_str()], "the feeder's command has it");

    vessel.lose_server();
    assert!(runs(&first), "it outlives a lost server");
    vessel.launch(2).await.expect("the feeder starts again");
    assert_eq!((vessel.display(), vessel.seen().len()), (first.clone(), 2), "the next server's preludes find it");

    vessel.lose_server();
    kill(&first);
    let third = vessel.launch(3).await.expect("the feeder starts again");
    let second = vessel.display();
    assert!(second != first && runs(&second), "a display that is gone is started again");
    assert_eq!(vessel.seen(), [first.clone(), first, second.clone()]);

    let terminals = runtime_terminals(&vessel.stand_in.state.daemon);
    let reviewer = terminals.request(&TerminalsFixture::agent(&vessel.stand_in.vessel, "reviewer", vessel.stand_in.env_id.as_str()));
    vessel.stop(&third).await;
    assert!(runs(&second), "a terminal crew aboard keeps it");

    let fourth = vessel.launch(4).await.expect("the feeder starts again");
    assert_eq!(vessel.display(), second);
    terminals.release(&reviewer);
    vessel.stop(&fourth).await;
    assert!(!runs(&second), "it ends with the server");
    held(vessel.stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// Behaviour (#6222): a prelude that fails refuses the launch with its own words, and so does a
// directory of preludes that cannot be read, as they do a terminal crew's. No server is left, nor
// anything an earlier prelude started, and the launch after the image is mended starts.
#[cfg(target_os = "linux")]
#[tokio::test(start_paused = true)]
async fn a_failing_prelude_refuses_a_feeder_in_its_own_words() {
    use std::os::unix::fs::PermissionsExt as _;

    let vessel = Preluded::start().await;
    let preludes = vessel.image.path().join("prelude.d");
    let failing = preludes.join("60-database.sh");
    fs::write(&failing, "echo 'the database has no room' >&2\nfalse\n").expect("a prelude");
    let refused = vessel.launch(1).await.expect_err("it is refused");
    for said in ["the database has no room", &format!("Flotilla prelude failed: {} (exit 1)", failing.display())] {
        assert!(refused.contains(said), "{refused}");
    }
    let display = vessel.display();
    assert!(!display.is_empty() && !runs(&display), "the display started before it is ended");
    assert!(!vessel.dir.exists() && vessel.seen().is_empty(), "no server or feeder started");
    fs::remove_file(&failing).expect("mend the image");

    // Root reads any directory.
    if !this_user().starts_with("0:") {
        fs::set_permissions(&preludes, fs::Permissions::from_mode(0o000)).expect("chmod");
        let refused = vessel.launch(2).await.expect_err("it is refused");
        fs::set_permissions(&preludes, fs::Permissions::from_mode(0o755)).expect("chmod");
        assert!(refused.contains("Flotilla prelude directory is not readable or searchable"), "{refused}");
    }

    let started = vessel.launch(3).await.expect("the feeder starts");
    assert_eq!(vessel.seen(), [vessel.display()]);
    vessel.stop(&started).await;
    held(vessel.stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// A feeder crew's transcript is followed in its vessel through the vessel's agent and shipped to
// the store as it grows, never read from this host's disk: a turn's end ships its finished lines
// and holds a torn one back, and the feeder stopping ships the rest and closes the generation.
#[tokio::test(start_paused = true)]
async fn a_feeders_transcript_is_followed_in_its_vessel_and_shipped() {
    use crate::runtime::session_logs::{CrewLaunch, Shippers};
    use flotilla_session_log_shipper::{read, Settings};

    let stand_in = stand_in(None, true).await;
    let SeatedFeeder { session, feeder, rollout, key } = seated_feeder(&stand_in).await;
    let append = |bytes: &[u8]| append_to(&rollout, bytes);
    append(b"{\"type\":\"session_meta\"}\n{\"type\":\"tu");

    // The flushes run on the clock: the agent finds appends on a timer of its own.
    let store = Arc::new(object_store::memory::InMemory::new());
    let outage = Arc::new(Outage::default());
    let stores: Vec<(String, Arc<dyn object_store::ObjectStore>)> =
        vec![("memory".into(), store.clone()), ("outage".into(), outage.clone())];
    let settings = Settings { flush_interval: Duration::from_secs(24 * 60 * 60), ..Settings::default() };
    let mut logs = Shippers::new(Arc::clone(&stand_in.state), stores, settings);
    held(logs.follow(vec![CrewLaunch::of(&feeder.clone().into()).expect("a crew's feeder")], Vec::new())).await;
    logs.turn_ended(&session).await.await.expect("shipped");
    let shipped = read(store.as_ref(), &key).await.expect("a stream");
    assert_eq!(shipped[0].bytes, b"{\"type\":\"session_meta\"}\n", "the torn line waits");

    append(b"rn\",\"n\":1}\n");
    logs.turn_ended(&session).await.await.expect("shipped");
    let file = fs::read(&rollout).unwrap();
    assert_eq!(read(store.as_ref(), &key).await.expect("a stream")[0].bytes, file);
    // The operator reads each stream the host ships, joined to its session by address; the
    // store that refused shows its error.
    let sessions = table_rows(&stand_in.state.daemon, "agent_session").await;
    let address =
        sessions.iter().find(|row| row["resource.name"] == json!(session)).map(|row| row["address"].clone()).expect("its session's row");
    let rows = table_rows(&stand_in.state.daemon, "session_logs").await;
    let row = |store: &str| rows.iter().find(|row| row["store"] == store).unwrap_or_else(|| panic!("a {store} row: {rows:?}")).clone();
    let shipping = row("memory");
    assert_eq!(
        (&shipping["address"], &shipping["harness"], &shipping["thread"], &shipping["generation"], &shipping["seq"]),
        (&address, &json!("codex"), &json!(THREAD), &json!(0), &json!(1))
    );
    assert_eq!((&shipping["bytes"], &shipping["closed"]), (&json!(file.len()), &json!(false)));
    assert!(shipping["flushed_at"].is_string() && shipping.get("error").is_none_or(serde_json::Value::is_null), "{shipping:?}");
    let refused = row("outage");
    assert_eq!(refused["address"], address);
    assert!(refused["error"].as_str().is_some_and(|error| error.contains("refused")), "{refused:?}");
    // The store answers again: the next turn's end opens the stream there and ships the rollout,
    // with no feeder change between.
    outage.over.store(true, Ordering::SeqCst);
    logs.turn_ended(&session).await.await.expect("shipped");
    assert_eq!(read(&outage.store, &key).await.expect("a stream")[0].bytes, file);
    let recovered = table_rows(&stand_in.state.daemon, "session_logs").await;
    assert!(
        recovered.iter().any(|row| row["store"] == "outage" && row.get("error").is_none_or(serde_json::Value::is_null)),
        "{recovered:?}"
    );

    append(b"{\"type\":\"turn\",\"n\":2}\n");
    held(logs.follow(Vec::new(), Vec::new())).await;
    settled("the stopped feeder's generation closed", || async {
        read(store.as_ref(), &key).await.is_ok_and(|shipped| shipped.len() == 1 && shipped[0].closed)
    })
    .await;
    let shipped = read(store.as_ref(), &key).await.expect("a stream");
    assert_eq!((shipped[0].launch.as_str(), shipped[0].bytes.clone()), (session.as_str(), fs::read(&rollout).unwrap()));
    settled("the streams no longer listed", || async { table_rows(&stand_in.state.daemon, "session_logs").await.is_empty() }).await;

    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

// A vessel's teardown ships its feeder's last lines and closes the generation before the vessel
// and its agent go, though the feeder was never seen to stop; the stream is no longer listed.
#[tokio::test(start_paused = true)]
async fn a_vessels_teardown_closes_its_feeders_session_log_first() {
    use crate::runtime::session_logs::{CrewLaunch, Shippers};
    use flotilla_session_log_shipper::{read, Settings};

    let stand_in = stand_in(None, true).await;
    let SeatedFeeder { session, feeder, rollout, key } = seated_feeder(&stand_in).await;
    append_to(&rollout, b"{\"type\":\"session_meta\"}\n");
    let store = Arc::new(object_store::memory::InMemory::new());
    let settings = Settings { flush_interval: Duration::from_secs(24 * 60 * 60), ..Settings::default() };
    let mut logs = Shippers::new(Arc::clone(&stand_in.state), vec![("memory".into(), store.clone())], settings);
    held(logs.follow(vec![CrewLaunch::of(&feeder.clone().into()).expect("a crew's feeder")], Vec::new())).await;
    logs.turn_ended(&session).await.await.expect("shipped");
    append_to(&rollout, b"{\"type\":\"turn\",\"n\":1}\n");
    // Whether the shipper ships the line in the meantime is not this test's to pin: either way,
    // once the teardown returns the stream must hold the whole file, and be closed.

    let backing = stand_in.handle().await.expect("provisioned handle").backing_id().to_owned();
    held(DockerControllerRuntime { state: Arc::clone(&stand_in.state) }.destroy(stand_in.env_id.as_str(), &backing))
        .await
        .expect("teardown");
    assert!(stand_in.handle().await.is_none(), "the vessel is gone");
    let shipped = read(store.as_ref(), &key).await.expect("a stream");
    assert_eq!(shipped.len(), 1);
    assert!(shipped[0].closed);
    assert_eq!(shipped[0].bytes, fs::read(&rollout).unwrap());
    settled("the stream no longer listed", || async { table_rows(&stand_in.state.daemon, "session_logs").await.is_empty() }).await;
}

// A vessel killed out from under its feeder's shipper leaves the generation open, and the stream
// is no longer listed: nothing ships it.
#[tokio::test(start_paused = true)]
async fn a_killed_vessels_session_log_stays_open() {
    use crate::runtime::session_logs::{CrewLaunch, Shippers};
    use flotilla_session_log_shipper::{read, Settings};

    let stand_in = stand_in(None, true).await;
    let SeatedFeeder { session, feeder, rollout, key } = seated_feeder(&stand_in).await;
    append_to(&rollout, b"{\"type\":\"session_meta\"}\n");
    let store = Arc::new(object_store::memory::InMemory::new());
    let settings = Settings { flush_interval: Duration::from_secs(24 * 60 * 60), ..Settings::default() };
    let mut logs = Shippers::new(Arc::clone(&stand_in.state), vec![("memory".into(), store.clone())], settings);
    held(logs.follow(vec![CrewLaunch::of(&feeder.clone().into()).expect("a crew's feeder")], Vec::new())).await;
    logs.turn_ended(&session).await.await.expect("shipped");

    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("killed");
    held(logs.follow(Vec::new(), Vec::new())).await;
    settled("the close failed", || async { table_rows(&stand_in.state.daemon, "session_logs").await.is_empty() }).await;
    let shipped = read(store.as_ref(), &key).await.expect("a stream");
    assert!(!shipped[0].closed);
}

// A terminal crew's transcript is shipped once its harness's hooks name its thread, as a feeder's
// is: nothing before. A thread its harness moves to within the session (a clear) is another
// stream, and the one before it is closed with all its lines, the one Claude Code writes there
// after naming the new thread included, once the session is next active.
#[tokio::test(start_paused = true)]
async fn a_terminal_crews_threads_are_each_followed_and_shipped() {
    use crate::runtime::session_logs::{CrewLaunch, Shippers};
    use flotilla_agent_connector::ThreadId;
    use flotilla_resources::terminal_records::{TerminalLaunchFacts, TerminalProgram, TerminalRecord};
    use flotilla_session_log_shipper::{read, Settings, StreamKey};
    use flotilla_state_machines::machines::agent_session::Activity;
    const CLEARED: &str = "5f0c2a9e-1b7d-4c3a-9e8f-0a1b2c3d4e5f";

    let stand_in = stand_in(None, true).await;
    held(DockerControllerRuntime { state: Arc::clone(&stand_in.state) }.provision_environment(stand_in.env_id.as_str(), &stand_in.spec))
        .await
        .expect("provision");
    let session = format!("terminal-{}-coder#1", stand_in.vessel);
    let sessions = Arc::clone(stand_in.state.daemon.message_primitives().sessions());
    let now = || flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    let reads = stand_in.state.daemon.lifecycle_reads();
    sessions.ensure_crew(&session, reads.as_ref(), Some(&stand_in.vessel), "coder", now()).expect("its session");
    // The stand-in vessel is this host: Claude Code writes each session's transcript here.
    let home = flotilla_resources::account_access::requester_home(
        Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE),
        &stand_in.convoy,
        "coder",
        "claude",
    );
    let terminal = TerminalRecord {
        name: session.clone(),
        home: "kiwi".into(),
        environment: stand_in.env_id.as_str().into(),
        environment_home: "kiwi".into(),
        vessel: Some(stand_in.vessel.clone()),
        role: "coder".into(),
        pool: "cleat".into(),
        cwd: "/workspace".into(),
        program: TerminalProgram::Agent { capability: "coding".into(), adapter: Some("claude-code".into()), model: None },
        requested_at: flotilla_resources::clock::now(),
        since: flotilla_resources::clock::now(),
        reading: flotilla_protocol::LifecycleReading::Ready { identity: "1".into() },
        waiting: None,
        facts: Some(TerminalLaunchFacts { agent: Some(launched_agent("claude-code", &home)), ..TerminalLaunchFacts::default() }),
        agent_session: Some(session.clone()),
    };
    let launch = CrewLaunch::of(&terminal.clone().into()).expect("a crew's terminal");
    let transcript = |thread: &str| home.join(format!("projects/-workspace/{thread}.jsonl"));
    fs::create_dir_all(home.join("projects/-workspace")).expect("the project directory");
    let key = |thread: &str| StreamKey::new("claude-code", ThreadId::new(thread).unwrap()).unwrap();
    append_to(&transcript(THREAD), b"{\"type\":\"user\"}\n");

    let store = Arc::new(object_store::memory::InMemory::new());
    let settings = Settings { flush_interval: Duration::from_secs(24 * 60 * 60), ..Settings::default() };
    let mut logs = Shippers::new(Arc::clone(&stand_in.state), vec![("memory".into(), store.clone())], settings);
    held(logs.follow(vec![launch.clone()], Vec::new())).await;
    assert!(table_rows(&stand_in.state.daemon, "session_logs").await.is_empty(), "no thread named, no stream");

    sessions.identify(&session, "claude-code", THREAD, now()).expect("its hooks name its thread");
    held(logs.follow(vec![launch.clone()], Vec::new())).await;
    logs.turn_ended(&session).await.await.expect("shipped");
    assert_eq!(read(store.as_ref(), &key(THREAD)).await.expect("a stream")[0].bytes, fs::read(transcript(THREAD)).unwrap());

    append_to(&transcript(THREAD), b"{\"type\":\"assistant\"}\n");
    append_to(&transcript(CLEARED), b"{\"type\":\"user\",\"n\":2}\n");
    sessions.identify(&session, "claude-code", CLEARED, now()).expect("a cleared session's new thread");
    held(logs.follow(vec![launch], Vec::new())).await;
    // Whatever the shipper does meanwhile, the line lands later than the new thread is named.
    tokio::time::sleep(Duration::from_secs(1)).await;
    append_to(&transcript(THREAD), b"{\"type\":\"cost-state\"}\n");
    logs.observed(&session, Activity::Working).await;
    logs.observed(&session, Activity::Idle).await;
    settled("the first thread's stream closed", || async {
        read(store.as_ref(), &key(THREAD)).await.is_ok_and(|shipped| shipped.len() == 1 && shipped[0].closed)
    })
    .await;
    assert_eq!(read(store.as_ref(), &key(THREAD)).await.expect("a stream")[0].bytes, fs::read(transcript(THREAD)).unwrap());
    let cleared = read(store.as_ref(), &key(CLEARED)).await.expect("the new thread's stream");
    assert_eq!((cleared[0].launch.as_str(), cleared[0].bytes.clone()), (session.as_str(), fs::read(transcript(CLEARED)).unwrap()));
    let rows = table_rows(&stand_in.state.daemon, "session_logs").await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((&rows[0]["harness"], &rows[0]["thread"]), (&json!("claude-code"), &json!(CLEARED)));

    held(stand_in.handle().await.expect("provisioned handle").destroy()).await.expect("destroy");
}

/// The harness `adapter` as a launch records it, run with `home`.
fn launched_agent(adapter: &str, home: &Path) -> flotilla_resources::terminal_records::AgentLaunch {
    flotilla_resources::terminal_records::AgentLaunch {
        adapter: adapter.into(),
        model: None,
        stance: "trusted-implicit".into(),
        home: Some(home.display().to_string()),
        // The version a stdlib kind's facts give it: its pin.
        version: flotilla_resources::stdlib::stdlib_harness_pins().get(adapter).cloned(),
    }
}

const THREAD: &str = "0199a7f2-5c1d-7e30-8a4b-3f2e1d0c9b8a";

/// A feeder crew aboard the stand-in vessel, and the rollout its harness writes.
struct SeatedFeeder {
    session: String,
    feeder: flotilla_resources::feeder_records::FeederRecord,
    rollout: PathBuf,
    key: flotilla_session_log_shipper::StreamKey,
}

/// Provisions the stand-in's vessel and seats a Codex feeder crew aboard it: its AgentSession
/// identified with the thread its feeder declared, as the seat and the feeder's launch record them.
async fn seated_feeder(stand_in: &StandIn) -> SeatedFeeder {
    use flotilla_resources::{feeder_records::FeederRecord, TerminalBrief};

    held(DockerControllerRuntime { state: Arc::clone(&stand_in.state) }.provision_environment(stand_in.env_id.as_str(), &stand_in.spec))
        .await
        .expect("provision");
    let session = format!("feeder-{}-coder#1", stand_in.vessel);
    let sessions = Arc::clone(stand_in.state.daemon.message_primitives().sessions());
    let now = flotilla_schema::Timestamp::from_datetime(&flotilla_resources::clock::now());
    let reads = stand_in.state.daemon.lifecycle_reads();
    sessions.ensure_crew(&session, reads.as_ref(), Some(&stand_in.vessel), "coder", now).expect("the crew's session");
    sessions.identify(&session, "codex", THREAD, now).expect("its thread");
    // The stand-in vessel is this host: the harness writes its rollout here, under its home.
    let home = flotilla_resources::account_access::requester_home(
        Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE),
        &stand_in.convoy,
        "coder",
        "codex",
    );
    let feeder = FeederRecord {
        name: session.clone(),
        home: "kiwi".into(),
        environment: stand_in.env_id.as_str().into(),
        environment_home: "kiwi".into(),
        vessel: stand_in.vessel.clone(),
        cwd: "/workspace".into(),
        agent_session: Some(session.clone()),
        harness: "codex".into(),
        model: None,
        shape: "app-server".into(),
        brief: TerminalBrief { path: "AGENTS.md".into(), content: "the brief".into(), artifact_digest: None, copies: Vec::new() },
        requested_at: flotilla_resources::clock::now(),
        since: flotilla_resources::clock::now(),
        reading: flotilla_protocol::LifecycleReading::Ready { identity: "1".into() },
        waiting: None,
        agent: Some(launched_agent("codex", &home)),
    };
    let rollout = home.join(format!("sessions/2026/12/03/rollout-2026-12-03T11-47-05-{THREAD}.jsonl"));
    fs::create_dir_all(rollout.parent().expect("its directory")).expect("the rollout's directory");
    let key = flotilla_session_log_shipper::StreamKey::new("codex", flotilla_agent_connector::ThreadId::new(THREAD).unwrap()).unwrap();
    SeatedFeeder { session, feeder, rollout, key }
}

fn append_to(file: &Path, bytes: &[u8]) {
    use std::io::Write;
    fs::OpenOptions::new().create(true).append(true).open(file).unwrap().write_all(bytes).unwrap();
}

/// An in-memory store that refuses every request until it is told to answer, as a store
/// coming back from an outage does.
#[derive(Debug, Default)]
struct Outage {
    store: object_store::memory::InMemory,
    over: AtomicBool,
}

impl std::fmt::Display for Outage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("outage")
    }
}

impl Outage {
    fn answering(&self) -> object_store::Result<&object_store::memory::InMemory> {
        match self.over.load(Ordering::SeqCst) {
            true => Ok(&self.store),
            false => Err(object_store::Error::Generic { store: "outage", source: "connection refused".into() }),
        }
    }
}

#[async_trait]
impl object_store::ObjectStore for Outage {
    async fn put_opts(
        &self,
        location: &object_store::path::Path,
        payload: object_store::PutPayload,
        options: object_store::PutOptions,
    ) -> object_store::Result<object_store::PutResult> {
        self.answering()?.put_opts(location, payload, options).await
    }
    async fn put_multipart_opts(
        &self,
        location: &object_store::path::Path,
        options: object_store::PutMultipartOptions,
    ) -> object_store::Result<Box<dyn object_store::MultipartUpload>> {
        self.answering()?.put_multipart_opts(location, options).await
    }
    async fn get_opts(
        &self,
        location: &object_store::path::Path,
        options: object_store::GetOptions,
    ) -> object_store::Result<object_store::GetResult> {
        self.answering()?.get_opts(location, options).await
    }
    async fn delete(&self, location: &object_store::path::Path) -> object_store::Result<()> {
        self.answering()?.delete(location).await
    }
    fn list(
        &self,
        prefix: Option<&object_store::path::Path>,
    ) -> futures::stream::BoxStream<'static, object_store::Result<object_store::ObjectMeta>> {
        match self.answering() {
            Ok(store) => store.list(prefix),
            Err(error) => Box::pin(futures::stream::once(async { Err(error) })),
        }
    }
    async fn list_with_delimiter(&self, prefix: Option<&object_store::path::Path>) -> object_store::Result<object_store::ListResult> {
        self.answering()?.list_with_delimiter(prefix).await
    }
    async fn copy(&self, from: &object_store::path::Path, to: &object_store::path::Path) -> object_store::Result<()> {
        self.answering()?.copy(from, to).await
    }
    async fn copy_if_not_exists(&self, from: &object_store::path::Path, to: &object_store::path::Path) -> object_store::Result<()> {
        self.answering()?.copy_if_not_exists(from, to).await
    }
}

/// The rows of `table`, read as an operator reads them over the daemon's main socket.
async fn table_rows(daemon: &Arc<InProcessDaemon>, table: &str) -> Vec<flotilla_protocol::table::Row> {
    let (mut client, server) = tokio::net::UnixStream::pair().expect("socket pair");
    let serving = tokio::spawn(crate::server::serve_local_http(server, Arc::clone(daemon), None));
    // HTTP/1.0: the body ends with the connection, unchunked.
    let request = format!("GET /tables/{table}/rows?limit=1000 HTTP/1.0\r\nHost: flotilla.local\r\nAccept: application/x-ndjson\r\n\r\n");
    client.write_all(request.as_bytes()).await.expect("send request");
    let mut response = Vec::new();
    held(client.read_to_end(&mut response)).await.expect("read response");
    serving.abort();
    let split = response.windows(4).position(|window| window == b"\r\n\r\n").expect("response head") + 4;
    assert!(response.starts_with(b"HTTP/1.0 200") || response.starts_with(b"HTTP/1.1 200"), "{}", String::from_utf8_lossy(&response));
    let mut rows = Vec::new();
    for line in response[split..].split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        if let flotilla_protocol::table::Message::Rows { rows: page, .. } = serde_json::from_slice(line).expect("a table message") {
            rows.extend(page);
        }
    }
    rows
}

/// Drydock's sockets (its reqwest client, its host server and its agent) are not tracked
/// streams, and its callers' own timers are not due while it works: the paused clock must not
/// move while one of its calls is in flight.
async fn held<T>(work: impl Future<Output = T>) -> T {
    let _busy = rigging_process::busy::busy();
    work.await
}

/// Polls `probe`, a drydock call, until it holds. Drydock announces neither of these, so the
/// wait is a virtual-time poll, bounded.
async fn settled<F: Future<Output = bool>>(what: &str, mut probe: impl FnMut() -> F) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !held(probe()).await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect(what);
}

/// The runtime the Environment controller provisions through, each call [`held`].
struct HeldRuntime(DockerControllerRuntime);

#[async_trait]
impl flotilla_provisioning::reconcilers::EnvironmentRuntime for HeldRuntime {
    async fn provision_environment(
        &self,
        name: &str,
        spec: &EnvironmentSpec,
    ) -> Result<flotilla_provisioning::reconcilers::EnvironmentProvisioning, EnvironmentProvisionError> {
        held(self.0.provision_environment(name, spec)).await
    }
    async fn destroy(&self, environment_ref: &str, backing_id: &str) -> Result<(), String> {
        held(self.0.destroy(environment_ref, backing_id)).await
    }
    async fn destroy_unrecorded(&self, environment_ref: &str) -> Result<(), String> {
        held(self.0.destroy_unrecorded(environment_ref)).await
    }
    async fn cleanup(&self, environment_ref: &str) -> Result<(), String> {
        held(self.0.cleanup(environment_ref)).await
    }
}

/// Runs the Environment controller over the stand-in's environments, while what it returns is held.
fn controlling_environments(
    stand_in: &StandIn,
) -> (tokio::task::JoinHandle<()>, tokio::sync::mpsc::Sender<flotilla_provisioning::engine::controller::BackingEvent>) {
    use flotilla_provisioning::engine::{
        controller::{Controller, DoorChanges},
        environment_actuator::{EnvironmentActuator, NoLaunchEnvironment},
        reads::StoreReads,
    };

    let daemon = &stand_in.state.daemon;
    let service = daemon.decided_store();
    let actuator = EnvironmentActuator::new(
        Arc::new(HeldRuntime(DockerControllerRuntime { state: Arc::clone(&stand_in.state) })),
        StoreReads::new(service.store()),
        service.home().to_owned(),
        engine_environments(daemon).staged.clone(),
        Arc::new(NoLaunchEnvironment),
    );
    let controller = Controller::start(
        Arc::clone(&engine_environments(daemon).lifecycles),
        Arc::new(actuator),
        daemon.clock_for_scenarios(),
        Arc::clone(&service),
        &DoorChanges::default(),
    )
    .expect("the Environment controller")
    .telling(daemon.attentions(), NAMESPACE)
    .hearing_room(super::super::hear_room(&stand_in.state));
    let (backings, observed) = tokio::sync::mpsc::channel(1);
    let running = tokio::spawn(async move { controller.run(observed).await.expect("the Environment controller runs") });
    (running, backings)
}

/// The drydock stand-in, the provider instance flotilla composes for it, and
/// a daemon holding a cloud-sandbox Environment for it with one crew frozen.
struct StandIn {
    /// Dropped first: the reference host ends before the directory it serves from goes.
    guest: Guest,
    convoy: String,
    /// The launch that serves the convoy's work.
    vessel: String,
    env_id: EnvironmentId,
    spec: EnvironmentSpec,
    state: Arc<ControllerRuntimeState>,
    surface: ResourceReads,
    pool: Arc<FakeTerminalPool>,
    /// Held for its lifetime: dropping the gateway stops the vessel's agent.
    _gateway: Arc<Gateway>,
    crew_connections: tokio::sync::mpsc::UnboundedReceiver<CrewConnection>,
    refuse_tools: Arc<AtomicBool>,
    /// The generation of tools this host has.
    generation: Arc<StdMutex<String>>,
    drydock: Arc<Daemon>,
    provider: Arc<DrydockEnvironmentProvider>,
    temp: TempDir,
}

/// What the stand-in's environment leaves at its contained base, which is this host's as the
/// stand-in vessel is: removed as the test ends, and nothing another test shares there.
struct Guest {
    host: tokio::task::JoinHandle<()>,
    env_id: EnvironmentId,
    /// The convoys whose crews had homes and material there.
    convoys: StdMutex<Vec<String>>,
}

impl Drop for Guest {
    fn drop(&mut self) {
        use flotilla_resources::account_access::{requester_convoy_dir, REQUESTER_HOME_DIR, REQUESTER_MATERIAL_DIR};
        self.host.abort();
        let base = Path::new(flotilla_environment::environment::runner::CONTAINED_WRITABLE_CONFIG_BASE);
        for convoy in self.convoys.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter() {
            for tree in [REQUESTER_HOME_DIR, REQUESTER_MATERIAL_DIR] {
                flotilla_test_support::remove_dir(&requester_convoy_dir(base, tree, convoy));
            }
        }
        let digest = format!("{:x}", sha2::Sha256::digest(self.env_id.as_str().as_bytes()));
        for tree in ["crew-sockets", "vessel-layers"] {
            flotilla_test_support::remove_dir(&base.join(tree).join(&digest[..16]));
        }
    }
}

impl StandIn {
    fn root(&self) -> &Path {
        self.temp.path()
    }

    async fn handle(&self) -> Option<EnvironmentHandle> {
        let provisioned = self.state.provisioned_environments.lock().await;
        provisioned.values().find(|active| active.handle.id() == &self.env_id).map(|active| active.handle.clone())
    }

    /// Replaces flotillad with one that has just started beside the running vessel: it knows what
    /// is stored and holds no handle, connection or socket of the last one's.
    fn restart(&mut self) {
        self.restart_over(flotilla_drydock::api::provider_api(self.drydock.clone()));
    }

    /// [`Self::restart`], reaching drydock through `api`.
    fn restart_over(&mut self, api: Arc<dyn ProviderApi>) {
        self.restart_with(stand_in_provider(api, self.temp.path()));
    }

    /// [`Self::restart`], its instance served by `provider`.
    fn restart_with(&mut self, provider: DrydockEnvironmentProvider) {
        self.state.daemon.remove_provisioned_environment(&self.env_id);
        self.provider = Arc::new(provider);
        let (sockets, crew_connections) = crew_sockets(self.temp.path());
        let last = &self.state;
        let mut registry = ProviderRegistry::new();
        let descriptor = ProviderDescriptor::named(ProviderCategory::EnvironmentProvider, "stand-in");
        registry.environment_providers.insert("stand-in", descriptor, self.provider.clone());
        let mut state = ControllerRuntimeState::new(
            Arc::clone(&last.daemon),
            Arc::clone(&last.config),
            Arc::new(registry),
            None,
            last.local_host_ref.clone(),
            last.host_direct_environment_name.clone(),
        )
        .with_credential_store(Arc::clone(last.credential_store.as_ref().expect("a credential store")))
        .with_agent_material(Arc::clone(last.agent_material.as_ref().expect("agent material")))
        .with_environment_sockets(Some(sockets));
        state.skill_trees = Arc::clone(&last.skill_trees);
        state.environment_tools = generation_tools(self.temp.path(), &self.refuse_tools, &self.generation);
        self.state = Arc::new(state);
        self.crew_connections = crew_connections;
    }
}

/// What becomes of a request on the [`Wire`].
#[derive(Clone, Copy)]
enum Fate {
    /// Drydock takes this long over it.
    Slow(Duration),
    /// Drydock does it, and its answer is lost.
    Lost,
    /// Drydock refuses it: the image's pull failed.
    Refused,
}

/// The HTTP between flotilla's own drydock client and drydock's own routes. Each prepare,
/// provision, egress capture and outward exposure meets the next of its fates; without one it is
/// served at once.
struct Wire {
    routes: axum::Router,
    fates: StdMutex<Vec<(&'static str, Fate)>>,
    asked: StdMutex<Vec<&'static str>>,
    /// Told as drydock starts on a slow request.
    slow: tokio::sync::Notify,
    _serving: tokio::sync::watch::Sender<bool>,
}

impl Wire {
    fn new(drydock: Arc<Daemon>, fates: Vec<(&'static str, Fate)>) -> Arc<Self> {
        let (serving, stopping) = tokio::sync::watch::channel(false);
        let routes = ::drydock::api::server_router(drydock, stopping);
        Arc::new(Self { routes, fates: StdMutex::new(fates), asked: StdMutex::default(), slow: Default::default(), _serving: serving })
    }
    fn api(self: &Arc<Self>) -> Arc<dyn ProviderApi> {
        let client = ::drydock::client::Client::local("/unused").expect("client").with_http(self.clone());
        flotilla_drydock::api::provider_api(Arc::new(client))
    }
    fn asked(&self, step: &str) -> usize {
        self.asked.lock().expect("asked").iter().filter(|asked| **asked == step).count()
    }
}

#[async_trait]
impl flotilla_provider_runtime::HttpClient for Wire {
    async fn execute(&self, request: reqwest::Request, _: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        use tower::ServiceExt;
        let path = request.url().path().to_owned();
        let step = match (request.method(), path.rsplit('/').next()) {
            (&reqwest::Method::POST, Some("prepare")) => Some("prepare"),
            (&reqwest::Method::POST, Some("environments")) => Some("provision"),
            (&reqwest::Method::PUT, Some("egress")) => Some("egress"),
            (&reqwest::Method::PUT, _) if path.contains("/exposures/outward/") => Some("outward"),
            _ => None,
        };
        let fate = step.and_then(|step| {
            self.asked.lock().expect("asked").push(step);
            let mut fates = self.fates.lock().expect("fates");
            let next = fates.iter().position(|(of, _)| *of == step)?;
            Some(fates.remove(next).1)
        });
        match fate {
            Some(Fate::Slow(takes)) => {
                self.slow.notify_one();
                tokio::time::sleep(takes).await;
            }
            Some(Fate::Refused) => {
                let refusal = drydock_protocol::ProtocolError::Refused { reason: "Docker Engine pull failed: manifest unknown".into() };
                let body = serde_json::to_vec(&refusal).expect("a refusal");
                return Ok(http::Response::builder().status(refusal.status()).body(body.into()).expect("a response"));
            }
            Some(Fate::Lost) | None => {}
        }
        let mut served = http::Request::builder().method(request.method()).uri(request.url().as_str());
        served.headers_mut().expect("headers").extend(request.headers().clone());
        let body = request.body().and_then(|body| body.as_bytes()).unwrap_or_default().to_vec();
        let answer = self.routes.clone().oneshot(served.body(axum::body::Body::from(body)).expect("a request")).await;
        let (parts, body) = answer.expect("a router answers").into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.map_err(|error| error.to_string())?;
        if matches!(fate, Some(Fate::Lost)) {
            return Err("connection reset".into());
        }
        Ok(http::Response::from_parts(parts, body))
    }
}

/// A stand-in whose flotilla reaches drydock over a [`Wire`] with these fates, by a client made
/// as flotillad makes its own.
async fn stand_in_over(fates: Vec<(&'static str, Fate)>) -> (StandIn, Arc<Wire>) {
    let mut stand_in = stand_in_declaring(Some(&this_user())).await;
    let wire = Wire::new(stand_in.drydock.clone(), fates);
    stand_in.restart_over(wire.api());
    (stand_in, wire)
}

/// Drydock's provider API as a drydock before drydock#379 answered it: the environments it makes
/// and lists carry no platform.
struct NoPlatform(Arc<dyn ProviderApi>);

impl NoPlatform {
    fn unplatformed(mut environment: dd::Environment) -> dd::Environment {
        environment.platform = None;
        environment
    }
}

#[async_trait]
impl ProviderApi for NoPlatform {
    async fn hello(&self) -> dd::ApiResult<dd::Hello> {
        self.0.hello().await
    }
    async fn providers(&self) -> dd::ApiResult<Vec<dd::Instance>> {
        self.0.providers().await
    }
    async fn provider(&self, provider: &str) -> dd::ApiResult<dd::ProviderDeclaration> {
        self.0.provider(provider).await
    }
    async fn prepare(&self, provider: &str, request: &dd::PrepareRequest) -> dd::ApiResult<dd::Prepared> {
        self.0.prepare(provider, request).await
    }
    async fn provision(&self, provider: &str, request: &dd::ProvisionRequest) -> Result<dd::Provisioned, dd::ProvisionError> {
        Ok(match self.0.provision(provider, request).await? {
            dd::Provisioned::Created(environment) => dd::Provisioned::Created(Self::unplatformed(environment)),
            dd::Provisioned::Existing(environment) => dd::Provisioned::Existing(Self::unplatformed(environment)),
        })
    }
    async fn list(&self, provider: &str) -> dd::ApiResult<Vec<dd::Environment>> {
        Ok(self.0.list(provider).await?.into_iter().map(Self::unplatformed).collect())
    }
    async fn inspect(&self, provider: &str, id: &str) -> dd::ApiResult<dd::Environment> {
        self.0.inspect(provider, id).await.map(Self::unplatformed)
    }
    async fn destroy(&self, provider: &str, id: &str) -> dd::ApiResult<()> {
        self.0.destroy(provider, id).await
    }
    async fn observe(&self, since: Option<&str>) -> dd::ApiResult<dd::ObservationStream> {
        self.0.observe(since).await
    }
    async fn put_inward(&self, provider: &str, id: &str, name: &str, request: &dd::InwardRequest) -> dd::ApiResult<dd::Inward> {
        self.0.put_inward(provider, id, name, request).await
    }
    async fn inward(&self, provider: &str, id: &str, name: &str) -> dd::ApiResult<dd::Inward> {
        self.0.inward(provider, id, name).await
    }
    async fn put_outward(&self, provider: &str, id: &str, name: &str, request: &dd::OutwardRequest) -> dd::ApiResult<dd::Outward> {
        self.0.put_outward(provider, id, name, request).await
    }
    async fn outward(&self, provider: &str, id: &str, name: &str) -> dd::ApiResult<dd::Outward> {
        self.0.outward(provider, id, name).await
    }
    async fn reach_kind(&self, provider: &str, id: &str) -> dd::ApiResult<dd::ReachKind> {
        self.0.reach_kind(provider, id).await
    }
    async fn relay(&self, provider: &str, id: &str) -> dd::ApiResult<dd::ByteStream> {
        self.0.relay(provider, id).await
    }
}

/// Drydock's agent build seam, given the provider's own build.
struct Build;
#[async_trait]
impl AgentBuilds for Build {
    async fn build(&self, _: &drydock_protocol::Platform) -> Result<Vec<u8>, String> {
        Ok(BUILD.to_vec())
    }
}

/// Prepare already names digests.
struct Digests;
#[async_trait]
impl ::drydock::launch::ImageResolver for Digests {
    async fn resolve(&self, image: &str) -> Result<String, ::drydock::client::Error> {
        Ok(image.into())
    }
}

/// The provider flotillad composes for the stand-in's instance, over `api`.
fn stand_in_provider(api: Arc<dyn ProviderApi>, root: &Path) -> DrydockEnvironmentProvider {
    DrydockEnvironmentProvider::new(api, flotilla_drydock::agent::link(), "stand-in".into(), "reference".into())
        .with_publication(Some((tokio::sync::watch::Sender::new(Some(lab().scope)).subscribe(), lab().name)))
        .with_guest_agent_socket(root.join("vessel/agent.sock"))
        .with_guest_homes(root.join("homes"))
}

/// A connection to an environment's crew socket: whose, how it came and the controller's end.
type CrewConnection = (EnvironmentId, SocketReach, tokio::net::UnixStream);

/// One flotillad's crew sockets below `root`, and the connections they accept.
fn crew_sockets(root: &Path) -> (EnvironmentSocketService, tokio::sync::mpsc::UnboundedReceiver<CrewConnection>) {
    let (accepted, crew_connections) = tokio::sync::mpsc::unbounded_channel();
    let sockets = EnvironmentSocketService::new(
        Arc::new(tokio::sync::Mutex::new(EnvironmentSocketRegistry::new())),
        DaemonHostPath::new(root.join("sockets")),
        move |listener, environment, reach| {
            let accepted = accepted.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let _ = accepted.send((environment.clone(), reach, stream));
                }
            })
        },
    );
    (sockets, crew_connections)
}

async fn stand_in(declared_path: Option<&str>, harness_in_image: bool) -> StandIn {
    stand_in_with(declared_path, harness_in_image, false, None).await
}

/// With the provider declaring, or not, that its vessels run on the host's own filesystem, and
/// that it mounts host paths of `storage_host`.
/// `storage`, when given, declares host paths stored on `feta`, with these further reference settings.
async fn stand_in_with(declared_path: Option<&str>, harness_in_image: bool, host_filesystem: bool, storage: Option<&str>) -> StandIn {
    stand_in_built(declared_path, harness_in_image, host_filesystem, storage, Some(&this_user()), false).await
}

/// A stand-in whose drydock records no platform for the environments it makes, as drydock did
/// before drydock#379, so the adapter refuses each a handle once it is made. Its environment is
/// held for the convoy's vessel, as the vessel reconciler requests it.
async fn stand_in_refusing_handles() -> StandIn {
    stand_in_built(None, true, false, None, Some(&this_user()), true).await
}

/// A stand-in whose vessels' image declares `image_user`, or whose module does not report it. Its
/// environment is held for the convoy's vessel, as the vessel reconciler requests it.
async fn stand_in_declaring(image_user: Option<&str>) -> StandIn {
    stand_in_built(None, true, false, None, image_user, false).await
}

/// This test's user, `uid:gid`: the only one the stand-in vessel, which is this host, can run a
/// process as. It stands for the user a crew image declares, so these tests do not run as root.
fn this_user() -> String {
    // SAFETY: neither call can fail or touches memory.
    unsafe { format!("{}:{}", libc::getuid(), libc::getgid()) }
}

async fn stand_in_built(
    declared_path: Option<&str>,
    harness_in_image: bool,
    host_filesystem: bool,
    storage: Option<&str>,
    image_user: Option<&str>,
    refusing_handles: bool,
) -> StandIn {
    let temp = TempDir::short("dl-").expect("tempdir");
    let root = temp.path();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(root, fs::Permissions::from_mode(0o700)).expect("private root");
    }
    let convoy = format!("drydock-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);

    let socket = root.join("host.sock");
    let serving = socket.clone();
    let host = tokio::spawn(async move {
        drydock_host::Host::new(drydock_host::reference::registry()).serve_unix(serving, std::future::pending()).await.expect("host");
    });
    settled("reference host", || async {
        ::drydock::api::ProviderApi::hello(&::drydock::client::Client::local(&socket).expect("client")).await.is_ok()
    })
    .await;
    fs::write(root.join("credential"), "stand-in-key").expect("credential");
    fs::write(root.join("hosts"), "127.0.0.1 localhost\n").expect("hosts file");
    let (storage_host, storage) = match storage {
        Some(settings) => (
            "storage_host='feta'\n".to_string(),
            format!(", storage=[{{kind='host_path', attach=['provision'], read_only=true}}]{settings}"),
        ),
        None => (String::new(), String::new()),
    };
    let image_user = image_user.map(|user| format!(", image_user='{user}'")).unwrap_or_default();
    let text = format!(
        "[providers.stand-in]\nmodule='reference'\ncredential={{file='{}'}}\n{storage_host}\
         settings={{agent=true, poll_interval_ms=10, workspace_root='{}', host_filesystem={host_filesystem}{storage}{image_user}, \
         reach={{kind='ssh', endpoint='gateway.test:22', user='minted', host_key='ssh-ed25519 AAAA'}}}}\n",
        root.join("credential").display(),
        root.join("workspace").display()
    );
    fs::create_dir(root.join("vessel")).expect("vessel directory");
    // The provider prepares linux/amd64 guests, so the stand-in vessel reports
    // that platform on any test host.
    // The vessel's agent stands in for a container's, which runs as root with root's own home.
    // A process it starts for the vessel's user inherits none of that identity: were it to, the
    // user's tools (cleat's recognizers, the harness's configuration) would read a home it cannot.
    let agent_home = root.join("agent-home");
    fs::create_dir(&agent_home).expect("agent home");
    let identity = ["HOME", "USER", "LOGNAME"];
    let agent_environment = std::env::vars_os().filter(|(name, _)| !identity.iter().any(|variable| name == variable)).chain([
        ("HOME".into(), agent_home.into_os_string()),
        ("USER".into(), "root".into()),
        ("LOGNAME".into(), "root".into()),
    ]);
    let gateway =
        Gateway::start_with_environment(&root.join("vessel"), BUILD, drydock_protocol::Platform::new("linux", "amd64"), agent_environment)
            .expect("gateway");
    let seams = Seams {
        dialer: gateway.clone(),
        builds: Arc::new(Build),
        guest: ::drydock::exposures::GuestLayout {
            hosts: root.join("hosts"),
            sockets: root.join("guest"),
            authorization: root.join("agent").join("proxy-authorization"),
        },
        ..Seams::new(Arc::new(Digests))
    };
    let option = HostOption { optional: false, name: "rust".into(), connection: ::drydock::HostConnection::ExternalUnix { path: socket } };
    let run = root.join("run");
    let drydock = held(Daemon::start_with_seams(
        ::drydock::config::Config::parse(&text).expect("config"),
        &run,
        run.join("keys"),
        vec![option],
        seams,
    ))
    .await
    .expect("drydock");
    settled("stand-in ready", || async {
        matches!(
            ::drydock::api::ProviderApi::provider(&*drydock, "stand-in").await.map(|p| p.readiness),
            Ok(drydock_protocol::Readiness::Ready)
        )
    })
    .await;
    let mut api = flotilla_drydock::api::provider_api(drydock.clone());
    if refusing_handles {
        api = Arc::new(NoPlatform(api));
    }
    let provider = Arc::new(stand_in_provider(api, root));

    // The daemon: interior discovery finds the harness and the terminal pool.
    let config_base = root.join("config");
    fs::create_dir_all(&config_base).expect("config directory");
    fs::write(config_base.join("daemon.toml"), "machine_id = \"drydock-launch-test\"\n").expect("daemon config");
    let config = Arc::new(ConfigStore::with_base(config_base));
    let pool = Arc::new(FakeTerminalPool::new());
    let mut discovery = fake_discovery_with_provider_set(FakeDiscoveryProviders::new().with_terminal_pool(pool.clone()));
    discovery.host_detectors =
        Arc::new(vec![Box::new(GuestHarness(harness_in_image.then(|| image_claude(root)))) as Box<dyn HostDetector>]);
    let git = git_process_discovery(false);
    discovery.factories.vcs = git.factories.vcs;
    discovery.repo_detectors = git.repo_detectors;
    let daemon = InProcessDaemon::new(Vec::new(), Arc::clone(&config), discovery, flotilla_protocol::HostName::new("controller")).await;
    let surface = daemon.resource_reads();
    surface
        .keyed::<CredentialSpec>()
        .create(
            NAMESPACE,
            &empty_meta("claude-max"),
            CredentialSpecSpec {
                consumer: CredentialConsumer::ClaudeOauth { account_email: "test@example.com".into() },
                source: CredentialSource::Env { name: "TEST_CLAUDE_TOKEN".into() },
                lifecycle: CredentialLifecycle::Static,
                placement: CredentialPlacementRequirements::default(),
                authorization_epoch: flotilla_resources::INITIAL_AUTHORIZATION_EPOCH,
            },
        )
        .await
        .expect("credential declaration");
    let address: flotilla_address::Address = "account:stand-in/provider:stand-in".parse().expect("address");
    let mut env = BTreeMap::from([("LANG".to_string(), "C.UTF-8".to_string())]);
    env.extend(declared_path.map(|path| ("PATH".to_string(), path.to_string())));
    let spec = EnvironmentSpec {
        provider_address: Some(address.clone()),
        cloud_sandbox: Some(flotilla_resources::CloudSandboxEnvironmentSpec {
            devices: Vec::new(),
            probe_needs: Default::default(),
            image: stand_in_image(),
            image_build_ref: None,
            size: stand_in_size(),
            lifetime_cap_seconds: None,
            mounts: Vec::new(),
            user: None,
            env,
            capture: None,
        }),
        ..Default::default()
    };
    let source = LocalSkillSource::new(root, "research");
    let (convoy, vessel) = freeze_crew(&daemon, &convoy, "coder", "claude-code", vec![source.selected.clone()]).await;
    let home = daemon.lifecycle_reads().home().expect("this home").to_owned();
    let env_id = EnvironmentId::new(flotilla_resources::checkout_path::environment_name(&vessel, &home));
    engine_environments(&daemon).request(env_id.as_str(), &spec, Some(vessel.as_str()));
    bind_account(&daemon, &convoy, "coder", "claude-max", "test@example.com").await;

    let adapters: Arc<dyn CommandRunner> =
        Arc::new(CredentialInteriorRunner(DiscoveryMockRunner::builder().tool_exists("claude", true).build()));
    let credential_store = Arc::new(CredentialStore::new_with_http(
        crate::kind_reads::credential_reads(&surface),
        NAMESPACE,
        Arc::new(TestEnvVars::new([("TEST_CLAUDE_TOKEN", "oauth-secret-material")])),
        EnvironmentBag::new(),
        adapters,
        Arc::new(ReplayHttpClient::new(Session::replaying_from_str("interactions: []\n", Masks::new()))),
        config.state_dir().as_path().to_path_buf(),
    ));
    let agent_material = Arc::new(AgentMaterialRegistry::new(Arc::new(TestEnvVars::new([
        (FLOTILLA_SKILLS_DIR_ENV, source.supply.display().to_string()),
        ("HOME", root.join("daemon-home").display().to_string()),
    ]))));
    let (sockets, crew_connections) = crew_sockets(root);
    let mut state = ControllerRuntimeState::new(
        Arc::clone(&daemon),
        Arc::clone(&config),
        Arc::new(ProviderRegistry::new()),
        None,
        "host-test".to_string(),
        flotilla_resources::host_direct_environment_name(daemon.local_host_id().expect("this host's identity").as_str()),
    )
    .with_credential_store(credential_store)
    .with_agent_material(agent_material)
    .with_skill_trees(LocalSkillSource::trees(root))
    .with_environment_sockets(Some(sockets));
    state.environment_providers.insert(address, provider.clone()).expect("provider address");
    let refuse_tools = Arc::new(AtomicBool::new(false));
    let generation = Arc::new(StdMutex::new("1".repeat(64)));
    state.environment_tools = generation_tools(root, &refuse_tools, &generation);
    let state = Arc::new(state);
    StandIn {
        guest: Guest { host, env_id: env_id.clone(), convoys: StdMutex::new(vec![convoy.clone()]) },
        convoy,
        vessel,
        env_id,
        spec,
        state,
        surface,
        pool,
        _gateway: gateway,
        crew_connections,
        refuse_tools,
        generation,
        drydock,
        provider,
        temp,
    }
}

const IMAGE_CLAUDE_VERSION: &str = "2.0.7";

/// The Claude Code of the vessel's image, which says its version.
fn image_claude(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let binary = root.join("image/claude");
    fs::create_dir_all(binary.parent().expect("image")).expect("image directory");
    fs::write(&binary, format!("#!/bin/sh\necho '{IMAGE_CLAUDE_VERSION} (Claude Code)'\n")).expect("image harness");
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).expect("harness mode");
    binary
}

/// The vessel's image, as interior discovery finds it: with its harnesses, this Claude Code among
/// them, or without any.
struct GuestHarness(Option<PathBuf>);

#[async_trait]
impl HostDetector for GuestHarness {
    async fn detect(&self, _: &dyn CommandRunner, _: &dyn EnvVars) -> Result<Vec<EnvironmentAssertion>, NoAnswer> {
        let mut found = vec![EnvironmentAssertion::binary("git", "/usr/bin/git")];
        if let Some(claude) = &self.0 {
            found.push(EnvironmentAssertion::binary("claude", claude));
            found.push(EnvironmentAssertion::binary("codex", "/usr/local/bin/codex"));
        }
        Ok(found)
    }
}

/// The pinned harness's bytes already in the stand-in vessel agent's store, as a
/// fetch by digest leaves them, so delivering it reads no network.
fn seed_pinned_harness(vessel: &Path, adapter: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let sha256 = super::ssh_host_harness::pinned_harness_sha256(adapter);
    let store = vessel.join("drydock-agent.store");
    let entry = store.join("artifacts").join(&sha256);
    fs::create_dir_all(entry.parent().expect("artifacts")).expect("artifacts directory");
    fs::write(&entry, "#!/bin/sh\n").expect("harness entry");
    fs::set_permissions(&entry, fs::Permissions::from_mode(0o555)).expect("harness mode");
    fs::create_dir_all(store.join("index")).expect("index directory");
    let record = serde_json::json!({"sha256": sha256, "size": 10, "unpack": {"kind": "file", "mode": 0o555}});
    fs::write(store.join("index").join(&sha256), record.to_string()).expect("index record");
    sha256
}

/// The generation's CLI in the contained layout, rooted in the stand-in vessel,
/// with the daemon socket it reaches, as the CLI tool declares it; or refused.
struct GenerationCli {
    root: PathBuf,
    refused: Arc<AtomicBool>,
    generation: Arc<StdMutex<String>>,
}

fn generation_tools(root: &Path, refused: &Arc<AtomicBool>, generation: &Arc<StdMutex<String>>) -> EnvironmentToolProvisioner {
    let cli = GenerationCli { root: root.to_path_buf(), refused: Arc::clone(refused), generation: Arc::clone(generation) };
    EnvironmentToolProvisioner::new(vec![Arc::new(cli)])
}

#[async_trait]
impl EnvironmentToolFactory for GenerationCli {
    fn provider_kinds(&self) -> &[EnvironmentToolProviderKind] {
        &[DOCKER_PROVIDER_KIND, SSH_HOST_PROVIDER_KIND]
    }
    async fn prepare(&self, _: &str, context: &dyn EnvironmentToolContext) -> Result<EnvironmentTool, String> {
        use std::os::unix::fs::PermissionsExt;
        if self.refused.load(Ordering::SeqCst) {
            return Err("the generation's tools are refused".into());
        }
        let cli = self.root.join("generation/bin/flotilla");
        fs::create_dir_all(cli.parent().expect("CLI directory")).map_err(|error| error.to_string())?;
        fs::write(&cli, "#!/bin/sh\n").map_err(|error| error.to_string())?;
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).map_err(|error| error.to_string())?;
        // A layer under the vessel's own prefix declares no environment: the
        // provider path names the prefix's entries itself.
        if let Some(prefix) = context.tools_prefix() {
            return Ok(EnvironmentTool::new("flotilla", prefix.join("bin/flotilla")).with_asset(EnvironmentToolAsset::new(
                &cli,
                prefix.join("bin/flotilla"),
                EnvironmentToolAssetKind::File,
                EnvironmentToolAssetAccess::ReadOnly,
                "the flotilla CLI",
            )));
        }
        // The host keeps its earlier generations beside the one `current` selects.
        let generation = self.generation.lock().expect("generation").clone();
        let tools = self.root.join("generation/tools");
        fs::create_dir_all(tools.join(&generation)).map_err(|error| error.to_string())?;
        fs::write(tools.join(&generation).join("cleat"), &generation).map_err(|error| error.to_string())?;
        let _ = fs::remove_file(tools.join("current"));
        std::os::unix::fs::symlink(&generation, tools.join("current")).map_err(|error| error.to_string())?;
        let guest = self.root.join("vessel/opt/flotilla/bin");
        let cleat_state = self.root.join("contained-cleat");
        fs::create_dir_all(&cleat_state).map_err(|error| error.to_string())?;
        Ok(EnvironmentTool::new("flotilla", guest.join("flotilla"))
            .with_environment(EnvironmentVariableUpdate::prepend_path("PATH", guest.to_string_lossy()))
            .with_asset(EnvironmentToolAsset::new(
                &cli,
                guest.join("flotilla"),
                EnvironmentToolAssetKind::File,
                EnvironmentToolAssetAccess::ReadOnly,
                "the flotilla CLI",
            ))
            .with_asset(EnvironmentToolAsset::new(
                tools,
                self.root.join("vessel/opt/flotilla/tools"),
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::ReadOnly,
                "the generation's tools",
            ))
            .with_asset(EnvironmentToolAsset::new(
                "/tmp/flotilla.sock",
                "/run/flotilla-daemon/flotilla.sock",
                EnvironmentToolAssetKind::UnixSocket,
                EnvironmentToolAssetAccess::SharedWritable,
                "the daemon socket",
            ))
            .with_environment(EnvironmentVariableUpdate::set(DAEMON_SOCKET_ENV, "/run/flotilla-daemon/flotilla.sock", "the daemon socket"))
            // Cleat's state as the contained cleat tool declares it: a writable directory at
            // the fixed path, which the built-in Docker route mounts from this host.
            .with_asset(EnvironmentToolAsset::new(
                cleat_state,
                ENVIRONMENT_CLEAT_RUNTIME_DIR,
                EnvironmentToolAssetKind::Directory,
                EnvironmentToolAssetAccess::SharedWritable,
                "durable cleat state",
            ))
            .with_environment(EnvironmentVariableUpdate::set("CLEAT_RUNTIME_DIR", ENVIRONMENT_CLEAT_RUNTIME_DIR, "durable cleat state")))
    }
}

// Review of #4119: the run directory's name can be guessed, so drydock must
// refuse one another user could have made for it: one open to others, or a
// symbolic link in its place.
#[tokio::test(start_paused = true)]
async fn drydock_refuses_a_run_directory_it_cannot_trust() {
    use std::os::unix::fs::PermissionsExt;
    let temp = TempDir::short("dl-").expect("tempdir");
    let open = temp.path().join("open");
    fs::create_dir(&open).expect("open directory");
    fs::set_permissions(&open, fs::Permissions::from_mode(0o755)).expect("mode");
    let private = temp.path().join("private");
    fs::create_dir(&private).expect("private directory");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).expect("mode");
    let link = temp.path().join("link");
    std::os::unix::fs::symlink(&private, &link).expect("link");
    for run in [open, link] {
        let started =
            Daemon::start_with_seams(Default::default(), &run, temp.path().join("keys"), vec![], Seams::new(Arc::new(Digests))).await;
        assert!(started.is_err(), "{} is refused", run.display());
    }
}
