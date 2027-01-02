//! The pages of change requests and issues, as flotillad serves them: its own
//! tables over its main socket, read as Wheelhouse reads a fleet.
#![cfg(target_os = "linux")]

use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use binnacle_described_http::Endpoint;
use flotilla_daemon_testkit::daemon::{ForgeTransport, MainSocket, TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{dispatch, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_fake_forge::{github::GitHub, FakeForge, ForgeSettings, InProcessClient, NewIssue, RepoRef, SystemClock};
use flotilla_protocol::{commands::CommandValue, CommandAction, IssueSelector, IssueSource};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner};
use flotilla_resources::{
    CredentialConsumer, CredentialLifecycle, CredentialSource, CredentialSpec, CredentialSpecSpec, Forge, ForgeKind, ForgeSpec,
    IssueSourceBindingSpec, Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec,
};
use wheelhouse_core::presentation::PlacementNode;
use wheelhouse_core::sidebar::{Action, HostEffect};
use wheelhouse_core::{EntityRef, Sidebar};
use wheelhouse_tables_http::ServedProvider;

const TEMPLATE: &str = include_str!("../../../data/sidebar/daily-driver.kdl");
const PROVIDER: &str = "fleet";

struct Desk {
    provider: ServedProvider,
    woken: Arc<Mutex<Receiver<()>>>,
    sidebar: Sidebar,
    now: u64,
    _serving: MainSocket,
    _dir: tempfile::TempDir,
}

impl Desk {
    fn reading(daemon: &TestDaemon) -> Desk {
        let dir = tempfile::Builder::new().prefix("wh-").tempdir_in("/tmp").unwrap();
        let socket = dir.path().join("flotilla.sock");
        let serving = daemon.serve_socket(&socket);
        let (wake, woken) = channel();
        let wake = Mutex::new(wake);
        let wake = Box::new(move || {
            let _ = wake.lock().unwrap().send(());
        });
        let provider = ServedProvider::start(Endpoint::Unix(socket), wake).unwrap();
        Desk {
            provider,
            woken: Arc::new(Mutex::new(woken)),
            sidebar: Sidebar::new(TEMPLATE).unwrap(),
            now: 1,
            _serving: serving,
            _dir: dir,
        }
    }

    /// What pressing `entity` comes to, once it comes to `wanted`.
    async fn press_until(&mut self, entity: &EntityRef, wanted: &HostEffect) {
        let mut last = vec![];
        for _ in 0..1_000 {
            self.read();
            last = self.sidebar.dispatch(Action::Activate { entity: entity.clone() }).unwrap();
            if last == [wanted.clone()] {
                return;
            }
            self.wait().await;
        }
        panic!("pressing {entity:?} came to {last:?}, not {wanted:?}");
    }

    /// Returns once `entity` is under `parent` in the sidebar.
    async fn shows_under(&mut self, parent: &EntityRef, entity: &EntityRef) {
        fn holds(nodes: &[Rc<PlacementNode>], parent: &EntityRef, entity: &EntityRef) -> bool {
            nodes.iter().any(|node| {
                let here = &node.entity == parent && node.children.iter().any(|child| &child.entity == entity);
                here || holds(&node.children, parent, entity)
            })
        }
        for _ in 0..1_000 {
            self.read();
            if self.sidebar.snapshot().surface.sections.iter().any(|section| holds(&section.nodes, parent, entity)) {
                return;
            }
            self.wait().await;
        }
        panic!("{entity:?} isn't under {parent:?}");
    }

    fn read(&mut self) {
        self.now += 1;
        let patches = self.provider.poll();
        self.sidebar.apply(self.now, PROVIDER, patches).unwrap();
    }

    /// What is read comes in real time, which the daemon's clock waits for.
    async fn wait(&self) {
        let woken = self.woken.clone();
        let _ = tokio::task::spawn_blocking(move || woken.lock().unwrap().recv_timeout(Duration::from_millis(5))).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn forge(id: &str, kind: ForgeKind, host: &str, https_url: &str) -> ForgeSpec {
    ForgeSpec::builder()
        .forge_id(id.into())
        .kind(kind)
        .hosts([host.to_owned()].into())
        .https_url(https_url.into())
        .git_ssh_host(host.into())
        .build()
}

/// Declares project `app` on a GitHub repository and on one of the Forgejo at
/// `lab`, its issues those of both.
async fn declare_app(daemon: &TestDaemon, lab: &str) {
    let (mut repositories, mut sources) = (vec![], vec![]);
    for forge in
        [forge("github", ForgeKind::Github, "github.com", "https://github.com"), forge("lab", ForgeKind::Forgejo, "lab.example", lab)]
    {
        daemon.apply::<Forge>(&forge.forge_id, forge.clone()).await;
        let spec = RepositorySpec::remote(format!("{}/acme/app", forge.https_url)).unwrap().on_forge(&forge).unwrap();
        daemon.apply::<Repository>(&spec.key().to_string(), spec.clone()).await;
        repositories.push(ProjectRepositorySpec::builder().repo(spec.key()).default_branch("main".into()).build());
        let source = IssueSource { service: forge.https_url.clone(), scope: "acme/app".into() };
        sources.push(IssueSourceBindingSpec { alias: Some(forge.forge_id.clone()), ..source.into() });
    }
    let project = ProjectSpec::builder()
        .display_name("App".into())
        .default_workflow_ref("single-agent".into())
        .repositories(repositories)
        .issue_source_bindings(sources)
        .build();
    daemon.apply::<Project>("app", project).await;
}

/// Starts a convoy of `app` on `issues`, each of the Forge it is named with.
/// Gives its name.
async fn start_on(daemon: &TestDaemon, role: &str, issues: Vec<(&str, u64)>) -> String {
    let mut start = dispatch(role, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { panic!("{start:?}") };
    intent.project_ref = "app".into();
    intent.issues = issues.into_iter().map(|(forge, id)| IssueSelector::Alias { alias: forge.into(), id: id.to_string() }).collect();
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    daemon.convoy_of(role).launch.name
}

async fn link(daemon: &TestDaemon, convoy: &str, reference: &str) {
    let link = CommandAction::ConvoyLink { namespace: Some(NAMESPACE.into()), name: convoy.into(), reference: reference.into() };
    assert_eq!(daemon.execute(link).await, CommandValue::Ok, "{reference}");
}

fn on(forge: &str, kind: &str, number: u32) -> EntityRef {
    EntityRef::new(PROVIDER, kind, format!("forge:{forge}/repo:acme%2Fapp/{kind}:{number}"))
}

/// Each opens at its page under its Forge's own address, on GitHub and on
/// Forgejo, and at a new address once the Forge has one.
#[tokio::test(start_paused = true)]
async fn change_requests_and_issues_open_at_their_forges_page() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    declare_app(&daemon, "https://lab.example/root").await;
    let convoy = start_on(&daemon, "links", vec![]).await;
    for reference in ["github:acme/app!5", "github:acme/app#7", "lab:acme/app!1", "lab:acme/app#2"] {
        link(&daemon, &convoy, reference).await;
    }
    let mut desk = Desk::reading(&daemon);

    for (entity, url) in [
        (on("github", "cr", 5), "https://github.com/acme/app/pull/5"),
        (on("github", "issue", 7), "https://github.com/acme/app/issues/7"),
        (on("lab", "cr", 1), "https://lab.example/root/acme/app/pulls/1"),
        (on("lab", "issue", 2), "https://lab.example/root/acme/app/issues/2"),
    ] {
        desk.press_until(&entity, &HostEffect::OpenUrl { url: url.into() }).await;
        let copied = desk.sidebar.dispatch(Action::CopySubjectUrl { entity }).unwrap();
        assert_eq!(copied, [HostEffect::CopyUrl { url: url.into() }]);
    }
    let moved = forge("lab", ForgeKind::Forgejo, "lab.example", "https://moved.example/");
    daemon.apply::<Forge>("lab", moved).await;
    let url = "https://moved.example/acme/app/issues/2".into();
    desk.press_until(&on("lab", "issue", 2), &HostEffect::OpenUrl { url }).await;
}

/// The host's `gh`, answered by a stand-in for GitHub, and its `git`.
struct HostCommands(GitHub);

#[async_trait]
impl CommandRunner for HostCommands {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        let answer = self.run_output(cmd, args, cwd, label).await?;
        if answer.exit_code == Some(0) {
            Ok(answer.stdout)
        } else {
            Err(answer.stderr)
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], _: &Path, _: &ChannelLabel) -> Result<CommandOutput, String> {
        let printed = |stdout: &str| CommandOutput { stdout: stdout.into(), stderr: String::new(), exit_code: Some(0) };
        match cmd {
            "gh" => {
                let answer = self.0.gh(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>());
                Ok(CommandOutput { stdout: answer.stdout, stderr: answer.stderr, exit_code: Some(answer.exit_code) })
            }
            "git" if args == ["--version"] => Ok(printed("git version 2.43.0")),
            "git" if args.contains(&"ls-remote") => Ok(printed("ref: refs/heads/main\tHEAD\n")),
            _ => Err(format!("{cmd} {args:?} isn't here")),
        }
    }

    async fn exists(&self, cmd: &str, _: &[&str]) -> bool {
        matches!(cmd, "gh" | "git")
    }
}

/// The issues a convoy was started on are on its row and open at their
/// Forge's page, with nothing linked since: GitHub's, and a Forgejo's under
/// the path it is served at.
#[tokio::test(start_paused = true)]
async fn an_issue_a_convoy_was_started_on_opens_at_its_forges_page() {
    const TOKEN: &str = "lab-token";
    let fake = Arc::new(FakeForge::new("https://lab.example", Arc::new(SystemClock)));
    let mut issues = vec![];
    for (forge, before) in [("github", 6), ("lab", 1)] {
        fake.add_forge(forge, ForgeSettings { token: TOKEN.into(), login: "daemon".into() }).unwrap();
        let repository = RepoRef::new(forge, "acme", "app");
        fake.seed_repository(&repository, "main").unwrap();
        for _ in 0..before {
            fake.create_issue(&repository, issue("Another")).unwrap();
        }
        issues.push((forge, fake.create_issue(&repository, issue("The last line is lost")).unwrap().number));
    }
    assert_eq!(issues, [("github", 7), ("lab", 2)]);
    let lab = fake.service_url("lab");
    let forges = ForgeTransport {
        http: Arc::new(InProcessClient::new(fake.clone())),
        commands: Arc::new(HostCommands(GitHub::new(fake, "github"))),
    };
    let daemon = TestDaemon::builder()
        .agent("turn_delay_ms = 86400000")
        .settings("host_name = \"desk\"\n\n[credentials.forgejo]\nlab = \"lab-daemon\"\n")
        .forges(forges)
        .start()
        .await;
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    std::fs::write(&token, TOKEN).unwrap();
    declare_app(&daemon, &lab).await;
    let credential = CredentialSpecSpec::builder()
        .consumer(CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "daemon".into() })
        .source(CredentialSource::File { path: token.to_string_lossy().into_owned().into() })
        .lifecycle(CredentialLifecycle::Static)
        .build();
    daemon.apply::<CredentialSpec>("lab-daemon", credential).await;
    start_on(&daemon, "fix", issues).await;
    let row = &daemon.rows("convoys", "").await[0];
    let convoy = EntityRef::new(PROVIDER, "convoy", row["address"].as_str().expect("its address"));
    let mut desk = Desk::reading(&daemon);

    for (entity, url, caption) in [
        (on("github", "issue", 7), "https://github.com/acme/app/issues/7", "acme/app#7"),
        (on("lab", "issue", 2), "https://lab.example/lab/acme/app/issues/2", "acme/app#2"),
    ] {
        desk.press_until(&entity, &HostEffect::OpenUrl { url: url.into() }).await;
        desk.shows_under(&convoy, &entity).await;
        assert_eq!(desk.sidebar.detail_card(&entity).expect("its card").label, caption);
    }
    let (_, mut on_its_card) = desk.provider.about(&convoy.kind, &convoy.id);
    on_its_card.sort();
    assert_eq!(on_its_card, ["issue #2", "issue #7"]);
}

fn issue(title: &str) -> NewIssue {
    NewIssue { title: title.into(), body: String::new(), labels: vec![], assignees: vec![], user: None }
}

/// Pressing one whose Forge isn't declared says so, until it is.
#[tokio::test(start_paused = true)]
async fn an_issue_whose_forge_isnt_declared_says_so() {
    let daemon = TestDaemon::builder().agent("turn_delay_ms = 86400000").start().await;
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    link(&daemon, &convoy, "acme/app#4").await;
    let mut desk = Desk::reading(&daemon);
    let text = "No page to open for acme/app#4: flotilla declares no GitHub or Forgejo Forge named \"github\"".into();
    desk.press_until(&on("github", "issue", 4), &HostEffect::Say { text }).await;

    daemon.apply::<Forge>("github", forge("github", ForgeKind::Github, "github.com", "https://github.com")).await;
    let url = "https://github.com/acme/app/issues/4".into();
    desk.press_until(&on("github", "issue", 4), &HostEffect::OpenUrl { url }).await;
}
