//! A crew is one crew whichever way it runs, in a terminal or as a conversation fed to its vessel's
//! Fearnought server: it is found, addressed, held for, told of and allowed the same. Each
//! test here runs its one case for a crew run each way.
use std::{path::PathBuf, time::Duration};

use flotilla_agent::adapter::LOST_VESSELS_HEADING;
use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{
        cloud_fulfilment_kind, CrewMix, DUMMY_CLOUD_FULFILMENT_KIND, DUMMY_FEEDER_FULFILMENT_KIND, DUMMY_FULFILMENT_KIND, FLEET_PROJECT,
    },
    SCRIPT_LINE_PREFIX,
};
use flotilla_environment::environment::dummy::{LaunchAnswer, AGENT_HELLO};
use flotilla_protocol::{
    agent_choice::FEARNOUGHT_NEED,
    query::{CrewListMember, CrewMessageView, FleetListRow},
    CommandAction, CommandValue, CrewAttention, CrewCommandContext, PersonInboxItem,
};
use flotilla_resources::{
    delivery_hold::DELIVERY_HOLD_FOR, ConvoyPhase, FulfilmentGrant, FulfilmentKind, Project, SupervisionTarget, TASK_WORKFLOW,
};
use serde_json::json;

use crate::{
    crew_away_from_home::{convoy_address, crew_of, crew_on},
    fearnought::{servers_until, stop_feeder},
    message_delivery::operator_message,
    text,
};

/// How a crew runs, by the shape that has it run so.
const WAYS: [&str; 2] = ["tui", "feeder"];

/// The script of a crew that does nothing of its own while its convoy runs.
const WAITING: &str = "supervisor";

/// The start of a task `name`, its worker run `way` in a vessel of `kind` and doing nothing of its own.
fn waiting_task(name: &str, way: &str, kind: &str) -> CommandAction {
    let mut start = flotilla_dummy_fleet::catalog::dispatch(name, TASK_WORKFLOW, kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec![format!("code=dummy:{way}").parse().expect("the dummy harness declares it")];
    intent.instruction = Some(format!("Wait to be told.\n{SCRIPT_LINE_PREFIX} {WAITING}"));
    start
}

/// A task's worker run one of [`WAYS`], idle.
struct Seat {
    convoy: String,
    vessel: String,
    /// Its session, which its crew id names.
    session: String,
}

impl Seat {
    async fn start(daemon: &TestDaemon, name: &str, way: &str) -> Self {
        Self::start_in(daemon, FLEET_PROJECT, name, way).await
    }

    async fn start_in(daemon: &TestDaemon, project: &str, name: &str, way: &str) -> Self {
        let kind = if way == "tui" { DUMMY_FULFILMENT_KIND } else { DUMMY_FEEDER_FULFILMENT_KIND };
        let mut start = waiting_task(name, way, kind);
        let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
        intent.project_ref = project.to_owned();
        let started = daemon.execute(start).await;
        let CommandValue::ConvoyStarted { .. } = &started else { panic!("{way}: {started:?}") };
        let convoy = daemon.convoys().into_iter().find(|convoy| convoy.role() == name).expect("the convoy").launch.name;
        let idle = daemon
            .wait_row("the worker idle after its brief", "agent_session", "", |row| {
                text(row, "convoy") == convoy && text(row, "activity") == "Idle" && !text(row, "thread_id").is_empty()
            })
            .await;
        let session = text(&idle, "resource.name").to_owned();
        Self { convoy, vessel: text(&idle, "vessel").to_owned(), session }
    }

    /// The worker's inbox.
    fn inbox(&self) -> String {
        let project = flotilla_address::Address::project(FLEET_PROJECT).expect("the fleet project");
        flotilla_resources::convoy::engine::seat_address(&project, &self.convoy, "worker").expect("the worker's seat").to_string()
    }

    /// Sends the worker message `name`, as its operator.
    async fn tell(&self, daemon: &TestDaemon, name: &str) {
        let document = operator_message(name, &self.inbox());
        let applied = daemon.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "{name} is admitted: {applied:?}");
    }

    /// Waits until `daemon`, just restarted, has taken up the worker's vessel, as the worker receiving a
    /// message shows. Taking it up forwards the daemon's own socket there, which the crew calls through;
    /// until then the crew's session is only the record the daemon before it left.
    async fn taken_up(&self, daemon: &TestDaemon) {
        self.tell(daemon, "after-the-restart").await;
        let received = |row: &flotilla_protocol::table::Row| {
            text(row, "resource.name").ends_with("/message:after-the-restart") && text(row, "receiver_id") == self.session
        };
        daemon.wait_row("the message received", "message", "", received).await;
    }

    fn context(&self) -> CrewCommandContext {
        CrewCommandContext {
            namespace: Some(NAMESPACE.into()),
            convoy: Some(self.convoy.clone()),
            vessel_ref: Some(self.vessel.clone()),
            role: Some("worker".into()),
            ..Default::default()
        }
    }

    /// Itself, as `flotilla crew list` shows it.
    async fn member(&self, daemon: &TestDaemon) -> CrewListMember {
        let CommandValue::CrewList(list) = daemon.execute(CommandAction::QueryCrewList { context: self.context() }).await else {
            panic!("a crew list")
        };
        list.members.into_iter().find(|member| member.role == "worker").expect("the worker")
    }

    fn phase(&self, daemon: &TestDaemon) -> ConvoyPhase {
        daemon.convoy(&self.convoy).expect("the convoy").phase
    }
}

