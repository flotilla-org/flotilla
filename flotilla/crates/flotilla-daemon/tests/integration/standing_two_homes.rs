//! #4861: a standing role holds at most one live generation, whichever hosts admit it. kiwi and
//! udder each register wheelhouse, whose ops repository declares its standing governor, while
//! neither has heard of the other, so each is the project's home as it reads it and admits a
//! governor. Once linked they keep one, and a registration at one host while the role is rolled
//! at the other leaves one too. Every name the daemon prints of a generation names it back.

use flotilla_resources::convoy_reads::ConvoyRead;
use flotilla_resources::launch_name::LaunchName;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use flotilla_client::address_context::convoy_reference;
use flotilla_daemon_testkit::daemon::{ForgeTransport, Linked, TestDaemon, NAMESPACE};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::{Host, Repository, RepositorySpec, WorkflowTemplate};

use crate::standing_roles::{holds, role, role_row, roll};

const OPS: &str = "https://github.com/robert/ops";

/// The host's commands: Git runs, and `gh` is signed in and answers only a repository's default branch, `main`.
struct GitAndBranches(ProcessCommandRunner);

impl GitAndBranches {
    fn default_branch(args: &[&str]) -> Result<String, String> {
        match args {
            ["api", endpoint, "--jq", ".default_branch"] if endpoint.starts_with("repos/") => Ok("main\n".into()),
            ["auth", "status", ..] => Ok(String::new()),
            _ => Err(format!("gh {} is not answered here", args.join(" "))),
        }
    }
}

