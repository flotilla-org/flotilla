use super::*;
use crate::crew_operations::{ConvoySubjects, CrewOperations, Ruling};
use flotilla_protocol::{CommandCaller, CommandValue, CrewCommandContext, PrincipalRef};

/// The operations of `crew` over `surface`; these lifecycle scenarios make no subject edit.
fn operations(crew: Arc<CrewService>, surface: &ResourceReads, held: &Held) -> CrewOperations {
    CrewOperations {
        subjects: ConvoySubjects {
            convoys: surface.keyed(),
            forges: surface.listed(),
            projects: surface.keyed(),
            repositories: surface.listed(),
            engine: Arc::clone(&crew.convoy_engine),
        },
        convoys: surface.queried(),
        catalog: super::catalog(surface, held.engine.reads()),
        crew,
    }
}

/// The coder's context in the fixture convoy's vessel.
fn context(held: &Held) -> CrewCommandContext {
    CrewCommandContext::builder().convoy(held.launch.clone()).vessel_ref(held.vessel.clone()).role("coder".into()).build()
}

// #2975: only an operator caller with force may fail a crew. Refusals preserve state; a
// successful failure is persisted.
#[tokio::test(start_paused = true)]
async fn direct_crew_contract_caller_refusal_and_lifecycle_result() {
    let (crew, surface, _, held) = fixture(CrewWorkPhase::Working).await;
    let crew = operations(crew, &surface, &held);
    let operator = CommandCaller {
        principal_ref: PrincipalRef { namespace: "flotilla".into(), name: "operator".into() },
        process: None,
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let crew_caller = CommandCaller {
        principal_ref: operator.principal_ref.clone(),
        process: None,
        crew: Some(
            flotilla_protocol::CallerCrew::builder()
                .namespace("flotilla".into())
                .convoy(held.launch.clone())
                .vessel("work".into())
                .role("coder".into())
                .crew_id(held.session.clone())
                .build(),
        ),
        host: None,
        via: None,
        session: None,
    };
    let fail = |caller: Option<&CommandCaller>| {
        let (crew, context, caller) = (crew.clone(), context(&held), caller.cloned());
        async move { crew.fail(&context, "operator failure".into(), true, caller.as_ref()).await }
    };
    for caller in [None, Some(&crew_caller)] {
        let refused = fail(caller).await.expect_err("only an operator fails a crew");
        assert!(refused.contains("requires an operator principal"), "{refused}");
        let convoy = held.convoy().await;
        assert_eq!(convoy.status.unwrap().crew_work["work"]["coder"].phase, CrewWorkPhase::Working);
    }
    assert_eq!(fail(Some(&operator)).await, Ok(()));
    let convoy = held.convoy().await;
    assert_eq!(convoy.status.unwrap().crew_work["work"]["coder"].phase, CrewWorkPhase::Failed);
}

// #2975: real lifecycle refusals and routing errors propagate unchanged, while
// a successful stall stores its declared reason.
#[tokio::test(start_paused = true)]
async fn direct_crew_contract_stall_errors_and_routing_refusal() {
    let (crew, surface, _, held) = fixture(CrewWorkPhase::Working).await;
    let crew = operations(crew, &surface, &held);
    for (context, message, expected) in [
        (context(&held), " ", Some("crew stall requires a non-empty message")),
        (
            CrewCommandContext::builder()
                .namespace("elsewhere".into())
                .convoy(held.launch.clone())
                .vessel_ref(held.vessel.clone())
                .role("coder".into())
                .build(),
            "blocked",
            Some("crew namespace `elsewhere` is not served by this daemon"),
        ),
        (context(&held), "blocked", None),
    ] {
        let stalled = crew.crew.stall(&context, flotilla_protocol::StallReason::Infra, None, message.into()).await;
        assert_eq!(stalled, expected.map_or(Ok(()), |expected| Err(expected.to_owned())));
        // The stall's supervision is sent with its awaiting-reply record: the coder reads
        // Stalled once it is.
        held.reconcile_stalls(&crew.crew).await.expect("stall pass");
        let status = held.convoy().await.status.unwrap();
        assert_eq!(
            status.crew_work["work"]["coder"].phase,
            if expected.is_some() { CrewWorkPhase::Working } else { CrewWorkPhase::Stalled }
        );
        // With no supervision declared the stall goes up the default ladder, whose missing
        // governor the evidence names: why the stall reached the operator.
        let declared = status.stalled.as_ref().map(|stalled| (stalled.evidence.as_str(), stalled.reason, stalled.rung));
        let evidence = "blocked; no live governor for project flotilla (no matching convoy in replica view)";
        assert_eq!(
            declared,
            expected.is_none().then_some((evidence, Some(flotilla_protocol::StallReason::Infra), flotilla_protocol::StallRung::Operator))
        );
    }
}

// Behaviour: an escalation with no one above it answers the typed missing-receiver refusal and
// changes nothing.
#[tokio::test(start_paused = true)]
async fn an_escalation_with_no_receiver_is_refused() {
    let (crew, surface, _, held) = fixture(CrewWorkPhase::Working).await;
    let status = held
        .stall(|stalled| {
            stalled.rung = flotilla_protocol::StallRung::Governor;
            stalled.supervision_index = Some(1);
            stalled.supervisor =
                Some(flotilla_resources::StallSupervisor { convoy: "governor".into(), vessel: "watch".into(), role: "governor".into() });
        })
        .await
        .status;
    let crew = operations(crew, &surface, &held);
    let ruling = Ruling::builder()
        .namespace("flotilla".into())
        .convoy(held.launch.clone())
        .vessel("work".into())
        .role("coder".into())
        .operation(flotilla_protocol::CrewSupervisionAction::Escalate)
        .message("raise this".into())
        .build();
    let operator = CommandCaller {
        principal_ref: PrincipalRef::implicit_for_namespace("flotilla"),
        process: None,
        crew: None,
        host: None,
        via: None,
        session: None,
    };
    let refused = crew.supervise(&ruling, Some(&operator)).await.expect("an answer");
    assert!(matches!(refused, CommandValue::CrewEscalationRefused { rung: flotilla_protocol::StallRung::Operator, .. }), "{refused:?}");
    assert_eq!(held.convoy().await.status, status);
}