/// What gives turns to a crew run one of [`WAYS`], out of reach until restored: a fed crew's server. A
/// terminal crew's refusals are its pool's own (`refusal_rate`), so nothing of it is hidden.
struct Unreachable(Option<(PathBuf, PathBuf)>);

impl Unreachable {
    async fn hide(daemon: &TestDaemon, way: &str) -> Self {
        if way == "tui" {
            return Self(None);
        }
        let listed = servers_until(daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
        let socket = listed[0].endpoint.clone().expect("a socket");
        let hidden = socket.with_extension("hidden");
        std::fs::rename(&socket, &hidden).expect("hide the socket");
        Self(Some((socket, hidden)))
    }

    fn restore(self) {
        if let Some((socket, hidden)) = self.0 {
            std::fs::rename(hidden, socket).expect("restore the socket");
        }
    }
}

// Behaviour (#5986): a landing convoy is not delivered while a message waits for its crew's live session,
// however long that is.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_for_a_live_crew_holds_its_convoys_landing() {
    let hold = DELIVERY_HOLD_FOR.to_std().expect("a hold");
    for way in WAYS {
        let daemon = TestDaemon::builder().tender(true).terminal("refusal_rate = 1.0").start().await;
        let seat = Seat::start(&daemon, "landing", way).await;
        let hidden = Unreachable::hide(&daemon, way).await;
        seat.tell(&daemon, "waiting").await;
        let done = CommandAction::CrewComplete { context: seat.context(), message: None, disposition: None };
        assert_eq!(daemon.execute(done).await, CommandValue::Ok, "{way}");

        tokio::time::sleep(3 * hold).await;
        assert_eq!(seat.phase(&daemon), ConvoyPhase::Landing, "{way}: held for the message");
        hidden.restore();
    }
}

/// Has the fleet's project name the worker of its convoy `ruling` as its supervisor.
async fn supervised_by_ruling(daemon: &TestDaemon) {
    let mut project = daemon.get::<Project>(FLEET_PROJECT).await.expect("the project").spec;
    let supervisor = SupervisionTarget::ProjectCrew { convoy_role: "ruling".into(), vessel: String::new(), role: "worker".into() };
    project.supervision = Some(vec![supervisor]);
    daemon.apply::<Project>(FLEET_PROJECT, project).await;
}

// Behaviour: the crew its project names as its supervisor may use a supervisor's verbs on that
// project, a crew in any other seat of it may not, and neither reaches another project.
#[tokio::test(start_paused = true)]
async fn a_supervising_crew_may_use_its_verbs_and_no_other_crew_may() {
    let fleet = format!("project:{FLEET_PROJECT}");
    for way in WAYS {
        let daemon = TestDaemon::builder().tender(true).start().await;
        supervised_by_ruling(&daemon).await;
        let ruling = Seat::start(&daemon, "ruling", way).await;
        let other = Seat::start(&daemon, "other", way).await;
        let daemon = daemon.restart().await;
        ruling.taken_up(&daemon).await;
        other.taken_up(&daemon).await;

        let supervisor = crew_on(&daemon, &ruling.convoy, "worker").await;
        supervisor.done("project.explain", &fleet, json!({})).await;
        supervisor.done("convoy.explain", &convoy_address(&other.convoy), json!({})).await;
        supervisor.refused("project.explain", "project:elsewhere", json!({}), "not this crew's project").await;

        let worker = crew_on(&daemon, &other.convoy, "worker").await;
        worker.refused("project.explain", &fleet, json!({}), "not the project's current supervisor").await;
        worker
            .refused("convoy.abandon", &convoy_address(&ruling.convoy), json!({ "reason": "not mine" }), "not started by this crew")
            .await;
    }
}

