use std::collections::{BTreeMap, HashMap};

use flotilla_protocol::{
    commands::{ExplainedDischarge, ExplainedEndedVessel, ExplainedSubjectFact, ExplainedSubjectObservation},
    old_names::{OldNameRow, OldNameSide, OldNamesResponse},
    result_set::ConvoySubjectRow,
    CanonicalHostId, CommandValue, ConvoyExplanation, DaemonEvent, EnvironmentId, EvidenceFreshness, ExplainedDecisionLedger,
    ExplainedSettlement, ExplainedUnclaimedWork, ExplainedUnmetExpectation, FulfilmentAllocation, HostName, HostSnapshot, HostSummary,
    IssueSource, NodeId, NodeInfo, PlacementDecision, PlacementTargetHost, Relationship, StreamKey, Subject, SubjectKind,
};

use super::{event_stream_seq, format_command_result, format_convoy_explanation_human, format_event_human};

#[test]
fn project_list_displays_zero_one_and_multiple_resolved_issue_sources() {
    use flotilla_protocol::{IssueSource, ProjectListEntry, ProjectListResponse, ViewAddress};

    let source = IssueSource { service: "https://github.com".into(), scope: "team/one".into() };
    let entry = |name: &str, issue_sources: Vec<IssueSource>| {
        ProjectListEntry::builder()
            .namespace("flotilla".to_string())
            .name(name.to_string())
            .display_name(name.to_string())
            .address(ViewAddress::Project { namespace: "flotilla".into(), name: name.into() })
            .repositories(vec![])
            .issue_sources(issue_sources)
            .default_workflow_ref("single-agent".to_string())
            .build()
    };
    let response = ProjectListResponse {
        projects: vec![
            entry("none", vec![]),
            entry("one", vec![source.clone()]),
            entry("many", vec![source, IssueSource { service: "https://gitlab.com".into(), scope: "team/two".into() }]),
        ],
    };

    let output = super::format_project_list_human(&response);
    assert!(output.lines().any(|line| line.contains("flotilla/none") && line.contains("┆ - ")), "{output}");
    assert!(output.contains("https://github.com / team/one"), "{output}");
    assert!(output.contains("2 sources"), "{output}");
}

#[test]
fn fleet_list_displays_replication_failure_and_last_successful_sync() {
    use chrono::{TimeZone, Utc};
    use flotilla_protocol::{FleetListResponse, FleetReplicaStatus};

    let last_sync = Utc.with_ymd_and_hms(2026, 9, 30, 12, 0, 0).single().expect("timestamp");
    let response = FleetListResponse {
        fleet_project: None,
        declaration_attention: Vec::new(),
        rows: vec![],
        replicas: vec![FleetReplicaStatus {
            change_stream: None,
            host: HostName::new("remote"),
            reachable: false,
            last_sync: Some(last_sync),
            generation: Some("generation-1".into()),
            message: Some("resource replication failed: convoys: connection lost".into()),
        }],
    };

    let output = super::format_fleet_list_human(&response);
    assert!(output.contains("resource replication failed: convoys: connection lost"), "{output}");
    assert!(output.contains("2026-09-30T12:00:00+00:00"), "{output}");
    assert!(!output.contains("skipped"), "{output}");
    let json = serde_json::to_value(&response).expect("serialize fleet list");
    assert!(json["replicas"][0].get("skipped_records").is_none());
    assert!(json["replicas"][0].get("first_parse_error").is_none());
}

#[test]
fn provider_lists_show_active_sessions_and_workspaces() {
    use flotilla_protocol::{CliListKind, CliListResponse, CliListRow};

    let row = CliListRow {
        repo: Some("team/repo".into()),
        reference: "session-42".into(),
        name: "Implement feature".into(),
        status: "running".into(),
        provider: Some("Claude".into()),
    };
    let agents = CliListResponse { list_kind: CliListKind::Agent, items: vec![row] };
    let value = CommandValue::CliList(Box::new(agents.clone()));
    let json = serde_json::to_value(&value).expect("serialize list");
    assert_eq!(json["kind"], "cli_list");
    assert_eq!(json["list_kind"], "agent");
    assert_eq!(serde_json::from_value::<CommandValue>(json).expect("decode list"), value);
    let output = format_command_result(&CommandValue::CliList(Box::new(agents)));
    assert!(output.contains("session-42") && output.contains("Implement feature") && output.contains("running"), "{output}");
}

#[test]
fn issue_list_shows_open_issue_details() {
    use flotilla_protocol::{issue_query::IssueResultPage, Issue, IssueRef, IssueSource, IssueState};

    let issue = Issue {
        reference: IssueRef { source: IssueSource { service: "https://github.com".into(), scope: "team/repo".into() }, id: "42".into() },
        title: "Repair the parser".into(),
        body: None,
        state: IssueState::Open,
        labels: vec!["bug".into()],
        assignees: vec![],
        as_of: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        observed_at: None,
        provider_name: "github".into(),
        provider_display_name: "GitHub".into(),
    };
    let page = IssueResultPage { items: vec![issue], total: Some(1), has_more: false };
    let output = format_command_result(&CommandValue::IssuePage(page));
    assert!(output.contains("team/repo#42") && output.contains("Repair the parser") && output.contains("bug"), "{output}");
}

#[test]
fn crew_follow_up_result_describes_promise_settlement() {
    let output = format_command_result(&CommandValue::CrewFollowUpDelivered);
    assert!(output.contains("A follow-up brief was delivered"));
    assert!(output.contains("follow-up brief was delivered"));
    assert!(output.contains("your part ends when your promises are kept"));
}

#[test]
fn resource_human_output_names_each_record_origin() {
    use flotilla_protocol::{ResourceCursor, ResourceReadEnvelope, ResourceReadRecord, ResourceRecordProvenance, ResourceRecordType};

    let response = ResourceReadEnvelope {
        api_version: "flotilla.work/v1".to_string(),
        resource_kind: "Convoy".to_string(),
        plural: "convoys".to_string(),
        namespace: "flotilla".to_string(),
        cursor: ResourceCursor::from_position("1", None),
        records: vec![
            ResourceReadRecord {
                record_type: ResourceRecordType::Current,
                provenance: ResourceRecordProvenance::Local { node_id: NodeId::new("kiwi-root") },
                object: Some(serde_json::json!({"metadata": {"name": "local"}})),
            },
            ResourceReadRecord {
                record_type: ResourceRecordType::Current,
                provenance: ResourceRecordProvenance::Replica {
                    origin_root: NodeId::new("feta-root"),
                    last_synced_at: "2026-09-30T00:00:00Z".to_string(),
                },
                object: Some(serde_json::json!({"metadata": {"name": "remote"}})),
            },
        ],
    };
    let output = format_command_result(&CommandValue::ResourceRead(Box::new(response)));
    assert!(output.contains("Convoy/flotilla/local origin: kiwi-root"), "{output}");
    assert!(output.contains("Convoy/flotilla/remote origin: feta-root"), "{output}");
}