#[async_trait]
impl CommandRunner for GitAndBranches {
    async fn run(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<String, String> {
        match cmd {
            "git" => self.0.run(cmd, args, cwd, label).await,
            "gh" => Self::default_branch(args),
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn run_output(&self, cmd: &str, args: &[&str], cwd: &Path, label: &ChannelLabel) -> Result<CommandOutput, String> {
        match cmd {
            "git" => self.0.run_output(cmd, args, cwd, label).await,
            "gh" => Ok(match Self::default_branch(args) {
                Ok(stdout) => CommandOutput { stdout, stderr: String::new(), exit_code: Some(0) },
                Err(stderr) => CommandOutput { stdout: String::new(), stderr, exit_code: Some(1) },
            }),
            _ => Err(format!("{cmd} is not installed")),
        }
    }

    async fn exists(&self, cmd: &str, _args: &[&str]) -> bool {
        matches!(cmd, "git" | "gh")
    }
}

/// No forge answers over HTTP.
struct NoHttp;

#[async_trait]
impl HttpClient for NoHttp {
    async fn execute(&self, request: reqwest::Request, _label: &ChannelLabel) -> Result<http::Response<bytes::Bytes>, String> {
        Err(format!("{} {} is not available", request.method(), request.url()))
    }
}

async fn host(name: &str) -> TestDaemon {
    let commands = Arc::new(GitAndBranches(ProcessCommandRunner));
    let daemon = TestDaemon::builder()
        .settings(&format!("host_name = \"{name}\"\n"))
        .tender(true)
        .forges(ForgeTransport { http: Arc::new(NoHttp), commands })
        .start()
        .await;
    let mut standing = CrewMix::Coder.workflow(2);
    standing.exit = None;
    daemon.apply::<WorkflowTemplate>("wheelhouse-standing", standing.clone()).await;
    daemon.apply::<WorkflowTemplate>("wheelhouse-standing-next", standing).await;
    daemon
}

fn git(path: &Path, args: &[&str]) {
    let output = std::process::Command::new("git").arg("-C").arg(path).args(args).output().expect("git");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// A host's clone of the ops repository, declaring wheelhouse and its standing governor.
struct Ops(PathBuf);

impl Ops {
    fn new(path: PathBuf) -> Self {
        init_git_repo_with_remote(&path, OPS);
        let ops = Self(path);
        ops.commit(&[
            ("wheelhouse/project.yaml", &format!("name: wheelhouse\nmembers:\n  - alias: ops\n    url: {OPS}\n    roles: [code, ops]\n")),
            ("wheelhouse/governor.md", &governor("wheelhouse-standing")),
        ]);
        ops
    }

    fn commit(&self, files: &[(&str, &str)]) {
        for (file, contents) in files {
            let path = self.0.join(file);
            std::fs::create_dir_all(path.parent().expect("a file has a directory")).expect("directory");
            std::fs::write(path, contents).expect("file");
        }
        git(&self.0, &["add", "--all"]);
        git(&self.0, &["commit", "--quiet", "-m", "declare"]);
    }

    /// Records the clone's current commit as its last fetch of the remote's `main`, as a fetch does.
    fn fetched(&self) {
        git(&self.0, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    }

    fn target(&self) -> String {
        self.0.join("wheelhouse").to_string_lossy().into_owned()
    }
}

/// wheelhouse's standing governor, running `workflow`.
fn governor(workflow: &str) -> String {
    format!("---\nkind: ensure\nrole: governor\n---\nworkflow: {workflow}\nplacement: {DUMMY_FULFILMENT_KIND}\n")
}

async fn register(daemon: &TestDaemon, ops: &Ops) -> CommandValue {
    daemon.execute(CommandAction::ProjectRegister { target: ops.target() }).await
}

fn governs(convoy: &ConvoyRead) -> bool {
    holds(convoy, "wheelhouse", "governor")
}

fn live(convoy: &ConvoyRead) -> bool {
    !convoy.phase.is_terminal()
}

/// A generation: its record name and its home. Two homes number their launches apart, so their
/// generations may share a name.
type Generation = (String, String);

/// The live generations of the role `daemon` holds, every home's.
async fn live_generations(daemon: &TestDaemon) -> Vec<Generation> {
    let mut names: Vec<Generation> = daemon
        .convoys()
        .into_iter()
        .filter(|convoy| governs(convoy) && live(convoy))
        .map(|convoy| generation_of(daemon, &convoy))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The generation `convoy` is, as `daemon` holds it: its record name and its home.
fn generation_of(daemon: &TestDaemon, convoy: &ConvoyRead) -> Generation {
    let home = convoy.origin().map(str::to_owned).unwrap_or_else(|| daemon.home());
    (convoy.launch.name.clone(), home)
}

/// Waits at each of `daemons` until it holds a generation of the role that `wanted` selects,
/// live or ended as `live_wanted` asks.
async fn held_at(daemons: [&TestDaemon; 2], what: &str, live_wanted: bool, wanted: impl Fn(&Generation) -> bool) {
    for daemon in daemons {
        daemon
            .wait_convoy(what, |convoy: &ConvoyRead| {
                governs(convoy) && live(convoy) == live_wanted && wanted(&generation_of(daemon, convoy))
            })
            .await;
    }
}

/// The one live generation of the role both hosts hold, asserted.
async fn one_generation(a: &TestDaemon, b: &TestDaemon) -> Generation {
    let (at_a, at_b) = (live_generations(a).await, live_generations(b).await);
    assert_eq!(at_a.len(), 1, "one live generation at {}: {at_a:?}", a.host_name());
    assert_eq!(at_a, at_b, "both hosts hold the same live generation");
    at_a[0].clone()
}

async fn settle(a: &TestDaemon, b: &TestDaemon) {
    a.at_least(&b.written()).await;
    b.at_least(&a.written()).await;
}

// Behaviour (#4861, #4957): kiwi and udder each register wheelhouse and admit its governor before
// they are linked. Linked, they keep the earlier convoy and retire the later one. Then kiwi
// registers a changed governor while the role is rolled: the roll relaunches the crew in the
// convoy that holds the role, which remains the one open convoy, and stays so. That convoy is
// explained and abandoned by each name the daemon prints of it, the record a refusal lists and its
// canonical address; abandoned, it stays ended until it is rolled, which opens exactly one more.
#[tokio::test(start_paused = true)]
async fn a_standing_role_registered_and_rolled_from_two_hosts_keeps_one_open_convoy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (udder_ops, kiwi_ops) = (Ops::new(dir.path().join("udder").join("ops")), Ops::new(dir.path().join("kiwi").join("ops")));
    let udder = host("udder").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let kiwi = host("kiwi").await;

    for (daemon, ops) in [(&udder, &udder_ops), (&kiwi, &kiwi_ops)] {
        let registered = register(daemon, ops).await;
        assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "register at {}: {registered:?}", daemon.host_name());
    }
    let mut admitted = Vec::new();
    for daemon in [&udder, &kiwi] {
        let generation = daemon.wait_convoy("a governor admitted here", governs).await;
        let name = generation.launch.name;
        daemon
            .wait_convoy_named(&name, "the governor Active", |convoy: &ConvoyRead| convoy.phase == flotilla_resources::ConvoyPhase::Active)
            .await;
        admitted.push((name, daemon.home()));
    }

    TestDaemon::trust(&udder, &kiwi).await;
    settle(&udder, &kiwi).await;
    // The earlier of the two holds the role; the other is retired.
    held_at([&udder, &kiwi], "a superseded generation retired", false, |generation| admitted.contains(generation)).await;
    let kept = one_generation(&udder, &kiwi).await;
    assert!(admitted.contains(&kept), "{kept:?} is one of {admitted:?}");

    // kiwi registers a changed governor while the role is rolled, as `convoy roll --drifted` does.
    for ops in [&udder_ops, &kiwi_ops] {
        ops.commit(&[("wheelhouse/governor.md", &governor("wheelhouse-standing-next"))]);
    }
    let registered = register(&udder, &udder_ops).await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "{registered:?}");
    let (registered, rolled) = tokio::join!(register(&kiwi, &kiwi_ops), roll(&kiwi, "governor@wheelhouse"));
    assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "{registered:?}");
    if matches!(rolled, CommandValue::Error { .. }) {
        let (at_udder, at_kiwi) = (all_generations(&udder).await, all_generations(&kiwi).await);
        panic!("roll: {rolled:?}\nat udder {at_udder:?}\nat kiwi {at_kiwi:?}");
    }
    // The roll relaunches the role's crew in the convoy that holds it (#4957): no other is admitted.
    let CommandValue::ResourceReconciled { message, .. } = &rolled else { panic!("roll: {rolled:?}") };
    assert!(message.contains(&format!("relaunched convoy {} in place as launch ", kept.0)), "{message}");
    settle(&udder, &kiwi).await;
    let held = one_generation(&udder, &kiwi).await;
    assert_eq!(held, kept, "the rolled convoy keeps holding the role");
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(live_generations(&udder).await, std::slice::from_ref(&held), "the role stays held by one generation");
    assert_eq!(live_generations(&kiwi).await, std::slice::from_ref(&held), "the role stays held by one generation");

    // Each name printed of the generation names it back: its record, as a lookup refusal lists
    // it, and its canonical address, `governor%23<n>` under the project.
    let (generation, (held, _)) = (held.clone(), held);
    let n = LaunchName::parse(&held).expect("a launch is numbered").number;
    let address = format!("project:wheelhouse/convoy:governor%23{n}");
    for typed in [held.as_str(), address.as_str()] {
        let name = convoy_reference(typed).expect("a convoy reference");
        for daemon in [&udder, &kiwi] {
            let explained = daemon.execute(CommandAction::QueryExplainConvoy { namespace: None, name: name.clone() }).await;
            let CommandValue::ConvoyExplanation(explained) = explained else {
                panic!("explain {typed} at {}: {explained:?}", daemon.host_name())
            };
            assert_eq!((explained.role.as_str(), explained.phase.as_str()), ("governor", "Active"), "{typed} at {}", daemon.host_name());
        }
    }
    let name = convoy_reference(&address).expect("a convoy reference");
    let abandoned = kiwi.execute(CommandAction::ConvoyAbandon { namespace: None, name, reason: "exercise #4861".into() }).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "abandon {address}: {abandoned:?}");
    // It stays ended until a person rolls it; then one more is opened, and only one.
    held_at([&udder, &kiwi], "the abandoned generation ended", false, |ended| *ended == generation).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(live_generations(&udder).await, [] as [Generation; 0], "it stays ended");
    let opened = roll(&kiwi, "governor@wheelhouse").await;
    assert!(
        matches!(&opened, CommandValue::ResourceReconciled { message, .. } if message.contains("opened again as convoy")),
        "{opened:?}"
    );
    held_at([&udder, &kiwi], "the next generation", true, |next| *next != generation).await;
    assert_ne!(one_generation(&udder, &kiwi).await, generation, "a fresh generation holds the role");
}

/// Every generation of the role `daemon` holds, with its origin and phase, for a failure to show.
async fn all_generations(daemon: &TestDaemon) -> Vec<(String, Option<String>, flotilla_resources::ConvoyPhase)> {
    daemon
        .convoys()
        .into_iter()
        .filter(governs)
        .map(|convoy| {
            let origin = convoy.origin().map(str::to_owned);
            (convoy.launch.name, origin, convoy.phase)
        })
        .collect()
}

// Behaviour (#5633): a set the project's home did not take, its host cut off or on a build that
// refuses it, is sent again once that home links: a changed entry is then shown at the home, and
// nothing of the role ends meanwhile.
#[tokio::test(start_paused = true)]
async fn a_set_the_home_did_not_take_is_sent_again_once_it_links() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (udder_ops, kiwi_ops) = (Ops::new(dir.path().join("udder").join("ops")), Ops::new(dir.path().join("kiwi").join("ops")));
    let udder = host("udder").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let kiwi = host("kiwi").await;
    for (daemon, ops) in [(&udder, &udder_ops), (&kiwi, &kiwi_ops)] {
        let registered = register(daemon, ops).await;
        assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "register at {}: {registered:?}", daemon.host_name());
        let active = |convoy: &ConvoyRead| governs(convoy) && convoy.phase == flotilla_resources::ConvoyPhase::Active;
        daemon.wait_convoy("a governor Active here", active).await;
    }
    TestDaemon::trust(&udder, &kiwi).await;
    settle(&udder, &kiwi).await;
    held_at([&udder, &kiwi], "a superseded generation retired", false, |_| true).await;
    let kept = one_generation(&udder, &kiwi).await;

    TestDaemon::cut(&udder, &kiwi).await;
    for ops in [&udder_ops, &kiwi_ops] {
        ops.commit(&[("wheelhouse/governor.md", &governor("wheelhouse-standing-next"))]);
    }
    // The role's convoy is at the project's home; the other host reads the entry and sends it there.
    let (home, reader, ops) = if kept.1 == udder.home() { (&udder, &kiwi, &kiwi_ops) } else { (&kiwi, &udder, &udder_ops) };
    let sent = register(reader, ops).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(live_generations(&udder).await, std::slice::from_ref(&kept), "{sent:?}");
    TestDaemon::heal(&udder, &kiwi).await;
    let changes = serde_json::json!(["workflow: was wheelhouse-standing, now wheelhouse-standing-next"]);
    role_row(home, "governor", |row| row["standing.changes"] == changes).await;
    settle(&udder, &kiwi).await;
    assert_eq!(one_generation(&udder, &kiwi).await, kept);
}

