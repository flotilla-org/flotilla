//! Admission owns scenario registration; core supplies private daemon setup.

use flotilla_orchestration_testkit as scenarios;

#[tokio::test]
async fn convoy_routing_falls_back_to_a_unique_terminal_generation_and_refuses_multiple() {
    scenarios::convoy_routing_falls_back_to_a_unique_terminal_generation_and_refuses_multiple().await;
}

#[tokio::test]
async fn convoy_routing_places_a_plain_role_name_in_its_project() {
    scenarios::convoy_routing_places_a_plain_role_name_in_its_project().await;
}

#[tokio::test]
async fn convoy_routing_refuses_a_plain_role_name_held_in_several_projects() {
    scenarios::convoy_routing_refuses_a_plain_role_name_held_in_several_projects().await;
}

#[tokio::test]
async fn convoy_routing_prefers_an_exact_terminal_pre_identity_record() {
    scenarios::convoy_routing_prefers_an_exact_terminal_pre_identity_record().await;
}

#[tokio::test]
async fn convoy_routing_does_not_treat_a_legacy_display_name_as_role_identity() {
    scenarios::convoy_routing_does_not_treat_a_legacy_display_name_as_role_identity().await;
}

#[tokio::test]
async fn convoy_explain_addresses_an_exact_terminal_pre_identity_record() {
    scenarios::convoy_explain_addresses_an_exact_terminal_pre_identity_record().await;
}

#[tokio::test]
async fn convoy_explain_surfaces_queued_turn_age_and_blocker() {
    scenarios::convoy_explain_surfaces_queued_turn_age_and_blocker().await;
}

#[tokio::test]
async fn convoy_explain_refuses_multiple_terminal_generations() {
    scenarios::convoy_explain_refuses_multiple_terminal_generations().await;
}

#[tokio::test]
async fn convoy_explain_names_retired_generations_by_record_only() {
    scenarios::convoy_explain_names_retired_generations_by_record_only().await;
}

#[tokio::test]
async fn convoy_explain_places_a_bare_role_in_its_one_project() {
    scenarios::convoy_explain_places_a_bare_role_in_its_one_project().await;
}

#[tokio::test]
async fn two_origins_admit_identical_placements_without_authorship_collision() {
    scenarios::two_origins_admit_identical_placements_without_authorship_collision().await;
}

#[tokio::test]
async fn rebooted_standing_governor_admits_one_replacement_vessel_without_a_second_convoy() {
    scenarios::rebooted_standing_governor_admits_one_replacement_vessel_without_a_second_convoy().await;
}

#[tokio::test]
async fn declaration_refusal_staleness_uses_the_daemon_clock_at_the_24_hour_boundary() {
    scenarios::declaration_refusal_staleness_uses_the_daemon_clock_at_the_24_hour_boundary().await;
}

#[tokio::test]
async fn a_changed_declaration_is_shown_without_replacing_work() {
    scenarios::a_changed_declaration_is_shown_without_replacing_work().await;
}

#[tokio::test]
async fn a_roll_applies_the_declared_settings_in_place() {
    scenarios::a_roll_applies_the_declared_settings_in_place().await;
}

#[tokio::test]
async fn drift_names_each_change_and_an_invalid_roll_keeps_the_running_convoy() {
    scenarios::drift_names_each_change_and_an_invalid_roll_keeps_the_running_convoy().await;
}

#[tokio::test]
async fn standing_role_applies_agent_overrides_to_the_admitted_workflow_snapshot() {
    scenarios::standing_role_applies_agent_overrides_to_the_admitted_workflow_snapshot().await;
}

#[tokio::test]
async fn standing_role_without_agent_overrides_preserves_the_workflow_selector() {
    scenarios::standing_role_without_agent_overrides_preserves_the_workflow_selector().await;
}

#[tokio::test]
async fn a_role_opened_again_writes_a_new_brief_artifact() {
    scenarios::a_role_opened_again_writes_a_new_brief_artifact().await;
}

#[tokio::test]
async fn admission_rejects_agent_roles_reused_across_vessels_before_writing_briefs() {
    scenarios::admission_rejects_agent_roles_reused_across_vessels_before_writing_briefs().await;
}

#[tokio::test]
async fn a_replicated_placement_change_retries_a_refused_start() {
    scenarios::a_replicated_placement_change_retries_a_refused_start().await;
}

