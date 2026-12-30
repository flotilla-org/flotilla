//! `flotilla attach` against daemons run as `flotillad` runs, each with its account's Tender, reached
//! as the CLI reaches them: the facet a reference selects, opened by the cleat client's argv on this
//! host's Binding of its publication. The client and its daemon are stand-ins: a program at the
//! client's path that records its argv, and a socket where the dummy fleet names its daemon.
#![cfg(unix)]

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use clap::Parser;
use flotilla_cli::{
    cli::args::Cli,
    frontend::attach::{
        reach, select_once, view, Attach, Cleat, Ended, Facet, Note, Reach, Refusal, Seat, TerminalClient, RECONNECT_STATUS,
    },
};
use flotilla_daemon_testkit::daemon::{MainSocket, TestDaemon};
use flotilla_dummy_fleet::catalog::{self, CrewMix, DUMMY_FULFILMENT_KIND, FLEET_PROJECT};
use flotilla_protocol::{commands::AttachMode, table::Row, CommandAction, CommandValue};
use rigging_process::EnvVars;

/// The environment a CLI on the daemon's host runs in: its Tender's root, and nothing else.
struct Host(Option<PathBuf>);

impl EnvVars for Host {
    fn get(&self, key: &str) -> Option<String> {
        self.0.as_ref().filter(|_| key == "TENDER_ROOT").map(|root| root.display().to_string())
    }
}

/// How the CLI reaches `daemon`, served at a socket in `sockets`: `flotilla --socket`, with its
/// Tender's root in the environment when it runs one.
fn reached(daemon: &TestDaemon, sockets: &Path, tender: bool) -> (Reach, MainSocket) {
    let socket = sockets.join("d.sock");
    let served = daemon.serve_socket(&socket);
    let cli = Cli::try_parse_from(["flotilla", "--socket", &socket.display().to_string()]).expect("the CLI's arguments");
    let root = tender.then(|| daemon.tender_runtime().parent().expect("Tender's root").to_owned());
    (reach(&cli, &Host(root)).expect("the CLI reaches it"), served)
}

/// A cleat client stand-in at `dir/cleat`: it records its argv in `dir/argv`, then exits 0, or
/// with `hold`, runs until it is stopped.
fn stand_in_client(dir: &Path, hold: bool) -> Cleat {
    let program = dir.join("cleat");
    let argv = dir.join("argv");
    let rest = if hold { "exec sleep 600" } else { "exit 0" };
    let script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n{rest}\n", argv.display());
    std::fs::write(&program, script).expect("the stand-in client");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("an executable client");
    Cleat::at(program.display().to_string())
}

/// The daemon's process as its clients meet it: its socket at `at`, carried to the one it serves at
/// `to`. Dropping it ends every connection, as the process ending does.
struct Process(PathBuf, tokio::task::JoinHandle<()>);

impl Process {
    fn serve(at: &Path, to: &Path) -> Process {
        let listener = tokio::net::UnixListener::bind(at).expect("the process's socket");
        let to = to.to_owned();
        Process(
            at.to_owned(),
            tokio::spawn(async move {
                let mut connections = tokio::task::JoinSet::new();
                while let Ok((mut client, _)) = listener.accept().await {
                    let to = to.clone();
                    connections.spawn(async move {
                        if let Ok(mut daemon) = tokio::net::UnixStream::connect(&to).await {
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut daemon).await;
                        }
                    });
                }
            }),
        )
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.1.abort();
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Once `done`, looked at as virtual time passes.
async fn until(done: impl Fn() -> bool) {
    while !done() {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

fn recorded_argv(dir: &Path) -> Option<Vec<String>> {
    std::fs::read_to_string(dir.join("argv")).ok().map(|argv| argv.lines().map(str::to_owned).collect())
}

/// A Cleat daemon's socket under `root`, where the dummy fleet names its daemon, so Tender has an
/// endpoint to publish.
fn stand_in_daemon(root: &Path) -> tokio::task::JoinHandle<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    std::fs::create_dir_all(root.join("default")).expect("daemon directory");
    let listener = tokio::net::UnixListener::bind(root.join("default/socket")).expect("daemon socket");
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                while stream.read(&mut [0; 1024]).await.is_ok_and(|read| read > 0) {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
                }
            });
        }
    })
}