/// The clone at `map` that declares wheelhouse, whose ops member is `reader`'s to read, from
/// `charter`, and the governor `charter` declares.
async fn bound_to(reader: &TestDaemon, map: PathBuf, charter: &Path) -> Ops {
    let bound = reader.list::<Host>().await.into_iter().find(|host| host.spec.display_name == reader.host_name().as_str());
    let bound = bound.expect("the reader's Host").metadata.name;
    let ops = Ops::new(map);
    let binding =
        format!("charter_store:\n      host: {bound}\n      source: {{kind: local_directory, directory: '{}'}}\n", charter.display());
    let declaration = format!("name: wheelhouse\nmembers:\n  - alias: ops\n    url: {OPS}\n    roles: [code, ops]\n    {binding}");
    ops.commit(&[("wheelhouse/project.yaml", &declaration)]);
    ops.fetched();
    ops
}

/// A workflow of the project's own.
const PATROL: &str = "---\nkind: workflow_template\nname: patrol\n---\nroles:\n  - role: walk\n    command: cargo test\n";

fn declare_in(charter: &Path, workflow: &str) {
    std::fs::create_dir_all(charter).expect("charter directory");
    std::fs::write(charter.join("governor.md"), governor(workflow)).expect("the governor's entry");
}

/// A refresh of wheelhouse asked at `daemon`: what changed, the lines under it, and why its roles were not applied.
async fn refresh(daemon: &TestDaemon) -> (Vec<String>, Vec<String>, Option<String>) {
    let refreshed = daemon.execute(CommandAction::ProjectRefresh { name: "wheelhouse".into() }).await;
    let CommandValue::ProjectRefreshed { changes, operational_entries, roles_unapplied, .. } = refreshed else {
        panic!("refresh at {}: {refreshed:?}", daemon.host_name())
    };
    (changes, operational_entries, roles_unapplied)
}

