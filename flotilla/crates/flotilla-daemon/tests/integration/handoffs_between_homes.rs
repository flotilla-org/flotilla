//! A handoff runs at its convoy's home, and its target's session is held where its vessel is
//! placed, which need not be that home (#5558). Each test is two hosts on virtual time: `there`,
//! the convoys' home, and `here`, where their vessels run.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::{
    catalog::{self, CrewMix},
    SCRIPT_LINE_PREFIX,
};
use flotilla_protocol::{
    table::Row,
    versions::{Interface, VersionRange, HOSTS_START_CREW},
    CommandAction, CommandValue, CrewCommandContext,
};
use flotilla_resources::{
    convoy_reads::ConvoyRead, CrewSource, CrewSpec, CrewWorkPhase, FulfilmentKind, Host, ResourceObject, TemplatePromise, WorkflowTemplate,
};

use crate::{
    crew_away_from_home::{away, Away, ON_HERE},
    crew_terminal, text,
};

/// `role` of convoy `convoy`, aboard the vessel its session `session` runs in, handing `target` work.
fn handoff(session: &Row, role: &str, target: &str, message: &str) -> CommandAction {
    CommandAction::CrewHandoff {
        context: CrewCommandContext {
            namespace: Some(NAMESPACE.into()),
            convoy: Some(text(session, "convoy").to_owned()),
            vessel_ref: Some(text(session, "vessel").to_owned()),
            role: Some(role.into()),
            ..Default::default()
        },
        target: target.into(),
        message: message.into(),
        carries: Vec::new(),
        reassign: Vec::new(),
    }
}

/// Waits until `host` holds a settled message whose text has `body`: its receiver took it.
async fn taken(host: &TestDaemon, body: &str) -> Row {
    host.wait_row("the handoff taken", "message", "", |row| {
        text(row, "state") == "Settled" && row.get("body").is_some_and(|text| text.to_string().contains(body))
    })
    .await
}

/// Starts a convoy of `roles`, crews that act only when told, on kind `kind`, and returns its name
/// and the session of the first, once its home reads it.
async fn quiet_crews(away: &Away, roles: Vec<CrewSpec>, kind: &str, shape: &str) -> (String, Row) {
    let (first, mut workflow) = (roles[0].role.clone(), CrewMix::CoderReviewer.workflow(0));
    workflow.roles = roles;
    for crew in &mut workflow.roles {
        let CrewSource::Agent { prompt: Some(prompt), .. } = &mut crew.source else { panic!("a dummy agent") };
        *prompt = format!("Wait to be told.\n{SCRIPT_LINE_PREFIX} supervisor");
    }
    let named = CrewMix::CoderReviewer.workflow_name();
    away.there.apply::<WorkflowTemplate>(named, workflow).await;
    let mut start = catalog::dispatch("quiet", named, kind);
    let CommandAction::ConvoyStart { intent } = &mut start else { unreachable!("a convoy start") };
    intent.agent_overrides = vec![format!("coding=dummy:{shape}").parse().expect("the dummy harness declares it")];
    let started = away.there.execute(start).await;
    assert!(matches!(started, CommandValue::ConvoyStarted { .. }), "{started:?}");
    let convoy = away.there.convoy_of("quiet").launch.name;
    // Its session reads at both homes, and has taken its brief where it runs.
    let of_first = |row: &Row| {
        text(row, "convoy") == convoy && text(row, "role") == first && text(row, "activity") == "Idle" && !text(row, "vessel").is_empty()
    };
    away.here.wait_row("the first crew idle", "agent_session", "", of_first).await;
    let session = away.there.wait_row("the first crew idle, as its convoy's home reads it", "agent_session", "", of_first).await;
    (convoy, session)
}

/// A coder and, sharing its vessel, a reviewer that waits for a handoff.
fn pair() -> Vec<CrewSpec> {
    CrewMix::CoderReviewer.workflow(0).roles
}