async fn host_direct_kind(daemon: &TestDaemon) -> String {
    // The listing holds a trusted peer's kinds too, its host-direct kind among them.
    let own = daemon.get::<flotilla_resources::FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("the host's own kind").spec.host_ref;
    let kinds = daemon.list::<flotilla_resources::FulfilmentKind>().await;
    let kind = kinds
        .iter()
        .find(|kind| kind.spec.realisation == flotilla_resources::FulfilmentRealisation::HostDirect && kind.spec.host_ref == own);
    kind.expect("the host's host-direct kind").metadata.name.clone()
}

/// Once `peer`'s contained kind, and its host's probe of that kind, have reached `daemon`, whose
/// admission then ranks it: a dispatch meets that state, not whichever the replication race left.
async fn contained_kind_arrived(daemon: &TestDaemon, peer: &TestDaemon) {
    use flotilla_resources::{FulfilmentKind, Host, ResourceObject, DOCKER_POLICY_NAME_PREFIX};
    let kinds = peer.list::<FulfilmentKind>().await;
    let contained = kinds.iter().find(|kind| kind.metadata.name.starts_with(DOCKER_POLICY_NAME_PREFIX)).expect("the peer's contained kind");
    let (name, host) = (contained.metadata.name.as_str(), contained.spec.host_ref.as_str());
    daemon.wait("the peer's contained kind", |kind: &ResourceObject<FulfilmentKind>| kind.metadata.name == name).await;
    daemon
        .wait("the peer's host probed for it", |record: &ResourceObject<Host>| {
            let facts = record.status.as_ref().and_then(|status| status.fulfilment_facts.get(name));
            record.metadata.name == host && facts.is_some_and(|facts| !facts.harnesses.is_empty())
        })
        .await;
}

/// Dispatch a coder convoy at `daemon` onto `kind` with an escalation reason, as `flotilla convoy
/// ROLE create --fulfilment KIND --escalation-reason REASON` does, and return the convoy's resource
/// name; `daemon` must be the Fleet project's home, which admits it. A trusted peer's contained
/// kinds rank below a host-direct kind, and admission refuses a pin above the least-privileged
/// alternatives without a reason (ADR 0046).
async fn dispatch_escalated(daemon: &TestDaemon, kind: &str) -> String {
    let role = "escalated-coder";
    let mut start = catalog::dispatch(role, CrewMix::Coder.workflow_name(), kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.escalation_reason = Some("the crew's host publishes the session the test opens".to_owned());
    let started = daemon.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "dispatch {role}: {started:?}");
    daemon.convoy_of(role).launch.name
}

/// A directory for sockets, short enough for their paths.
fn socket_dir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("at").tempdir_in("/tmp").expect("socket directory")
}

fn text(row: &Row, column: &str) -> String {
    row.get(column).and_then(|v| v.as_str()).unwrap_or_default().to_owned()
}

fn realised(row: &Row) -> bool {
    text(row, "openable") == "Realised"
}

/// `count` realised terminals, once there are that many.
async fn running_sessions(daemon: &TestDaemon, count: usize) -> Vec<Row> {
    loop {
        let rows: Vec<Row> = daemon.rows("terminal_session", "").await.into_iter().filter(realised).collect();
        if rows.len() >= count {
            // A terminal's row can land before its agent session's, whose address the facet takes.
            for terminal in &rows {
                agent_address(daemon, terminal).await;
            }
            return rows;
        }
        let seen: Vec<String> = rows.iter().map(|row| text(row, "identity")).collect();
        daemon
            .wait_row("another crew's terminal running", "terminal_session", "", |row| {
                realised(row) && !seen.contains(&text(row, "identity"))
            })
            .await;
    }
}

/// The address of the agent session whose terminal is `terminal`.
async fn agent_address(daemon: &TestDaemon, terminal: &Row) -> String {
    let session = text(terminal, "agent_session");
    text(&daemon.wait_row("its agent session", "agent_session", "", |row| text(row, "resource.name") == session).await, "address")
}

