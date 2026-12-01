use flotilla_resources::{DocumentKey, DocumentPhase, DocumentState, ManifestRootStatus};

// A document's state is keyed by its whole document key, which survives the stored JSON round trip
// as a map key.
#[test]
fn document_states_round_trip_by_document_key() {
    let key =
        DocumentKey { path: "sub/policy.yaml".into(), kind: "FulfilmentKind".into(), namespace: "flotilla".into(), name: "demo".into() };
    let mut status = ManifestRootStatus::default();
    status.documents.insert(
        key.clone(),
        DocumentState {
            phase: DocumentPhase::Refused,
            reason: Some("spec.pool: invalid".into()),
            live_hash: Some("live".into()),
            desired_hash: Some("desired".into()),
            baseline_hash: Some("baseline".into()),
            observed_at: flotilla_store_testkit::fixed_now(),
            resolved_token: None,
            resolution_outcome: None,
            removed_in: None,
        },
    );
    let encoded = serde_json::to_value(&status).expect("encode");
    let decoded: ManifestRootStatus = serde_json::from_value(encoded).expect("decode map key");
    assert_eq!(decoded.documents[&key].reason.as_deref(), Some("spec.pool: invalid"));
}
