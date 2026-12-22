use chrono::{TimeZone, Utc};
use flotilla_protocol::SleepInhibitionHealth;
use flotilla_resources::{
    ConditionValue, FreeSpace, HostCondition, HostStatus, HostStatusPatch, StatusPatch, TerminalSessionStatus, VesselStatus,
};

#[test]
fn host_status_patch_updates_heartbeat_snapshot() {
    // #2729: heartbeat cannot overwrite the image inventory's independent observation.
    let mut status = HostStatus::default();
    let inventory = serde_json::json!([format!("sha256:{}", "3".repeat(64))]);
    status.capabilities.insert(flotilla_resources::IMAGE_DIGESTS_CAPABILITY.into(), inventory.clone());
    let observed_at = Utc.with_ymd_and_hms(2026, 8, 3, 12, 40, 0).single().expect("valid timestamp");
    HostStatusPatch::Heartbeat {
        description: None,
        capabilities: [("docker".to_string(), serde_json::Value::Bool(true))].into_iter().collect(),
        heartbeat_at: flotilla_store_testkit::fixed_now(),
        ready: true,
        daemon_generation: None,
        interface_versions: Some("client=22-22, hosts=22-22".to_string()),
        free_space: FreeSpace::default(),
        agent_adapter_baseline: None,
        conditions: Vec::new(),
    }
    .apply(&mut status);

    assert_eq!(status.capabilities.get("docker"), Some(&serde_json::Value::Bool(true)));
    assert_eq!(status.capabilities.get(flotilla_resources::IMAGE_DIGESTS_CAPABILITY), Some(&inventory));
    assert!(status.heartbeat_at.is_some());
    assert!(status.ready);
    // Heartbeats persist wire identity separately from the daemon instance id.
    assert_eq!(status.interface_versions.as_deref(), Some("client=22-22, hosts=22-22"));

    HostStatusPatch::SleepInhibition {
        health: SleepInhibitionHealth::Failed { consecutive_failures: 3, message: "polkit denied".to_string() },
        observed_at,
    }
    .apply(&mut status);

    assert_eq!(status.sleep_inhibition, SleepInhibitionHealth::Failed { consecutive_failures: 3, message: "polkit denied".to_string() });
    assert_eq!(status.conditions.len(), 1);
    assert_eq!(status.conditions[0].condition_type, "SleepInhibition");
    assert_eq!(status.conditions[0].reason, "InhibitorNotHeld");
    assert_eq!(status.conditions[0].observed_at, observed_at);
    assert!(status.conditions[0].message.contains("polkit denied"));

    HostStatusPatch::SleepInhibition {
        health: SleepInhibitionHealth::Acquiring { consecutive_failures: 1, message: "polkit denied again".to_string() },
        observed_at: observed_at + chrono::Duration::minutes(1),
    }
    .apply(&mut status);
    assert_eq!(status.conditions.len(), 1, "a retry alone must not clear a persisted failure");

    HostStatusPatch::SleepInhibition { health: SleepInhibitionHealth::Held, observed_at: observed_at + chrono::Duration::minutes(2) }
        .apply(&mut status);
    assert!(status.conditions.is_empty(), "successful acquisition should clear the condition");
}

// A heartbeat applies to the status as another writer left it: that writer's sleep-inhibition
// failure keeps its condition and still blocks readiness.
#[test]
fn heartbeat_patch_preserves_independent_status_written_by_another_writer() {
    let observed_at = Utc.with_ymd_and_hms(2026, 9, 30, 12, 40, 0).single().expect("valid timestamp");
    let mut status = HostStatus::default();
    HostStatusPatch::SleepInhibition {
        health: SleepInhibitionHealth::Failed { consecutive_failures: 1, message: "inhibitor unavailable".to_string() },
        observed_at,
    }
    .apply(&mut status);
    let sleep_condition = status.conditions[0].clone();
    let heartbeat_condition = HostCondition::builder()
        .condition_type("ResourceStore/DecodeQuarantine")
        .value(ConditionValue::False)
        .reason("DecodeFailed")
        .message("one record failed to decode")
        .observed_at(observed_at)
        // This test admission condition does not disable forge reads.
        .blocks_forge_observation(false)
        .build();
    HostStatusPatch::Heartbeat {
        description: None,
        capabilities: Default::default(),
        heartbeat_at: observed_at,
        ready: true,
        daemon_generation: None,
        interface_versions: None,
        free_space: FreeSpace::default(),
        agent_adapter_baseline: Some(["codex".to_string()].into()),
        conditions: vec![heartbeat_condition.clone()],
    }
    .apply(&mut status);

    assert_eq!(status.conditions, vec![heartbeat_condition, sleep_condition]);
    assert!(!status.ready, "the other writer's sleep-inhibition failure still blocks readiness");
    assert_eq!(status.agent_adapter_baseline, Some(["codex".to_string()].into()));
    assert!(matches!(status.sleep_inhibition, SleepInhibitionHealth::Failed { .. }));
}