// A host only dialled into, with no SSH entry for the crew's host, opens the session the crew's
// host publishes, by the convoy's name: the cleat client on its own Tender's Binding of it.
#[tokio::test(start_paused = true)]
async fn a_host_only_dialled_into_opens_a_session_published_on_another() {
    let cleat = socket_dir();
    let crews = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .settings("host_name = \"kiwi\"")
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    // Started later, the viewer's copy of the Fleet project is not the earliest: the crews' host is
    // the project's home, which admits the convoy.
    tokio::time::advance(std::time::Duration::from_secs(1)).await;
    let viewer = TestDaemon::builder().tender(true).settings("host_name = \"feta\"").start().await;
    let _daemon = stand_in_daemon(cleat.path());
    TestDaemon::trust(&crews, &viewer).await;
    let kind = host_direct_kind(&crews).await;
    contained_kind_arrived(&crews, &viewer).await;
    let convoy = dispatch_escalated(&crews, &kind).await;
    let session = text(&running_sessions(&viewer, 1).await[0], "identity");
    let sockets = socket_dir();
    let (reach, _socket) = reached(&viewer, sockets.path(), true);

    let client = stand_in_client(sockets.path(), false);
    let attach = Attach { reference: convoy, mode: AttachMode::Take, follow: false, wait: false };
    let ended = view(&attach, &reach, &[&client], &mut |_| {}).await;

    assert_eq!(ended, Ok(Ended::Exited(Some(0))));
    let argv = recorded_argv(sockets.path()).expect("the client ran");
    assert_eq!([&argv[..2], &argv[3..]].concat(), ["attach", "--socket", "--no-create", "--take", session.as_str()]);
    assert!(Path::new(&argv[2]).starts_with(viewer.tender_runtime()), "{} is a Binding of the viewer's Tender", argv[2]);
    assert!(!viewer.config_dir().join("hosts.toml").exists());
}

// A reference matching live sessions in several convoys selects none and lists each match.
#[tokio::test(start_paused = true)]
async fn an_ambiguous_reference_lists_its_matches() {
    let daemon = TestDaemon::builder().host_direct(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    for _ in 0..2 {
        daemon.dispatch(CrewMix::Coder, &kind).await;
    }
    let mut addresses = Vec::new();
    for terminal in running_sessions(&daemon, 2).await {
        addresses.push(agent_address(&daemon, &terminal).await);
    }
    addresses.sort();
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), false);

    let selected = select_once(&reach, "coder").await.expect("the tables are read");

    let Err(Refusal::Ambiguous { matches, .. }) = selected else { panic!("no clear winner: {selected:?}") };
    assert_eq!(matches.iter().map(|found| found.address.clone()).collect::<Vec<_>>(), addresses);
    assert!(matches.iter().all(|found| found.recipe == "cleat-session" && found.reason.is_none()), "{matches:?}");
}

// `role@project` names the project's standing convoy of that role, as everywhere in the CLI.
#[tokio::test(start_paused = true)]
async fn role_at_project_names_the_projects_convoy_of_that_role() {
    let daemon = TestDaemon::builder().host_direct(true).start().await;
    let kind = host_direct_kind(&daemon).await;
    let role = daemon.request_convoy(CrewMix::Coder, &kind).await;
    daemon.dispatch(CrewMix::Coder, &kind).await;
    let terminals = running_sessions(&daemon, 2).await;
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), false);

    let selected = select_once(&reach, &format!("{role}@{FLEET_PROJECT}")).await.expect("the tables are read").expect("one facet");

    let convoy = &daemon.convoy_of(&role).launch.name;
    let ours = terminals.iter().find(|terminal| text(terminal, "convoy") == *convoy).expect("the role's terminal");
    assert_eq!(selected.address, agent_address(&daemon, ours).await);
}