// Behaviour: a supervisor's authority is its session's newest launch's: once the session has been
// launched again, the crew id it had is refused what its new one may do.
#[tokio::test(start_paused = true)]
async fn a_supervisors_old_crew_id_is_refused_once_its_session_is_launched_again() {
    let fleet = format!("project:{FLEET_PROJECT}");
    for way in WAYS {
        let daemon = TestDaemon::builder().tender(true).start().await;
        supervised_by_ruling(&daemon).await;
        let ruling = Seat::start(&daemon, "ruling", way).await;
        let daemon = daemon.restart().await;
        ruling.taken_up(&daemon).await;
        let old = crew_on(&daemon, &ruling.convoy, "worker").await;
        old.done("project.explain", &fleet, json!({})).await;

        if way == "tui" {
            assert!(daemon.end_crew(&ruling.convoy, "worker"), "{way}: the supervisor runs");
        } else {
            let listed = servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
            let feeder =
                daemon.wait_row("the supervisor's feeder", "process", "", |row| text(row, "resource.name") == ruling.session).await;
            stop_feeder(listed[0].endpoint.as_ref().expect("a socket"), text(&feeder, "identity")).await;
        }
        // The old session may still be listed beside it.
        let again = daemon
            .wait_row("the supervisor launched again", "agent_session", "", |row| {
                text(row, "convoy") == ruling.convoy && text(row, "resource.name") != ruling.session && !text(row, "thread_id").is_empty()
            })
            .await;
        let new = crew_of(&daemon, &again).await;
        new.done("project.explain", &fleet, json!({})).await;
        old.refused("project.explain", &fleet, json!({}), "claims disagree with placed crew identity").await;
    }
}

// Behaviour: a crew's seat is an address that reaches the session holding it: a message waiting
// there is shown as one for that crew.
#[tokio::test(start_paused = true)]
async fn a_message_waiting_at_a_crews_address_is_shown_as_that_crews() {
    for way in WAYS {
        let daemon = TestDaemon::builder().tender(true).terminal("refusal_rate = 1.0").start().await;
        let seat = Seat::start(&daemon, "addressed", way).await;
        let hidden = Unreachable::hide(&daemon, way).await;
        seat.tell(&daemon, "told").await;
        let explain = CommandAction::QueryExplainConvoy { namespace: Some(NAMESPACE.into()), name: seat.convoy.clone() };
        let CommandValue::ConvoyExplanation(explained) = daemon.execute(explain).await else { panic!("{way}: an explanation") };
        let ours = |message: &&CrewMessageView| message.name.ends_with("told");
        let told = explained.messages.iter().find(ours).unwrap_or_else(|| panic!("{way}: {:?}", explained.messages));
        let reaches = told.current_receiver.as_deref().and_then(|receiver| receiver.parse::<flotilla_address::RoleAddress>().ok());
        assert_eq!(
            reaches.map(|named| (named.convoy, named.role)),
            Some((Some(seat.convoy.clone()), "worker".to_owned())),
            "{way}: {told:?}"
        );
        hidden.restore();
    }
}

/// The waiting person-inbox items that say `convoy`'s crew takes no turn.
async fn told_of_refusals(daemon: &TestDaemon) -> Vec<PersonInboxItem> {
    crate::person_push::person_inbox(daemon).await.into_iter().filter(|item| item.body.contains("refused")).collect()
}

// Behaviour (#5167): a crew that keeps refusing its turns reaches a person. A refusal or two says
// nothing; a row of them is told once, naming the refusal's reason, and the crew's own listing
// gives the same reason beside its attention. Once it takes a turn the attention is withdrawn, by a
// daemon that restarted since it told it too.
#[tokio::test(start_paused = true)]
async fn a_crew_that_keeps_refusing_its_turns_is_told_to_a_person_with_the_reason() {
    for (way, why) in [(WAYS[0], "composer selector did not match"), (WAYS[1], "fearnought")] {
        let daemon = TestDaemon::builder().tender(true).terminal("refusal_rate = 1.0").start().await;
        let seat = Seat::start(&daemon, "refusing", way).await;
        let hidden = Unreachable::hide(&daemon, way).await;
        seat.tell(&daemon, "refused").await;

        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(told_of_refusals(&daemon).await, [], "{way}: a refusal or two is no person's business");
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        let told = told_of_refusals(&daemon).await;
        assert!(matches!(told.as_slice(), [one] if one.body.contains(why)), "{way}: one attention for one row of refusals: {told:?}");
        let member = seat.member(&daemon).await;
        assert_eq!(member.attention, Some(CrewAttention::NeedsInput), "{way}: {member:?}");
        assert!(member.reason.as_deref().is_some_and(|reason| reason.contains(why)), "{way}: {member:?}");

        let settings = daemon.config_dir().join("daemon.toml");
        let refusing = std::fs::read_to_string(&settings).expect("the daemon's settings");
        std::fs::write(&settings, refusing.replace("refusal_rate = 1.0", "refusal_rate = 0.0")).expect("settings");
        hidden.restore();
        // The dummy terminals read their rate as their process starts, and the dummy Fearnought servers
        // end with it, as real ones do not.
        let daemon = if way == "tui" { daemon.restart_process().await } else { daemon.restart().await };
        tokio::time::sleep(Duration::from_secs(2 * 60)).await;
        let taken = |row: &flotilla_protocol::table::Row| {
            text(row, "resource.name").ends_with("/message:refused") && text(row, "receiver_id") == seat.session
        };
        assert!(daemon.rows("message", "").await.iter().any(taken), "{way}: the waiting turn is taken");
        assert_eq!(told_of_refusals(&daemon).await, [], "{way}: nothing is left to tell a person");
    }
}