/// Every governor `daemon` holds open, by name.
async fn open_governors(daemon: &TestDaemon) -> Vec<String> {
    live_generations(daemon).await.into_iter().map(|(name, _)| name).collect()
}

/// udder, wheelhouse's home, and kiwi, which reads its charter, linked, with its governor open.
async fn home_and_reader(dir: &Path) -> (TestDaemon, TestDaemon, PathBuf) {
    let charter = dir.join("charter");
    declare_in(&charter, "wheelhouse-standing");
    let udder = host("udder").await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let kiwi = host("kiwi").await;
    let ops = bound_to(&kiwi, dir.join("udder").join("ops"), &charter).await;
    TestDaemon::trust(&udder, &kiwi).await;
    let registered = register(&udder, &ops).await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "{registered:?}");
    udder.wait_convoy("the governor kiwi read, open at udder", |convoy| governs(convoy) && live(convoy)).await;
    udder
        .wait::<Repository>("the ops repository's default branch", |repository| {
            repository.status.as_ref().is_some_and(|status| status.default_branch.is_some())
        })
        .await;
    // kiwi's passes over what was just written are done.
    settle(&udder, &kiwi).await;
    tokio::time::sleep(Duration::from_secs(30)).await;
    (udder, kiwi, charter)
}

// Behaviour (#5633): a refresh at a project's home has the host that reads its git read it again,
// and says what became of its standing roles: applied, or not sent, with that host and why. It
// never calls the project current when they were not read.
#[tokio::test(start_paused = true)]
async fn a_refresh_has_the_reading_host_send_the_roles_and_says_what_became_of_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (udder, kiwi, charter) = home_and_reader(dir.path()).await;
    let read = vec!["standing roles read again on kiwi and applied".to_owned()];
    assert_eq!(refresh(&udder).await, (Vec::new(), read.clone(), None));

    declare_in(&charter, "wheelhouse-standing-next");
    let changed = vec!["governor@wheelhouse: its settings changed".to_owned()];
    // Asked at the reader, it runs at the home all the same.
    assert_eq!(refresh(&kiwi).await, (changed, read.clone(), None));

    // A definition kiwi writes is told of once, and not when nothing changed.
    std::fs::write(charter.join("patrol.md"), PATROL).expect("the workflow's entry");
    assert_eq!(refresh(&udder).await, (vec!["WorkflowTemplate/patrol".to_owned()], read.clone(), None));
    assert_eq!(refresh(&udder).await, (Vec::new(), read.clone(), None));

    TestDaemon::cut(&udder, &kiwi).await;
    let (changes, entries, unapplied) = refresh(&udder).await;
    let unapplied = unapplied.expect("the roles were not read");
    assert!(changes.is_empty() && entries == [unapplied.clone()], "{changes:?} {entries:?}");
    assert!(unapplied.starts_with("standing roles not sent by kiwi, which reads them: "), "{unapplied}");
}

