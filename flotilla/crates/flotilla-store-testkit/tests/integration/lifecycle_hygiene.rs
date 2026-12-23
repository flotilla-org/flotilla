use flotilla_resources::ResumeIntent;
use std::collections::BTreeMap;

use flotilla_resources::{
    ConvoyPhase, ConvoyStatus, ConvoyStatusPatch, CrewWorkPhase, CrewWorkState, StatusPatch, TurnDeliveryEpisode, TurnDeliveryOutcome,
    TurnDeliveryRung, WorkPhase, WorkState,
};
use hegel::generators as gs;

// Resume and turn delivery cannot silently reopen any terminal convoy, even
// when stale controller patches or queued follow-ups arrive after settlement.
// Generate all three terminal phases, both admission rungs, and repeated patches.
#[hegel::test]
fn terminal_convoys_ignore_silent_continuations(tc: hegel::TestCase) {
    let phase =
        [ConvoyPhase::Landed, ConvoyPhase::Failed, ConvoyPhase::Abandoned][tc.draw(gs::integers::<usize>().min_value(0).max_value(2))];
    let at = flotilla_store_testkit::fixed_now();
    let mut status = ConvoyStatus {
        phase,
        finished_at: Some(at),
        work: BTreeMap::from([("work".into(), WorkState::builder().phase(WorkPhase::Complete).build())]),
        crew_work: BTreeMap::from([(
            "work".into(),
            BTreeMap::from([("coder".into(), CrewWorkState::builder().phase(CrewWorkPhase::Done).build())]),
        )]),
        ..Default::default()
    };
    let original = status.clone();
    let rung = if tc.draw(gs::booleans()) { TurnDeliveryRung::WarmSession } else { TurnDeliveryRung::FreshAgent };
    for _ in 0..tc.draw(gs::integers::<usize>().min_value(1).max_value(5)) {
        ConvoyStatusPatch::ResumeCrewWork {
            intent: ResumeIntent::Reopen,
            vessel: "work".into(),
            role: "coder".into(),
            resumed_at: at,
            prompt: "resume".into(),
            brief_id: None,
        }
        .apply(&mut status);
        assert_eq!(status, original);
        ConvoyStatusPatch::RecordTurnDelivery {
            source: "review".into(),
            episode: TurnDeliveryEpisode::builder()
                .subject_revision("head".into())
                .evidence_at(at)
                .judged_claim_at(at)
                .outcome(TurnDeliveryOutcome::Delivered { rung, delivered_at: at })
                .build(),
            vessel: "work".into(),
            role: "coder".into(),
            prompt: "review".into(),
        }
        .apply(&mut status);
        assert_eq!(status, original);
        ConvoyStatusPatch::RollUpPhase { phase: ConvoyPhase::Active, started_at: Some(at), finished_at: None }.apply(&mut status);
        assert_eq!(status, original);
    }
}
