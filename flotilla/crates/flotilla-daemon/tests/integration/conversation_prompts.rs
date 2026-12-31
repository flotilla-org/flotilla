//! The whole prompt a conversation's agent is given, read back from the server its crew is fed on:
//! each case the prompt says something of its own for, shown whole in `conversation_prompts/`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{cloud_fulfilment_kind, DUMMY_FEEDER_FULFILMENT_KIND};
use flotilla_fake_forge::{recorded::ManualClock, FakeForge, ForgeSettings, InProcessClient, RepoRef};
use flotilla_protocol::{
    agent_choice::FEARNOUGHT_NEED,
    commands::{ConvoyAutoAttach, ConvoyStartIntent, DispatchPromiseRequest},
    CommandAction, CommandValue, IssueSelector,
};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, ProcessCommandRunner};
use flotilla_resources::{
    CredentialGrant, CredentialSpec, Forge, ForgeKind, ForgeSpec, FulfilmentGrant, FulfilmentKind, Host, IssueSourceBindingSpec, Project,
    ProjectRepositorySpec, ProjectSpec, Repository, RepositoryRelation, RepositorySpec, ResourceObject, CONVERSATION_WORKFLOW,
};
use serde_json::json;

use crate::{
    dummy_fleet_writes::{ForgeCommands, ForgeHttp, Outbound, LAB_TOKEN},
    fearnought::servers_until,
    given_once::prompts,
    host_direct_kind, text,
};

const APP: &str = "https://github.com/acme/app";
const PARSER: &str = "https://github.com/acme/parser";
const TOOLS: &str = "https://lab.example/lab/acme/tools";

/// The host's commands: the stand-ins answer for its forges, and `git` clones each repository from
/// `upstream`, where there is one for it.
struct HostCommands {
    forges: ForgeCommands,
    upstream: tempfile::TempDir,
}

impl HostCommands {
    fn new(forges: ForgeCommands) -> Self {
        let upstream = tempfile::tempdir().expect("a directory");
        for url in [APP, PARSER, TOOLS] {
            let served = Self::served(&upstream, url);
            init_git_repo_with_remote(&served, url);
            // The branch of the pull request the stand-ins answer with.
            let branched =
                std::process::Command::new("git").arg("-C").arg(&served).args(["branch", "feature"]).status().expect("git branch");
            assert!(branched.success(), "git branch: {branched}");
        }
        Self { forges, upstream }
    }

    fn served(upstream: &tempfile::TempDir, url: &str) -> PathBuf {
        upstream.path().join(url.rsplit('/').next().expect("a repository's name"))
    }

    /// The arguments of a command that runs, with every repository served from `upstream`; none for
    /// one the stand-ins answer.
    fn runs(&self, cmd: &str, args: &[&str]) -> Option<Vec<String>> {
        let served = |url| ["-c".to_owned(), format!("url.{}.insteadOf={url}", Self::served(&self.upstream, url).display())];
        let given = args.iter().map(|arg| (*arg).to_owned());
        match cmd {
            "gh" | "docker" => None,
            "git" => Some([APP, PARSER, TOOLS].into_iter().flat_map(served).chain(given).collect()),
            _ => Some(given.collect()),
        }
    }
}

#[async_trait]
impl CommandRunner for HostCommands {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let Some(args) = self.runs(cmd, args) else { return self.forges.run(cmd, args, cwd, label).await };
        ProcessCommandRunner.run(cmd, &args.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        let Some(args) = self.runs(cmd, args) else { return self.forges.run_output(cmd, args, cwd, label).await };
        ProcessCommandRunner.run_output(cmd, &args.iter().map(String::as_str).collect::<Vec<_>>(), cwd, label).await
    }

    async fn exists(&self, cmd: &str, args: &[&str]) -> bool {
        self.forges.exists(cmd, args).await
    }
}

/// Repositories on GitHub and on the lab's Forgejo, in projects of one, several and none.
struct Fleet {
    daemon: TestDaemon,
    github: ForgeSpec,
    lab: ForgeSpec,
}