const MAP: &str = "https://github.com/robert/map";

/// `host`'s clone of the repository that declares wheelhouse, whose ops member is another.
fn map(dir: &Path, host: &str) -> Ops {
    let map = Ops(dir.join(host).join("map"));
    init_git_repo_with_remote(&map.0, MAP);
    let declaration = format!(
        "name: wheelhouse\nmembers:\n  - alias: map\n    url: {MAP}\n    roles: [code]\n  - alias: ops\n    url: {OPS}\n    roles: [ops]\n"
    );
    map.commit(&[("wheelhouse/project.yaml", &declaration)]);
    map.fetched();
    map
}

async fn registers(daemon: &TestDaemon, dir: &Path) {
    let registered = register(daemon, &map(dir, daemon.host_name().as_str())).await;
    assert!(matches!(registered, CommandValue::ProjectRegistered { .. }), "{registered:?}");
    tokio::time::sleep(Duration::from_secs(30)).await;
}

/// Has `daemon` hold the ops repository of wheelhouse, which declares no role yet, and register
/// wheelhouse, which it then reads.
async fn reads(daemon: &TestDaemon, dir: &Path) -> Ops {
    let ops = Ops(dir.join(daemon.host_name().as_str()).join("ops"));
    init_git_repo_with_remote(&ops.0, OPS);
    ops.commit(&[("README.md", "No roles.\n")]);
    ops.fetched();
    let tracked = daemon.execute(CommandAction::TrackRepoPath { path: ops.0.clone() }).await;
    assert!(!matches!(tracked, CommandValue::Error { .. }), "{tracked:?}");
    registers(daemon, dir).await;
    ops
}