// A convoy with a live session in each of its vessels selects the one it enters at, its first
// vessel's first crew member, whatever order they started in; `convoy/vessel/role` names the
// vessel by the work its workflow names.
#[tokio::test(start_paused = true)]
async fn a_convoy_selects_the_session_it_enters_at() {
    let daemon = TestDaemon::builder().host_direct(true).start().await;
    let convoy = daemon.dispatch(CrewMix::CoderSupervisor, &host_direct_kind(&daemon).await).await;
    running_sessions(&daemon, 2).await;
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), false);

    let selected = select_once(&reach, &convoy).await.expect("the tables are read").expect("one facet");
    let vessel = select_once(&reach, &format!("{convoy}/coder/coder")).await.expect("the tables are read").expect("one facet");

    assert!(selected.address.contains("/role:governor/session:"), "{}", selected.address);
    assert!(vessel.address.contains("/role:coder/session:"), "a vessel is named by its work: {}", vessel.address);
    assert_eq!(selected.recipe, "cleat-session");
    assert!(selected.endpoint.contains_key("session") && selected.endpoint.contains_key("name"), "{:?}", selected.endpoint);
}

// A convoy's attach selects the session it enters at whichever of its sessions runs first: with
// only its coder's running it selects none yet, and with only its governor's, that one. (A
// stalled crew's lost session is not relaunched, so each state holds.)
#[tokio::test(start_paused = true)]
async fn a_convoy_selects_its_entry_whichever_session_runs_first() {
    for first in ["coder", "governor"] {
        let daemon = TestDaemon::builder().host_direct(true).agent("stall_rate = 1.0").start().await;
        let convoy = daemon.dispatch(CrewMix::CoderSupervisor, &host_direct_kind(&daemon).await).await;
        let sessions = running_sessions(&daemon, 2).await;
        daemon
            .wait_convoy("both crews stalled", |convoy| {
                let crews: Vec<_> = convoy.crew.values().flat_map(|crew| crew.values()).collect();
                crews.len() == 2 && crews.iter().all(|crew| crew.phase == flotilla_resources::CrewWorkPhase::Stalled)
            })
            .await;
        let other = sessions.into_iter().find(|row| text(row, "role") != first).expect("the other session");
        let lost = text(&other, "resource.name");
        assert!(daemon.lose_crew(&convoy, &text(&other, "role")), "its session vanishes from its pool");
        daemon
            .wait_row("only one session running", "terminal_session", "", |row| text(row, "resource.name") == lost && !realised(row))
            .await;
        let sockets = socket_dir();
        let (reach, _socket) = reached(&daemon, sockets.path(), false);

        let selected = select_once(&reach, &convoy).await.expect("the tables are read");

        match first {
            "coder" => assert!(
                matches!(&selected, Err(refusal) if refusal.is_starting() && refusal.to_string().contains("governor")),
                "with only the coder's session running: {selected:?}"
            ),
            _ => {
                let facet = selected.expect("with only the governor's session running, it");
                assert!(facet.address.contains("/role:governor/session:"), "{}", facet.address);
            }
        }
    }
}

// A tool a convoy runs is a terminal like a crew's: it opens by the names the convoy shows for it, its
// role and its session, on this host's Binding of its vessel's Cleat daemon.
#[tokio::test(start_paused = true)]
async fn a_convoys_tool_opens_by_the_names_the_convoy_shows() {
    use flotilla_resources::{CrewSource, CrewSpec, WorkflowTemplate};
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .tender(true)
        .agent("turn_delay_ms = 86400000")
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path());
    let mut workflow = CrewMix::Coder.workflow(1);
    workflow.roles.push(CrewSpec::builder().role("logs".into()).source(CrewSource::Tool { command: "tail -f log".into() }).build());
    daemon.apply::<WorkflowTemplate>("tooled", workflow).await;
    let started = daemon.execute(catalog::dispatch("tooled", "tooled", DUMMY_FULFILMENT_KIND)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let convoy = daemon.convoy_of("tooled").launch.name;
    let running = |row: &Row| text(row, "role") == "logs" && realised(row);
    let identity = text(&daemon.wait_row("the tool running", "terminal_session", "", running).await, "identity");
    let listed = daemon.execute(CommandAction::QueryFleetList { project: None, crew_id: None, convoy: None }).await;
    let CommandValue::FleetList(listed) = listed else { panic!("the convoy's crew: {listed:?}") };
    let shown = listed.rows.iter().find(|row| row.crew == "logs/logs").expect("the convoy shows its tool");
    let session = shown.session.clone().expect("the tool's session");

    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), true);
    let client = stand_in_client(sockets.path(), false);
    let address = format!("project:{FLEET_PROJECT}/convoy:tooled/role:logs");
    for reference in [session, "logs".into(), format!("{convoy}/logs"), format!("{convoy}/{}", shown.crew), address] {
        let _ = std::fs::remove_file(sockets.path().join("argv"));
        let attach = Attach { reference: reference.clone(), mode: AttachMode::Shared, follow: false, wait: false };
        let ended = view(&attach, &reach, &[&client], &mut |_| {}).await;
        assert_eq!(ended, Ok(Ended::Exited(Some(0))), "{reference}");
        assert_eq!(recorded_argv(sockets.path()).expect("the client ran").last(), Some(&identity), "{reference}");
    }
}