fn on(forge: &ForgeSpec, url: &str) -> RepositorySpec {
    RepositorySpec::remote(url).expect("a remote").on_forge(forge).expect("its forge")
}

impl Fleet {
    async fn start() -> Self {
        let fake = Arc::new(FakeForge::new("https://lab.example", Arc::new(ManualClock::new(flotilla_resources::clock::now()))));
        fake.add_forge("lab", ForgeSettings { token: LAB_TOKEN.into(), login: "daemon".into() }).expect("lab forge");
        fake.seed_repository(&RepoRef::new("lab", "acme", "tools"), "main").expect("lab repository");
        let outbound = Arc::new(Outbound::default());
        let forges = ForgeTransport {
            http: Arc::new(ForgeHttp { outbound: Arc::clone(&outbound), forge: InProcessClient::new(Arc::clone(&fake)) }),
            commands: Arc::new(HostCommands::new(ForgeCommands { outbound })),
        };
        let daemon = TestDaemon::builder()
            .settings("host_name = \"rehearsal\"\n\n[credentials.forgejo]\nlab = \"lab-crews\"\n")
            .forges(forges)
            .tender(true)
            .start()
            .await;
        let forge = |id: &str, kind, host: &str, url: String| {
            ForgeSpec::builder()
                .forge_id(id.into())
                .kind(kind)
                .hosts(BTreeSet::from([host.into()]))
                .https_url(url)
                .git_ssh_host(host.into())
                .build()
        };
        let github = forge("github", ForgeKind::Github, "github.com", "https://github.com".into());
        let lab = forge("lab", ForgeKind::Forgejo, "lab.example", fake.service_url("lab"));
        for forge in [&github, &lab] {
            daemon.apply::<Forge>(&forge.forge_id, forge.clone()).await;
        }
        let fleet = Self { daemon, github, lab };
        let github_token = json!({ "adapter": "git-http-token", "host": "github.com", "username": "crew" });
        fleet.credential("github-crews", github_token, &["app", "both", "upstreamed"]).await;
        let lab_token = json!({ "adapter": "forgejo", "forge_ref": "lab", "username": "crew" });
        fleet.credential("lab-crews", lab_token, &["both"]).await;

        let (app, tools) = (on(&fleet.github, APP), on(&fleet.lab, TOOLS));
        let fork = on(&fleet.github, PARSER);
        let fork = fork.with_upstream("https://github.com/upstream/parser", RepositoryRelation::Fork).expect("an upstream");
        // A fork takes a crew with no reviewer only where its record allows it.
        let fork = fork.with_allow_reviewless_workflows(true);
        fleet.project("app", &[&app]).await;
        fleet.project("both", &[&app, &tools]).await;
        fleet.project("reading", &[&app]).await;
        fleet.project("upstreamed", &[&fork]).await;
        fleet.project("chats", &[]).await;
        fleet
    }

    /// Grants the crews of `projects` the credential `name`, and waits until the host holds it.
    async fn credential(&self, name: &str, consumer: serde_json::Value, projects: &[&str]) {
        let secret = self.daemon.config_dir().join(format!("{name}.token"));
        std::fs::write(&secret, format!("{LAB_TOKEN}\n")).expect("a token");
        let credential = json!({ "consumer": consumer, "lifecycle": "static", "source": { "kind": "file", "path": secret } });
        self.daemon.apply::<CredentialSpec>(name, serde_json::from_value(credential).expect("a credential")).await;
        let grant = json!({ "credentials": [name], "selector": { "projects": projects } });
        self.daemon.apply::<CredentialGrant>(name, serde_json::from_value(grant).expect("a grant")).await;
        let holds = |host: &ResourceObject<Host>| {
            host.status.as_ref().and_then(|status| status.held_credentials().ok()).is_some_and(|held| held.contains(name))
        };
        self.daemon.wait("the host holds the credential", holds).await;
    }

