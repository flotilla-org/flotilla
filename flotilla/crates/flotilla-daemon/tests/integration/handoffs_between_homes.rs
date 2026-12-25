//! A handoff runs at its convoy's home, and its target's session is held where its vessel is
//! placed, which need not be that home (#5558). Each test is two hosts on virtual time: `there`,
//! the convoys' home, and `here`, where their vessels run.
use std::time::Duration;

use flotilla_daemon_testkit::daemon::{TestDaemon, NAMESPACE};
use flotilla_dummy_fleet::catalog::CrewMix;
use flotilla_protocol::{table::Row, CommandAction, CommandValue, CrewCommandContext};
use flotilla_resources::{convoy_reads::ConvoyRead, ConvoyPhase, WorkflowTemplate};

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

/// Starts a convoy whose crews act only when told: a coder and, sharing its vessel, a reviewer that
/// waits for a handoff.
async fn quiet_pair(away: &Away) -> (String, Row) {
    let mut workflow = CrewMix::CoderReviewer.workflow(0);
    for crew in &mut workflow.roles {
        let flotilla_resources::CrewSource::Agent { prompt: Some(prompt), .. } = &mut crew.source else { panic!("a dummy agent") };
        *prompt = format!("Wait to be told.\n{} supervisor", flotilla_dummy_fleet::SCRIPT_LINE_PREFIX);
    }
    away.there.apply::<WorkflowTemplate>(CrewMix::CoderReviewer.workflow_name(), workflow).await;
    let convoy = away.there.dispatch(CrewMix::CoderReviewer, ON_HERE).await;
    let coder = crew_terminal(&away.here, &convoy, "coder").await;
    (convoy, coder)
}

// Behaviour (#5558): a coder whose vessel runs away from its convoy's home hands its change request
// to a reviewer no session of which has started; the reviewer starts aboard the coder's vessel,
// takes the turn and hands its answer back, and the convoy lands with no command refused.
#[tokio::test(start_paused = true)]
async fn a_coder_and_reviewer_away_from_home_hand_work_to_each_other_and_land() {
    let away = away().await;
    let convoy = away.there.dispatch(CrewMix::CoderReviewer, ON_HERE).await;
    let ended = |read: &ConvoyRead| {
        read.launch.name == convoy && (read.phase == ConvoyPhase::Landed || !away.here.command_error_samples().is_empty())
    };
    let ended = away.there.wait_convoy("the convoy Landed", ended).await;
    assert_eq!((ended.phase, away.here.command_error_samples()), (ConvoyPhase::Landed, vec![]));
    assert_eq!((away.here.counts().sessions_launched, away.there.counts().sessions_launched), (2, 0), "both crews ran on here");
}

// Behaviour (#5558): a target whose session ended, or was lost by its pool, away from its convoy's
// home is woken by a handoff in either direction: its next launch takes the turn. The same host
// starts it, wherever the handoff was typed.
#[tokio::test(start_paused = true)]
async fn a_handoff_wakes_a_target_that_ended_away_from_home() {
    for lost in [false, true] {
        for (from, to) in [("coder", "reviewer"), ("reviewer", "coder")] {
            let case = format!("{from} to {to}, lost: {lost}");
            let away = away().await;
            let (convoy, coder) = quiet_pair(&away).await;
            let first = away.there.execute(handoff(&coder, "coder", "reviewer", "First task.")).await;
            assert_eq!(first, CommandValue::Ok, "{case}");
            taken(&away.here, "First task.").await;
            let gone = if lost { away.here.lose_crew(&convoy, to) } else { away.here.end_crew(&convoy, to) };
            assert!(gone, "{case}: {to} ran");
            tokio::time::sleep(Duration::from_secs(120)).await;

            let launched = away.here.counts().sessions_launched;
            let woken = away.there.execute(handoff(&coder, from, to, "Second task.")).await;
            assert_eq!(woken, CommandValue::Ok, "{case}");
            taken(&away.here, "Second task.").await;
            assert!(away.here.counts().sessions_launched >= launched, "{case}");
            assert_eq!(away.there.counts().sessions_launched, 0, "{case}");
        }
    }
}
