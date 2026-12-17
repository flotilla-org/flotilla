use super::*;
use flotilla_protocol::CrewCommandContext;

/// The coder's context in the fixture convoy's vessel.
fn command_context(held: &Held) -> CrewCommandContext {
    CrewCommandContext {
        crew_id: None,
        namespace: Some("flotilla".into()),
        convoy: Some(held.launch.clone()),
        vessel_ref: Some(held.vessel.clone()),
        role: Some("coder".into()),
    }
}

// Completion evidence prefers a local Artifact over the same name from any
// replica origin. Query ordering must not change the durable ledger digest.
#[tokio::test(start_paused = true)]
async fn completion_advisory_does_not_write_claim_evidence() {
    let (crew, surface, _probe, held) = fixture(CrewWorkPhase::Working).await;
    let launch = held.launch.as_str();
    let name = flotilla_resources::address::record_name(
        &flotilla_resources::address::artifact_address(launch, "coder", "decision-ledger", launch).expect("artifact address"),
    )
    .expect("record name");
    let local = surface
        .keyed::<flotilla_resources::Artifact>()
        .create(
            "flotilla",
            &InputMeta::builder().name(name.clone()).build(),
            flotilla_resources::ArtifactSpec::builder()
                .convoy(launch.into())
                .producer("coder".into())
                .kind("decision-ledger".into())
                .subject(launch.into())
                .digest(flotilla_resources::artifact::blob_digest_of(b"local"))
                .size(0)
                .media_type("text/markdown".into())
                .expires_at(flotilla_resources::clock::now() + chrono::Duration::days(1))
                .build(),
        )
        .await
        .expect("local artifact");
    let mut replica = local.spec;
    replica.digest = flotilla_resources::artifact::blob_digest_of(b"replica");
    let remote = held.engine.home.engine.other_home("remote");
    remote.artifact(&name, &replica).await;
    held.engine.home.engine.receive(&remote);
    crew.complete(
        &command_context(&held),
        None,
        None,
        Some(flotilla_protocol::PrincipalRef { namespace: "flotilla".into(), name: "operator".into() }),
    )
    .await
    .expect("complete");
    let convoy = held.convoy().await;
    assert!(convoy.status.expect("status").crew_work["work"]["coder"].decision_ledger_digest.is_none());
}
