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
use flotilla_protocol::{
    result_set::{front_door_publication_name, Timestamp},
    table::Row,
    By, CommandAction, CommandValue,
};
use flotilla_resources::{
    convoy_reads::ConvoyRead, dispatch_weights::FLEET_WEIGHTS, ConvoyPhase, DispatchWeights, DispatchWeightsSpec, FleetDesignation,
    FleetDesignationSpec, FleetPerson, FulfilmentKind, FulfilmentRealisation, Project, ProjectSpec, FLEET_DESIGNATION_NAME, TASK_WORKFLOW,
};
use serde_json::Value;
use tender_types::{
    api::{Instance, PublishEndpoint},
    BindingState, Label, PublicationId, Scope,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A person's machine: a home directory, Tender when it runs one, and `FLOTILLA_DAEMON` when it is
/// set there.
struct Machine {
    home: tempfile::TempDir,
    tender: Option<TestTender>,
    daemon: Option<String>,
    /// The variable an agent's harness names its session in, when an agent runs the commands.
    agent: Option<(&'static str, &'static str)>,
}

impl Machine {
    fn new() -> Self {
        Self { home: tempfile::Builder::new().prefix("fc").tempdir_in("/tmp").expect("a home"), tender: None, daemon: None, agent: None }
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
        let mut command = self.command(args);
        tokio::task::spawn_blocking(move || command.output().expect("flotilla runs")).await.expect("the CLI")
    }

    fn command(&self, args: &[&str]) -> Command {
        let home = self.home.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_flotilla"));
        command.env_clear().env("HOME", home).env("TENDER_ROOT", home.join("t"));
        command.envs(self.tender.iter().map(|_| ("TMPDIR", home.join("t"))));
        command.envs(std::env::var_os("LLVM_PROFILE_FILE").map(|profile| ("LLVM_PROFILE_FILE", profile)));
        command.env("PATH", format!("{}:/usr/bin:/bin", home.join("bin").display()));
        command.current_dir(home).args(args).envs(self.daemon.iter().map(|daemon| ("FLOTILLA_DAEMON", daemon)));
        command.envs(self.agent);
        command
    }

    /// The host `daemon` runs on, whose commands reach it at its own socket. A test daemon serves
    /// one when it runs Tender.
    fn host_of(daemon: &TestDaemon) -> Self {
        let machine = Self::new();
        let run = machine.home.path().join(".config/flotilla/run");
        std::fs::create_dir_all(&run).expect("run directory");
        std::os::unix::fs::symlink(daemon.main_socket(), run.join("flotilla.sock")).expect("its socket");
        machine
    }

    /// What `flotilla` prints for `args`, which must succeed.
    async fn text(&self, args: &[&str]) -> String {
        let output = self.run(args).await;
        assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).expect("text")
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
        ..Default::default()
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
    assert_eq!(convoy.launch.made_by, By::person("james"));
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
    // With no path to write, the body is what is printed, from another machine or the home's own.
    assert_eq!(machine.text(&["artifact", "get", artifact]).await, text);
    assert_eq!(machine.files(), files(["report.md"]));
    let host = Machine::host_of(&daemon);
    let before = host.files();
    assert_eq!(host.text(&["artifact", "get", artifact]).await, text);
    assert_eq!(host.files(), before);
}

/// The first row of `table` at `daemon` for which `condition` holds, once `done` holds of it.
async fn row(daemon: &TestDaemon, table: &str, condition: &str, done: impl Fn(&Row) -> bool) -> Row {
    for _ in 0..600 {
        if let Some(row) = daemon.rows(table, condition).await.into_iter().find(|row| done(row)) {
            return row;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    panic!("no such row of {table} where {condition}: {:?}", daemon.rows(table, condition).await);
}

fn said(row: &Row, column: &str) -> String {
    row.get(column).and_then(Value::as_str).unwrap_or_default().to_owned()
}

// Behaviour (#5696): two people of a fleet of two homes that follow each other, each using the
// `flotilla` command: james from his own machine, ada on the first home itself, whose instance the
// designation lists as hers. A convoy each starts, a title each gives, a message each sends and an
// answer each writes say which of them it was, at both homes. Someone on the second home, whose
// instance is listed for nobody, is not known, and is refused nothing. A question one of them
// acknowledged, the other answers.
#[tokio::test(start_paused = true)]
async fn two_people_are_told_apart_on_homes_that_follow_each_other() {
    let first = TestDaemon::builder().settings("host_name = \"first\"\n").tender(true).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let second = TestDaemon::builder().settings("host_name = \"second\"\n").tender(true).start().await;
    TestDaemon::trust(&first, &second).await;
    let james = james_at(&[(&first, "first")]).await;
    let (home, other, studio) =
        (first.account_tender().identity().await, second.account_tender().identity().await, james.tender().identity().await);
    list_members(&first, &[&home, &other], &[("james", &studio), ("ada", &home)]).await;
    let (ada, someone) = (Machine::host_of(&first), Machine::host_of(&second));
    let mut convoys = Vec::new();
    for (machine, name, by) in [(&james, "by-james", "person:james"), (&ada, "by-ada", "person:ada"), (&someone, "by-someone", "not known")]
    {
        let convoy = start(machine, &first, name, DUMMY_FULFILMENT_KIND, "reporter ask=Which-file?").await.launch.name;
        for daemon in [&first, &second] {
            let held = row(daemon, "convoy", &format!("role == \"{name}\""), |_| true).await;
            assert_eq!(said(&held, "made_by"), by, "{name} at {}", daemon.home());
        }
        convoys.push(convoy);
    }

    let address = |convoy: &str| format!("{convoy}@{}", catalog::FLEET_PROJECT);
    ada.json(&["convoy", "rename", &address(&convoys[0]), "Hers"]).await;
    james.json(&["convoy", "rename", &address(&convoys[1]), "His"]).await;
    someone.json(&["host", &first.home(), "convoy", "rename", &address(&convoys[2]), "Someone's"]).await;
    for daemon in [&first, &second] {
        for (convoy, by) in convoys.iter().zip(["person:ada", "person:james", "not known"]) {
            let changed = |row: &Row| said(row, "edge") == "Rename";
            let renamed = row(daemon, "convoy.log", &format!("name == \"{convoy}\""), changed).await;
            assert_eq!(said(&renamed, "by"), by, "{convoy} renamed, at {}", daemon.home());
        }
    }

    // Each convoy's crew asks its question of whoever started it. One person says they have seen
    // it, and another answers it.
    for (convoy, sees, answers, by) in
        [(&convoys[0], &ada, &james, "person:james"), (&convoys[1], &james, &ada, "person:ada"), (&convoys[2], &ada, &someone, "not known")]
    {
        let asked = |row: &Row| row["body"].to_string().contains(convoy.as_str());
        let question = row(&first, "message", "", asked).await;
        let question = said(&question, "address");
        sees.json(&["verb", "run", "message.acknowledge", "--subject", &question]).await;
        let taken = row(&second, "message", &format!("address == \"{question}\""), |row| said(row, "state") != "Pending").await;
        assert!(["ada", "james"].contains(&said(&taken, "receiver_id").as_str()), "the person who took it: {taken:?}");
        answers.json(&["message", "answer", &question, "Look in main.rs."]).await;
        for daemon in [&first, &second] {
            let reply = |row: &Row| said(row, "in_reply_to") == said(&taken, "resource.name");
            let reply = row(daemon, "message", "", reply).await;
            assert_eq!(said(&reply, "made_by"), by, "the answer in {convoy}, at {}: {reply:?}", daemon.home());
        }
    }
}

// Behaviour (#5696): the `flotilla` command says which agent session runs it, where the harness
// names one. What an agent does on ada's machine is its own, and it works for ada; nobody who
// calls from an account of nobody's is taken for a person.
#[tokio::test(start_paused = true)]
async fn an_agent_running_the_command_acts_as_itself_for_the_person_whose_account_it_is() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let home = daemon.account_tender().identity().await;
    list_members(&daemon, &[&home], &[("ada", &home)]).await;
    let ada = Machine::host_of(&daemon);
    let mut agent = Machine::host_of(&daemon);
    agent.agent = Some(("CLAUDE_CODE_SESSION_ID", "claude-1"));
    let started = start(&agent, &daemon, "by-agent", DUMMY_FULFILMENT_KIND, "reporter").await;
    let session = row(&daemon, "agent_session", "thread_id == \"claude-1\"", |_| true).await;
    assert_eq!((said(&session, "harness"), said(&session, "on_behalf_of")), ("claude-code".to_owned(), "person:ada".to_owned()));
    let held = row(&daemon, "convoy", "role == \"by-agent\"", |_| true).await;
    assert_eq!(said(&held, "made_by"), said(&session, "address"));
    let explained = ada.text(&["convoy", "explain", &format!("{}@{}", started.launch.name, catalog::FLEET_PROJECT)]).await;
    assert!(explained.contains(&format!("Made by: {}, for person:ada", said(&session, "address"))), "{explained}");
}

// Behaviour: on the same machine, `flotilla attach` opens a convoy's session on this machine's own
// Tender Binding of it, and the person can abandon the convoy at its home.
#[tokio::test(start_paused = true)]
async fn a_listed_person_opens_a_terminal_through_a_home() {
    let sessions = tempfile::Builder::new().prefix("fs").tempdir_in("/tmp").expect("sessions directory");
    std::fs::create_dir_all(sessions.path().join("default")).expect("session daemon's directory");
    let session_daemon = tokio::net::UnixListener::bind(sessions.path().join("default/socket")).expect("session daemon's socket");
    // Attaching opens the client only once the session daemon answers.
    let _answering = tokio::spawn(async move {
        while let Ok((mut stream, _)) = session_daemon.accept().await {
            let _ = stream.read(&mut [0; 1024]).await;
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
        }
    });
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
        assert!(daemon.convoys().iter().all(|convoy| convoy.launch.dispatcher().as_deref() != Some("james")), "one started");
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
// use, nor (#5893) a home of its own fleet's name, which that flotillad may not list: the command
// says it can't tell, and goes there only when `--fleet` names it.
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

    std::fs::write(config.join("daemon.toml"), "fleet = \"lab\"\n").expect("daemon.toml");
    for args in [&["convoy", "list"][..], &["convoy", "list", "--fleet", "lab"]] {
        let refused = machine.refusal(args).await;
        for said in ["can't tell", "lab@here: here (not reachable)", "lab@kiwi: kiwi", "--fleet"] {
            assert!(refused.contains(said), "{args:?}: {said}: {refused}");
        }
    }
    machine.json(&["convoy", "list", "--fleet", "lab@kiwi"]).await;

    // A default set while the two were one fleet is no reason to use the other now.
    std::fs::write(config.join("config.toml"), "fleet = \"lab\"\n").expect("config.toml");
    let refused = machine.refusal(&["convoy", "list"]).await;
    assert!(refused.contains("can't tell"), "{refused}");
    // A `daemon.toml` that does not read may name any fleet, that default's too.
    std::fs::write(config.join("daemon.toml"), "fleet = 1\n").expect("daemon.toml");
    for args in [&["convoy", "list"][..], &["convoy", "list", "--fleet", "lab"]] {
        let refused = machine.refusal(args).await;
        for said in ["can't tell", "daemon.toml", "--daemon"] {
            assert!(refused.contains(said), "{args:?}: {said}: {refused}");
        }
    }
}

// Behaviour (#5893): where one account runs a flotillad in each of two fleets, `--fleet` chooses, and
// each command goes to that fleet's own: the one `daemon.toml` names at its socket, the other through
// this machine's Tender, whether or not the first is up.
#[tokio::test(start_paused = true)]
async fn an_account_with_a_home_in_each_of_two_fleets_uses_the_one_named() {
    let (lab, other) = (TestDaemon::builder().tender(true).start().await, TestDaemon::builder().tender(true).start().await);
    for (daemon, project) in [(&lab, "held-by-lab"), (&other, "held-by-changedirection")] {
        daemon.apply::<Project>(project, ProjectSpec::builder().display_name(project.to_owned()).repositories(vec![]).build()).await;
    }
    let machine = Machine::with_tender();
    let id = PublicationId {
        scope: Scope::instance(&machine.tender().identity().await.fingerprint),
        name: front_door_publication_name("changedirection", &other.home()),
    };
    let publish = PublishEndpoint {
        id: id.clone(),
        label: Label("http".into()),
        display: String::new(),
        endpoint: other.main_socket(),
        audience: None,
        needs_caller: false,
    };
    machine.tender().publish(&publish).await;
    machine.tender().until_bound(&id, |state| matches!(state, Some(BindingState::Available { .. }))).await;
    let config = machine.home.path().join(".config/flotilla");
    std::fs::create_dir_all(config.join("run")).expect("run directory");
    std::fs::write(config.join("daemon.toml"), "fleet = \"lab\"\n").expect("daemon.toml");
    let socket = config.join("run/flotilla.sock");
    std::os::unix::fs::symlink(lab.main_socket(), &socket).expect("its socket");

    let refused = machine.refusal(&["project", "list"]).await;
    assert!(refused.contains("several fleets") && refused.contains("changedirection") && refused.contains("lab"), "{refused}");
    for (fleet, project) in [("lab", "held-by-lab"), ("changedirection", "held-by-changedirection")] {
        let read = machine.json(&["project", "list", "--fleet", fleet]).await.to_string();
        assert!(read.contains(project), "{fleet}: {read}");
    }
    std::fs::remove_file(socket).expect("its socket goes");
    let read = machine.json(&["project", "list", "--fleet", "changedirection"]).await.to_string();
    assert!(read.contains("held-by-changedirection"), "{read}");
}

// Behaviour: a fleet's two homes, each listing the other, are one fleet: nothing needs choosing. When
// one goes it can't say so (#5893), and `--fleet` still uses the other.
#[tokio::test(start_paused = true)]
async fn a_fleet_of_two_homes_is_one_while_each_lists_the_other() {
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
    refused_with(&machine, &["convoy", "list"], "can't tell").await;
    once(&machine, &["convoy", "list", "--fleet", "lab@kiwi"], |output| output.status.success()).await;
}

// Behaviour: a home joining its fleet, which does not hold the designation yet, follows every door of
// the fleet bound to its Tender, so a command there has nothing to choose, and uses the flotillad here.
// Once it holds one (#5893), only the homes that lists are of its fleet, whatever they list themselves.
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

    let (here, home) = (own.account_tender().identity().await, kiwi.account_tender().identity().await);
    for (listed, fleets) in [(vec![&here], 2), (vec![&here, &home], 1)] {
        list_members(&own, &listed, &[]).await;
        let found = machine.json(&["fleet", "list"]).await;
        assert_eq!(found["fleets"].as_array().map(Vec::len), Some(fleets), "{found}");
    }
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
    assert!(refused.contains("is not paired with") && refused.contains("tender trust pair"), "{refused}");

    let mut unreachable = home.clone();
    unreachable.peer_socket = machine.home.path().join("nothing-listens");
    machine.tender().trust(&unreachable, "lab").await;
    refused_with(&machine, &["convoy", "list"], "cannot reach lab").await;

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

// Behaviour: a short `--since` answers from the end of the log. A file last written before then is
// not read, however many there are, and of the others only what is recent enough is printed.
#[tokio::test(start_paused = true)]
async fn recent_logs_are_read_without_the_older_files() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let host = Machine::host_of(&daemon);
    let log = daemon.config_dir().join("log");
    std::fs::create_dir_all(&log).expect("log directory");
    // The log is written, and `--since` counted back, by the wall clock.
    let now = std::time::SystemTime::now();
    let line = |minutes: u64, level: &str, message: &str| {
        let at = Timestamp::from(now - Duration::from_secs(60 * minutes)).to_rfc3339();
        format!(
            "{{\"timestamp\":\"{at}\",\"level\":\"{level}\",\"fields\":{{\"message\":\"{message}\"}},\"target\":\"flotilla_daemon\"}}\n"
        )
    };
    let current = [line(4, "INFO", "quiet"), line(3, "WARN", "newest")].concat();
    std::fs::write(log.join("flotillad.jsonl"), current).expect("current log");
    let rotated = [line(90, "WARN", "old").repeat(5_000), line(5, "WARN", "rotated")].concat();
    std::fs::write(log.join("flotillad.jsonl.1"), rotated).expect("rotated log");
    // Reading any of these fails the command.
    for archive in 2..=9 {
        let path = log.join(format!("flotillad.jsonl.{archive}"));
        std::fs::create_dir(&path).expect("archive");
        let written = now - Duration::from_secs(3600 * archive);
        std::fs::File::open(&path).and_then(|file| file.set_modified(written)).expect("an old archive");
    }
    let printed = host.text(&["logs", "--since", "10m", "--level", "warn", "--json"]).await;
    let messages: Vec<Value> = printed.lines().map(|line| serde_json::from_str(line).expect("a log line")).collect();
    let messages: Vec<&str> = messages.iter().filter_map(|line| line["fields"]["message"].as_str()).collect();
    assert_eq!(messages, ["rotated", "newest"]);

    // Without `--since` every file is read, and a failure names the one that failed.
    let refused = host.refusal(&["logs"]).await;
    assert!(refused.contains("read daemon log") && refused.contains("flotillad.jsonl.9"), "{refused}");
}

// Behaviour: a log read that runs out of time says that it did, and does not blame the resource store.
#[tokio::test(start_paused = true)]
async fn a_log_read_out_of_time_says_so() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let host = Machine::host_of(&daemon);
    let log = daemon.config_dir().join("log");
    std::fs::create_dir_all(&log).expect("log directory");
    // A log whose end never comes while it can still be written.
    let path = log.join("flotillad.jsonl");
    assert!(Command::new("mkfifo").arg(&path).status().expect("mkfifo runs").success());
    let writer = std::fs::OpenOptions::new().read(true).write(true).open(path).expect("the writer");
    let mut logs = host.command(&["logs"]);
    let asked = tokio::task::spawn_blocking(move || logs.output().expect("flotilla runs"));
    for _ in 0..600 {
        if asked.is_finished() {
            break;
        }
        // The read holds paused time still.
        tokio::time::advance(Duration::from_secs(1)).await;
        let _ = tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(50))).await;
    }
    drop(writer);
    let output = asked.await.expect("the CLI");
    let refused = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success() && refused.contains("reading the daemon's log took longer than 5s"), "{refused}");
    assert!(!refused.contains("resource store"), "{refused}");
}