#[test]
fn fulfilment_list_distinguishes_image_and_host_model_support() {
    let make = |name: &str, realisation: &str, version: &str, usable: bool| flotilla_protocol::FulfilmentRow {
        name: name.to_string(),
        host_ref: "kiwi".to_string(),
        pool: "cleat".to_string(),
        realisation: realisation.to_string(),
        grants: vec!["platform:linux".to_string()],
        harnesses: BTreeMap::from([(
            "claude-code".to_string(),
            flotilla_protocol::FulfilmentHarness {
                version: version.to_string(),
                models: BTreeMap::from([(
                    "claude-new-model".to_string(),
                    flotilla_protocol::FulfilmentModel { usable, source: "probe".to_string() },
                )]),
            },
        )]),
        toolchains: BTreeMap::new(),
        gui_session_logged_in: Some(false),
        free_vessel_slots: None,
        crew_pool_missing: None,
        max_vessels: None,
        image: None,
    };
    let response = flotilla_protocol::FulfilmentListResponse {
        kinds: vec![
            make("docker-crew-image-kiwi", "docker_per_vessel", "2.1.280", false),
            make("host-direct-kiwi", "host_direct", "2.1.282", true),
        ],
    };
    let output = super::format_fulfilment_list_human(&response);
    assert!(output.contains("claude-code 2.1.280: claude-new-model: no (probe)"), "{output}");
    assert!(output.contains("claude-code 2.1.282: claude-new-model: yes (probe)"), "{output}");
}

