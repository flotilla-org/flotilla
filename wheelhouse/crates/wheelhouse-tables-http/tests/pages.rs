//! The pages of change requests and issues, as flotillad serves them: its own
//! tables over its main socket, read as Wheelhouse reads a fleet.
#![cfg(target_os = "linux")]

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use binnacle_described_http::Endpoint;
use flotilla_daemon_testkit::daemon::{MainSocket, TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::{dispatch, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction, IssueSource};
use flotilla_resources::{
    Forge, ForgeKind, ForgeSpec, IssueSourceBindingSpec, Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec,
};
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
            self.now += 1;
            let patches = self.provider.poll();
            self.sidebar.apply(self.now, PROVIDER, patches).unwrap();
            last = self.sidebar.dispatch(Action::Activate { entity: entity.clone() }).unwrap();
            if last == [wanted.clone()] {
                return;
            }
            // What is read comes in real time, which the daemon's clock waits for.
            let woken = self.woken.clone();
            let _ = tokio::task::spawn_blocking(move || woken.lock().unwrap().recv_timeout(Duration::from_millis(5))).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("pressing {entity:?} came to {last:?}, not {wanted:?}");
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
    let (mut repositories, mut sources) = (vec![], vec![]);
    for forge in [
        forge("github", ForgeKind::Github, "github.com", "https://github.com"),
        forge("lab", ForgeKind::Forgejo, "lab.example", "https://lab.example/root"),
    ] {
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
    let mut start = dispatch("links", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND);
    let CommandAction::ConvoyStart { intent } = &mut start else { panic!("{start:?}") };
    intent.project_ref = "app".into();
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let convoy = daemon.convoy_of("links").launch.name;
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