// Behaviour: `verb run` sends each value as the type the verb declares, and one that does not fit is
// refused by its parameter's name. A text parameter given a number stays text.
#[tokio::test(start_paused = true)]
async fn a_verb_is_given_each_value_as_the_type_it_declares() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let host = Machine::host_of(&daemon);
    daemon.apply::<DispatchWeights>(FLEET_WEIGHTS, DispatchWeightsSpec::builtin()).await;
    let subject = format!("fleet:{NAMESPACE}");
    let weigh = |rest: &[&str]| -> Vec<String> {
        [&["verb", "run", "fleet.weigh", "--subject", &subject][..], rest].concat().into_iter().map(str::to_owned).collect()
    };
    let cell = ["--table", "models", "--row", "code", "--model", "claude-sonnet"];
    let args = weigh(&[&cell[..], &["--weight", "0.375"]].concat());
    host.text(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let args = weigh(&["--table", "features", "--row", "tidy", "--applies-when", "1"]);
    host.text(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
    let weights = daemon.get::<DispatchWeights>(FLEET_WEIGHTS).await.expect("the weights").spec;
    let weights = serde_json::to_value(weights).expect("weights");
    assert_eq!(weights["models"]["code"]["claude-sonnet"], 0.375, "{weights}");
    assert_eq!(weights["features"]["tidy"]["applies_when"], "1", "{weights}");

    let args = weigh(&[&cell[..], &["--weight", "abc"]].concat());
    let refused = host.refusal(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
    assert!(refused.contains("`--weight`") && refused.contains("abc") && refused.contains("number"), "{refused}");
}

// Behaviour: `convoy explain` says that the slots its candidates had are admission's, and gives the
// chosen host's as they are now.
#[tokio::test(start_paused = true)]
async fn an_explained_placement_tells_admissions_slots_from_the_hosts_now() {
    let daemon = TestDaemon::builder().tender(true).settings("max_vessels = 3\n").agent("turn_delay_ms = 600000").start().await;
    let host = Machine::host_of(&daemon);
    let name = start(&host, &daemon, "placed", DUMMY_FULFILMENT_KIND, "reporter ask=Where?").await.launch.name;
    daemon.wait_row("its vessel", "vessel", "", |row| row.get("state").and_then(Value::as_str) == Some("Realised")).await;
    let explained = host.text(&["convoy", "explain", &name]).await;
    let line = |text: &str| explained.lines().position(|line| line.contains(text)).unwrap_or_else(|| panic!("{text}: {explained}"));
    let (heading, admitted, now) = (line("Candidates at admission:"), line("free slots 3 of 3"), line("free slots 2 of 3"));
    assert!(heading < admitted && admitted < now, "{explained}");
    assert!(explained.lines().nth(now).is_some_and(|line| line.trim_start().starts_with("Now: ")), "{explained}");
}
