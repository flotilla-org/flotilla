#![cfg(unix)]
//! A machine that uses a fleet's daemon and runs none: its home holds Tender
//! and `flotilla`. Each test runs the CLI as a person does.

use std::{
    collections::BTreeSet,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Output},
    time::Duration,
};

use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    tender::TestTender,
};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    DUMMY_AGENT_ADAPTER, SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{result_set::front_door_publication_name, table::Row, CommandAction, CommandValue, PrincipalRef};
use flotilla_resources::{
    convoy_reads::ConvoyRead, ConvoyPhase, FleetDesignation, FleetDesignationSpec, FleetPerson, FulfilmentKind, FulfilmentRealisation,
    Project, ProjectSpec, FLEET_DESIGNATION_NAME, TASK_WORKFLOW,
};
use serde_json::Value;
use tender_types::api::Instance;

/// A person's machine: a home directory, Tender when it runs one, and `FLOTILLA_DAEMON` when it is
/// set there.
struct Machine {
    home: tempfile::TempDir,
    tender: Option<TestTender>,
    daemon: Option<String>,
}

impl Machine {
    fn new() -> Self {
        Self { home: tempfile::Builder::new().prefix("fc").tempdir_in("/tmp").expect("a home"), tender: None, daemon: None }
    }

    fn with_tender() -> Self {
        let mut machine = Self::new();
        machine.tender = Some(TestTender::start(&machine.home.path().join("t")));
        machine
    }

    fn tender(&self) -> &TestTender {
        self.tender.as_ref().expect("this machine runs Tender")
    }

    /// Runs `flotilla` with `args` and none of the test's own environment, but for where a coverage
    /// build writes its profile: unset, that is the working directory, this home. The daemon
    /// answers while the blocking pool runs it.
    async fn run(&self, args: &[&str]) -> Output {
        let home = self.home.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla"));
        command.env_clear().env("HOME", home).env("TENDER_ROOT", home.join("t")).env("TMPDIR", home.join("t"));
        command.envs(std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile)));
        command.env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()));
        command.current_dir(home).args(args).envs(self.daemon.iter().map(|daemon| ("FLOTILLA_DAEMON", daemon)));
        tokio::task::spawn_blocking(move || command.output().expect("flotilla runs")).await.expect("the CLI")
    }

    /// What `flotilla --json` answers `args`, which must succeed.
    async fn json(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["--json"], args].concat()).await;
        let answer = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{args:?}: {answer}{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_str(&answer).unwrap_or_else(|error| panic!("{args:?}: {error}: {answer}"))
    }

    /// What `found` finds in the answer to `args`, asked again as the daemon's time passes.
    async fn once<T>(&self, args: &[&str], found: impl Fn(&Value) -> Option<T>) -> T {
        let mut answer = Value::Null;
        for _ in 0..600 {
            answer = self.json(args).await;
            if let Some(found) = found(&answer) {
                return found;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        panic!("{args:?} never answered it: {answer}");
    }

    /// How `args` are refused.
    async fn refusal(&self, args: &[&str]) -> String {
        let output = self.run(args).await;
        assert!(!output.status.success(), "{args:?} succeeded: {}", String::from_utf8_lossy(&output.stdout));
        String::from_utf8_lossy(&output.stderr).into_owned()
    }

    /// The files of this home, but for Tender's.
    fn files(&self) -> BTreeSet<String> {
        fn walk(root: &Path, dir: &Path, found: &mut BTreeSet<String>) {
            for entry in std::fs::read_dir(dir).expect("directory") {
                let path = entry.expect("entry").path();
                let name = path.strip_prefix(root).expect("below home").display().to_string();
                match path.is_dir() {
                    _ if name == "t" => {}
                    true => walk(root, &path, found),
                    false => {
                        found.insert(name);
                    }
                }
            }
        }
        let mut found = BTreeSet::new();
        walk(self.home.path(), self.home.path(), &mut found);
        found
    }
}

fn files<const N: usize>(names: [&str; N]) -> BTreeSet<String> {
    names.map(str::to_owned).into()
}

fn door(home: &Instance, daemon: &TestDaemon) -> String {
    format!("tender/{}:{}", home.fingerprint.0, front_door_publication_name("lab", &daemon.home()))
}

async fn list_members(daemon: &TestDaemon, homes: &[&Instance], people: &[(&str, &Instance)]) {
    let person =
        |(name, instance): &(&str, &Instance)| FleetPerson { name: (*name).to_owned(), instances: vec![instance.fingerprint.0.clone()] };
    let designation = FleetDesignationSpec {
        fleet: Some("lab".into()),
        project: catalog::FLEET_PROJECT.into(),
        image_cache: None,
        homes: homes.iter().map(|home| home.fingerprint.0.clone()).collect(),
        people: people.iter().map(person).collect(),
    };
    daemon.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
}

/// `args` run on `machine` once `done` holds of it: Tender comes to know a peer in real time.
async fn once(machine: &Machine, args: &[&str], done: impl Fn(&Output) -> bool) -> Output {
    let mut last = machine.run(args).await;
    for _ in 0..300 {
        if done(&last) {
            return last;
        }
        let _ = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(50))).await;
        last = machine.run(args).await;
    }
    panic!("{args:?} never did: {last:?}");
}