#[test]
fn convoy_explanation_renders_linked_and_missing_decision_ledgers() {
    let explanation = ConvoyExplanation {
        wanted: None,
        changes: Vec::new(),
        made_by: None,
        made_for: None,
        waiting_vessels: Default::default(),
        current_slots: Default::default(),
        warnings: Vec::new(),
        degraded_checkouts: Default::default(),
        naming: None,
        promises: vec![
            serde_json::json!({"id": "second-pr", "vessel": "work", "role": "coder", "state": "open", "submissions": [{"reference": "https://github.com/org/repo/pull/42", "metadata": {"commit": "rejected-head"}, "verdict": {"accepted": false, "why": "closed unmerged"}}]}),
        ],
        holds: Vec::new(),
        cascade: None,
        features: Vec::new(),
        launches: Vec::new(),
        vessel_losses: Vec::new(),
        environment_observations: Default::default(),
        stalls: Vec::new(),
        namespace: "flotilla".into(),
        convoy: "ledger".into(),
        role: String::new(),
        phase: "Landing".into(),
        message: Some("waiting for review evidence".into()),
        role_needs: Default::default(),
        skills: BTreeMap::new(),
        allocation: Vec::new(),
        vessel_placements: Default::default(),
        placement: None,
        evidence_ttl_seconds: 30,
        change_request_stale_after_seconds: 30,
        checkouts: Vec::new(),
        subjects: Vec::new(),
        subject_observations: Vec::new(),
        change_requests: Vec::new(),
        unfollowed_change_requests: Vec::new(),
        subscriptions: Vec::new(),
        crew_deliveries: Vec::new(),
        messages: Vec::new(),
        queued_turns: Vec::new(),
        unclaimed_work: vec![ExplainedUnclaimedWork { vessel: "work".into(), role: "coder".into(), evidence: "turn_idle".into() }],
        artifacts: vec![flotilla_protocol::ExplainedArtifact {
            kind: "explainer".into(),
            address: "artifact/example".into(),
            view_url: Some("https://artifacts.example.test/fleet/digest".into()),
        }],
        decision_ledgers: vec![
            ExplainedDecisionLedger {
                artifact_address: Some("artifact/ledger".into()),
                projection_missing: false,
                projection_error: None,
                vessel: "work".into(),
                role: "coder".into(),
                claimed_at: Some("2026-08-21T12:00:00Z".into()),
                comment_url: Some("https://example.test/pull/1#comment-2".into()),
                missing: false,
                message: None,
            },
            ExplainedDecisionLedger {
                artifact_address: None,
                projection_missing: false,
                projection_error: None,
                vessel: "review".into(),
                role: "reviewer".into(),
                claimed_at: Some("2026-08-21T12:01:00Z".into()),
                comment_url: Some("https://example.test/pull/1#orphaned".into()),
                missing: true,
                message: None,
            },
            ExplainedDecisionLedger {
                artifact_address: None,
                projection_missing: false,
                projection_error: None,
                vessel: "research".into(),
                role: "researcher".into(),
                claimed_at: Some("2026-08-21T12:02:00Z".into()),
                comment_url: None,
                missing: true,
                message: None,
            },
        ],
        settlement: ExplainedSettlement {
            mode: "world_terminal".into(),
            satisfied: false,
            disposition: None,
            unmet: Vec::new(),
            discharged: Vec::new(),
        },
        account_bindings: Vec::new(),
        access_deliveries: Vec::new(),
        held_by: None,
        decisions: None,
    };

    // Every claim renders the active-process marker, including a superseded
    // claim and a claim with a valid ledger artifact.
    // Glue: explain renders every naming source and the fallback diagnostic.
    for (naming, expected) in [
        (flotilla_protocol::ConvoyNaming::Explicit, "Naming: explicit"),
        (flotilla_protocol::ConvoyNaming::AiUtility { utility: "Claude API".into() }, "Naming: AI utility (Claude API)"),
        (
            flotilla_protocol::ConvoyNaming::DeterministicFallback { reason: "Claude CLI: OAuth session expired".into() },
            "Naming: deterministic fallback (Claude CLI: OAuth session expired)",
        ),
    ] {
        let mut named = explanation.clone();
        named.naming = Some(naming);
        assert!(format_convoy_explanation_human(&named).contains(expected));
    }
    assert!(format_convoy_explanation_human(&explanation).contains("Naming: unknown (not recorded)"));
    // Glue (#3907): explain names each requester's account, how it was chosen, the
    // exclusions and where it is provisioned, and a revoked binding's reason.
    let mut accounts = explanation.clone();
    accounts.account_bindings = vec![flotilla_protocol::ExplainedAccountBinding {
        binding: "c1.coder.claude-subscription".into(),
        role: "coder".into(),
        requirement: "claude:subscription".into(),
        credential: "claude-jseo-oauth".into(),
        account: Some("jseo@example.com".into()),
        state: "revoked".into(),
        reason: Some("binding revoked: no authorizing grant".into()),
        delivered_until: Some("2026-10-26T12:00:00+00:00".into()),
        selection: "drawn: 2 of 6 usable".into(),
        candidates: vec!["claude-jseo-oauth".into(), "claude-max".into()],
        exclusions: BTreeMap::from([("claude-max".into(), "host `b1` does not hold it".into())]),
        grants: vec!["claude-box-accounts".into()],
        epochs: vec!["1".into(), "2".into()],
        provisions: vec![flotilla_protocol::ExplainedAccountProvision {
            place: "env-b1".into(),
            // As a daemon that still names it sends it for a drydock's Docker vessel.
            environment_kind: "cloud-sandbox".into(),
            implementation: "claude-direct".into(),
            effective_access: "account".into(),
            mechanism: "oauth-token-file:CLAUDE_CONFIG_DIR".into(),
            update_mode: "push".into(),
            home: "/state/agent-homes/requesters/c1/coder/claude".into(),
            delivered_epoch: Some("2".into()),
            delivered_generation: Some("0123456789abcdef".into()),
        }],
    }];
    let rendered = format_convoy_explanation_human(&accounts);
    for expected in [
        "Account for coder: claude-jseo-oauth (jseo@example.com) [revoked] for claude:subscription, drawn: 2 of 6 usable",
        "  Reason: binding revoked: no authorizing grant; directly delivered until 2026-10-26T12:00:00+00:00",
        "  Grants: claude-box-accounts; epochs: 1 -> 2",
        "  Excluded claude-max: host `b1` does not hold it",
        "  Provisioned at env-b1: claude-direct oauth-token-file:CLAUDE_CONFIG_DIR into /state/agent-homes/requesters/c1/coder/claude, update push, delivered epoch 2",
    ] {
        assert!(rendered.contains(expected), "{expected}\n{rendered}");
    }
    // Glue (#3964): explain shows each access's home, the mechanism and digest per need,
    // and a failed delivery's retry; #3980: and the agent connection its place reports.
    let mut deliveries = explanation.clone();
    deliveries.access_deliveries = vec![flotilla_protocol::ExplainedAccessDelivery {
        access: "flotilla/c1/work/coder".into(),
        place: "env-b1".into(),
        harness: "claude".into(),
        home: "/state/agent-homes/requesters/c1/coder/claude".into(),
        needs: vec![flotilla_protocol::ExplainedDeliveredNeed {
            need: "skills".into(),
            mechanism: "agent-fetch(url)".into(),
            digest: "5e1f".into(),
        }],
        retry: Some(flotilla_protocol::ExplainedDeliveryRetry {
            need: "account".into(),
            attempts: 2,
            error: "mint failed".into(),
            next_at: "2026-10-27T12:00:02+00:00".into(),
        }),
        agent_connection: Some(flotilla_protocol::provider::AgentConnectionReport {
            provider: "daytona-eu".into(),
            module: "daytona".into(),
            vessel: "sbx-1".into(),
            endpoint: "ssh.daytona.example:22".into(),
            mode: "local_forward".into(),
        }),
        agent_connection_error: None,
    }];
    let rendered = format_convoy_explanation_human(&deliveries);
    for expected in [
        "Delivered flotilla/c1/work/coder at env-b1 (claude) into /state/agent-homes/requesters/c1/coder/claude",
        "  agent connection: local_forward via ssh.daytona.example:22 to daytona vessel sbx-1 (provider daytona-eu)",
        "  skills: agent-fetch(url) 5e1f",
        "  Failed at account (attempt 2), retrying after 2026-10-27T12:00:02+00:00: mint failed",
    ] {
        assert!(rendered.contains(expected), "{expected}\n{rendered}");
    }
    deliveries.access_deliveries[0].agent_connection = None;
    deliveries.access_deliveries[0].agent_connection_error = Some("read environment env-b1: store lock poisoned".into());
    let rendered = format_convoy_explanation_human(&deliveries);
    assert!(rendered.contains("  agent connection unknown: read environment env-b1: store lock poisoned"), "{rendered}");
    let output = format_convoy_explanation_human(&explanation);
    assert!(output.contains("Artifacts:\n  - explainer: artifact/example https://artifacts.example.test/fleet/digest"));
    assert!(output.contains("Message: waiting for review evidence"));
    assert!(output.contains("Crew work needing a settlement claim:\n  - work/coder (turn idle)"));
    assert!(output
        .contains("work/coder claimed_at=2026-08-21T12:00:00Z artifact=artifact/ledger comment=https://example.test/pull/1#comment-2"));
    assert!(output.contains("review/reviewer claimed_at=2026-08-21T12:01:00Z MISSING (PR comment exists, decision-ledger artifact not found) comment=https://example.test/pull/1#orphaned"));
    assert!(output.contains("research/researcher claimed_at=2026-08-21T12:02:00Z MISSING (decision-ledger artifact not found)"));
    // #2677: the human display names durable artifact evidence with no PR comment;
    // a failed bound projection is a separate flag, never a missing ledger.
    // #2758: hold reason and timestamp are visible independently of settlement.
    let mut held = explanation.clone();
    held.holds.push(flotilla_protocol::commands::ExplainedTurnDeliveryHold {
        source: "checks-settled".into(),
        reason: "episode limit".into(),
        raised_at: "2026-10-07T12:00:00Z".into(),
    });
    assert!(format_convoy_explanation_human(&held).contains("checks-settled held since=2026-10-07T12:00:00Z: episode limit"));
    // #3460: an idle crew that cannot take a turn is named next to the
    // waiting Messages and under its crew delivery.
    let mut obstructed = explanation.clone();
    obstructed.messages.push(flotilla_protocol::query::CrewMessageView {
        current_receiver: Some("flotilla/ledger/work/coder".into()),
        receiver_error: None,
        name: "resume".into(),
        sender: "person:alice".into(),
        receiver: "flotilla/ledger/work/coder".into(),
        relation: "supervisor".into(),
        phase: "deliverable".into(),
        since: "2026-10-18T12:29:00Z".into(),
        reason: Some("waiting on the holder: idle, composer holds unsent text `6;24;9t`".into()),
        subject: None,
        expectation: serde_json::json!({"kind": "none"}),
        crew_id: None,
        session: None,
    });
    obstructed.crew_deliveries.push(flotilla_protocol::commands::ExplainedCrewDelivery {
        terminal_condition: None,
        obstruction: Some("idle, composer holds unsent text `6;24;9t`; clear it with `cleat send-keys crew-session C-u`".into()),
        session: "terminal-ledger-work-coder".into(),
        role: "coder".into(),
        last_delivery_rung: None,
    });
    let output = format_convoy_explanation_human(&obstructed);
    assert!(output.contains(
        "deliverable since 2026-10-18T12:29:00Z: waiting on the holder: idle, composer holds unsent text `6;24;9t`\n  delivery to coder is blocked: idle, composer holds unsent text `6;24;9t`; clear it with `cleat send-keys crew-session C-u`\n"
    ), "{output}");
    assert!(output.contains("    blocked: idle, composer holds unsent text `6;24;9t`"), "{output}");
    // #3009: an unresolvable receiver is shown beside its Message.
    let mut unresolved = explanation.clone();
    unresolved.messages.push(flotilla_protocol::query::CrewMessageView {
        current_receiver: None,
        receiver_error: Some("project role has multiple holder declarations".into()),
        name: "ambiguous".into(),
        sender: "system:turn-rules".into(),
        receiver: "flotilla/coder".into(),
        relation: "system".into(),
        phase: "accepted".into(),
        since: "2026-10-07T12:00:00Z".into(),
        reason: None,
        subject: None,
        expectation: serde_json::json!({"kind": "none"}),
        crew_id: None,
        session: None,
    });
    assert!(format_convoy_explanation_human(&unresolved)
        .contains("  - ambiguous system:turn-rules -> flotilla/coder (system) accepted since 2026-10-07T12:00:00Z\n    receiver_error=project role has multiple holder declarations"));
    let mut artifact_only = explanation;
    artifact_only.decision_ledgers = vec![artifact_only.decision_ledgers[0].clone()];
    artifact_only.decision_ledgers[0].comment_url = None;
    let output = format_convoy_explanation_human(&artifact_only);
    assert!(output.contains("artifact=artifact/ledger comment=-"));
    assert!(!output.contains("MISSING"));
    artifact_only.decision_ledgers[0].projection_missing = true;
    artifact_only.decision_ledgers[0].projection_error = Some("forge unavailable".into());
    let output = format_convoy_explanation_human(&artifact_only);
    assert!(output.contains("artifact=artifact/ledger comment=-"));
    assert!(output.contains("PR projection MISSING (forge unavailable)"));
    assert!(!output.contains("decision-ledger artifact not found"));
}

