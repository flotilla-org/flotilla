//! A crew runs where its vessel is placed, which need not be its convoy's home (#5078). It calls
//! its verbs at the host it runs on, which holds its convoy as a copy of the home's record, and is
//! reached there through each grant as at the home: what its project lets it start, what its seat
//! started, and what it supervises; and refused there as at the home. Each test is two hosts on
//! virtual time: `there`, the Fleet project's home, where every convoy is admitted, and `here`,
//! where the convoys' vessels are placed, as on b3 and b5. Crews call through their vessel's
//! forward, as themselves.
use crate::text;
use flotilla_resources::convoy_reads::ConvoyRead;
use std::{collections::BTreeMap, sync::Arc, time::Duration};

use flotilla_client::crew_verbs;
use flotilla_daemon_testkit::{
    daemon::{TestDaemon, NAMESPACE},
    front_door::invoke_verb,
};
use flotilla_dummy_fleet::{
    catalog::{self, DUMMY_FULFILMENT_KIND},
    SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{
    table::Row,
    verbs::{Invocation, Invoked, Status},
    CommandAction, CommandValue,
};
use flotilla_resources::{ConvoyPhase, CrewWorkPhase, FulfilmentKind, Host, Project, ResourceObject, SupervisionTarget};
use serde_json::{json, Value};

/// The kind `here` declares for its own host, through which `there` places vessels on `here`.
pub(crate) const ON_HERE: &str = "on-here";

/// The two hosts, trusting each other, `here`'s kind probed at `there`, and an operator's socket
/// at `there`.
pub(crate) struct Away {
    pub(crate) here: TestDaemon,
    pub(crate) there: TestDaemon,
    pub(crate) socket: std::path::PathBuf,
    _serving: flotilla_daemon_testkit::daemon::MainSocket,
    _directory: tempfile::TempDir,
}

pub(crate) async fn away() -> Away {
    away_shipping_to(None).await
}

/// [`away`], both hosts shipping session logs to `store`.
pub(crate) async fn away_shipping_to(store: Option<Arc<dyn object_store::ObjectStore>>) -> Away {
    away_with("", store).await
}

/// [`away_shipping_to`], `here` set up with `settings` too.
pub(crate) async fn away_with(settings: &str, store: Option<Arc<dyn object_store::ObjectStore>>) -> Away {
    let there = TestDaemon::builder().settings("host_name = \"there\"\n").tender(true).maybe_session_logs_in(store.clone()).start().await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let here = TestDaemon::builder()
        .settings(&format!("host_name = \"here\"\n{settings}"))
        .tender(true)
        .maybe_session_logs_in(store)
        .start()
        .await;
    TestDaemon::trust(&here, &there).await;
    here.at_least(&there.written()).await;
    there.at_least(&here.written()).await;
    let own = here.get::<FulfilmentKind>(DUMMY_FULFILMENT_KIND).await.expect("here's own kind");
    here.apply::<FulfilmentKind>(ON_HERE, catalog::fulfilment_kind(&own.spec.host_ref)).await;
    there
        .wait("here's host probed for its kind", |host: &ResourceObject<Host>| {
            host.metadata.name == own.spec.host_ref
                && host
                    .status
                    .as_ref()
                    .and_then(|status| status.fulfilment_facts.get(ON_HERE))
                    .is_some_and(|facts| !facts.harnesses.is_empty())
        })
        .await;
    let directory = tempfile::Builder::new().prefix("ca-").tempdir_in("/tmp").expect("socket directory");
    let socket = directory.path().join("flotilla.sock");
    let serving = there.serve_socket(&socket);
    Away { here, there, socket, _serving: serving, _directory: directory }
}

impl Away {
    /// Starts task `name` whose worker runs `script` on `here`, as an operator at the project's
    /// home, and answers with its record's name.
    async fn start(&self, name: &str, script: &str) -> String {
        let project = format!("project:{}", catalog::FLEET_PROJECT);
        let (status, answer) = invoke_verb(&self.socket, "convoy.start", &project, task(name, script)).await;
        assert_eq!((status, &answer["outcomes"][0]["status"]), (200, &json!("done")), "convoy.start: {answer}");
        self.record(name).await
    }

    /// The record name of task `name`, as `there` holds it.
    async fn record(&self, name: &str) -> String {
        let convoys = self.there.convoys();
        convoys.into_iter().find(|convoy| convoy.role() == name).unwrap_or_else(|| panic!("no convoy {name}")).launch.name
    }

    /// The crew of `role` in convoy `convoy`, whose vessel runs on `here`.
    async fn crew(&self, convoy: &str, role: &str) -> Crew {
        crew_on(&self.here, convoy, role).await
    }
}

/// The crew of `role` in convoy `convoy`, once its session runs on `host` and its harness has
/// named its thread there, as a crew's first hook does before it calls anything.
pub(crate) async fn crew_on(host: &TestDaemon, convoy: &str, role: &str) -> Crew {
    let session = host
        .wait_row("the crew's session identified", "agent_session", "", |row| {
            text(row, "convoy") == convoy && text(row, "role") == role && !text(row, "thread_id").is_empty()
        })
        .await;
    let crew_id = text(&session, "resource.name").to_owned();
    // What runs it is named as its session is; a crew in a terminal is told its terminal's name too.
    let named = |row: &Row| text(row, "resource.name") == crew_id;
    let terminal = host.rows("terminal_session", "").await.into_iter().find(named);
    let runs = match &terminal {
        Some(terminal) => terminal.clone(),
        None => host.wait_row("what runs the crew", "process", "", named).await,
    };
    let socket =
        host.vendor().forward_target(text(&runs, "environment")).unwrap_or_else(|| panic!("the crew's vessel runs on the host: {runs:?}"));
    let mut claims = BTreeMap::from([
        ("FLOTILLA_NAMESPACE".to_string(), NAMESPACE.to_string()),
        ("FLOTILLA_CONVOY".to_string(), convoy.to_string()),
        ("FLOTILLA_VESSEL".to_string(), text(&session, "vessel").to_owned()),
        ("FLOTILLA_CREW_ROLE".to_string(), role.to_string()),
        ("FLOTILLA_CREW_ID".to_string(), crew_id),
    ]);
    if let Some(terminal) = terminal {
        claims.insert("FLOTILLA_TERMINAL_SESSION".to_string(), text(&terminal, "launch_of").to_owned());
    }
    Crew { socket, claims }
}

/// `convoy.start`'s parameters for task `name`, its worker running `script` on `here`.
pub(crate) fn task(name: &str, script: &str) -> Value {
    json!({
        "brief": format!("Find where X is decided.\n{SCRIPT_LINE_PREFIX} {script}"),
        "workflow": flotilla_resources::TASK_WORKFLOW,
        "agent": flotilla_dummy_fleet::DUMMY_AGENT_ADAPTER,
        "placement": ON_HERE,
        "name": name,
    })
}

/// A crew on `here`: its vessel's forward and the claims it states.
pub(crate) struct Crew {
    socket: std::path::PathBuf,
    claims: BTreeMap<String, String>,
}

impl Crew {
    /// Calls `verb` on `subject` as this crew, as `flotilla` in its vessel does: the result of its
    /// one outcome, or the refusal.
    async fn call(&self, verb: &str, subject: &str, params: Value) -> Result<Value, String> {
        let stream = flotilla_transport::traffic::connect_unix(&self.socket).await.expect("the vessel's forward");
        let Value::Object(params) = params else { panic!("parameters are an object") };
        let invocation = Invocation { invocation: uuid::Uuid::new_v4().to_string(), subjects: vec![subject.to_owned()], params };
        let Invoked { outcomes, .. } = crew_verbs::post(stream, verb, &invocation, &self.claims).await?;
        let [outcome] = <[_; 1]>::try_from(outcomes).unwrap_or_else(|outcomes| panic!("{verb}: one outcome: {outcomes:?}"));
        match outcome.status {
            Status::Done => Ok(outcome.result.unwrap_or(Value::Null)),
            status => Err(format!("{status:?}: {}", outcome.reason.or(outcome.error).unwrap_or_default())),
        }
    }

    /// Calls `verb`, which must be done.
    pub(crate) async fn done(&self, verb: &str, subject: &str, params: Value) -> Value {
        self.call(verb, subject, params).await.unwrap_or_else(|error| panic!("{verb} on {subject}: {error}"))
    }

    /// Calls `verb`, which must be refused naming `reason`.
    pub(crate) async fn refused(&self, verb: &str, subject: &str, params: Value, reason: &str) {
        let refused = self.call(verb, subject, params).await.expect_err(verb);
        assert!(refused.contains("403 unauthorized") && refused.contains(reason), "{verb} on {subject}: {refused}");
    }
}

pub(crate) fn convoy_address(record: &str) -> String {
    flotilla_address::Address::root(flotilla_address::Kind::Convoy, record).expect("a convoy address").to_string()
}

fn crew_launched(name: &str) -> impl Fn(&ConvoyRead) -> bool + '_ {
    move |convoy| {
        convoy.launch.name == name && {
            convoy
                .crew
                .values()
                .flat_map(|crew| crew.values())
                .any(|work| matches!(work.phase, CrewWorkPhase::Working | CrewWorkPhase::Stalled))
        }
    }
}