// Behaviour: each crew has its row in the fleet, which names its session, and a crew's id finds the rows
// of its own project and no other's.
#[tokio::test(start_paused = true)]
async fn a_crew_has_its_fleet_row_and_is_found_by_its_crew_id() {
    for way in WAYS {
        let daemon = TestDaemon::builder().tender(true).start().await;
        let project = daemon.get::<Project>(FLEET_PROJECT).await.expect("the project").spec;
        daemon.apply::<Project>("beside", project).await;
        let seats = [Seat::start(&daemon, "listed", way).await, Seat::start_in(&daemon, "beside", "listed-beside", way).await];
        let listed = async |crew_id: Option<String>| {
            let listed = daemon.execute(CommandAction::QueryFleetList { project: None, crew_id, convoy: None }).await;
            let CommandValue::FleetList(listed) = listed else { panic!("{way}: {listed:?}") };
            let ours = |row: &FleetListRow| seats.iter().any(|seat| row.convoy_ref.as_deref() == Some(&seat.convoy));
            listed.rows.into_iter().filter(ours).collect::<Vec<_>>()
        };
        assert_eq!(listed(None).await.len(), 2, "{way}: a row for each crew");
        for seat in &seats {
            let rows = listed(Some(seat.session.clone())).await;
            let [row] = rows.as_slice() else { panic!("{way}: one row for one crew id: {rows:?}") };
            assert_eq!(
                (row.convoy_ref.as_ref(), row.crew.as_str(), row.session.is_some(), row.attention),
                (Some(&seat.convoy), "work/worker", true, Some(CrewAttention::Idle)),
                "{way}: {row:?}"
            );
            assert_eq!(row.crew_state, "running", "{way}: {row:?}");
        }
    }
}