/// Declares wheelhouse's governor at `home`, as the host `reader` reads it: what an earlier build's own
/// record of the role opens there. Its convoy there.
async fn opened_at(home: &TestDaemon, reader: &TestDaemon) -> String {
    let hosts = reader.list::<Host>().await;
    let host = hosts.into_iter().find(|host| host.spec.display_name == reader.host_name().as_str()).expect("the reader's Host");
    let governor = role("governor", "wheelhouse-standing-next", vec![RepositorySpec::remote(MAP).expect("map").key()]);
    let opened = CommandAction::StandingRolesDeclare {
        namespace: NAMESPACE.into(),
        project: "wheelhouse".into(),
        host: host.metadata.name,
        roles: vec![governor.into()],
    };
    let opened = home.execute(opened).await;
    assert!(matches!(&opened, CommandValue::StandingRolesDeclared { changes, .. } if changes.len() == 1), "{opened:?}");
    let [name] = &open_governors(home).await[..] else { panic!("the role is open") };
    name.clone()
}

/// Commits the governor to `ops`, kiwi's clone, or takes it out, and has a refresh at `home` read that.
async fn declares(home: &TestDaemon, ops: &Ops, governs: bool) {
    let entry = ops.0.join("governor.md");
    if governs {
        std::fs::write(entry, governor("wheelhouse-standing")).expect("the governor's entry");
    } else {
        std::fs::remove_file(entry).expect("the governor's entry");
    }
    ops.commit(&[]);
    ops.fetched();
    let (changes, entries, unapplied) = refresh(home).await;
    assert_eq!(unapplied, None, "{entries:?}");
    assert_eq!(entries, ["standing roles read again on kiwi and applied"]);
    assert!(changes.iter().any(|change| change.starts_with("governor@wheelhouse: ")), "{changes:?}");
}

// Behaviour (#5633): a project bound to no host is read by a host that registered it and holds its
// ops repository: a refresh at a home with no checkout of that has it read there.
#[tokio::test(start_paused = true)]
async fn a_refresh_finds_the_host_that_holds_an_unbound_projects_ops_repository() {
    let dir = tempfile::tempdir().expect("tempdir");
    let udder = host("udder").await;
    registers(&udder, dir.path()).await;
    let (.., unapplied) = refresh(&udder).await;
    let unread = "operational entries refused: an ops member has no local checkout on this host";
    assert_eq!(unapplied.as_deref(), Some(unread), "no host is known to read it");

    let kiwi = host("kiwi").await;
    let ops = reads(&kiwi, dir.path()).await;
    TestDaemon::trust(&udder, &kiwi).await;
    settle(&udder, &kiwi).await;
    declares(&udder, &ops, true).await;
    udder.wait_convoy("the governor", |convoy| governs(convoy) && convoy.here && live(convoy)).await;
}