// Viewing what was just created waits for its session to start, then opens it, as `environment
// shell` and a convoy start's attach do.
#[tokio::test(start_paused = true)]
async fn viewing_what_was_just_created_waits_for_its_session_to_start() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path());
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), true);
    let convoy = daemon.dispatch(CrewMix::Coder, &host_direct_kind(&daemon).await).await;

    let client = stand_in_client(sockets.path(), false);
    let attach = Attach { reference: convoy, mode: AttachMode::Shared, follow: false, wait: true };
    let ended = view(&attach, &reach, &[&client], &mut |_| {}).await;

    assert_eq!(ended, Ok(Ended::Exited(Some(0))));
    let session = text(&running_sessions(&daemon, 1).await[0], "identity");
    assert_eq!(recorded_argv(sockets.path()).expect("the client ran").last(), Some(&session));
}

// The facet ending stops the viewer, which names what ended it.
#[tokio::test(start_paused = true)]
async fn a_facet_ending_stops_the_viewer_and_names_why() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path());
    let convoy = daemon.dispatch(CrewMix::Coder, &host_direct_kind(&daemon).await).await;
    running_sessions(&daemon, 1).await;
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), true);

    let client = stand_in_client(sockets.path(), true);
    let attach = Attach { reference: convoy.clone(), mode: AttachMode::Shared, follow: false, wait: false };
    let clients: [&dyn flotilla_cli::frontend::attach::TerminalClient; 1] = [&client];
    let mut quiet = |_: flotilla_cli::frontend::attach::Note<'_>| {};
    let viewing = view(&attach, &reach, &clients, &mut quiet);
    let ending = async {
        while recorded_argv(sockets.path()).is_none() {
            tokio::task::yield_now().await;
        }
        assert!(daemon.lose_crew(&convoy, "coder"), "the crew runs");
        std::future::pending::<()>().await
    };
    let ended = tokio::select! {
        ended = viewing => ended,
        () = ending => unreachable!(),
    };

    let Ok(Ended::Facet(why)) = ended else { panic!("the facet's end stops the viewer: {ended:?}") };
    assert!(why.contains("/role:coder/session:") && why.contains("ended: "), "{why}");
}

// A daemon that restarts beside a running cloud vessel whose agent does not answer cannot take it
// back yet. Attaching to its crew says so, naming the environment and why, rather than waiting in
// silence; the client opens nothing meanwhile.
#[tokio::test(start_paused = true)]
async fn attaching_to_a_vessel_not_taken_back_says_why_it_waits() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .tender(true)
        .agent("turn_delay_ms = 86400000")
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let convoy = daemon.dispatch(CrewMix::Coder, catalog::DUMMY_CLOUD_FULFILMENT_KIND).await;
    let environment = text(&running_sessions(&daemon, 1).await[0], "environment");
    assert!(daemon.vendor().silence_agent(&environment, true), "the vendor holds {environment}");
    let daemon = daemon.restart().await;
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), true);

    let client = stand_in_client(sockets.path(), false);
    let attach = Attach { reference: convoy, mode: AttachMode::Shared, follow: false, wait: false };
    let (said, mut says) = tokio::sync::mpsc::unbounded_channel();
    let clients: [&dyn flotilla_cli::frontend::attach::TerminalClient; 1] = [&client];
    let mut note = |note: Note<'_>| {
        if let Note::Unadopted(why) = note {
            said.send(why.to_owned()).expect("the test listens");
        }
    };
    let failed = async {
        loop {
            let why = says.recv().await.expect("the viewer says why");
            if why.contains("no hello from the vessel agent") {
                return why;
            }
        }
    };
    let why = tokio::select! {
        ended = view(&attach, &reach, &clients, &mut note) => panic!("the viewer waits: {ended:?}"),
        why = tokio::time::timeout(std::time::Duration::from_secs(600), failed) => why.expect("a failed adoption"),
    };

    assert!(why.contains(&environment) && why.contains("not adopted on this host"), "{why}");
    assert!(recorded_argv(sockets.path()).is_none(), "no client opened");
}