fn in_phase(name: &str, phase: ConvoyPhase) -> impl Fn(&ConvoyRead) -> bool + '_ {
    move |convoy| convoy.launch.name == name && convoy.phase == phase
}

// Behaviour (#5078): a crew on a host away from its convoy's home starts a child task in its
// project, placed as its own convoy is, so on its own host too; it is told its child's question,
// answers it with `convoy.resume`, and is told the child's report, with no command refused.
#[tokio::test(start_paused = true)]
async fn a_crew_away_from_its_convoys_home_starts_a_child_answers_it_and_is_told_its_report() {
    let away = away().await;
    let parent = away.start("parent", "delegator ask=Which-file-decides-X?").await;
    away.there.wait_convoy("the starter Landed", in_phase(&parent, ConvoyPhase::Landed)).await;
    assert!(away.here.command_error_samples().is_empty(), "{:?}", away.here.command_error_samples());
    let child =
        away.there.every_convoy().await.into_iter().find(|convoy| convoy.launch.name != parent && convoy.launch.started_by.is_some());
    let child = child.expect("the child the starter started");
    assert_eq!(child.launch.project, catalog::FLEET_PROJECT);
    assert_eq!(
        child.launch.admission.as_ref().expect("started").placement_policy.as_deref(),
        Some(ON_HERE),
        "placed as its starter's own convoy is"
    );
    assert_eq!(away.there.counts().sessions_launched, 0, "both crews ran on here");
}

