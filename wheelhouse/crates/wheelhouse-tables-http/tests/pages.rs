//! The pages of change requests and issues, as flotillad serves them: its own
//! tables over its main socket, read as Wheelhouse reads a fleet.
#![cfg(target_os = "linux")]

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use binnacle_described_http::Endpoint;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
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
}

impl Desk {
    fn reading(endpoint: Endpoint) -> Desk {
        let (wake, woken) = channel();
        let wake = Mutex::new(wake);
        let wake = Box::new(move || {
            let _ = wake.lock().unwrap().send(());
        });
        let provider = ServedProvider::start(endpoint, wake).unwrap();
        Desk { provider, woken: Arc::new(Mutex::new(woken)), sidebar: Sidebar::new(TEMPLATE).unwrap(), now: 1 }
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

/// Each opens at its page under its Forge's own address, on GitHub and on
/// Forgejo. Pressing one whose Forge isn't declared says so.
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
    // The last is in no repository flotilla knows, so its Forge is only a host.
    for reference in
        ["github:acme/app!5", "github:acme/app#7", "lab:acme/app!1", "lab:acme/app#2", "buoys/chart#4"]
    {
        let link = CommandAction::ConvoyLink { namespace: Some(NAMESPACE.into()), name: convoy.clone(), reference: reference.into() };
        assert_eq!(daemon.execute(link).await, CommandValue::Ok, "{reference}");
    }
    let dir = tempfile::Builder::new().prefix("wh-").tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("flotilla.sock");
    let _serving = daemon.serve_socket(&socket);
    let mut desk = Desk::reading(Endpoint::Unix(socket));
    let on = |forge: &str, repo: &str, kind: &str, number: u32| {
        EntityRef::new(PROVIDER, kind, format!("forge:{forge}/repo:{repo}/{kind}:{number}"))
    };

    for (entity, url) in [
        (on("github", "acme%2Fapp", "cr", 5), "https://github.com/acme/app/pull/5"),
        (on("github", "acme%2Fapp", "issue", 7), "https://github.com/acme/app/issues/7"),
        (on("lab", "acme%2Fapp", "cr", 1), "https://lab.example/root/acme/app/pulls/1"),
        (on("lab", "acme%2Fapp", "issue", 2), "https://lab.example/root/acme/app/issues/2"),
    ] {
        desk.press_until(&entity, &HostEffect::OpenUrl { url: url.into() }).await;
        let copied = desk.sidebar.dispatch(Action::CopySubjectUrl { entity }).unwrap();
        assert_eq!(copied, [HostEffect::CopyUrl { url: url.into() }]);
    }
    let text = "No page to open for buoys/chart#4: flotilla gives no address for it. Is its Forge, github.com, declared?".into();
    desk.press_until(&on("github.com", "buoys%2Fchart", "issue", 4), &HostEffect::Say { text }).await;
}