/// Has `daemon`'s designation list `homes`.
async fn list_homes(daemon: &TestDaemon, homes: &[&str]) {
    use flotilla_resources::{FleetDesignation, FLEET_DESIGNATION_NAME};
    let mut designation = daemon.get::<FleetDesignation>(FLEET_DESIGNATION_NAME).await.expect("the seeded designation").spec;
    designation.homes = homes.iter().map(|home| (*home).to_owned()).collect();
    daemon.apply::<FleetDesignation>(FLEET_DESIGNATION_NAME, designation).await;
}

/// What `host` says its fleet's designation leaves out, while it does.
fn unlisted(host: &flotilla_resources::ResourceObject<flotilla_resources::Host>) -> Option<&str> {
    let conditions = &host.status.as_ref()?.conditions;
    conditions.iter().find(|condition| condition.condition_type == "FleetHomes").map(|condition| condition.message.as_str())
}

// A host whose own Tender instance its designation leaves out, listing another home, cannot reach
// its own terminals through Tender (#5546). Its health names the instance, the fleet, what stops
// and what to do; attaching there says what it waits for, claiming no cause but pointing at that
// health, once. Listing the instance clears the condition and the waiting attach opens the terminal.
#[tokio::test(start_paused = true)]
async fn attaching_at_a_home_its_designation_leaves_out_says_so_and_opens_once_it_is_listed() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path());
    let own = daemon.account_tender().identity().await.fingerprint.0;
    let other = "0".repeat(64);
    list_homes(&daemon, &[&other]).await;
    let host = daemon.wait("the host left out", |host| unlisted(host).is_some()).await;
    let condition = unlisted(&host).expect("degraded");
    for told in [own.as_str(), "fleet `lab`", "`flotilla attach`", "`spec.homes`"] {
        assert!(condition.contains(told), "{told}: {condition}");
    }

    let convoy = daemon.dispatch(CrewMix::Coder, &host_direct_kind(&daemon).await).await;
    running_sessions(&daemon, 1).await;
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), true);
    let client = stand_in_client(sockets.path(), false);
    let attach = Attach { reference: convoy, mode: AttachMode::Shared, follow: false, wait: false };
    let clients: [&dyn flotilla_cli::frontend::attach::TerminalClient; 1] = [&client];
    let (said, mut says) = tokio::sync::mpsc::unbounded_channel();
    let mut note = |note: Note<'_>| {
        if let Note::Unbound(_, why) = note {
            said.send(why.to_owned()).expect("the test listens");
        }
    };
    let listing = async {
        // The publication may land after the viewer's first word.
        let told = async { while !says.recv().await.expect("the viewer says why").contains("publishes `cleat/default`") {} };
        tokio::time::timeout(std::time::Duration::from_secs(3600), told).await.expect("the viewer says this host publishes it");
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        assert!(says.try_recv().is_err(), "said once");
        assert!(recorded_argv(sockets.path()).is_none(), "no client opened");
        list_homes(&daemon, &[&other, &own]).await;
        daemon.wait("the host no longer degraded", |host| unlisted(host).is_none()).await;
    };
    let (ended, ()) = tokio::join!(view(&attach, &reach, &clients, &mut note), listing);

    assert_eq!(ended, Ok(Ended::Exited(Some(0))));
    assert!(recorded_argv(sockets.path()).is_some(), "the client ran");
}