// #5669: a crew stopped with its container and running again says when and why.
#[test]
fn convoy_explanation_says_when_and_why_a_vessel_stopped_and_was_relaunched() {
    let explained = |relaunched_at: Option<&str>| {
        let explanation: ConvoyExplanation = serde_json::from_value(serde_json::json!({
            "namespace": "flotilla", "convoy": "c", "phase": "Active", "evidence_ttl_seconds": 30, "change_request_stale_after_seconds": 30,
            "checkouts": [], "change_requests": [], "subscriptions": [], "crew_deliveries": [], "decision_ledgers": [],
            "settlement": {"mode": "claim_exit", "satisfied": false, "unmet": []},
            "vessel_losses": [{"vessel": "work", "launch": "c-work#1", "lost_at": "2026-12-22T10:00:05Z",
                "reason": "environment env-c-work#1 stopped: killed: out of memory (systemd-oomd on its host); exit code 137; signal 9",
                "relaunched_at": relaunched_at}],
        }))
        .expect("an explanation");
        format_convoy_explanation_human(&explanation)
    };
    let why = "environment env-c-work#1 stopped: killed: out of memory (systemd-oomd on its host); exit code 137; signal 9\n";
    let again = "Vessel work stopped at 2026-12-22T10:00:05+00:00 and was relaunched at 2026-12-22T10:00:35+00:00: ";
    let output = explained(Some("2026-12-22T10:00:35Z"));
    assert!(output.contains(&format!("{again}{why}")), "{output}");
    let output = explained(None);
    assert!(output.contains(&format!("Vessel work stopped at 2026-12-22T10:00:05+00:00: {why}")), "{output}");
}

#[test]
fn convoy_explanation_shows_reserved_platform_fallback_without_escalation() {
    let explanation = ConvoyExplanation {
        wanted: None,
        changes: Vec::new(),
        made_by: None,
        made_for: None,
        waiting_vessels: Default::default(),
        current_slots: Default::default(),
        warnings: vec!["issue flotilla#3397: skipped label `needs:multi-host`: invalid namespaced capability `multi-host`".into()],
        degraded_checkouts: BTreeMap::from([("vessel-local/checkout-local".into(), "objects copied across filesystems".into())]),
        naming: None,
        promises: Vec::new(),
        holds: Vec::new(),
        cascade: Some(serde_json::json!({"settings": {
            "roles.coder.model": {"value": "claude-opus", "layer": "sampled", "probability": 0.625, "weights_version": "fleet@4"},
            "roles.coder.agent": {"value": "claude-code", "layer": "dispatch"},
        }})),
        features: vec![
            flotilla_protocol::ExplainedFeature { name: "ui".into(), source: "label".into() },
            flotilla_protocol::ExplainedFeature { name: "frontier".into(), source: "dispatcher".into() },
        ],
        launches: Vec::new(),
        vessel_losses: Vec::new(),
        environment_observations: Default::default(),
        namespace: "flotilla".into(),
        convoy: "reserved-only".into(),
        role: String::new(),
        phase: "Running".into(),
        stalls: Vec::new(),
        message: None,
        role_needs: BTreeMap::new(),
        skills: BTreeMap::new(),
        allocation: Vec::new(),
        placement: Some(PlacementDecision {
            provider_instance: None,
            provider_workspace_root: None,
            provider_storage_host: None,
            provider_capture: None,
            kind: "macos-scarce".into(),
            target_host: PlacementTargetHost { reference: CanonicalHostId::resolved("comte"), display_name: "comte".into() },
            minimal_alternatives: Vec::new(),
            escalation_reason: None,
            refused_candidates: Vec::new(),
            viable_not_selected: vec![flotilla_protocol::PlacementViableCandidate {
                kind: "docker-b2".into(),
                target_host: PlacementTargetHost { reference: CanonicalHostId::resolved("b2"), display_name: "b2".into() },
                reason: "minimal alternative; image to pull, for macos-scarce image held".into(),
            }],
            allocation: Some(FulfilmentAllocation {
                chosen_kind: "macos-scarce".into(),
                candidates: vec![flotilla_protocol::FulfilmentAllocationCandidate {
                    kind: "host-direct-b1".into(),
                    host: "b1".into(),
                    cost_class: "owned_idle".into(),
                    host_ready: true,
                    sleeping_until: None,
                    free_vessel_slots: Some(0),
                    max_vessels: Some(2),
                    single_tenant: true,
                    reserved_for_platform: false,
                    minimal: true,
                    available: false,
                }],
                reservation_reason: Some("no unreserved capacity covers the needs".into()),
            }),
        }),
        vessel_placements: BTreeMap::new(),
        evidence_ttl_seconds: 30,
        change_request_stale_after_seconds: 30,
        checkouts: Vec::new(),
        subjects: Vec::new(),
        subject_observations: Vec::new(),
        change_requests: Vec::new(),
        unfollowed_change_requests: Vec::new(),
        subscriptions: Vec::new(),
        crew_deliveries: Vec::new(),
        messages: Vec::new(),
        queued_turns: Vec::new(),
        unclaimed_work: Vec::new(),
        decision_ledgers: Vec::new(),
        artifacts: Vec::new(),
        settlement: ExplainedSettlement {
            mode: "world_terminal".into(),
            satisfied: true,
            disposition: Some("closed-unmerged".into()),
            unmet: Vec::new(),
            discharged: vec![ExplainedDischarge {
                expectation: ExplainedUnmetExpectation {
                    reason: "missing_status".into(),
                    subject: "checkout/checkout-dead".into(),
                    detail: "no inspection of the checkout has been read".into(),
                },
                ended_vessels: vec![ExplainedEndedVessel {
                    launch: "triage-label-work#1".into(),
                    reading: "Released".into(),
                    reason: Some("released".into()),
                    ended_at: "2026-11-12T00:00:00+00:00".into(),
                }],
            }],
        },
        account_bindings: Vec::new(),
        decisions: None,
        access_deliveries: Vec::new(),
        held_by: Some(flotilla_protocol::commands::ExplainedHolds::Ended {
            holds: vec!["change-request:forge:dummy-forge/repo:dummy%2Ffleet/cr:1".into(), "message:message-1".into()],
        }),
    };

    let output = format_convoy_explanation_human(&explanation);
    assert!(
        output.contains("  Passed over docker-b2 on b2: minimal alternative; image to pull, for macos-scarce image held\n"),
        "{output}"
    );
    // Each hold is named by its kind and what it names.
    assert!(
        output.contains("Held by:\n  - change-request: forge:dummy-forge/repo:dummy%2Ffleet/cr:1\n  - message: message-1\n"),
        "{output}"
    );
    // An unread checkout dropped rather than met is named with the vessel whose end dropped it.
    assert!(output.contains("Discharged unread (no vessel left to read them):"), "{output}");
    assert!(output.contains("  - missing_status: checkout/checkout-dead — no inspection of the checkout has been read"), "{output}");
    assert!(output.contains("      triage-label-work#1 Released (released) at 2026-11-12T00:00:00+00:00"), "{output}");
    // A delivered convoy's settlement names the exit it was delivered by (run 3 F7).
    assert!(output.contains("Settlement: SATISFIED (world_terminal, closed-unmerged)\n"), "{output}");
    // #4783: the features that shaped the draw, and each drawn setting with its p and the
    // weights' version; a pinned setting is not called drawn.
    assert!(output.contains("Features: ui (label), frontier (dispatcher)\n"), "{output}");
    assert!(output.contains("Drawn roles.coder.model: claude-opus (p=0.625, weights fleet@4)\n"), "{output}");
    assert!(!output.contains("Drawn roles.coder.agent"), "{output}");
    // Glue: both human surfaces print the admission diagnostic verbatim.
    assert!(output.contains(&format!("Warning: {}", explanation.warnings[0])));
    let started = super::format_command_result(&flotilla_protocol::CommandValue::ConvoyStarted {
        name: "triage-label@flotilla".into(),
        naming: None,
        warnings: explanation.warnings.clone(),
    });
    assert!(started.contains(&format!("\nWarning: {}", explanation.warnings[0])));

    // #3090: the non-fatal copy fallback must remain visible in human explain.
    assert!(output.contains("Degraded checkout vessel-local/checkout-local: objects copied across filesystems"));
    assert!(output.contains("Fulfilment: macos-scarce on comte"), "{output}");
    assert!(output.contains("Reserved platform capacity used: no unreserved capacity covers the needs"), "{output}");
    // #4002: each candidate shows its containment declaration, cap and free slots.
    assert!(
        output.contains("host-direct-b1 on b1: cost owned_idle, ready true, sleep until none, free slots 0 of 2, single tenant true,"),
        "{output}"
    );
    assert!(!output.contains("Escalation:"), "{output}");
}

