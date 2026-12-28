//! A convoy's branch is checked at `convoy start` (#4840): a branch admission generates is fresh,
//! never one a change request or a checkout already holds, and an explicit `--branch` that one
//! holds is refused there, naming it, rather than admitted only to fail at its checkout.

use flotilla_resources::convoy_reads::ConvoyRead;
use std::{collections::BTreeSet, sync::Arc};

use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_fake_forge::recorded::ManualClock;
use flotilla_fake_forge::{FakeForge, ForgeSettings, InProcessClient, NewIssue, NewPull, RepoRef};
use flotilla_protocol::{commands::CommandValue, CommandAction, ConvoyAutoAttach, ConvoyStartIntent, IssueSelector};
use flotilla_resources::{
    ConvoyPhase, CredentialConsumer, CredentialLifecycle, CredentialSource, CredentialSpec, CredentialSpecSpec, Forge, ForgeKind,
    ForgeSpec, IssueSourceBindingSpec, Project, ProjectRepositorySpec, ProjectSpec, Repository, RepositorySpec, ResourceObject,
};

use crate::dummy_fleet_writes::{ForgeCommands, ForgeHttp, Outbound, LAB_TOKEN};

/// A daemon whose project `app` works on one repository of a Forgejo forge, which also holds its
/// issues: the strict fake forge, behind the real Forgejo providers.
pub(crate) struct Lab {
    pub(crate) daemon: TestDaemon,
    forge: Arc<FakeForge>,
    repository: RepoRef,
    issue: u64,
    _token: tempfile::TempDir,
}

impl Lab {
    pub(crate) async fn start() -> Lab {
        let token = tempfile::tempdir().expect("tempdir");
        let token_path = token.path().join("lab-token");
        std::fs::write(&token_path, format!("{LAB_TOKEN}\n")).expect("token");
        let forge = Arc::new(FakeForge::new("https://lab.example", Arc::new(ManualClock::new(flotilla_resources::clock::now()))));
        forge.add_forge("lab", ForgeSettings { token: LAB_TOKEN.into(), login: "daemon".into() }).expect("lab forge");
        let repository = RepoRef::new("lab", "acme", "app");
        forge.seed_repository(&repository, "main").expect("lab repository");
        let issue = create_issue(&forge, &repository, "Trial tree");
        let outbound = Arc::new(Outbound::default());
        let transport = ForgeTransport {
            http: Arc::new(ForgeHttp { outbound: Arc::clone(&outbound), forge: InProcessClient::new(Arc::clone(&forge)) }),
            commands: Arc::new(ForgeCommands { outbound }),
        };
        let daemon = TestDaemon::builder()
            .settings("host_name = \"rehearsal\"\n\n[credentials.forgejo]\nlab = \"lab-daemon\"\n")
            .forges(transport)
            .start()
            .await;
        let lab = ForgeSpec::builder()
            .forge_id("lab".into())
            .kind(ForgeKind::Forgejo)
            .hosts(BTreeSet::from(["lab.example".into()]))
            .https_url(forge.service_url("lab"))
            .git_ssh_host("lab.example".into())
            .build();
        daemon.apply::<Forge>("lab", lab.clone()).await;
        let spec = RepositorySpec::remote(format!("{}/acme/app", lab.https_url)).expect("remote").on_forge(&lab).expect("identity");
        let key = spec.key();
        daemon.apply::<Repository>(&key.to_string(), spec).await;
        let credential = CredentialSpecSpec::builder()
            .consumer(CredentialConsumer::Forgejo { forge_ref: "lab".into(), username: "daemon".into() })
            .source(CredentialSource::File { path: token_path.to_string_lossy().into_owned().into() })
            .lifecycle(CredentialLifecycle::Static)
            .build();
        daemon.apply::<CredentialSpec>("lab-daemon", credential).await;
        let source = flotilla_protocol::IssueSource { service: lab.https_url.clone(), scope: "acme/app".into() };
        let project = ProjectSpec::builder()
            .display_name("App".into())
            .default_workflow_ref(CrewMix::Coder.workflow_name().into())
            .repositories(vec![ProjectRepositorySpec::builder().repo(key.clone()).build()])
            .issue_source_bindings(vec![IssueSourceBindingSpec { alias: Some("lab".into()), ..source.into() }])
            .build();
        daemon.apply::<Project>("app", project).await;
        let resolved = |repository: &ResourceObject<Repository>| {
            repository.metadata.name == key.to_string() && repository.status.as_ref().is_some_and(|status| status.default_branch.is_some())
        };
        daemon.wait("the lab repository's default branch", resolved).await;
        Lab { daemon, forge, repository, issue, _token: token }
    }

    /// Another issue on the lab forge: its number.
    pub(crate) fn create_issue(&self, title: &str) -> u64 {
        create_issue(&self.forge, &self.repository, title)
    }

    /// `convoy start` in project `app` on the lab issue, named `name`, on `branch` if one is given.
    async fn start_convoy(&self, name: &str, branch: Option<&str>) -> CommandValue {
        let intent = ConvoyStartIntent::builder()
            .project_ref("app".into())
            .name(name.into())
            .maybe_branch(branch.map(str::to_owned))
            .issues(vec![IssueSelector::Id(self.issue.to_string())])
            .workflow_ref(CrewMix::Coder.workflow_name().into())
            .placement_policy(DUMMY_FULFILMENT_KIND.into())
            .auto_attach(ConvoyAutoAttach::Never)
            .build();
        self.daemon.execute(CommandAction::ConvoyStart { intent: Box::new(intent) }).await
    }