/// Once `machine`'s refusal of `args` says `text`.
async fn refused_with(machine: &Machine, args: &[&str], text: &str) -> String {
    let said = |output: &Output| String::from_utf8_lossy(&output.stderr).into_owned();
    said(&once(machine, args, |output| !output.status.success() && said(output).contains(text)).await)
}

/// A machine with Tender and nothing else, whose person the fleet of each of `homes` lists as
/// james, its Tender calling each home as given. No fleet is chosen there.
async fn james_at(homes: &[(&TestDaemon, &str)]) -> Machine {
    let machine = Machine::with_tender();
    let person = machine.tender().identity().await;
    for (daemon, name) in homes {
        let home = daemon.account_tender().identity().await;
        list_members(daemon, &[&home], &[("james", &person)]).await;
        daemon.account_tender().trust(&person, "studio").await;
        machine.tender().trust(&home, name).await;
        machine.tender().bound_to_front_door_of(&home).await;
    }
    machine
}

/// Starts task `name` on `kind` from `machine`, its worker running `script`: its record at `daemon`.
async fn start(machine: &Machine, daemon: &TestDaemon, name: &str, kind: &str, script: &str) -> ConvoyRead {
    let instruction = format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} {script}");
    let start = ["convoy", "start", "--project", catalog::FLEET_PROJECT, "--name", name, "--workflow", TASK_WORKFLOW, "--no-attach"];
    let how = ["--agent", DUMMY_AGENT_ADAPTER, "--fulfilment", kind, "--instruction", &instruction];
    machine.json(&[&start[..], &how[..]].concat()).await;
    daemon.wait_convoy("the convoy", |convoy| convoy.role() == name).await
}