// Behaviour (#5078): a crew on a host away from its convoy's home reaches, at that host, its
// project to start a convoy, the convoy it started to wait on, message, resume and abandon, and
// a convoy that one started; it is refused another project, a convoy it did not start, its
// project's supervision, and a convoy the host holds no copy of, each naming why.
#[tokio::test(start_paused = true)]
async fn a_crew_away_from_its_convoys_home_reaches_what_it_started_and_no_more() {
    let away = away().await;
    // A worker that runs until its convoy is stopped keeps its seat while the test acts as it: a
    // reporter takes any turn, such as a nudge, as its answer and lands, its vessel with it.
    let own = away.start("own", "supervisor").await;
    let other = away.start("other", "reporter ask=Hold-on?").await;
    let crew = away.crew(&own, "worker").await;
    let fleet = format!("project:{}", catalog::FLEET_PROJECT);

    let started = crew.done("convoy.start", &fleet, task("child", "reporter ask=Which-file?")).await;
    let child = started["convoy"].as_str().expect("the started convoy's address").to_owned();
    // Admitted at the project's home, the child is held here once the start answers (#5113).
    let waited = crew.done("convoy.wait", &child, json!({ "timeout": "1" })).await;
    assert!(waited["convoys"][0]["error"].is_null(), "{waited}");
    // A message goes to the child's crew, so it is sent once that crew has launched; whether the
    // crew may send it was answered above, however far the launch had got.
    let record = away.record("child").await;
    away.there.wait_convoy("the child's crew launched", crew_launched(&record)).await;
    crew.done("message.send", &child, json!({ "text": "Look under src/." })).await;
    crew.done("convoy.resume", &child, json!({ "prompt": "It is in src/lib.rs." })).await;
    crew.done("convoy.abandon", &child, json!({ "reason": "done with it" })).await;
    away.there.wait_convoy("the child abandoned at its home", in_phase(&record, ConvoyPhase::Abandoned)).await;

    // What its child starts it reaches too: the walk up the starters reads the child's copy here.
    crew.done("convoy.start", &fleet, task("middle", "delegator ask=Which-line?")).await;
    let middle = away.record("middle").await;
    let started_by_middle =
        |convoy: &ConvoyRead| convoy.launch.started_by.as_ref().is_some_and(|starter| starter.session.contains(&convoy_address(&middle)));
    let grandchild = away.here.wait_convoy("the middle's child's copy here", started_by_middle).await.launch.name;
    crew.done("convoy.explain", &convoy_address(&grandchild), json!({})).await;

    crew.refused("convoy.start", "project:elsewhere", task("stray", "reporter"), "not this crew's project").await;
    crew.refused("convoy.abandon", &convoy_address(&other), json!({ "reason": "not mine" }), "not started by this crew").await;
    crew.refused("convoy.resume", &convoy_address(&other), json!({ "prompt": "not mine" }), "not started by this crew").await;
    crew.refused("project.explain", &fleet, json!({}), "not the project's current supervisor").await;
    crew.refused("convoy.abandon", "convoy:nowhere", json!({ "reason": "gone" }), "no such convoy held here").await;
    assert!(
        away.there.convoy(&other).is_some_and(|convoy| convoy.phase != ConvoyPhase::Abandoned),
        "the refused abandon left the other convoy as it was"
    );
}