// Neither Tender being out of reach nor the daemon restarting ends the viewer: each is reached
// again, the client opens once Tender is there, and the facet's end is still seen after the
// daemon's restart.
#[tokio::test(start_paused = true)]
async fn the_viewer_reaches_its_tender_and_daemon_again() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .host_direct(true)
        .tender(true)
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path());
    let convoy = daemon.dispatch(CrewMix::Coder, &host_direct_kind(&daemon).await).await;
    running_sessions(&daemon, 1).await;
    let sockets = socket_dir();
    let (_, socket) = reached(&daemon, sockets.path(), false);
    let served_at = sockets.path().join("p.sock");
    let process = Process::serve(&served_at, &sockets.path().join("d.sock"));
    let tender = socket_dir();
    let cli = Cli::try_parse_from(["flotilla", "--socket", &served_at.display().to_string()]).expect("the CLI's arguments");
    let reach = Reach { daemon: reach(&cli, &Host(None)).expect("the CLI reaches it").daemon, tender: tender.path().to_owned() };

    let client = stand_in_client(sockets.path(), true);
    let attach = Attach { reference: convoy.clone(), mode: AttachMode::Shared, follow: false, wait: false };
    let clients: [&dyn flotilla_cli::frontend::attach::TerminalClient; 1] = [&client];
    let lost = std::cell::Cell::new(0);
    let mut counted = |note: Note<'_>| {
        if let Note::Lost(_) = note {
            lost.set(lost.get() + 1);
        }
    };
    let viewing = view(&attach, &reach, &clients, &mut counted);
    let restarting = async {
        until(|| lost.get() > 0).await;
        let control = tender_types::paths::control_socket(tender.path());
        std::fs::create_dir_all(control.parent().expect("its directory")).expect("Tender's directory");
        std::os::unix::fs::symlink(tender_types::paths::control_socket(&daemon.tender_runtime()), &control).expect("Tender, reachable");
        until(|| recorded_argv(sockets.path()).is_some()).await;
        drop((process, socket));
        let daemon = daemon.restart().await;
        let socket = daemon.serve_socket(&sockets.path().join("d.sock"));
        let _process = Process::serve(&served_at, &sockets.path().join("d.sock"));
        assert!(daemon.lose_crew(&convoy, "coder"), "the crew runs on");
        let _held = (daemon, socket);
        std::future::pending::<()>().await
    };
    let ended = tokio::select! {
        ended = viewing => ended,
        () = restarting => unreachable!(),
    };

    let Ok(Ended::Facet(why)) = ended else { panic!("the facet's end stops the viewer: {ended:?}") };
    assert!(why.contains("/role:coder/session:") && why.contains("ended"), "{why}");
}

/// A terminal client that asks at the socket it is given and reads the answer. It exits as cleat's
/// does: [`RECONNECT_STATUS`] once its connection breaks, and 1 where nothing answers, as an older
/// one does.
#[derive(Default)]
struct Typist {
    /// How many connections were answered.
    opened: std::cell::Cell<u32>,
}

/// A typist's connection; none where nothing answered.
struct Typing(Option<tokio::net::UnixStream>);

#[async_trait::async_trait(?Send)]
impl TerminalClient for Typist {
    fn recipe(&self) -> &str {
        "cleat-session"
    }

    async fn open(&self, socket: &Path, _: &Facet, _: AttachMode) -> Result<Box<dyn Seat>, String> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let Ok(mut stream) = tokio::net::UnixStream::connect(socket).await else { return Ok(Box::new(Typing(None))) };
        stream.write_all(b"GET / HTTP/1.1\r\n\r\n").await.map_err(|error| error.to_string())?;
        stream.read_exact(&mut [0; 38]).await.map_err(|error| error.to_string())?;
        self.opened.set(self.opened.get() + 1);
        Ok(Box::new(Typing(Some(stream))))
    }
}

#[async_trait::async_trait(?Send)]
impl Seat for Typing {
    async fn ended(&mut self) -> Result<Option<i32>, String> {
        let Some(stream) = &mut self.0 else { return Ok(Some(1)) };
        let _ = tokio::io::AsyncReadExt::read(stream, &mut [0]).await;
        Ok(Some(RECONNECT_STATUS))
    }

    async fn stop(&mut self) {
        self.0 = None;
    }
}