// #2684: human explain must make queued/unsubmitted age and reason visible.
// Glue: a single serialized explanation exercises the display contract.
#[test]
fn convoy_explain_formats_queued_turn_age_and_blocker() {
    let explanation: ConvoyExplanation = serde_json::from_value(serde_json::json!({
        "namespace": "flotilla", "convoy": "queued", "phase": "Active", "evidence_ttl_seconds": 30,
        "change_request_stale_after_seconds": 30, "checkouts": [], "change_requests": [], "subscriptions": [],
        "crew_deliveries": [], "decision_ledgers": [], "settlement": {"mode": "no_exit", "satisfied": false, "unmet": []},
        "queued_turns": [{"source": "review", "subject_revision": "head", "vessel": "work", "role": "coder", "message_id": "turn",
            "rung": "warm-session", "queued_at": "2026-10-05T13:42:35+00:00", "age_seconds": 301,
            "blocking_reason": "attention Unobservable; waiting for turn readiness or submission evidence", "overdue": true}]
    }))
    .unwrap();
    let output = format_convoy_explanation_human(&explanation);
    assert!(output.contains("Queued turns (not submitted):"), "{output}");
    assert!(output.contains("review work/coder revision=head"), "{output}");
    assert!(output.contains("rung=warm-session"), "{output}");
    assert!(output.contains("age=301s OVERDUE: attention Unobservable"), "{output}");
}

#[test]
fn replaced_pending_brief_echoes_the_displaced_text() {
    let output =
        format_command_result(&CommandValue::ConvoyBriefQueued { displaced: Some("older instruction".to_string()), waiting: None });
    assert_eq!(output, "brief queued for turn end; displaced brief:\nolder instruction");
}

#[test]
fn convoy_resume_reports_immediate_and_deferred_delivery_distinctly() {
    assert_eq!(format_command_result(&CommandValue::ConvoyBriefDelivered { displaced: None }), "brief delivered now");
    assert_eq!(format_command_result(&CommandValue::ConvoyBriefQueued { displaced: None, waiting: None }), "brief queued for turn end");
}

#[test]
fn immediately_delivered_brief_echoes_displaced_pending_text() {
    let output = format_command_result(&CommandValue::ConvoyBriefDelivered { displaced: Some("older instruction".to_string()) });
    assert_eq!(output, "brief delivered now; displaced pending brief:\nolder instruction");
}

#[test]
fn host_snapshot_formats_and_exposes_its_stream() {
    let environment_id = EnvironmentId::new("env-1");
    let event = DaemonEvent::HostSnapshot(Box::new(HostSnapshot {
        seq: 3,
        environment_id: environment_id.clone(),
        node: NodeInfo::new(NodeId::new("node-1"), "host-1"),
        is_local: false,
        linked: true,
        summary: HostSummary {
            environment_id: environment_id.clone(),
            host_name: Some(HostName::new("host-1")),
            node: NodeInfo::new(NodeId::new("node-1"), "host-1"),
            system: Default::default(),
            inventory: Default::default(),
            providers: vec![],
            environments: vec![],
        },
    }));
    assert!(format_event_human(&event).contains("host-1"));
    assert_eq!(event_stream_seq(&event), Some((StreamKey::Host { environment_id }, 3)));
}

#[test]
fn repo_tracked_has_no_replay_stream() {
    let info = flotilla_protocol::RepoInfo {
        identity: flotilla_protocol::RepoIdentity { authority: "github.com".into(), path: "owner/repo".into() },
        repository_key: None,
        path: None,
        name: "repo".into(),
        labels: Default::default(),
        provider_names: HashMap::new(),
        provider_health: HashMap::new(),
        loading: false,
    };
    let event = DaemonEvent::RepoTracked(Box::new(info));
    assert_eq!(event_stream_seq(&event), None);
}

#[test]
fn blob_sync_diagnostics_render_in_host_list_and_status() {
    let sync = flotilla_protocol::BlobSyncStatus { pending_count: 2, last_error: Some("endpoint unavailable".to_string()) };
    let fleet = flotilla_protocol::FleetHealthResponse {
        hosts: vec![flotilla_protocol::FleetHostRow::builder()
            .host(HostName::new("local"))
            .is_local(true)
            .linked(true)
            .crew_count(0)
            .convoy_count(0)
            .staleness(flotilla_protocol::FleetHostStaleness::Current)
            .observation_agreement(flotilla_protocol::FleetObservationAgreement::Agree)
            .blob_sync(sync.clone())
            .build()],
        ..Default::default()
    };
    let list = super::format_fleet_health_human(&fleet);
    assert!(list.contains("Blob Sync"));
    assert!(list.contains("2 pending; endpoint unavailable"));

    let status = flotilla_protocol::HostStatusResponse {
        change_stream: Some(flotilla_protocol::ChangeStreamStatus {
            watermark: 7,
            followed_at: Some(chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()),
            last_error: Some("home/rs/large: resource exceeds assembly limit".into()),
            consecutive_failures: 2,
        }),
        environment_id: EnvironmentId::host(flotilla_protocol::qualified_path::HostId::new("local")),
        host_name: HostName::new("local"),
        node: NodeInfo::new(NodeId::new("local-node"), "Local"),
        is_local: true,
        linked: true,
        summary: None,
        visible_environments: Vec::new(),
        repo_count: 0,
        blob_sync: Some(sync),
    };
    let output = super::format_host_status_human(&status);
    assert!(output.contains("Change stream: watermark 7, 2 consecutive failures"));
    // A failing home shows how long ago its last round completed.
    assert!(output.contains("Change stream last round: 2023-11-14 22:13:20 UTC ("));
    assert!(output.contains("s ago)"));
    assert!(output.contains("Change stream error: home/rs/large"));
    assert!(output.contains("Blob sync: 2 pending"));
    assert!(output.contains("Blob sync error: endpoint unavailable"));
}