// Behaviour (#5078): the project's standing governor, its vessel placed on a host away from its
// convoy's home, supervises from there: it reads its project, and resumes a stalled worker's
// question with `convoy.supervise`, as itself, so the worker lands; no supervisor verb is refused.
#[tokio::test(start_paused = true)]
async fn a_supervisor_away_from_its_convoys_home_supervises_from_there() {
    let away = away().await;
    let forge = away.there.get::<flotilla_resources::Forge>(catalog::DUMMY_FORGE_ID).await.expect("the dummy forge");
    for catalog::CatalogDocument { kind, name, mut document } in
        catalog::standing_governor_documents(&forge.spec.https_url).expect("governor documents")
    {
        if kind == "ConvoyEnsure" {
            document["spec"]["placement_policy"] = json!(ON_HERE);
        }
        let applied = away.there.execute(CommandAction::ResourceApply { namespace: NAMESPACE.into(), document }).await;
        assert!(matches!(applied, CommandValue::ResourceObject(_)), "apply {kind} {name}: {applied:?}");
    }
    let governor = away
        .there
        .wait_convoy("the standing governor's generation", |convoy: &ConvoyRead| {
            convoy.launch.ensured_from() == Some(catalog::GOVERNOR_ROLE)
        })
        .await
        .launch
        .name;
    let supervisor = away.crew(&governor, catalog::GOVERNOR_ROLE).await;
    let fleet = format!("project:{}", catalog::FLEET_PROJECT);
    supervisor.done("project.explain", &fleet, json!({})).await;
    supervisor.refused("project.explain", "project:elsewhere", json!({}), "not this crew's project").await;

    let asker = away.start("asker", "reporter ask=Which-file?").await;
    away.there.wait_convoy("the asker Landed once its supervisor resumed it", in_phase(&asker, ConvoyPhase::Landed)).await;
    // Its ruling is its own, sent from its seat, never an operator's.
    let inbox = format!("{fleet}/{}/role:worker", convoy_address(&asker));
    let told = away.there.rows("message", &format!("inbox == {}", json!(inbox))).await;
    let senders: Vec<_> = told.iter().map(|message| message["sender"].clone()).collect();
    assert_eq!(senders, [json!(format!("{}/role:{}", governor.replace('#', "%23"), catalog::GOVERNOR_ROLE))]);
    supervisor.done("convoy.explain", &convoy_address(&asker), json!({})).await;
    assert!(away.here.command_error_samples().is_empty(), "{:?}", away.here.command_error_samples());
    assert_eq!(away.there.counts().sessions_launched, 0, "every crew ran on here");
}