// Behaviour (#5558): a coder whose vessel runs away from its convoy's home hands its change request
// to a reviewer no session of which has started; the reviewer starts aboard the coder's vessel,
// takes the turn and hands its answer back, and each settles its part with no command refused. (The
// convoy stays open here: its home watches its own dummy forge, not the one `here`'s coder used.)
#[tokio::test(start_paused = true)]
async fn a_coder_and_reviewer_away_from_home_hand_work_to_each_other() {
    let away = away().await;
    let convoy = away.there.dispatch(CrewMix::CoderReviewer, ON_HERE).await;
    let done = |read: &ConvoyRead| {
        let reviewed = read.seat("coder", "reviewer").is_some_and(|seat| seat.phase == CrewWorkPhase::Done);
        read.launch.name == convoy
            && ((reviewed && away.here.counts().crews_completed == 2) || !away.here.command_error_samples().is_empty())
    };
    away.there.wait_convoy("both crews finished", done).await;
    assert_eq!(away.here.command_error_samples(), Vec::<String>::new());
    let counts = away.here.counts();
    assert_eq!((counts.sessions_launched, counts.turns_received), (2, 2), "one session and one turn each: {counts:?}");
    assert_eq!(away.there.counts().sessions_launched, 0, "both crews ran on here");
}

// Behaviour (#5558): a target whose session ended, or was lost by its pool, away from its convoy's
// home is woken by a handoff in either direction, and by an operator's resume: its next launch
// takes the turn, where the last one ran.
#[tokio::test(start_paused = true)]
async fn a_reviewer_that_ended_away_from_home_is_woken_by_a_handoff() {
    tokio::join!(woken_away(Some("coder"), "reviewer", false), woken_away(Some("coder"), "reviewer", true));
}

#[tokio::test(start_paused = true)]
async fn a_coder_that_ended_away_from_home_is_woken_by_a_handoff() {
    tokio::join!(woken_away(Some("reviewer"), "coder", false), woken_away(Some("reviewer"), "coder", true));
}

#[tokio::test(start_paused = true)]
async fn a_reviewer_that_ended_away_from_home_is_woken_by_a_resume() {
    tokio::join!(woken_away(None, "reviewer", false), woken_away(None, "reviewer", true));
}

/// Ends `to`'s session, or has its pool lose it, then has `from` hand it work, or an operator
/// resume it.
async fn woken_away(from: Option<&str>, to: &str, lost: bool) {
    let case = format!("{from:?} to {to}, lost: {lost}");
    let away = away().await;
    let (convoy, coder) = quiet_crews(&away, pair(), ON_HERE, "tui").await;
    let first = away.there.execute(handoff(&coder, "coder", "reviewer", "First task.")).await;
    assert_eq!(first, CommandValue::Ok, "{case}");
    taken(&away.here, "First task.").await;
    let gone = if lost { away.here.lose_crew(&convoy, to) } else { away.here.end_crew(&convoy, to) };
    assert!(gone, "{case}: {to} ran");
    tokio::time::sleep(Duration::from_secs(120)).await;

    let wake = match from {
        Some(from) => handoff(&coder, from, to, "Second task."),
        None => CommandAction::ConvoyResume {
            namespace: None,
            name: convoy.clone(),
            prompt: "Second task.".into(),
            vessel: Some("coder".into()),
            role: Some(to.into()),
            reopen: false,
            invocation: None,
        },
    };
    let woken = away.there.execute(wake).await;
    assert!(!matches!(woken, CommandValue::Error { .. }), "{case}: {woken:?}");
    taken(&away.here, "Second task.").await;
    let launched = (away.here.counts().sessions_launched, away.there.counts().sessions_launched);
    assert_eq!(launched, (3, 0), "{case}: its next launch, on here");
}