// The vessel status patches went with the vessel's move onto the engine (#3108): a launch's
// provisioning, readiness and failure are its lifecycle edges, tested in flotilla-provisioning.

// #1496: heartbeat descriptions persist with ADR 0047 defaults. Placement keys
// supply availability; the stored description must not double-bookkeep it.
#[hegel::test]
fn heartbeat_description_has_one_availability_authority(tc: hegel::TestCase) {
    use flotilla_protocol::{qualified_path::HostId, EnvironmentId, HostProviderStatus, HostSummary, NodeId, NodeInfo, SystemInfo};
    use hegel::generators as gs;
    // Include absent/empty capability sets and both availability categories.
    let adapter = tc.draw(gs::booleans());
    let pool = tc.draw(gs::booleans());
    let cpu = tc.draw(gs::integers::<u16>().min_value(0).max_value(u16::MAX));
    let summary = HostSummary::builder()
        .environment_id(EnvironmentId::host(HostId::new("host")))
        .node(NodeInfo::new(NodeId::new("node"), "host"))
        .system(SystemInfo { cpu_count: Some(cpu), ..Default::default() })
        .providers(vec![
            HostProviderStatus::available("agent_adapter", "stale-adapter"),
            HostProviderStatus::available("terminal_pool", "stale-pool"),
            HostProviderStatus::disabled("vcs", "git", "missing binary"),
        ])
        .build();
    let mut capabilities = std::collections::BTreeMap::new();
    if adapter {
        capabilities.insert("agent_adapters".into(), serde_json::json!(["codex"]));
    }
    if pool {
        capabilities.insert("terminal_pools".into(), serde_json::json!(["cleat"]));
    }
    let patch = HostStatusPatch::Heartbeat {
        description: Some(Box::new(summary.clone())),
        capabilities,
        heartbeat_at: flotilla_store_testkit::fixed_now(),
        ready: true,
        daemon_generation: None,
        interface_versions: None,
        free_space: FreeSpace { free_bytes: Some(1), floor_bytes: Some(0) },
        agent_adapter_baseline: None,
        conditions: vec![],
    };
    let mut status = HostStatus::default();
    patch.apply(&mut status);
    let stored = status.description.as_ref().expect("description");
    assert_eq!(stored.system, summary.system);
    assert_eq!(stored.providers, vec![summary.providers[2].clone()]);
    let mut expected = stored.clone();
    if adapter {
        expected.providers.push(HostProviderStatus::available("agent_adapter", "codex"));
    }
    if pool {
        expected.providers.push(HostProviderStatus::available("terminal_pool", "cleat"));
    }
    expected.providers.sort_by(|a, b| (&a.category, &a.name).cmp(&(&b.category, &b.name)));
    assert_eq!(status.host_summary(), Some(expected));
    assert_eq!(status.agent_adapters().expect("adapters"), if adapter { ["codex".into()].into() } else { Default::default() });
    let decoded: HostStatus = serde_json::from_value(serde_json::to_value(&status).expect("encode status")).expect("decode status");
    assert_eq!(decoded, status);
    // Previous-generation stored records have no descriptive field.
    let mut previous = serde_json::to_value(&status).expect("encode previous generation");
    previous.as_object_mut().expect("object").remove("description");
    let previous: HostStatus = serde_json::from_value(previous).expect("previous generation still decodes");
    assert!(previous.description.is_none());
    assert_eq!(previous.capabilities, status.capabilities);
    assert_eq!(previous.below_free_space_floor, status.below_free_space_floor);
}

// ADR 0047: previous-generation statuses lack configured limits and must decode
// as unknown. Exercise each stored owner without changing the golden corpus.
#[test]
fn previous_generation_statuses_decode_without_configured_limits() {
    let vessel: VesselStatus = serde_json::from_value(serde_json::json!({"phase": "Ready"})).expect("previous-generation status decodes");
    let terminal: TerminalSessionStatus =
        serde_json::from_value(serde_json::json!({"phase": "Running"})).expect("previous-generation status decodes");
    assert_eq!(vessel.configured_limits, None);
    assert_eq!(terminal.configured_limits, None);
}