// Behaviour (#5633): a home that loses what a set did there, as one put back on an earlier build
// does, is sent the set again when it answers anew: the role git no longer declares is closed, with
// no restart of the host that reads git.
#[tokio::test(start_paused = true)]
async fn a_home_that_comes_back_with_a_role_no_longer_declared_closes_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let udder = host("udder").await;
    registers(&udder, dir.path()).await;
    let kiwi = host("kiwi").await;
    let ops = reads(&kiwi, dir.path()).await;
    TestDaemon::trust(&udder, &kiwi).await;
    settle(&udder, &kiwi).await;
    declares(&udder, &ops, true).await;
    declares(&udder, &ops, false).await;
    assert_eq!(open_governors(&udder).await, [] as [String; 0]);

    let name = opened_at(&udder, &kiwi).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(open_governors(&udder).await, std::slice::from_ref(&name), "nothing sends the set while udder runs on");
    let udder = udder.restart().await;
    let closed = |convoy: &ConvoyRead| convoy.launch.name == name && !live(convoy);
    udder.wait_convoy("the role git does not declare, closed", closed).await;
    assert_eq!(open_governors(&udder).await, [] as [String; 0]);
}

/// udder, which is wheelhouse's home; porter, which registered it too and holds a governor of its
/// own; and kiwi, which reads its git, where no governor is declared. kiwi and each of the others
/// call and follow each other; porter and udder follow each other while the link returned is held.
/// The name of porter's governor.
async fn two_registered_and_a_reader(dir: &Path) -> ([TestDaemon; 3], Linked, String) {
    let udder = host("udder").await;
    registers(&udder, dir).await;
    // porter registers wheelhouse before it has heard of udder.
    let porter = host("porter").await;
    registers(&porter, dir).await;
    let own = opened_at(&porter, &porter).await;
    let kiwi = host("kiwi").await;
    let ops = reads(&kiwi, dir).await;
    TestDaemon::trust(&udder, &kiwi).await;
    TestDaemon::trust(&porter, &kiwi).await;
    let to_udder = TestDaemon::link(&porter, &udder).await;
    for (a, b) in [(&porter, &udder), (&porter, &kiwi), (&udder, &kiwi)] {
        settle(a, b).await;
    }
    ops.commit(&[("README.md", "Still no roles.\n")]);
    ops.fetched();
    let (_, entries, unapplied) = refresh(&udder).await;
    assert_eq!(entries, ["standing roles read again on kiwi"]);
    assert_eq!(unapplied, Some(lives_on("porter", &own, "it is no longer declared, but was not closed")));
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(open_governors(&porter).await, std::slice::from_ref(&own), "udder is the project's home, and closes only its own");
    ([udder, porter, kiwi], to_udder, own)
}

/// What a refresh says of wheelhouse's governor whose open convoy `name` lives on `host`.
fn lives_on(host: &str, name: &str, said: &str) -> String {
    format!(
        "governor@wheelhouse: {said}: its convoy {name} lives on {host}, which is not the project's home; run \
         `flotilla convoy abandon {name} --reason <why>`, then `flotilla project refresh wheelhouse`"
    )
}

/// Removes wheelhouse at `home`, which leaves the next copy's host its home.
async fn removed_at(home: &TestDaemon) {
    let removed = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "Project".into(),
        name: "wheelhouse".into(),
        replica_origin: None,
    };
    let removed = home.execute(removed).await;
    assert!(!matches!(removed, CommandValue::Error { .. }), "{removed:?}");
}

// Behaviour (#5633): a project whose home is now another host has its standing roles sent there,
// though git still says of them what the earlier home took.
#[tokio::test(start_paused = true)]
async fn a_project_whose_home_moved_has_its_roles_sent_to_the_new_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ([udder, porter, _kiwi], _to_udder, own) = two_registered_and_a_reader(dir.path()).await;
    removed_at(&udder).await;
    porter.wait_convoy_named(&own, "porter's governor closed", |convoy| convoy.here && !live(convoy)).await;
    assert_eq!(open_governors(&porter).await, [] as [String; 0]);
}