// Behaviour: convoy explain keeps the plural layout and shows differing states,
// unknown observations and stale evidence beside the corresponding subject.
// Glue: a single formatting scenario covers the fixed presentation layout.
#[test]
fn convoy_explanation_subject_observations_snapshot() {
    let mut explanation: ConvoyExplanation = serde_json::from_value(serde_json::json!({
        "namespace": "flotilla", "convoy": "plural", "phase": "Landing",
        "evidence_ttl_seconds": 30, "change_request_stale_after_seconds": 60,
        "checkouts": [], "change_requests": [], "subscriptions": [], "crew_deliveries": [],
        "decision_ledgers": [], "settlement": {"mode": "world_terminal", "satisfied": false, "unmet": []}
    }))
    .expect("explanation");
    let fact = |value: Option<&str>, freshness| ExplainedSubjectFact {
        value: value.map(str::to_owned),
        observed_at: (freshness != EvidenceFreshness::Missing).then(|| "2026-10-02T12:00:00Z".into()),
        freshness,
    };
    for (number, state, checks, review, readiness, freshness) in [
        (1, Some("open"), Some("pass"), Some("approved"), "ready_to_merge", EvidenceFreshness::Fresh),
        (2, Some("merged"), Some("pending"), Some("none"), "merged_not_landed", EvidenceFreshness::Stale),
        (3, None, None, None, "unknown", EvidenceFreshness::Missing),
        (4, None, None, None, "unknown", EvidenceFreshness::Fresh),
        // Run 4 R4-4: checks running and mergeability unknown say so, naming no review.
        (5, Some("open"), Some("pending"), Some("none"), "checks_pending", EvidenceFreshness::Fresh),
    ] {
        let subject = Subject {
            kind: SubjectKind::ChangeRequest,
            source: IssueSource { service: "github.com".into(), scope: "owner/repo".into() },
            id: number.to_string(),
        };
        explanation.subjects.push(ConvoySubjectRow {
            subject: subject.clone(),
            relationship: Relationship::Produces,
            declared: false,
            short: format!("!{number}"),
            url: Some(format!("https://github.com/owner/repo/pull/{number}")),
            repository_key: None,
        });
        explanation.subject_observations.push(ExplainedSubjectObservation {
            subject,
            state: fact(state, freshness),
            checks: fact(checks, freshness),
            mergeable: fact((number == 1).then_some("mergeable"), freshness),
            review: fact(review, freshness),
            review_actionable_at_head: fact(state.map(|_| "false"), freshness),
            readiness: fact(Some(readiness), freshness),
        });
    }
    // An observation outside the convoy's subject set cannot introduce a subject.
    let mut unrelated = explanation.subject_observations[0].clone();
    unrelated.subject.id = "999".into();
    explanation.subject_observations.insert(0, unrelated);
    let output = format_convoy_explanation_human(&explanation);
    let subjects = output.split("Subjects:\n").nth(1).expect("subjects").split("\nChange requests:").next().expect("section");
    insta::assert_snapshot!(subjects, @r###"
      produces !1, !2, !3, !4, !5
        !1 state=open checks=pass mergeable=mergeable review=approved actionable_at_head=false readiness=ready_to_merge
        !1 https://github.com/owner/repo/pull/1
        !2 state=merged (stale) checks=pending (stale) mergeable=unknown (stale) review=none (stale) actionable_at_head=false (stale) readiness=merged_not_landed (stale)
        !2 https://github.com/owner/repo/pull/2
        !3 state=unknown (missing) checks=unknown (missing) mergeable=unknown (missing) review=unknown (missing) actionable_at_head=unknown (missing) readiness=unknown (missing)
        !3 https://github.com/owner/repo/pull/3
        !4 state=unknown checks=unknown mergeable=unknown review=unknown actionable_at_head=unknown readiness=unknown
        !4 https://github.com/owner/repo/pull/4
        !5 state=open checks=pending mergeable=unknown review=none actionable_at_head=false readiness=checks_pending
        !5 https://github.com/owner/repo/pull/5
    "###);
}

// A forced completion is a plain command: a failure (an unreachable convoy home) ends it, and
// the caller never submits it again.
#[tokio::test(start_paused = true)]
async fn a_failed_forced_completion_is_not_retried() {
    use std::sync::{Arc, Mutex};

    use flotilla_protocol::{Command, CommandAction, CrewCommandContext};

    use super::test_daemon::StubDaemon;
    let (tx, _) = tokio::sync::broadcast::channel(8);
    let calls = Arc::new(Mutex::new(Vec::new()));
    let daemon = StubDaemon::builder().tx(tx.clone()).execute_calls(calls.clone()).build();
    let command = Command {
        node_id: None,
        provisioning_target: None,
        context_repo: None,
        action: CommandAction::CrewComplete {
            context: CrewCommandContext {
                crew_id: None,
                namespace: Some("flotilla".into()),
                convoy: Some("convoy".into()),
                vessel_ref: Some("vessel".into()),
                role: Some("coder".into()),
            },
            message: Some("operator verdict".into()),
            disposition: None,
        },
    };
    let mut run = Box::pin(super::run_command(&daemon, command.clone(), super::OutputFormat::Json));
    // Drive subscription/dispatch before emitting the fake daemon event.
    assert!(futures::poll!(&mut run).is_pending());
    tx.send(DaemonEvent::CommandFinished {
        command_id: 1,
        node_id: NodeId::new("node-local-test"),
        repo_identity: flotilla_protocol::RepoIdentity { authority: "local".into(), path: "".into() },
        repo: None,
        result: CommandValue::Error { message: "convoy home kiwi is unreachable".into() },
        ran_at: None,
    })
    .expect("failure event");
    let result = run.await.expect("the failure ends the command");
    assert!(matches!(&result, CommandValue::Error { message } if message.contains("unreachable")), "{result:?}");
    assert_eq!(*calls.lock().expect("calls"), vec![command]);
}

// #2498: human output abbreviates Unicode evidence; --full and JSON retain it.
#[test]
fn crew_stalls_format_preserves_full_evidence() {
    let evidence = "限".repeat(161);
    let response = flotilla_protocol::CrewStallsResponse {
        observed_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        full: false,
        rows: vec![flotilla_protocol::CrewStallRow::builder()
            .namespace("flotilla".into())
            .project("project".into())
            .project_display_name("Project".into())
            .convoy("convoy-id".into())
            .convoy_display_name("implement #2".into())
            .vessel("work".into())
            .role("coder".into())
            .rung(flotilla_protocol::StallRung::Operator)
            .supervisor_absence_reason("no live governor for project".into())
            .age_seconds(300)
            .proposed_disposition(flotilla_protocol::StallProposedDisposition::Resume)
            .evidence(evidence.clone())
            .cause_group("rate-limit".into())
            .shared_cause_count(2)
            .artifacts(vec!["artifact/evidence".into()])
            .build()],
    };
    let human = format_command_result(&CommandValue::CrewStalls(Box::new(response.clone())));
    assert!(human.contains("Project / implement #2"));
    assert!(human.contains("none: no live governor for project"));
    assert!(human.contains(&format!("{}…", "限".repeat(160))));
    assert!(!human.contains(&evidence));
    let json = serde_json::to_value(&response).expect("JSON");
    assert_eq!(json["rows"][0]["evidence"], evidence);
    let full = format_command_result(&CommandValue::CrewStalls(Box::new(flotilla_protocol::CrewStallsResponse { full: true, ..response })));
    assert!(full.contains(&evidence));
    assert!(full.contains("artifact/evidence"));
}

// #6004: each old name says what it is now, its uses, and who needs it or that it can go; a client no
// fleet update reaches is told apart.
#[test]
fn old_names_say_who_needs_them_and_which_can_go() {
    let side = |side: &str, name: &str, host: Option<&str>, speaks: Option<&str>, why: Option<&str>| OldNameSide {
        side: side.into(),
        name: name.into(),
        host: host.map(Into::into),
        speaks: speaks.map(Into::into),
        heard_at: None,
        why: why.map(Into::into),
    };
    let row = |kind: &str, of: &str, name: &str, now: Option<&str>, uses, needed_by| OldNameRow {
        kind: kind.into(),
        of: of.into(),
        name: name.into(),
        now: now.map(Into::into),
        since: Default::default(),
        uses,
        needed_by,
    };
    let names = OldNamesResponse {
        names: vec![
            row("column", "convoys", "ensured_from", None, 0, vec![]),
            row(
                "verb",
                "",
                "convoy.supervise",
                Some("convoy.resolve_stall"),
                3,
                vec![
                    side("host", "kiwi", None, Some("25-27"), None),
                    side("vessel", "env-1", Some("feta"), None, Some("it has not called since the daemon started")),
                ],
            ),
        ],
        outside: vec![side("client", "a browser", Some("feta"), None, Some("it states no version"))],
    };
    assert_eq!(
        format_command_result(&CommandValue::OldNames(Box::new(names))),
        "verb convoy.supervise, now convoy.resolve_stall; used 3 times since the daemons started\n    \
         needed by host kiwi, which speaks 25-27\n    \
         needed by vessel env-1 on feta: it has not called since the daemon started\n\
         column ensured_from of convoys, removed; used 0 times since the daemons started\n    can go now\n\
         Clients no fleet update reaches, which hold no name up:\n    \
         client a browser on feta: it states no version\n"
    );
}

// #5961: where a stall's home did not answer, the row says so and names the host, and says nothing of
// the convoy that this host does not know.
#[test]
fn a_stall_whose_home_did_not_answer_says_the_rest_is_not_known_here() {
    let row = flotilla_protocol::CrewStallRow::builder()
        .namespace("flotilla".into())
        .project("project".into())
        .convoy("convoy-id".into())
        .convoy_display_name("implement #2".into())
        .role("coder".into())
        .rung(flotilla_protocol::StallRung::Operator)
        .raised_at(chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap())
        .evidence("needs a ruling".into())
        .cause_group("ruling".into())
        .shared_cause_count(1)
        .artifacts(Vec::new())
        .not_known_here("kiwi did not answer: nothing came within 3 seconds".into())
        .build();
    let listed = |row| {
        let stalls = flotilla_protocol::CrewStallsResponse { rows: vec![row], ..Default::default() };
        format_command_result(&CommandValue::CrewStalls(Box::new(stalls)))
    };
    let unanswered = listed(row.clone());
    assert!(unanswered.contains("not known here / coder | operator | not known here | not known here | not known here |"), "{unanswered}");
    assert!(unanswered.contains("needs a ruling"), "{unanswered}");
    assert!(
        unanswered.contains("the rest of this row is not known here: kiwi did not answer: nothing came within 3 seconds"),
        "{unanswered}"
    );
    assert!(unanswered.contains("operator attention raised: 2023-11-14T22:13:20"), "{unanswered}");
    assert!(!unanswered.contains("no supervisor recorded"), "{unanswered}");
    let whole = listed(flotilla_protocol::CrewStallRow { not_known_here: None, ..row });
    assert!(whole.contains("none: no supervisor recorded") && !whole.contains("not known here"), "{whole}");
}

// Glue: the crew query's live charter must be visible in text as well as JSON (#1986).
#[test]
fn crew_list_renders_live_repository_roles() {
    use flotilla_protocol::{CrewListResponse, CrewProject, CrewProjectRepository, ProjectRepositoryRole, RepositoryKey};
    let response = CrewListResponse::builder()
        .convoy("governor".into())
        .vessel("work".into())
        .vessel_ref("vessel".into())
        .members(vec![])
        .project(
            CrewProject::builder()
                .namespace("flotilla".into())
                .name("island".into())
                .display_name("Island".into())
                .repositories(vec![CrewProjectRepository::builder()
                    .key(RepositoryKey("live-repo".into()))
                    .alias("ops".into())
                    .roles([ProjectRepositoryRole::Code, ProjectRepositoryRole::Ops].into())
                    .subpath("part".into())
                    .default_branch("main".into())
                    .remotes(vec!["https://github.com/example/live".into()])
                    .build()])
                .build(),
        )
        .build();
    let output = super::format_crew_list_human(&response);
    assert!(output.contains("Live Project: flotilla/island (Island)"));
    assert!(
        output.contains("live-repo  alias=ops  roles=[code, ops]  subpath=part  branch=main  remotes=[https://github.com/example/live]")
    );
    let json = serde_json::to_value(response).expect("JSON");
    assert_eq!(json["project"]["repositories"][0]["roles"], serde_json::json!(["code", "ops"]));
}

// A missing live charter preserves process state and credential alerts (#2643 review).
#[test]
fn crew_list_renders_charter_error_alongside_state_and_alerts() {
    let response = flotilla_protocol::CrewListResponse::builder()
        .convoy("governor".into())
        .vessel("work".into())
        .vessel_ref("vessel".into())
        .members(vec![flotilla_protocol::CrewListMember::builder()
            .role("governor".into())
            .kind("agent".into())
            .state("active".into())
            .build()])
        .project_error("live Project `island` unavailable".into())
        .credential_alerts(vec!["refresh delayed".into()])
        .build();
    let output = super::format_crew_list_human(&response);
    assert!(output.contains("active"));
    assert!(output.contains("Credential attention: refresh delayed"));
    assert!(output.contains("Live Project unavailable: live Project `island` unavailable"));
    let json = serde_json::to_value(response).expect("JSON");
    assert_eq!(json["project_error"], "live Project `island` unavailable");
    assert!(json.get("project").is_none());
}

// #2718: human output identifies the fleet even when it has no crew sessions,
// and project listings expose its designation and resolved parent.
#[test]
fn fleet_root_is_visible_in_project_and_fleet_lists() {
    use flotilla_protocol::{FleetListResponse, ProjectListEntry, ProjectListResponse, ResourceRef, ViewAddress};
    let response = FleetListResponse {
        fleet_project: Some(ResourceRef::new("flotilla.work/v1", "Project", "flotilla", "project-map")),
        rows: vec![],
        replicas: vec![],
        declaration_attention: vec![],
    };
    assert!(super::format_fleet_list_human(&response).contains("Fleet Project: flotilla/project-map"));
    let entry = |name: &str| {
        ProjectListEntry::builder()
            .namespace("flotilla".into())
            .name(name.into())
            .display_name(name.into())
            .address(ViewAddress::Project { namespace: "flotilla".into(), name: name.into() })
            .repositories(vec![])
            .default_workflow_ref("work".into())
            .build()
    };
    let mut root = entry("project-map");
    root.is_fleet = true;
    let mut child = entry("product");
    child.parent = Some("project-map".into());
    let output = super::format_project_list_human(&ProjectListResponse { projects: vec![root, child] });
    assert!(output.lines().any(|line| line.contains("flotilla/project-map") && line.contains("fleet")), "{output}");
    assert!(output.lines().any(|line| line.contains("flotilla/product") && line.contains("project-map")), "{output}");
}

#[test]
fn an_idle_crews_attention_says_what_it_waits_for() {
    use super::attention_label;
    use flotilla_protocol::CrewAttention::{Idle, NeedsInput};
    let checks = Some("checks on team/one!7");
    assert_eq!(attention_label(Some(Idle), checks), "waiting for checks on team/one!7");
    assert_eq!(attention_label(Some(NeedsInput), checks), "needs input");
    assert_eq!((attention_label(Some(Idle), None).as_str(), attention_label(None, None).as_str()), ("idle", "-"));
}

// Lost backing is shown as recoverable, with its cause in human and JSON output.
#[test]
fn crew_list_explains_recoverable_environment_loss() {
    let response = flotilla_protocol::CrewListResponse::builder()
        .convoy("work".into())
        .vessel("work".into())
        .vessel_ref("work-work".into())
        .members(vec![flotilla_protocol::CrewListMember::builder()
            .role("coder".into())
            .kind("agent".into())
            .state("lost".into())
            .reason("lost, recoverable: host reboot".into())
            .build()])
        .build();
    let human = super::format_crew_list_human(&response);
    assert!(human.contains("lost, recoverable") && human.contains("host reboot"));
    let json = serde_json::to_value(response).expect("JSON");
    assert_eq!(json["members"][0]["state"], "lost");
    assert_eq!(json["members"][0]["reason"], "lost, recoverable: host reboot");
}

// The command reports the actual receiver, or names the rung it refused.
#[test]
fn escalation_outcomes_name_receiver_or_missing_rung() {
    assert_eq!(
        format_command_result(&CommandValue::CrewEscalated { receiver: "project/governor".into() }),
        "escalated to project/governor"
    );
    assert_eq!(
        format_command_result(&CommandValue::CrewEscalationRefused {
            rung: flotilla_protocol::StallRung::Operator,
            reason: "no receiver bound".into(),
        }),
        "escalation refused at operator rung: no receiver bound"
    );
}

// #3145: text and JSON explicitly report that a claimed crew was not reopened.
#[test]
fn claimed_resume_reports_information_only() {
    let result = CommandValue::ConvoyBriefInformational { message: "crew already claimed; delivered without reopening".into() };
    assert_eq!(format_command_result(&result), "crew already claimed; delivered without reopening");
    assert!(serde_json::to_string(&result).unwrap().contains("crew already claimed; delivered without reopening"));
}

// Glue: a successful start without an attach plan prints the still-starting
// stage and attach-later command rather than an error or a crew-ready claim.
#[test]
fn slow_convoy_start_prints_attach_later_hint() {
    let notice = "convoy coder@flotilla is still starting: pending; vessel work: provisioning its environment and checkouts; attach later with `flotilla attach coder@flotilla`";
    let output =
        format_command_result(&CommandValue::ConvoyStarted { name: "coder@flotilla".into(), naming: None, warnings: vec![notice.into()] });
    assert_eq!(output, format!("convoy started: coder@flotilla\nWarning: {notice}"));
}

// #3793: free slots show the declared cap when a host has one, and an
// uncounted, uncapped kind reads as unbounded.
#[test]
fn vessel_slots_show_the_cap_beside_free_slots() {
    assert_eq!(super::vessel_slots(Some(0), Some(1)), "0 of 1");
    assert_eq!(super::vessel_slots(None, Some(2)), "unknown of 2");
    assert_eq!(super::vessel_slots(Some(3), None), "3");
    assert_eq!(super::vessel_slots(None, None), "unbounded");
    assert_eq!(super::slots_now(Some(1), Some(1), Some(false)), "1 of 1");
    assert_eq!(super::slots_now(Some(1), Some(1), Some(true)), "no terminal pool", "which no free slot makes up for");
}

fn host_providers(is_local: bool) -> flotilla_protocol::HostProvidersResponse {
    let mut summary: flotilla_protocol::HostSummary = serde_json::from_value(serde_json::json!({
        "environment_id": "host:h", "node": {"node_id": "n", "display_name": "H"}, "system": {}, "inventory": {}, "providers": [], "environments": []
    }))
    .expect("summary");
    summary.inventory.binaries.push(flotilla_protocol::DiscoveryFact { name: "codex".into(), detail: vec![] });
    flotilla_protocol::HostProvidersResponse {
        environment_id: EnvironmentId::host(flotilla_protocol::qualified_path::HostId::new("h")),
        host_name: HostName::new("h"),
        node: NodeInfo::new(NodeId::new("n"), "H"),
        is_local,
        linked: true,
        summary,
        visible_environments: Vec::new(),
    }
}

#[test]
fn host_providers_lists_the_local_inventory() {
    let output = super::format_host_providers_human(&host_providers(true));
    assert!(output.contains("binary: codex"), "{output}");
}

#[test]
fn host_providers_says_a_peers_inventory_is_held_on_that_host() {
    let output = super::format_host_providers_human(&host_providers(false));
    assert!(output.contains("Held on that host; not shown here"), "{output}");
    assert!(!output.contains("No inventory facts"), "{output}");
}

fn finished(result: CommandValue, ran_at: Option<flotilla_protocol::RanAt>) -> DaemonEvent {
    DaemonEvent::CommandFinished {
        command_id: 1,
        node_id: NodeId::new("node-1"),
        repo_identity: flotilla_protocol::RepoIdentity { authority: String::new(), path: String::new() },
        repo: None,
        result,
        ran_at,
    }
}

// A finished command says the host it ran at, and, sent to the home of the record it is about,
// whose home that is.
#[test]
fn a_finished_command_says_where_it_ran() {
    let here = finished(CommandValue::Ok, Some(flotilla_protocol::RanAt { host: "feta".into(), home_of: None }));
    assert!(format_event_human(&here).ends_with("\nran at feta"), "{}", format_event_human(&here));
    let refreshed = CommandValue::ProjectRefreshed {
        name: "wheelhouse".into(),
        members: 4,
        converged: true,
        changes: vec!["repository rigging".into()],
        operational_entries: Vec::new(),
        roles_unapplied: None,
    };
    let there = finished(refreshed, Some(flotilla_protocol::RanAt { host: "kiwi".into(), home_of: Some("Project wheelhouse".into()) }));
    assert_eq!(
        format_event_human(&there),
        "project refreshed: wheelhouse (4 members, changed: repository rigging)\nran at kiwi, the home of Project wheelhouse"
    );
}

// Behaviour (#5633): a refresh calls a project current only when its standing roles are known to be.
#[test]
fn a_refresh_that_did_not_apply_the_standing_roles_does_not_say_current() {
    let reason = "standing roles not sent by feta, which reads them: no route reaches it";
    let refreshed = |entries: &[&str], roles_unapplied: Option<&str>| {
        format_command_result(&CommandValue::ProjectRefreshed {
            name: "app".into(),
            members: 2,
            converged: false,
            changes: Vec::new(),
            operational_entries: entries.iter().map(ToString::to_string).collect(),
            roles_unapplied: roles_unapplied.map(Into::into),
        })
    };
    assert_eq!(refreshed(&[], None), "project refreshed: app (2 members, already current)");
    let said = format!("project refreshed: app (2 members, standing roles not applied)\n{reason}");
    assert_eq!((refreshed(&[reason], Some(reason)), refreshed(&[], Some(reason))), (said.clone(), said));
}

// A command refused because its record's home is unreachable ran nowhere: it says so, and names
// no host it ran at.
#[test]
fn an_unreached_command_says_nothing_was_sent_and_no_host_it_ran_at() {
    let unreached = CommandValue::Unreached {
        record: "Project wheelhouse".into(),
        host: "kiwi".into(),
        reason: "kiwi's front door: no route reaches it".into(),
    };
    let here = finished(unreached, Some(flotilla_protocol::RanAt { host: "feta".into(), home_of: None }));
    assert_eq!(
        format_event_human(&here),
        "Project wheelhouse runs at its home kiwi, which is unreachable (kiwi's front door: no route reaches it); nothing was sent"
    );
}

// Behaviour: a refused preview says why in one line, with what stands behind it indented under it.
#[test]
fn a_refused_preview_says_its_summary_over_its_details() {
    let preview = serde_json::json!({
        "ready": false,
        "fields": [],
        "refusals": [
            { "field": "placement", "reason": "candidates: 11, 12", "summary": "No machine here has a GPU", "details": ["feta: no", "b3: no"] },
            { "field": "title", "reason": "it is empty" },
        ],
    });
    assert_eq!(
        format_command_result(&CommandValue::ConvoyPreviewed { preview }),
        "refused placement: No machine here has a GPU\n    feta: no\n    b3: no\nrefused title: it is empty\nnot ready\n"
    );
}

#[test]
fn an_unknown_environment_status_is_not_called_failed() {
    use flotilla_protocol::EnvironmentStatus;
    assert_eq!(super::environment_status_label(&EnvironmentStatus::unknown("no record")), "unknown: no record");
    assert_eq!(super::environment_status_label(&EnvironmentStatus::Failed("no disk".into())), "failed: no disk");
}