// Behaviour: with nothing here but Tender and `flotilla`, and nothing set, a person the one fleet
// lists starts a convoy
// as themselves, lists it, answers its question and reads its result, the artifact written on this
// machine. Nothing of a daemon appears here.
#[tokio::test(start_paused = true)]
async fn a_listed_person_works_through_a_home_and_runs_no_daemon() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let machine = james_at(&[(&daemon, "kiwi")]).await;
    let convoy = start(&machine, &daemon, "asking", DUMMY_FULFILMENT_KIND, "reporter ask=Which-file?").await;
    assert_eq!(convoy.launch.admission.dispatching_principal_ref, PrincipalRef { namespace: NAMESPACE.into(), name: "james".into() });
    let name = convoy.launch.name;
    machine.once(&["convoy", "list"], |listed| listed.to_string().contains(&name).then_some(())).await;

    let waiting = |inbox: &Value| Some(inbox["items"].as_array()?.first()?["message"].as_str()?.to_owned());
    let message = machine.once(&["message", "inbox"], waiting).await;
    machine.json(&["message", "answer", &message, "Look in main.rs."]).await;
    let landed = |convoy: &ConvoyRead| convoy.name() == name && convoy.phase == ConvoyPhase::Landed;
    daemon.wait_convoy("the convoy landed", landed).await;
    let subject = format!("project:{}/convoy:{}", catalog::FLEET_PROJECT, name.replace('#', "%23"));
    let waited = machine.json(&["verb", "run", "convoy.wait", "--subject", &subject, "--timeout", "0"]).await;
    let report = &waited["outcomes"][0]["result"]["convoys"][0]["report"];
    let text = report["text"].as_str().unwrap_or_else(|| panic!("the report's text: {waited}"));
    assert!(text.contains("Look in main.rs."), "{text}");
    let artifact = report["artifact"].as_str().expect("the report's artifact");
    machine.json(&["artifact", "get", artifact, "--output", "report.md"]).await;
    assert_eq!(std::fs::read_to_string(machine.home.path().join("report.md")).expect("the report, here"), text);
    assert_eq!(machine.files(), files(["report.md"]));
}

// Behaviour: on the same machine, `flotilla attach` opens a convoy's session on this machine's own
// Tender Binding of it, and the person can abandon the convoy at its home.
#[tokio::test(start_paused = true)]
async fn a_listed_person_opens_a_terminal_through_a_home() {
    let sessions = tempfile::Builder::new().prefix("fs").tempdir_in("/tmp").expect("sessions directory");
    std::fs::create_dir_all(sessions.path().join("default")).expect("session daemon's directory");
    let _sessions = tokio::net::UnixListener::bind(sessions.path().join("default/socket")).expect("session daemon's socket");
    let root = format!("runtime_root = \"{}\"", sessions.path().display());
    let daemon = TestDaemon::builder().host_direct(true).tender(true).terminal(&root).start().await;
    let machine = james_at(&[(&daemon, "kiwi")]).await;
    // A cleat client that records what it was asked to open.
    let bin = machine.home.path().join("bin");
    std::fs::create_dir(&bin).expect("bin");
    std::fs::write(bin.join("cleat"), "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/opened\"\n").expect("cleat");
    std::fs::set_permissions(bin.join("cleat"), std::fs::Permissions::from_mode(0o755)).expect("executable");
    let kinds = daemon.list::<FulfilmentKind>().await;
    let kind = kinds.iter().find(|kind| kind.spec.realisation == FulfilmentRealisation::HostDirect).expect("the host-direct kind");
    let name = start(&machine, &daemon, "shown", &kind.metadata.name, "reporter ask=Shown?").await.launch.name;
    let openable = |row: &Row| row.get("openable").and_then(|value| value.as_str()) == Some("Realised");
    daemon.wait_row("the crew's terminal", "terminal_session", "", openable).await;
    daemon.wait_row("its agent session", "agent_session", "", |_| true).await;

    let attached = machine.run(&["attach", &name]).await;
    assert!(attached.status.success(), "attach: {}", String::from_utf8_lossy(&attached.stderr));
    let opened = std::fs::read_to_string(machine.home.path().join("opened")).expect("the client ran");
    let socket = opened.lines().nth(2).expect("the socket it opened");
    assert!(Path::new(socket).starts_with(&machine.tender().runtime), "{socket} is this machine's own Binding");

    // As Wheelhouse abandons a row's convoy: at the home the row names.
    let home = daemon.home();
    machine
        .json(&["host", &home, "convoy", "abandon", &format!("{name}@{}", catalog::FLEET_PROJECT), "--reason", "Dismissed from Wheelhouse"])
        .await;
    let abandoned = |convoy: &ConvoyRead| convoy.name() == name && convoy.phase == ConvoyPhase::Abandoned;
    daemon.wait_convoy("the convoy abandoned", abandoned).await;
    assert_eq!(machine.files(), files(["bin/cleat", "opened"]));
}