/// Grants the fleet's crews a credential, which each crew's vessel is then delivered as a file: a
/// dummy vessel has no programs for a forge credential's check to run.
async fn grant_a_credential(daemon: &TestDaemon) {
    use flotilla_resources::{CredentialGrant, CredentialSpec, Host, ResourceObject};
    const STORE: &str = "review-store";
    let secret = daemon.config_dir().join("review-store.json");
    std::fs::write(&secret, r#"{"access_key_id":"placeholder","secret_access_key":"placeholder"}"#).expect("placeholder key");
    let consumer = json!({
        "adapter": "review-bundle-store",
        "endpoint": "https://store.example.test",
        "bucket": "reviews",
        "region": "auto",
        "public_base_url": "https://reviews.example.test",
    });
    let credential = json!({ "consumer": consumer, "lifecycle": "static", "source": { "kind": "file", "path": secret } });
    daemon.apply::<CredentialSpec>(STORE, serde_json::from_value(credential).expect("credential")).await;
    let grant = json!({ "credentials": [STORE], "selector": { "projects": [FLEET_PROJECT] } });
    daemon.apply::<CredentialGrant>("review-store", serde_json::from_value(grant).expect("grant")).await;
    let holds = |host: &ResourceObject<Host>| {
        host.status.as_ref().and_then(|status| status.held_credentials().ok()).is_some_and(|held| held.contains(STORE))
    };
    daemon.wait("the host holds the credential", holds).await;
}

/// How many times a crew run `way` was given `prompt`: as its transcript says of a terminal's `thread`,
/// and as its thread at `server` shows of a feeder's.
async fn times_given(daemon: &TestDaemon, way: &str, thread: &str, server: Option<&PathBuf>, prompt: &str) -> usize {
    let Some(server) = server.filter(|_| way != "tui") else {
        let log = daemon.session_log("claude-code", thread).await.unwrap_or_default();
        return log.iter().map(|generation| String::from_utf8_lossy(&generation.bytes).matches(prompt).count()).sum();
    };
    crate::given_once::prompts(server, thread).await.iter().map(|given| given.matches(prompt).count()).sum()
}

/// A crew run some way that a resume is given to at once, and where to look for what it was given.
struct Resumable {
    way: &'static str,
    seat: Seat,
    thread: String,
    server: Option<PathBuf>,
    /// Its vessel's environment.
    environment: String,
}

impl Resumable {
    /// Starts the crew on a daemon whose crews are granted a credential, which a resume delivers.
    async fn start(way: &'static str) -> (TestDaemon, Self) {
        // A resume is given at once to a crew that is not at work: a terminal's has stalled, and a
        // feeder's idles at a turn's end.
        let daemon = TestDaemon::builder().tender(true).session_log_store(true).agent("stall_rate = 1.0").start().await;
        grant_a_credential(&daemon).await;
        let seat = if way == "tui" {
            let convoy = daemon.dispatch(CrewMix::Coder, DUMMY_FULFILMENT_KIND).await;
            daemon.wait_convoy_named(&convoy, "a stalled crew", |read| read.stalled().is_some()).await;
            let ours = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy && !text(row, "thread_id").is_empty();
            let session = daemon.wait_row("the coder's session", "agent_session", "", ours).await;
            Seat { convoy, vessel: text(&session, "vessel").to_owned(), session: text(&session, "resource.name").to_owned() }
        } else {
            Seat::start(&daemon, "restarted", way).await
        };
        let server = match way {
            "tui" => None,
            _ => servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await[0].endpoint.clone(),
        };
        let thread = daemon.rows("agent_session", "").await.into_iter().find(|row| text(row, "resource.name") == seat.session);
        let thread = text(&thread.expect("the worker's session"), "thread_id").to_owned();
        let environment = flotilla_resources::checkout_path::environment_name(&seat.vessel, &daemon.home());
        (daemon, Self { way, seat, thread, server, environment })
    }

    async fn resume(&self, daemon: &TestDaemon, prompt: &str) -> CommandValue {
        let resume = CommandAction::ConvoyResume {
            namespace: Some(NAMESPACE.into()),
            name: self.seat.convoy.clone(),
            prompt: prompt.into(),
            vessel: None,
            role: None,
            reopen: false,
            invocation: Some(uuid::Uuid::new_v4().to_string()),
        };
        daemon.execute(resume).await
    }

    async fn given(&self, daemon: &TestDaemon, prompt: &str) -> usize {
        times_given(daemon, self.way, &self.thread, self.server.as_ref(), prompt).await
    }

    /// Asserts that the crew comes to be given `prompt`, once.
    async fn is_given_once(&self, daemon: &TestDaemon, prompt: &str) {
        for _ in 0..600 {
            if self.given(daemon, prompt).await > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        // Long enough for one given twice to be seen twice.
        tokio::time::sleep(3 * DELIVERY_HOLD_FOR.to_std().expect("a hold")).await;
        assert_eq!(self.given(daemon, prompt).await, 1, "{}: the crew is given the resume once", self.way);
    }
}

// Behaviour (#5559): a resume sent after a daemon restart, before the daemon has taken its crew's
// vessel up again, is accepted and kept. The crew is given it once the vessel is taken up, once.
#[tokio::test(start_paused = true)]
async fn a_resume_sent_before_its_crews_vessel_is_taken_up_again_is_kept_and_given_once() {
    const PROMPT: &str = "Carry on after the restart.";
    for way in WAYS {
        let (daemon, crew) = Resumable::start(way).await;
        let environment = crew.environment.clone();

        // The vessel's agent is silent as the daemon starts, so it is taken up only once it answers.
        let stopped = daemon.stop().await;
        assert!(stopped.vendor().silence_agent(&environment, true), "{way}: {environment} is the vendor's");
        let daemon = stopped.start().await;
        let resumed = crew.resume(&daemon, PROMPT).await;
        assert!(!matches!(resumed, CommandValue::Error { .. }), "{way}: {resumed:?}");
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(daemon.vendor().silence_agent(&environment, false));

        crew.is_given_once(&daemon, PROMPT).await;

        // A vessel that is gone is not one still to be taken up: a resume there is refused. The
        // terminal's crew finished once resumed, and its vessel went with its convoy.
        daemon.vendor().vanish(&environment);
        let gone = |row: &flotilla_protocol::table::Row| {
            text(row, "resource.name") == environment && ["Lost", "Gone"].contains(&text(row, "state"))
        };
        daemon.wait_row("the vessel's environment gone", "environment", "", gone).await;
        let refused = crew.resume(&daemon, "Carry on without a vessel.").await;
        assert!(matches!(refused, CommandValue::Error { .. }), "{way}: {refused:?}");
    }
}

// Behaviour (#5667): a resume sent while the daemon's link to its crew's vessel is down, as just after
// the vessel's drydockd restarted, is accepted and kept. The crew is given it once the vessel answers,
// once, whether the link is back as the resume waits for it or only later.
#[tokio::test(start_paused = true)]
async fn a_resume_sent_while_its_crews_vessel_does_not_answer_is_kept_and_given_once() {
    const PROMPT: &str = "Carry on after the drydock's restart.";
    for (way, down) in WAYS.into_iter().flat_map(|way| [(way, 1), (way, 120)]) {
        let (daemon, crew) = Resumable::start(way).await;
        assert!(daemon.vendor().drop_link(&crew.environment, true), "{way}: {} is the vendor's", crew.environment);
        let restored = async {
            tokio::time::sleep(Duration::from_secs(down)).await;
            assert_eq!(crew.given(&daemon, PROMPT).await, 0, "{way}: nothing reaches the crew over a link that is down");
            assert!(daemon.vendor().drop_link(&crew.environment, false));
        };
        let (resumed, ()) = tokio::join!(crew.resume(&daemon, PROMPT), restored);
        assert!(!matches!(resumed, CommandValue::Error { .. }), "{way}, down {down} s: {resumed:?}");
        crew.is_given_once(&daemon, PROMPT).await;
    }
}

// Behaviour (#5638): a vessel killed for memory as its crew's checkout is made drops the daemon's
// connections before its vendor says it stopped. What was being started waits for the vendor's word:
// the convoy goes on in a new vessel and says the first was killed for memory, or, where the vessel
// answers again, goes on in the one it had.
#[tokio::test(start_paused = true)]
async fn a_vessel_that_stops_answering_as_its_checkout_is_made_is_waited_for() {
    for (way, killed) in WAYS.into_iter().flat_map(|way| [(way, true), (way, false)]) {
        let case = format!("{way}, killed: {killed}");
        let daemon = TestDaemon::builder().tender(true).start().await;
        // A sandbox's checkouts are made in it, where a container's are made on its host before it.
        let kind = if way == "tui" { DUMMY_CLOUD_FULFILMENT_KIND } else { "feeder-sandbox" };
        if way == "feeder" {
            let mut sandbox = cloud_fulfilment_kind();
            sandbox.grants.insert(FulfilmentGrant(FEARNOUGHT_NEED.to_owned()));
            daemon.apply::<FulfilmentKind>(kind, sandbox).await;
        }
        daemon.vendor().hold_directories(true);
        let started = daemon.execute(waiting_task("killed", way, kind)).await;
        assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{case}: {started:?}");
        let vessel = |row: &flotilla_protocol::table::Row| {
            text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-")
        };
        let first = text(&daemon.wait_row("the first vessel", "environment", "", vessel).await, "resource.name").to_owned();
        let asked = |row: &flotilla_protocol::table::Row| text(row, "environment") == first && text(row, "state") == "Requested";
        daemon.wait_row("its checkout", "checkout", "", asked).await;
        // Under way, held as it is made, as the link drops.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(daemon.vendor().drop_link(&first, true));
        daemon.vendor().hold_directories(false);
        tokio::time::sleep(Duration::from_secs(60)).await;
        let convoy = daemon.every_convoy().await.into_iter().find(|convoy| convoy.role() == "killed").expect("the convoy");
        assert_eq!(convoy.phase, ConvoyPhase::Active, "{case}: {:?}", convoy.message());
        assert_eq!(daemon.counts().sessions_launched, 0, "{case}");
        // The count is of terminals: a feeder's launch has a record of its own.
        let launches = [daemon.rows("terminal_session", "").await, daemon.rows("process", "").await].concat();
        assert!(launches.is_empty(), "{case}: {launches:?}");
        if killed {
            assert!(daemon.vendor().kill_for_memory(&first));
        } else {
            assert!(daemon.vendor().drop_link(&first, false));
        }

        let idle = |row: &flotilla_protocol::table::Row| text(row, "convoy") == convoy.launch.name && text(row, "activity") == "Idle";
        daemon.wait_row("the crew started", "agent_session", "", idle).await;
        assert_eq!(daemon.counts().environments_provisioned, if killed { 2 } else { 1 }, "{case}");
        let query = CommandAction::QueryExplainConvoy { namespace: None, name: convoy.launch.name.clone() };
        let CommandValue::ConvoyExplanation(explanation) = daemon.execute(query).await else { panic!("{case}: no explanation") };
        let reasons: Vec<_> = explanation.vessel_losses.iter().map(|loss| loss.reason.as_deref().unwrap_or_default()).collect();
        assert_eq!(reasons.len(), usize::from(killed), "{case}: {reasons:?}");
        assert!(reasons.iter().all(|reason| reason.contains(&first) && reason.contains("memory")), "{case}: {reasons:?}");
    }
}

// Behaviour (#5895): a vessel whose link drops as its terminal pool is asked for a crew's session
// starts none while the link is down. The launch waits, and the session starts once the vessel answers.
#[tokio::test(start_paused = true)]
async fn a_vessel_that_stops_answering_as_its_session_starts_is_waited_for() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    daemon.vendor().hold_launches(true);
    let started = daemon.execute(waiting_task("held", "tui", DUMMY_CLOUD_FULFILMENT_KIND)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let launch = daemon.wait_row("the crew's launch", "terminal_session", "", |row| text(row, "state") == "Requested").await;
    let environment = text(&launch, "environment");
    // Under way, held in the pool, as the link drops.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(daemon.vendor().drop_link(environment, true));
    daemon.vendor().hold_launches(false);
    tokio::time::sleep(Duration::from_secs(60)).await;
    let states: Vec<_> = daemon.rows("terminal_session", "").await.iter().map(|row| text(row, "state").to_owned()).collect();
    assert_eq!((daemon.counts().sessions_launched, states), (0, vec!["Requested".to_owned()]));

    assert!(daemon.vendor().drop_link(environment, false));
    daemon.wait_row("the session started", "terminal_session", "", |row| text(row, "state") == "Realised").await;
    assert_eq!((daemon.counts().sessions_launched, daemon.counts().environments_provisioned), (1, 1));
}

/// Starts the convoy `name`, its crew run `way` in a dummy sandbox, and its first launch's row.
async fn launching_in_a_sandbox(daemon: &TestDaemon, name: &str, way: &str) -> flotilla_protocol::table::Row {
    let (kind, table) = if way == "tui" { (DUMMY_CLOUD_FULFILMENT_KIND, "terminal_session") } else { ("feeder-sandbox", "process") };
    if way == "feeder" {
        let mut sandbox = cloud_fulfilment_kind();
        sandbox.grants.insert(FulfilmentGrant(FEARNOUGHT_NEED.to_owned()));
        daemon.apply::<FulfilmentKind>(kind, sandbox).await;
    }
    let started = daemon.execute(waiting_task(name, way, kind)).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{way}: {started:?}");
    daemon.wait_row("the crew's launch", table, "", |row| text(row, "state") == "Requested").await
}

// Behaviour (#5956): a vessel's link that breaks as its crew's session is asked for, and is back by
// the time the daemon asks its agent, has the launch go on in that vessel.
#[tokio::test(start_paused = true)]
async fn a_link_that_breaks_and_is_back_as_a_session_starts_does_not_end_its_convoy() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    daemon.vendor().hold_launches(true);
    let launch = launching_in_a_sandbox(&daemon, "broken", "tui").await;
    let environment = text(&launch, "environment");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(daemon.vendor().drop_link(environment, true));
    daemon.vendor().hold_launches(false);
    tokio::time::sleep(AGENT_HELLO / 6).await;
    assert!(daemon.vendor().drop_link(environment, false));

    tokio::time::sleep(Duration::from_secs(60)).await;
    let convoy = daemon.every_convoy().await.into_iter().find(|convoy| convoy.role() == "broken").expect("the convoy");
    assert_eq!(convoy.phase, ConvoyPhase::Active, "{:?}", convoy.message());
    let states: Vec<_> = daemon.rows("terminal_session", "").await.iter().map(|row| text(row, "state").to_owned()).collect();
    assert_eq!(states, ["Realised"]);
    assert_eq!((daemon.counts().sessions_launched, daemon.counts().environments_provisioned), (1, 1));
}

// Behaviour (#5956): a crew's session, or its feeder, that was started, or took its brief, while the
// answer was lost with the vessel's link is the one its launch goes on with: it is started once and
// given its brief once, whether the link is back at once or only later.
#[tokio::test(start_paused = true)]
async fn a_session_whose_answer_was_lost_is_started_once() {
    let losses = [("tui", LaunchAnswer::Started), ("feeder", LaunchAnswer::Started), ("feeder", LaunchAnswer::Briefed)];
    for ((way, answer), down) in losses.into_iter().flat_map(|loss| [(loss, AGENT_HELLO / 6), (loss, AGENT_HELLO * 4)]) {
        let case = format!("{way}, {answer:?} lost, back after {down:?}");
        let daemon = TestDaemon::builder().tender(true).start().await;
        daemon.vendor().lose_launch_answer(answer);
        let launch = launching_in_a_sandbox(&daemon, "lost", way).await;
        let environment = text(&launch, "environment").to_owned();
        let started = || match way {
            "tui" => daemon.counts().sessions_launched,
            _ => daemon.vendor().feeders_started(&environment).expect("the vendor holds it"),
        };
        while started() == 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(down).await;
        assert!(daemon.vendor().drop_link(&environment, false), "{case}");

        tokio::time::sleep(Duration::from_secs(60)).await;
        let convoy = daemon.every_convoy().await.into_iter().find(|convoy| convoy.role() == "lost").expect("the convoy");
        assert_eq!(convoy.phase, ConvoyPhase::Active, "{case}: {:?}", convoy.message());
        let table = if way == "tui" { "terminal_session" } else { "process" };
        let states: Vec<_> = daemon.rows(table, "").await.iter().map(|row| text(row, "state").to_owned()).collect();
        assert_eq!(states, ["Realised"], "{case}");
        assert_eq!((started(), daemon.counts().environments_provisioned), (1, 1), "{case}");
        if way == "feeder" {
            let threaded = |row: &flotilla_protocol::table::Row| !text(row, "thread_id").is_empty();
            let session = daemon.wait_row("its session", "agent_session", "", threaded).await;
            let listed = servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
            let socket = listed[0].endpoint.clone().expect("a socket");
            let prompts = crate::given_once::prompts(&socket, text(&session, "thread_id")).await;
            assert_eq!(prompts.len(), 1, "{case}: {prompts:?}");
        }
    }
}

// Behaviour (#5956): a session that cannot start fails its convoy with its own reason, at once where
// its vessel's link held, and where the link broke first, once the launch has gone on.
#[tokio::test(start_paused = true)]
async fn a_session_that_cannot_start_fails_its_convoy_with_its_own_reason() {
    for breaks in [false, true] {
        let daemon = TestDaemon::builder().tender(true).start().await;
        daemon.vendor().hold_launches(true);
        let launch = launching_in_a_sandbox(&daemon, "refused", "tui").await;
        let environment = text(&launch, "environment");
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(daemon.vendor().fail_commands(environment, "true", 1));
        if breaks {
            assert!(daemon.vendor().drop_link(environment, true));
        }
        daemon.vendor().hold_launches(false);
        if breaks {
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(daemon.vendor().drop_link(environment, false));
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
        let convoy = daemon.every_convoy().await.into_iter().find(|convoy| convoy.role() == "refused").expect("the convoy");
        let message = convoy.message().unwrap_or_default();
        assert_eq!(convoy.phase, ConvoyPhase::Failed, "breaks: {breaks}: {message}");
        assert!(message.contains("DeadlineExceeded"), "breaks: {breaks}: {message}");
        assert_eq!((daemon.counts().sessions_launched, daemon.counts().environments_provisioned), (0, 1), "breaks: {breaks}");
    }
}

// Behaviour (#5638): a crew launched again after its vessel was killed for memory is told so in its
// brief, with the reason its host recorded. A crew in its first vessel is told of none.
#[tokio::test(start_paused = true)]
async fn a_crew_launched_again_is_told_why_its_last_vessel_stopped() {
    let daemon = TestDaemon::builder().tender(true).start().await;
    let seat = Seat::start(&daemon, "told", "feeder").await;
    let briefed = async |session: &str| {
        let row = daemon.wait_row("the session", "agent_session", "", |row| text(row, "resource.name") == session).await;
        let listed = servers_until(&daemon, "the vessel's server published", |listed| !listed.is_empty()).await;
        let mut found = Vec::new();
        for server in &listed {
            found.extend(crate::given_once::prompts(&server.endpoint.clone().expect("a socket"), text(&row, "thread_id")).await);
        }
        found
    };
    let first = briefed(&seat.session).await;
    assert!(!first.is_empty() && first.iter().all(|prompt| !prompt.contains(LOST_VESSELS_HEADING)), "{first:?}");

    let vessel =
        |row: &flotilla_protocol::table::Row| text(row, "state") == "Realised" && !text(row, "resource.name").starts_with("host-direct-");
    let environment = text(&daemon.wait_row("its vessel", "environment", "", vessel).await, "resource.name").to_owned();
    assert!(daemon.vendor().kill_for_memory(&environment));
    let next = |row: &flotilla_protocol::table::Row| {
        text(row, "convoy") == seat.convoy && text(row, "activity") == "Idle" && text(row, "resource.name") != seat.session
    };
    let next = text(&daemon.wait_row("its next launch", "agent_session", "", next).await, "resource.name").to_owned();
    let again = briefed(&next).await;
    let brief = again.iter().find(|prompt| prompt.contains(LOST_VESSELS_HEADING)).unwrap_or_else(|| panic!("told why: {again:?}"));
    let (_, why) = brief.split_once(LOST_VESSELS_HEADING).expect("its heading");
    assert!(why.contains("memory") && why.contains("exit code 137"), "{why}");
}