// Behaviour (#5633): a new home that hears of the move long after the host that reads git, and
// refused the set meanwhile, has it sent again once it hears.
#[tokio::test(start_paused = true)]
async fn a_new_home_that_hears_of_the_move_late_has_the_roles_sent_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ([udder, porter, kiwi], to_udder, own) = two_registered_and_a_reader(dir.path()).await;
    drop(to_udder);
    removed_at(&udder).await;
    settle(&udder, &kiwi).await;
    tokio::time::sleep(Duration::from_secs(10 * 60)).await;
    assert_eq!(open_governors(&porter).await, std::slice::from_ref(&own), "porter has not heard that it is the home");
    // Nothing links anew at kiwi, which has sent the set once and had it refused.
    let _to_udder = TestDaemon::link(&porter, &udder).await;
    porter.wait_convoy_named(&own, "porter's governor closed", |convoy| convoy.here && !live(convoy)).await;
    assert_eq!(open_governors(&porter).await, [] as [String; 0]);
}

// Behaviour (#5633): once a project's home has moved, its running role's convoy stays at the old
// home, and so does each workflow that home read. A refresh at the new home says what did not apply,
// where it lives and what to do, and those steps bring the role to the new home.
#[tokio::test(start_paused = true)]
async fn a_refresh_after_the_home_moved_says_what_stayed_behind_and_how_to_move_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let udder = host("udder").await;
    let declared = reads(&udder, dir.path()).await;
    let porter = host("porter").await;
    let ops = reads(&porter, dir.path()).await;
    declared.commit(&[("patrol.md", PATROL), ("governor.md", &governor("wheelhouse-standing"))]);
    declared.fetched();
    assert_eq!(refresh(&udder).await.2, None);
    udder.wait_convoy("udder's governor", |convoy| governs(convoy) && convoy.launch.started()).await;
    let [name] = &open_governors(&udder).await[..] else { panic!("the role is open") };
    TestDaemon::trust(&udder, &porter).await;
    settle(&udder, &porter).await;
    removed_at(&udder).await;
    settle(&udder, &porter).await;

    // porter's listing, which a command finds a convoy's home by, follows what it holds.
    tokio::time::sleep(Duration::from_secs(30)).await;

    // Git changes both, and porter, the home now, reads it.
    let walked_twice = PATROL.replace("cargo test", "cargo test --workspace");
    ops.commit(&[("patrol.md", &walked_twice), ("governor.md", &governor("wheelhouse-standing-next"))]);
    ops.fetched();
    let refreshed = || porter.execute(CommandAction::ProjectRefresh { name: "wheelhouse".into() });
    let refused = refreshed().await;
    let steps = "WorkflowTemplate wheelhouse--patrol is written only on udder, which read project wheelhouse's entries before this \
                 host: run `flotilla manifest delete WorkflowTemplate wheelhouse--patrol`, then `flotilla project refresh wheelhouse`";
    assert!(matches!(&refused, CommandValue::Error { message } if message.ends_with(steps)), "{refused:?}");
    let deleted = CommandAction::ResourceDelete {
        namespace: NAMESPACE.into(),
        kind: "WorkflowTemplate".into(),
        name: "wheelhouse--patrol".into(),
        replica_origin: None,
    };
    let deleted = porter.execute(deleted).await;
    assert!(!matches!(deleted, CommandValue::Error { .. }), "{deleted:?}");
    // porter asked for it, so its own tokens name what udder wrote.
    porter.at_least(&porter.written()).await;

    let (changes, _, unapplied) = refresh(&porter).await;
    assert!(changes.contains(&"WorkflowTemplate/patrol".to_owned()), "{changes:?}");
    assert_eq!(unapplied, Some(lives_on("udder", name, "its changed settings were not applied")));
    let abandoned = CommandAction::ConvoyAbandon { namespace: None, name: name.clone(), reason: "its project moved".into() };
    let abandoned = porter.execute(abandoned).await;
    assert!(!matches!(abandoned, CommandValue::Error { .. }), "{abandoned:?}");
    porter.wait_convoy_named(name, "udder's governor closed", |convoy| !live(convoy)).await;
    let (changes, _, unapplied) = refresh(&porter).await;
    assert_eq!(unapplied, None);
    let [opened] = &changes[..] else { panic!("{changes:?}") };
    assert!(opened.starts_with("governor@wheelhouse: opened convoy "), "{opened}");
    porter.wait_convoy("the governor at its new home", |convoy| governs(convoy) && convoy.here && live(convoy)).await;
}
