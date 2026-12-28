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
use flotilla_daemon_testkit::daemon::{ForgeTransport, TestDaemon};
use flotilla_discovery_testkit::init_git_repo_with_remote;
use flotilla_dummy_fleet::catalog::{CrewMix, DUMMY_FULFILMENT_KIND};
use flotilla_protocol::{commands::CommandValue, CommandAction};
use flotilla_provider_runtime::{ChannelLabel, CommandOutput, CommandRunner, HttpClient, ProcessCommandRunner};
use flotilla_resources::WorkflowTemplate;

use crate::standing_roles::{holds, role_row, roll};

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