    /// Declares project `name` on `repositories`, whose issues are the app's.
    async fn project(&self, name: &str, repositories: &[&RepositorySpec]) {
        let source = flotilla_protocol::IssueSource { service: self.github.https_url.clone(), scope: "acme/app".into() };
        let sources = if repositories.is_empty() { Vec::new() } else { vec![IssueSourceBindingSpec::from(source)] };
        let project = ProjectSpec::builder()
            .display_name(name.into())
            .repositories(repositories.iter().map(|repository| ProjectRepositorySpec::builder().repo(repository.key()).build()).collect())
            .issue_source_bindings(sources)
            .build();
        self.daemon.apply::<Project>(name, project).await;
        for repository in repositories {
            let key = repository.key().to_string();
            self.daemon.apply::<Repository>(&key, (*repository).clone()).await;
            let resolved = |repository: &ResourceObject<Repository>| {
                repository.metadata.name == key && repository.status.as_ref().is_some_and(|status| status.default_branch.is_some())
            };
            self.daemon.wait("the repository's default branch", resolved).await;
        }
    }

    async fn prompt(&self, intent: ConvoyStartIntent) -> String {
        prompt(&self.daemon, intent).await
    }
}

/// The start of a conversation in `project`, on what the person typed.
fn talk(project: &str) -> ConvoyStartIntent {
    ConvoyStartIntent::builder()
        .project_ref(project.into())
        .name("talk".into())
        .workflow_ref(CONVERSATION_WORKFLOW.into())
        .instruction("Why does the parser drop the last line?\nShow me where.".into())
        .placement_policy(DUMMY_FEEDER_FULFILMENT_KIND.into())
        .agent_overrides(vec!["code=dummy:feeder".parse().expect("the dummy harness is fed")])
        .auto_attach(ConvoyAutoAttach::Never)
        .build()
}