// Behaviour: two fleets of one name are two. With none chosen a command lists them, says how to
// choose and does nothing; `--fleet` or the default a person set chooses, and the command says which
// it acted on. `FLOTILLA_DAEMON` wins over the default, and a default that cannot be reached is an
// error, not a reason to use the other.
#[tokio::test(start_paused = true)]
async fn a_person_of_two_fleets_chooses_and_is_never_guessed_for() {
    let kiwi = TestDaemon::builder().tender(true).start().await;
    let feta = TestDaemon::builder().tender(true).start().await;
    let mut machine = james_at(&[(&kiwi, "kiwi"), (&feta, "feta")]).await;

    let listed = machine.json(&["fleet", "list"]).await;
    let names: Vec<_> = listed["fleets"].as_array().expect("fleets").iter().map(|fleet| fleet["name"].as_str().expect("name")).collect();
    assert_eq!(names, ["lab@feta", "lab@kiwi"]);
    let start =
        ["convoy", "start", "--project", catalog::FLEET_PROJECT, "--workflow", TASK_WORKFLOW, "--no-attach", "--instruction", "Look."];
    for args in [&start[..], &["convoy", "list"], &["--fleet", "lab", "convoy", "list"]] {
        let refused = machine.refusal(args).await;
        for said in ["lab@feta", "lab@kiwi", "--fleet", "flotilla fleet use"] {
            assert!(refused.contains(said), "{args:?}: {said}: {refused}");
        }
    }
    for daemon in [&kiwi, &feta] {
        assert!(daemon.convoys().iter().all(|convoy| convoy.launch.admission.dispatching_principal_ref.name != "james"), "one started");
    }
    let unknown = machine.refusal(&["fleet", "use", "prod"]).await;
    assert!(unknown.contains("prod") && machine.files().is_empty(), "{unknown}");

    machine.json(&["fleet", "use", "lab@kiwi"]).await;
    assert_eq!(machine.files(), files([".config/flotilla/config.toml"]));
    // Which fleet a command acted on: what it says, and the home whose record it read.
    let acted = |output: Output| {
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        (said, String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let (at_kiwi, at_feta) = ("held-by-kiwi", "held-by-feta");
    for (daemon, project) in [(&kiwi, at_kiwi), (&feta, at_feta)] {
        daemon.apply::<Project>(project, ProjectSpec::builder().display_name(project.to_owned()).repositories(vec![]).build()).await;
    }
    let projects = ["--json", "project", "list"];
    let (said, read) = acted(machine.run(&projects).await);
    assert!(said == "fleet: lab@kiwi" && read.contains(at_kiwi), "{said}: {read}");
    let (said, read) = acted(machine.run(&[&projects[..], &["--fleet", "lab@feta"]].concat()).await);
    assert!(said == "fleet: lab@feta" && read.contains(at_feta), "{said}: {read}");
    machine.daemon = Some(door(&feta.account_tender().identity().await, &feta));
    let (_, read) = acted(machine.run(&projects).await);
    assert!(read.contains(at_feta), "FLOTILLA_DAEMON wins: {read}");
    let refused = machine.refusal(&[&projects[..], &["--fleet", "lab@kiwi"]].concat()).await;
    assert!(refused.contains("FLOTILLA_DAEMON"), "never quietly the other: {refused}");
    machine.daemon = None;

    drop(kiwi);
    refused_with(&machine, &projects, "kiwi").await;
}

// Behaviour: a machine whose own flotillad is down has not thereby chosen the only other fleet it can
// use.
#[tokio::test(start_paused = true)]
async fn a_command_does_not_go_to_another_fleet_because_this_machines_is_down() {
    let kiwi = TestDaemon::builder().tender(true).start().await;
    let machine = james_at(&[(&kiwi, "kiwi")]).await;
    let config = machine.home.path().join(".config/flotilla");
    std::fs::create_dir_all(&config).expect("config directory");
    std::fs::write(config.join("daemon.toml"), "fleet = \"mine\"\n").expect("daemon.toml");
    let refused = machine.refusal(&["convoy", "list"]).await;
    assert!(refused.contains("mine: here (not reachable)") && refused.contains("lab: kiwi"), "{refused}");
    machine.json(&["convoy", "list", "--fleet", "lab"]).await;
    let refused = machine.refusal(&["convoy", "list", "--fleet", "mine"]).await;
    assert!(refused.contains("no flotillad runs"), "{refused}");
}

// Behaviour: a fleet's two homes, each listing the other, are one fleet: nothing needs choosing, and
// when the home in use goes, the other is used.
#[tokio::test(start_paused = true)]
async fn a_fleet_of_two_homes_is_one_and_either_serves() {
    let kiwi = TestDaemon::builder().tender(true).start().await;
    let feta = TestDaemon::builder().tender(true).start().await;
    let machine = james_at(&[(&kiwi, "kiwi"), (&feta, "feta")]).await;
    let person = machine.tender().identity().await;
    let homes = [&kiwi.account_tender().identity().await, &feta.account_tender().identity().await];
    for daemon in [&kiwi, &feta] {
        list_members(daemon, &homes, &[("james", &person)]).await;
    }
    // A home publishes its door again for the members it now lists, closed for a moment as it does.
    let listed = |output: &Output| serde_json::from_slice::<Value>(&output.stdout).unwrap_or_default();
    let one = once(&machine, &["--json", "fleet", "list"], |output| listed(output)["fleets"].as_array().map(Vec::len) == Some(1)).await;
    assert_eq!(listed(&one)["fleets"][0]["homes"].as_array().map(Vec::len), Some(2), "{one:?}");
    once(&machine, &["convoy", "list"], |output| output.status.success()).await;

    // Following each other, each home holds both designations, and goes by its own.
    let linked = TestDaemon::link(&kiwi, &feta).await;
    for daemon in [&kiwi, &feta] {
        let theirs = |row: &Row| row.get("resource.home").and_then(|home| home.as_str()) != Some(daemon.home().as_str());
        daemon.wait_row("the other home's designation", "fleet_designation_homes", "", theirs).await;
    }
    let one = once(&machine, &["--json", "fleet", "list"], |output| listed(output)["fleets"].as_array().map(Vec::len) == Some(1)).await;
    assert_eq!(listed(&one)["fleets"][0]["homes"].as_array().map(Vec::len), Some(2), "{one:?}");

    // Neither lists the other now: two fleets, whatever each holds of the other's designation.
    for (daemon, home) in [&kiwi, &feta].into_iter().zip(homes) {
        list_members(daemon, &[home], &[("james", &person)]).await;
    }
    once(&machine, &["--json", "fleet", "list"], |output| listed(output)["fleets"].as_array().map(Vec::len) == Some(2)).await;

    // They are one again, and one of them goes.
    for daemon in [&kiwi, &feta] {
        list_members(daemon, &homes, &[("james", &person)]).await;
    }
    once(&machine, &["convoy", "list"], |output| output.status.success()).await;
    drop(linked);
    drop(feta);
    once(&machine, &["convoy", "list"], |output| output.status.success()).await;
}

// Behaviour: a home joining its fleet, which does not hold the designation yet, follows every door of
// the fleet bound to its Tender, so a command there has nothing to choose, and uses the flotillad here.
#[tokio::test(start_paused = true)]
async fn a_home_joining_its_fleet_has_one_fleet() {
    let (own, kiwi) = (TestDaemon::builder().tender(true).start().await, TestDaemon::builder().tender(true).start().await);
    let undesignate = CommandAction::ResourceDelete {
        kind: "FleetDesignation".into(),
        namespace: NAMESPACE.into(),
        name: FLEET_DESIGNATION_NAME.into(),
        replica_origin: None,
    };
    let deleted = own.execute(undesignate).await;
    assert!(!matches!(deleted, CommandValue::Error { .. }), "delete the designation: {deleted:?}");
    let machine = james_at(&[(&kiwi, "kiwi")]).await;
    let config = machine.home.path().join(".config/flotilla");
    std::fs::create_dir_all(config.join("run")).expect("run directory");
    std::fs::write(config.join("daemon.toml"), "fleet = \"lab\"\n").expect("daemon.toml");
    std::os::unix::fs::symlink(own.main_socket(), config.join("run/flotilla.sock")).expect("its socket");
    let listed = machine.json(&["fleet", "list"]).await;
    assert_eq!(listed["fleets"].as_array().map(Vec::len), Some(1), "{listed}");
    let homes = listed["fleets"][0]["homes"].as_array().expect("homes");
    assert_eq!(homes.iter().map(|home| home["machine"].as_str()).collect::<Vec<_>>(), [Some("here"), Some("kiwi")], "{listed}");
    machine.json(&["convoy", "list"]).await;
}

// Behaviour: no Tender here, no Binding yet, no route to the home and not being listed are told
// apart, however the home was named; the last gives this machine's fingerprint to ask with.
#[tokio::test(start_paused = true)]
async fn each_reason_a_front_door_cannot_be_used_is_told_apart() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let home = daemon.account_tender().identity().await;
    list_members(&daemon, &[&home], &[]).await;
    let door = door(&home, &daemon);

    let bare = Machine::new();
    let refused = bare.refusal(&["--daemon", &door, "convoy", "list"]).await;
    assert!(refused.contains("no Tender runs on this machine"), "{refused}");

    let mut machine = Machine::with_tender();
    machine.daemon = Some(door.clone());
    let this = machine.tender().identity().await;
    let refused = machine.refusal(&["convoy", "list"]).await;
    assert!(refused.contains("has no Binding of") && refused.contains("tender trust pair"), "{refused}");

    let mut unreachable = home.clone();
    unreachable.peer_socket = machine.home.path().join("nothing-listens");
    machine.tender().trust(&unreachable, "lab").await;
    refused_with(&machine, &["convoy", "list"], "no route to the home").await;

    daemon.account_tender().trust(&this, "studio").await;
    machine.tender().trust(&home, "lab").await;
    let refused = refused_with(&machine, &["convoy", "list"], "not listed in the fleet lab").await;
    assert!(refused.contains(&this.fingerprint.0), "it names this machine's fingerprint: {refused}");
    assert_eq!(bare.files(), files([]));
    assert_eq!(machine.files(), files([]));
}

// Behaviour: with no flotillad and no service, no command starts one or leaves anything here;
// each says that none runs and names the two ways on.
#[tokio::test]
async fn a_client_alone_starts_no_daemon_and_says_what_to_do() {
    let machine = Machine::new();
    for args in [
        &["status"][..],
        &["convoy", "list"],
        &["message", "inbox"],
        &["attach", "asking"],
        &["table", "convoys"],
        &["artifact", "get", "artifact/none"],
        &["verb", "list"],
    ] {
        let refused = machine.refusal(args).await;
        assert!(refused.contains("no flotillad runs"), "{args:?}: {refused}");
        assert!(refused.contains("`flotilla daemon`") && refused.contains("--daemon"), "{args:?}: {refused}");
        assert_eq!(machine.files(), files([]), "after {args:?}");
        assert_eq!(std::fs::read_dir(machine.home.path()).expect("home").count(), 0, "after {args:?}");
    }
}