// Behaviour (#5558): a target in another vessel, which starts only once it is handed work, starts
// there though its vessel runs away from its convoy's home.
#[tokio::test(start_paused = true)]
async fn a_waiting_target_in_another_vessel_away_from_home_is_started() {
    let away = away().await;
    // Crews that need no network share a vessel of their own, whose first member starts with it.
    let roles = |mix: CrewMix| mix.workflow(0).roles;
    let governor = roles(CrewMix::LongRunner).swap_remove(0);
    let mut critic = governor.clone();
    critic.role = "critic".into();
    critic.promises = vec![TemplatePromise::decision_ledger("critic")];
    let coder = roles(CrewMix::Coder).swap_remove(0);
    let (convoy, coder) = quiet_crews(&away, vec![coder, governor, critic], ON_HERE, "tui").await;
    crew_terminal(&away.there, &convoy, "governor").await;
    assert_eq!(away.here.counts().sessions_launched, 2, "the critic waits for work");

    let handed = away.there.execute(handoff(&coder, "coder", "critic", "Criticise this.")).await;
    assert_eq!(handed, CommandValue::Ok);
    taken(&away.here, "Criticise this.").await;
    let critic = crew_terminal(&away.here, &convoy, "critic").await;
    assert_ne!(text(&critic, "vessel"), text(&coder, "vessel"));
}

// Behaviour (#5558): a crew fed to its vessel's Fearnought server is started and handed work away
// from its convoy's home as one in a terminal is.
#[tokio::test(start_paused = true)]
async fn a_fed_target_away_from_home_is_started() {
    const FED_ON_HERE: &str = "fed-on-here";
    let away = away().await;
    let host = away.here.get::<FulfilmentKind>(ON_HERE).await.expect("here's kind").spec.host_ref;
    away.here.apply::<FulfilmentKind>(FED_ON_HERE, catalog::feeder_fulfilment_kind(&host)).await;
    let probed = |read: &ResourceObject<Host>| {
        let facts = read.status.as_ref().and_then(|status| status.fulfilment_facts.get(FED_ON_HERE));
        read.metadata.name == host && facts.is_some_and(|facts| !facts.harnesses.is_empty())
    };
    away.there.wait("here's host probed for its fed kind", probed).await;
    let (_, coder) = quiet_crews(&away, pair(), FED_ON_HERE, "feeder").await;
    let handed = away.there.execute(handoff(&coder, "coder", "reviewer", "Review this.")).await;
    assert_eq!(handed, CommandValue::Ok);
    taken(&away.here, "Review this.").await;
}

// Behaviour (#5558): a host on a build that cannot start a crew for another home is not asked to.
// The handoff is refused naming the host and what to do, and leaves no turn behind; one to a
// target already running there needs nothing of that host and is delivered.
#[tokio::test(start_paused = true)]
async fn a_handoff_to_a_host_too_old_to_start_its_target_says_so() {
    let away = away().await;
    let (_, coder) = quiet_crews(&away, pair(), ON_HERE, "tui").await;
    let host = away.here.get::<FulfilmentKind>(ON_HERE).await.expect("here's kind").spec.host_ref;
    let mut status = away.here.get::<Host>(&host).await.expect("here's host").status.expect("its status");
    let before = VersionRange::new(Interface::Hosts.range().oldest, HOSTS_START_CREW - 1);
    status.interface_versions = Some(format!("hosts={before}"));
    let status = serde_json::to_value(status).expect("a status");
    let patch = CommandAction::ResourceStatusPatch { namespace: NAMESPACE.into(), kind: "Host".into(), name: host.clone(), status };
    let patched = away.here.execute(patch).await;
    assert!(!matches!(patched, CommandValue::Error { .. }), "{patched:?}");
    let states_it = |read: &ResourceObject<Host>| {
        let stated = read.status.as_ref().and_then(|status| Interface::Hosts.stated_in(status.interface_versions.as_deref()?));
        read.metadata.name == host && stated == Some(before)
    };
    away.there.wait("the older build stated", states_it).await;

    let refused = away.there.execute(handoff(&coder, "coder", "reviewer", "Review this.")).await;
    let CommandValue::Error { message } = &refused else { panic!("refused: {refused:?}") };
    assert!(message.contains("update flotilla on here"), "{message}");
    assert_eq!(away.here.counts().sessions_launched, 1, "no reviewer started");
    let left = away.here.rows("message", "").await;
    let refused = |row: &Row| row.get("body").is_some_and(|body| body.to_string().contains("Review this."));
    assert!(!left.iter().any(refused), "the refused handoff left no turn: {left:?}");

    let handed = away.there.execute(handoff(&coder, "reviewer", "coder", "Look again.")).await;
    assert_eq!(handed, CommandValue::Ok);
    taken(&away.here, "Look again.").await;
}