/// Starts the conversation `intent` asks for: the one prompt its agent is given.
async fn prompt(daemon: &TestDaemon, intent: ConvoyStartIntent) -> String {
    let started = daemon.execute(CommandAction::ConvoyStart { intent: Box::new(intent) }).await;
    let CommandValue::ConvoyStarted { .. } = &started else { panic!("{started:?}") };
    let convoy = daemon.convoy_of("talk").launch.name;
    let idle = daemon
        .wait_row("the agent idle after its prompt", "agent_session", "", |row| {
            text(row, "convoy") == convoy && text(row, "activity") == "Idle" && !text(row, "thread_id").is_empty()
        })
        .await;
    let listed = servers_until(daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
    let [server] = listed.as_slice() else { panic!("one vessel, one server: {listed:?}") };
    let given = prompts(server.endpoint.as_ref().expect("a socket"), text(&idle, "thread_id")).await;
    let [prompt] = given.as_slice() else { panic!("one prompt: {given:#?}") };
    // Its name is new each time.
    prompt.replace(&convoy, "talk#1")
}

/// Asserts that a prompt is, whole, the one `conversation_prompts/<case>.md` shows.
macro_rules! assert_shown {
    ($case:literal, $prompt:expr) => {
        let prompt = $prompt;
        assert_eq!(prompt, include_str!(concat!("conversation_prompts/", $case, ".md")), "{}:\n{prompt}", $case);
    };
}

#[tokio::test(start_paused = true)]
async fn a_conversation_on_one_github_repository() {
    let fleet = Fleet::start().await;
    assert_shown!("github", fleet.prompt(talk("app")).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_with_no_repository() {
    let fleet = Fleet::start().await;
    assert_shown!("no-repository", fleet.prompt(talk("chats")).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_on_several_repositories_one_of_them_on_forgejo() {
    let fleet = Fleet::start().await;
    assert_shown!("several", fleet.prompt(talk("both")).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_on_a_repository_it_cannot_push_to() {
    let fleet = Fleet::start().await;
    assert_shown!("read-only", fleet.prompt(talk("reading")).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_on_a_fork() {
    let fleet = Fleet::start().await;
    assert_shown!("fork", fleet.prompt(talk("upstreamed")).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_started_on_an_issue() {
    let fleet = Fleet::start().await;
    let intent = ConvoyStartIntent { issues: vec![IssueSelector::Id("7".into())], ..talk("app") };
    assert_shown!("issue", fleet.prompt(intent).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_started_on_a_pull_request() {
    let fleet = Fleet::start().await;
    let intent = ConvoyStartIntent { change_request: Some("7".into()), ..talk("app") };
    assert_shown!("pull-request", fleet.prompt(intent).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_that_promised_a_decision_ledger() {
    let fleet = Fleet::start().await;
    let ledger = DispatchPromiseRequest { kind: "decision-ledger".into(), label: "notes".into(), owner: None };
    let intent = ConvoyStartIntent { promises: vec![ledger], ..talk("app") };
    assert_shown!("ledger", fleet.prompt(intent).await);
}

// Its project's charter is told as every crew's is.
#[tokio::test(start_paused = true)]
async fn a_conversation_in_a_chartered_project() {
    let fleet = Fleet::start().await;
    let mut project = fleet.daemon.get::<Project>("app").await.expect("the project").spec;
    project.charter_prose = BTreeMap::from([("*".into(), "Prefer the smallest change that works.".into())]);
    fleet.daemon.apply::<Project>("app", project).await;
    assert_shown!("charter", fleet.prompt(talk("app")).await);
}

// A drydock's provider does not say whether its vessels are containers.
#[tokio::test(start_paused = true)]
async fn a_conversation_in_a_sandbox() {
    let fleet = Fleet::start().await;
    let mut kind = cloud_fulfilment_kind();
    kind.grants.insert(FulfilmentGrant(FEARNOUGHT_NEED.to_owned()));
    fleet.daemon.apply::<FulfilmentKind>("sandbox-feeders", kind).await;
    let intent = ConvoyStartIntent { placement_policy: Some("sandbox-feeders".into()), ..talk("chats") };
    assert_shown!("sandbox", fleet.prompt(intent).await);
}

#[tokio::test(start_paused = true)]
async fn a_conversation_directly_on_a_host() {
    let daemon = TestDaemon::builder().host_direct(true).fearnought(true).tender(true).start().await;
    daemon.apply::<Project>("chats", ProjectSpec::builder().display_name("chats".into()).build()).await;
    let intent = ConvoyStartIntent { placement_policy: Some(host_direct_kind(&daemon).await), ..talk("chats") };
    assert_shown!("host", prompt(&daemon, intent).await);
}

// What a fleet, then a project, says of a conversation's prompt replaces the block it names, and
// nothing is added after it.
#[tokio::test(start_paused = true)]
async fn a_fleets_and_a_projects_overrides_apply() {
    let write = |directory: PathBuf, template: &str| {
        std::fs::create_dir_all(&directory).expect("a directory of templates");
        std::fs::write(directory.join("conversation.md"), template).expect("an override");
    };
    let fleet = Fleet::start().await;
    let config = fleet.daemon.config_dir();
    write(config.join("brief-templates"), "{% block operating_instructions %}{{ super() }}\n- Answer in French.{% endblock %}");
    write(
        config.join("projects/app/brief-templates"),
        "{% block delivery %}{{ super() }}\n\nAsk before you end it, {{ role }}.{% endblock %}",
    );
    assert_shown!("overridden", fleet.prompt(talk("app")).await);
}

// The skill a conversation's prompt names is one its crew is given, unless its project says not.
#[tokio::test(start_paused = true)]
async fn a_conversations_crew_has_the_skill_its_prompt_names() {
    let fleet = Fleet::start().await;
    let skills = async |project: &str, skills: Vec<String>| {
        let intent = ConvoyStartIntent { skills, name: Some(project.into()), ..talk(project) };
        let started = fleet.daemon.execute(CommandAction::ConvoyStart { intent: Box::new(intent) }).await;
        let CommandValue::ConvoyStarted { .. } = &started else { panic!("{started:?}") };
        let convoy = fleet.daemon.convoy_of(project);
        convoy.workflow().vessels[0].crew[0].skills.selected.iter().map(|skill| skill.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(skills("chats", Vec::new()).await, ["flotilla-commands"]);
    assert_eq!(skills("app", vec!["-flotilla-commands".into()]).await, Vec::<String>::new());
}