// flotillad forwards a contained crew's terminal to this host, so its restart breaks what is
// attached and leaves a Binding that Tender, which stays up, still calls available, where nothing
// answers. The viewer waits, saying for what, opens the terminal again once the new
// flotillad forwards it, and still ends, saying why, once the terminal has ended.
#[tokio::test(start_paused = true)]
async fn a_contained_crews_terminal_comes_back_across_a_flotillad_restart() {
    let cleat = socket_dir();
    let daemon = TestDaemon::builder()
        .tender(true)
        .agent("turn_delay_ms = 86400000")
        .terminal(&format!("runtime_root = \"{}\"", cleat.path().display()))
        .start()
        .await;
    let _daemon = stand_in_daemon(cleat.path());
    let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
    running_sessions(&daemon, 1).await;
    let sockets = socket_dir();
    let (main, served_at) = (sockets.path().join("d.sock"), sockets.path().join("p.sock"));
    let (Reach { tender, .. }, socket) = reached(&daemon, sockets.path(), true);
    let process = Process::serve(&served_at, &main);
    let cli = Cli::try_parse_from(["flotilla", "--socket", &served_at.display().to_string()]).expect("the CLI's arguments");
    let reach = Reach { daemon: reach(&cli, &Host(None)).expect("the CLI reaches it").daemon, tender };

    let client = Typist::default();
    let attach = Attach { reference: convoy.clone(), mode: AttachMode::Watch, follow: false, wait: false };
    let clients: [&dyn TerminalClient; 1] = [&client];
    let waits = std::cell::RefCell::new(Vec::new());
    let mut note = |note: Note<'_>| {
        match note {
            // Virtual time may pass while Tender answers over its socket.
            Note::Unbound(_, why) if !why.contains("has not told") => waits.borrow_mut().push(why.to_owned()),
            _ => {}
        }
    };
    let viewing = view(&attach, &reach, &clients, &mut note);
    let restarting = async {
        until(|| client.opened.get() == 1).await;
        waits.borrow_mut().clear();
        drop((process, socket));
        let stopped = daemon.stop().await;
        until(|| !waits.borrow().is_empty()).await;
        let daemon = stopped.start().await;
        let socket = daemon.serve_socket(&main);
        let _process = Process::serve(&served_at, &main);
        until(|| client.opened.get() == 2).await;
        assert!(daemon.lose_crew(&convoy, "coder"), "the crew runs on");
        let _held = (daemon, socket);
        std::future::pending::<()>().await
    };
    let ended = tokio::select! {
        ended = viewing => ended,
        () = restarting => unreachable!(),
    };

    let Ok(Ended::Facet(why)) = ended else { panic!("the viewer outlives the restart, and the facet's end stops it: {ended:?}") };
    assert!(why.contains("/role:coder/session:") && why.contains("ended"), "{why}");
    let waits = waits.into_inner();
    assert!(matches!(&waits[..], [why] if why.contains("nothing answers")), "said once, for what: {waits:?}");
}

// Following a convoy whose work fails stops once it has failed, naming it, rather than waiting
// for a session that will never run. The convoy starts once the viewer waits for it: one that
// fails at its start also retires, and a viewer that first reads the tables after that never
// sees it (#5168).
#[tokio::test(start_paused = true)]
async fn following_a_convoy_that_fails_stops_and_names_its_failure() {
    let daemon = TestDaemon::builder().environment("failure_rate = 1.0").start().await;
    let sockets = socket_dir();
    let (reach, _socket) = reached(&daemon, sockets.path(), false);

    let role = "failing-coder";
    let attach = Attach { reference: format!("{role}@{FLEET_PROJECT}"), mode: AttachMode::Shared, follow: true, wait: true };
    let cleat = Cleat::default();
    let clients: [&dyn flotilla_cli::frontend::attach::TerminalClient; 1] = [&cleat];
    let waiting = tokio::sync::Notify::new();
    let mut noted = |note: Note<'_>| {
        if matches!(note, Note::Waiting(_)) {
            waiting.notify_one();
        }
    };
    let starting = async {
        waiting.notified().await;
        let started = daemon.execute(catalog::dispatch(role, CrewMix::Coder.workflow_name(), DUMMY_FULFILMENT_KIND)).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "dispatch {role}: {started:?}");
    };
    let (ended, ()) = tokio::join!(view(&attach, &reach, &clients, &mut noted), starting);

    let why = ended.expect_err("a failed convoy ends the follow");
    assert!(why.starts_with("convoy convoy-") && why.contains(" has ended: Failed"), "{why}");
}
