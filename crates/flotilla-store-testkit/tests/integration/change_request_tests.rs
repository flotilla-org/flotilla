use flotilla_resources::*;

// ADR 0047: a previous-generation spec decodes with no historical links.
#[test]
fn previous_generation_spec_decodes_without_history() {
    let spec: ChangeRequestSpec =
        serde_json::from_str(r#"{"service":"github.com","scope":"org/repo","number":42,"observing_authority":"node"}"#)
            .expect("previous spec");
    assert!(spec.subject_of.is_empty());
}

#[test]
fn previous_generation_status_decodes_without_presentation_fields() {
    let stored = r#"{"state":{"value":"open","observed_at":"2026-08-03T20:00:00Z"},"head_sha":{"value":"abc","observed_at":"2026-08-03T20:00:00Z"},"checks":{"value":"pass","observed_at":"2026-08-03T20:00:00Z"},"review":{"actionable_at_head":{"value":false,"observed_at":"2026-08-03T20:00:00Z"}},"mergeable":{"value":"mergeable","observed_at":"2026-08-03T20:00:00Z"}}"#;
    let status: ChangeRequestStatus = serde_json::from_str(stored).expect("decode previous stored status");
    assert_eq!(status.title.value, None);
    assert_eq!(status.author.value, None);
    assert_eq!(status.review_decision.value, None);
    assert_eq!(status.review_requested_from_owner.value, None);
}