    /// The branch of the convoy of role `name`.
    async fn branch_of(&self, name: &str) -> String {
        let convoys = self.daemon.convoys();
        let convoy = convoys.into_iter().find(|convoy| convoy.role() == name).unwrap_or_else(|| panic!("no convoy {name}"));
        convoy.launch.admission.as_ref().expect("started").r#ref.clone().expect("a branch")
    }

    /// A change request from `branch` into `main`, merged.
    fn merged_change_request(&self, branch: &str) -> u64 {
        let pull = NewPull {
            head: branch.into(),
            base: "main".into(),
            title: "Earlier work".into(),
            body: String::new(),
            user: None,
            draft: false,
        };
        let number = self.forge.create_pull(&self.repository, pull).expect("pull request").number;
        self.forge.merge(&self.repository, number, "merge", None).expect("merged");
        number
    }
}

fn create_issue(forge: &FakeForge, repository: &RepoRef, title: &str) -> u64 {
    let issue = NewIssue { title: title.into(), body: String::new(), labels: Vec::new(), assignees: Vec::new(), user: None };
    forge.create_issue(repository, issue).expect("lab issue").number
}

fn started(value: &CommandValue) {
    assert!(matches!(value, CommandValue::ConvoyStarted { .. }), "{value:?}");
}

// #4840: two starts on one issue guess the same branch. Once the first's change request has merged
// from it, the second start is given a branch of its own, rather than the merged one, which its
// checkout would refuse after it was admitted.
#[tokio::test(start_paused = true)]
async fn a_second_start_on_an_issue_whose_branch_merged_is_given_a_fresh_branch() {
    let lab = Lab::start().await;
    started(&lab.start_convoy("first", None).await);
    let guessed = lab.branch_of("first").await;
    let abandon = CommandAction::ConvoyAbandon { namespace: None, name: first_name(&lab).await, reason: "superseded".into() };
    assert!(matches!(lab.daemon.execute(abandon).await, CommandValue::ConvoyAbandoned { .. }));
    lab.merged_change_request(&guessed);

    started(&lab.start_convoy("second", None).await);
    let fresh = lab.branch_of("second").await;
    assert_ne!(fresh, guessed, "the merged branch is not guessed again");
    assert!(fresh.starts_with(&guessed), "the fresh branch keeps the guess it is made from: {fresh}");
}

async fn first_name(lab: &Lab) -> String {
    let convoys = lab.daemon.convoys();
    convoys.into_iter().find(|convoy| convoy.role() == "first").expect("first convoy").launch.name
}

// #4840: an explicit branch a change request was made from is refused at `convoy start`, naming
// that change request, and no convoy is made to fail at its checkout later.
#[tokio::test(start_paused = true)]
async fn an_explicit_branch_a_change_request_holds_is_refused_naming_it() {
    let fleet = TestDaemon::builder().start().await;
    let first = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy("the first convoy landed", in_phase(&first, ConvoyPhase::Landed)).await;
    // Its coder's change request, merged, came from the branch its crew worked on.
    let merged = format!("dummy/{first}/coder");
    let CommandAction::ConvoyStart { mut intent } = catalog::dispatch("second", CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)
    else {
        panic!("dispatch starts a convoy");
    };
    intent.branch = Some(merged.clone());
    let refused = fleet.execute(CommandAction::ConvoyStart { intent }).await;
    let CommandValue::Error { message } = refused else { panic!("a colliding branch is refused: {refused:?}") };
    assert!(message.contains(&format!("branch `{merged}`")) && message.contains("merged change request #1"), "{message}");
    assert!(fleet.convoys().iter().all(|convoy| convoy.role() != "second"), "no convoy was made");
}

// #4840: a convoy that fails after it was admitted stays in `convoy list` with why, once it has
// retired, rather than leaving it.
#[tokio::test(start_paused = true)]
async fn a_convoy_that_failed_after_admission_stays_listed_with_its_reason() {
    let fleet = TestDaemon::builder().start().await;
    fleet.vendor().refuse_provisioning(true);
    let failed = fleet.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    fleet.wait_convoy("the convoy failed", in_phase(&failed, ConvoyPhase::Failed)).await;
    // Its environment, refused, holds it until the vendor answers again; then it retires.
    fleet.vendor().refuse_provisioning(false);
    // Retired, it leaves the convoys' listing, which `convoy list` is drawn from. A read by name
    // still finds a retired launch, so `wait_gone` cannot tell; its log says it retired.
    fleet.wait_logged("convoy", &failed, "Retired").await;
    assert!(fleet.convoys().iter().all(|convoy| convoy.launch.name != failed), "retired, it is not listed");
    let CommandValue::FleetList(list) = fleet.execute(CommandAction::QueryFleetList { project: None, crew_id: None, convoy: None }).await
    else {
        panic!("a fleet list");
    };
    let row = list.rows.iter().find(|row| row.convoy_ref.as_deref() == Some(failed.as_str()));
    let row = row.unwrap_or_else(|| panic!("the failed convoy is listed: {:?}", list.rows));
    assert!(row.crew_state.starts_with("failed: ") && row.crew_state.contains("dummy vendor refuses to provision"), "{row:?}");
}

fn in_phase<'a>(name: &'a str, phase: ConvoyPhase) -> impl Fn(&ConvoyRead) -> bool + 'a {
    move |convoy| convoy.launch.name == name && convoy.phase == phase
}