#[tokio::test]
async fn a_role_whose_project_is_gone_reports_it() {
    scenarios::a_role_whose_project_is_gone_reports_it().await;
}

#[tokio::test]
async fn a_running_role_opens_no_other_convoy() {
    scenarios::a_running_role_opens_no_other_convoy().await;
}

#[tokio::test]
async fn an_ordinary_convoy_at_the_address_is_adopted() {
    scenarios::an_ordinary_convoy_at_the_address_is_adopted().await;
}

#[tokio::test]
async fn project_snapshot_refuses_conflicting_observed_default_branches() {
    scenarios::project_snapshot_refuses_conflicting_observed_default_branches().await;
}

#[tokio::test]
async fn an_abandoned_role_stays_ended_until_its_entry_changes() {
    scenarios::an_abandoned_role_stays_ended_until_its_entry_changes().await;
}

#[tokio::test]
async fn standing_role_does_not_capture_another_projects_bare_workflow_but_accepts_a_global_builtin() {
    scenarios::standing_role_does_not_capture_another_projects_bare_workflow_but_accepts_a_global_builtin().await;
}

#[tokio::test]
async fn standing_presence_inherits_role_shape_and_delivers_charter_artifact() {
    scenarios::standing_presence_inherits_role_shape_and_delivers_charter_artifact().await;
}

#[tokio::test]
async fn admission_refuses_same_role_briefs_before_writing_any_artifact() {
    scenarios::admission_refuses_same_role_briefs_before_writing_any_artifact().await;
}

#[tokio::test]
async fn a_concurrent_pass_and_roll_start_one_convoy() {
    scenarios::a_concurrent_pass_and_roll_start_one_convoy().await;
}

#[tokio::test]
async fn refused_starts_retry_without_failures_or_a_hold() {
    scenarios::refused_starts_retry_without_failures_or_a_hold().await;
}

#[tokio::test]
async fn resolved_default_branch_dependency_change_retries_admission_before_deadline() {
    scenarios::resolved_default_branch_dependency_change_retries_admission_before_deadline().await;
}

#[tokio::test]
async fn concurrent_convoy_phase_change_prevents_operator_abandonment() {
    scenarios::concurrent_convoy_phase_change_prevents_operator_abandonment().await;
}

#[tokio::test]
async fn a_roll_starts_a_role_past_its_last_convoys_teardown() {
    scenarios::a_roll_starts_a_role_past_its_last_convoys_teardown().await;
}

#[tokio::test]
async fn a_roll_waits_for_a_pass_inspecting_backing_and_starts_one_convoy() {
    scenarios::a_roll_waits_for_a_pass_inspecting_backing_and_starts_one_convoy().await;
}

#[tokio::test]
async fn standing_backing_inspection_holds_empty_evidence_after_provisioning_started() {
    scenarios::standing_backing_inspection_holds_empty_evidence_after_provisioning_started().await;
}

#[tokio::test]
async fn a_role_waits_while_its_last_convoys_backing_is_live_then_starts() {
    scenarios::a_role_waits_while_its_last_convoys_backing_is_live_then_starts().await;
}

#[tokio::test]
async fn convoy_teardown_removes_its_managed_children() {
    scenarios::convoy_teardown_removes_its_managed_children().await;
}

#[tokio::test]
async fn a_withdrawn_convoy_ends_while_its_checkout_is_live() {
    scenarios::a_withdrawn_convoy_ends_while_its_checkout_is_live().await;
}

#[tokio::test(start_paused = true)]
async fn a_standing_role_has_one_acting_home() {
    for refused in [false, true] {
        scenarios::a_standing_role_has_one_acting_home(refused, &[2, 1, 0, 1, 2, 0]).await;
    }
}

// Arbitrary repeated host passes leave one acting home, for successful and refused admissions.
// Hegel charges each case's store scenario to generation time, and CPU scheduling is not a
// generation-cost oracle; keep the other health checks.
#[hegel::test(suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn generated_standing_role_has_one_acting_home(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let refused = tc.draw(gs::booleans());
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
    let passes: Vec<usize> = (0..count).map(|_| tc.draw(gs::integers::<usize>().min_value(0).max_value(2))).collect();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(scenarios::a_standing_role_has_one_acting_home(refused, &passes));
}