// Behaviour (#5152): a question escalated to a supervising crew waits in that crew's inbox, at the
// message `convoy.wait` names. Once the supervisor answers it there with `message.answer`, no wait
// shows it, and the crew that asked reports the answer.
#[tokio::test(start_paused = true)]
async fn a_question_its_supervisor_answered_is_no_longer_shown() {
    let away = away().await;
    let mut project = away.there.get::<Project>(catalog::FLEET_PROJECT).await.expect("the project").spec;
    let supervisor = SupervisionTarget::ProjectCrew { convoy_role: "own".into(), vessel: String::new(), role: "worker".into() };
    project.supervision = Some(vec![supervisor]);
    away.there.apply::<Project>(catalog::FLEET_PROJECT, project).await;
    // It takes its turns without acting on them, so the test answers as it.
    let own = away.start("own", "coder await-turns=100").await;
    let crew = away.crew(&own, "worker").await;
    let asking = convoy_address(&away.start("asking", "reporter ask=Which-file?").await);
    let (socket, asking) = (&away.socket, &asking);
    let wait = |timeout: &'static str| async move {
        let (status, waited) = invoke_verb(socket, "convoy.wait", asking, json!({ "timeout": timeout })).await;
        assert_eq!(status, 200, "convoy.wait: {waited}");
        waited["outcomes"][0]["result"]["convoys"][0].clone()
    };
    let mut asked = Value::Null;
    for _ in 0..40 {
        asked = wait("30").await;
        if asked["question"]["message"].is_string() {
            break;
        }
    }
    let message = asked["question"]["message"].as_str().unwrap_or_else(|| panic!("the question's message: {asked}"));
    assert!(message.contains("/role:worker/message:"), "in the supervising crew's inbox: {asked}");

    // The answer is written where the supervisor runs, and known at the convoy's home once held there.
    let reply = crew.done("message.answer", message, json!({ "text": "Look in main.rs." })).await["reply"].clone();
    away.there.wait_row("the answer at the convoy's home", "message", "", |row| row.get("address") == Some(&reply)).await;
    let mut answer = wait("0").await;
    for _ in 0..40 {
        assert!(answer["error"].is_null() && answer["question"].is_null(), "answered, it asks nothing: {answer}");
        if answer["phase"] == json!("Landed") {
            break;
        }
        answer = wait("30").await;
    }
    assert!(answer["report"]["text"].as_str().unwrap_or_default().contains("Look in main.rs."), "it heard the answer: {answer}");
}

// Behaviour (#5116): a crew on a host away from its convoy's home reads its capability card. The
// card is its session's delivery, held where the session runs, so the convoy's home, where the
// verb route takes the call, passes it to the session's home rather than refusing it.
#[tokio::test(start_paused = true)]
async fn a_crew_away_from_its_convoys_home_reads_its_capabilities() {
    let away = away().await;
    let own = away.start("own", "reporter ask=Hold-on?").await;
    let crew = away.crew(&own, "worker").await;
    let card = crew.done("convoy.capabilities", &convoy_address(&own), json!({})).await;
    let card = card.as_str().map(str::to_owned).unwrap_or_else(|| card.to_string());
    assert!(card.contains("You act as `worker`"), "{card}");
}

// Behaviour (#5151): a crew reads the artifacts of any convoy of its project, wherever that
// convoy's crew ran: here the report of a child whose crew ran on the other host. It still reads
// it once the child has ended and retired, which takes it out of the convoys' listing: a report is
// read after its convoy has landed. (Another project's is refused:
// `a_crew_reads_its_projects_artifacts_and_no_other_projects`.)
#[tokio::test(start_paused = true)]
async fn a_crew_reads_the_report_of_a_child_that_ran_on_another_host() {
    let away = away().await;
    let own = away.start("own", "supervisor").await;
    let crew = away.crew(&own, "worker").await;
    let fleet = format!("project:{}", catalog::FLEET_PROJECT);
    let mut child = task("child", "reporter");
    child["placement"] = json!(DUMMY_FULFILMENT_KIND);
    let started = crew.done("convoy.start", &fleet, child).await;
    let address = started["convoy"].as_str().expect("the started convoy's address").to_owned();
    let record = away.record("child").await;
    away.there.wait_logged("convoy", &record, "Retired").await;
    away.here.at_least(&away.there.written()).await;
    assert_eq!(away.there.counts().sessions_launched, 1, "the child's crew ran there");

    let waited = crew.done("convoy.wait", &address, json!({ "timeout": "1" })).await;
    let report = waited["convoys"][0]["report"]["artifact"].as_str().unwrap_or_else(|| panic!("the child's report: {waited}")).to_owned();
    let got = crew.done("project.artifact", &fleet, json!({ "reference": report, "path": "/tmp/report.md" })).await;
    let text = waited["convoys"][0]["report"]["text"].as_str().expect("the report's text");
    assert_eq!(got["data"]["size"], json!(text.len()), "all of it: {got}");
    let listed = crew.done("project.artifacts", &fleet, json!({ "convoy": record, "kind": "report" })).await;
    assert!(listed.to_string().contains(report.trim_start_matches("artifact/")), "{report} is listed: {listed}");
}
