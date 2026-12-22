//! Admission owns scenario registration; core supplies private daemon setup.

use flotilla_orchestration_testkit as ensure_scenarios;

#[tokio::test]
async fn abandoned_ensure_generation_survives_a_stale_reconcile_write_and_is_superseded() {
    ensure_scenarios::abandoned_ensure_generation_survives_a_stale_reconcile_write_and_is_superseded().await;
}

#[tokio::test]
async fn admission_refuses_same_role_briefs_before_writing_any_artifact() {
    ensure_scenarios::admission_refuses_same_role_briefs_before_writing_any_artifact().await;
}

#[tokio::test]
async fn admission_rejects_agent_roles_reused_across_vessels_before_writing_briefs() {
    ensure_scenarios::admission_rejects_agent_roles_reused_across_vessels_before_writing_briefs().await;
}

#[tokio::test]
async fn changing_ensure_config_starts_a_fresh_retry_episode() {
    ensure_scenarios::changing_ensure_config_starts_a_fresh_retry_episode().await;
}

#[tokio::test]
async fn concurrent_convoy_phase_change_prevents_operator_abandonment() {
    ensure_scenarios::concurrent_convoy_phase_change_prevents_operator_abandonment().await;
}

#[tokio::test]
async fn concurrent_periodic_and_explicit_ensure_admission_creates_only_one_live_generation() {
    ensure_scenarios::concurrent_periodic_and_explicit_ensure_admission_creates_only_one_live_generation().await;
}

#[tokio::test]
async fn convoy_explain_addresses_an_exact_terminal_pre_identity_record() {
    ensure_scenarios::convoy_explain_addresses_an_exact_terminal_pre_identity_record().await;
}

#[tokio::test]
async fn convoy_explain_refuses_multiple_terminal_generations() {
    ensure_scenarios::convoy_explain_refuses_multiple_terminal_generations().await;
}

#[tokio::test]
async fn convoy_explain_names_retired_generations_by_record_only() {
    ensure_scenarios::convoy_explain_names_retired_generations_by_record_only().await;
}

#[tokio::test]
async fn convoy_explain_places_a_bare_role_in_its_one_project() {
    ensure_scenarios::convoy_explain_places_a_bare_role_in_its_one_project().await;
}

#[tokio::test]
async fn convoy_explain_surfaces_queued_turn_age_and_blocker() {
    ensure_scenarios::convoy_explain_surfaces_queued_turn_age_and_blocker().await;
}

#[tokio::test]
async fn convoy_routing_does_not_treat_a_legacy_display_name_as_role_identity() {
    ensure_scenarios::convoy_routing_does_not_treat_a_legacy_display_name_as_role_identity().await;
}

#[tokio::test]
async fn convoy_routing_falls_back_to_a_unique_terminal_generation_and_refuses_multiple() {
    ensure_scenarios::convoy_routing_falls_back_to_a_unique_terminal_generation_and_refuses_multiple().await;
}

#[tokio::test]
async fn convoy_routing_places_a_plain_role_name_in_its_project() {
    ensure_scenarios::convoy_routing_places_a_plain_role_name_in_its_project().await;
}

#[tokio::test]
async fn convoy_routing_refuses_a_plain_role_name_held_in_several_projects() {
    ensure_scenarios::convoy_routing_refuses_a_plain_role_name_held_in_several_projects().await;
}

#[tokio::test]
async fn convoy_routing_prefers_an_exact_terminal_pre_identity_record() {
    ensure_scenarios::convoy_routing_prefers_an_exact_terminal_pre_identity_record().await;
}

#[tokio::test]
async fn convoy_teardown_removes_its_managed_children() {
    ensure_scenarios::convoy_teardown_removes_its_managed_children().await;
}

#[tokio::test]
async fn declaration_refusal_staleness_uses_the_daemon_clock_at_the_24_hour_boundary() {
    ensure_scenarios::declaration_refusal_staleness_uses_the_daemon_clock_at_the_24_hour_boundary().await;
}

#[tokio::test]
async fn admission_refusals_retry_indefinitely_without_strikes_or_human_gate() {
    ensure_scenarios::admission_refusals_retry_indefinitely_without_strikes_or_human_gate().await;
}

#[tokio::test]
async fn ensure_dependency_fingerprint_tracks_replicated_placement_changes() {
    ensure_scenarios::ensure_dependency_fingerprint_tracks_replicated_placement_changes().await;
}

#[tokio::test]
async fn ensure_drift_names_config_changes_and_invalid_roll_keeps_the_current_generation() {
    ensure_scenarios::ensure_drift_names_config_changes_and_invalid_roll_keeps_the_current_generation().await;
}

#[tokio::test]
async fn ensure_reconciliation_recovers_a_roll_interrupted_after_retirement() {
    ensure_scenarios::ensure_reconciliation_recovers_a_roll_interrupted_after_retirement().await;
}

#[tokio::test]
async fn ensure_roll_targets_the_running_convoy_home_over_an_explicit_other_host() {
    ensure_scenarios::ensure_roll_targets_the_running_convoy_home_over_an_explicit_other_host().await;
}

#[tokio::test]
async fn explicit_ensure_roll_applies_current_config_in_place() {
    ensure_scenarios::explicit_ensure_roll_applies_current_config_in_place().await;
}

#[tokio::test]
async fn a_reap_ends_a_convoy_whose_checkout_is_live() {
    ensure_scenarios::a_reap_ends_a_convoy_whose_checkout_is_live().await;
}

#[tokio::test]
async fn foreign_generation_at_ensure_address_is_adopted() {
    ensure_scenarios::foreign_generation_at_ensure_address_is_adopted().await;
}

#[tokio::test]
async fn operator_reap_restarts_immediately_without_burning_budget_and_past_due_retry_survives_restart() {
    ensure_scenarios::operator_reap_restarts_immediately_without_burning_budget_and_past_due_retry_survives_restart().await;
}

#[tokio::test]
async fn orphaned_ensure_reports_its_absent_parent_project() {
    ensure_scenarios::orphaned_ensure_reports_its_absent_parent_project().await;
}

#[tokio::test]
async fn rebooted_standing_governor_admits_one_replacement_vessel_without_a_second_convoy() {
    ensure_scenarios::rebooted_standing_governor_admits_one_replacement_vessel_without_a_second_convoy().await;
}

#[tokio::test]
async fn reconcile_now_acknowledges_recordless_teardown_and_readmits_the_ensure() {
    ensure_scenarios::reconcile_now_acknowledges_recordless_teardown_and_readmits_the_ensure().await;
}

#[tokio::test]
async fn reconcile_now_clears_an_active_restart_limit_and_admits_in_one_pass() {
    ensure_scenarios::reconcile_now_clears_an_active_restart_limit_and_admits_in_one_pass().await;
}

#[tokio::test]
async fn reconcile_now_resets_backoff_and_admits_the_next_ensure_generation_immediately() {
    ensure_scenarios::reconcile_now_resets_backoff_and_admits_the_next_ensure_generation_immediately().await;
}

#[tokio::test]
async fn reconcile_now_waits_for_periodic_backing_inspection_and_keeps_one_generation() {
    ensure_scenarios::reconcile_now_waits_for_periodic_backing_inspection_and_keeps_one_generation().await;
}

#[tokio::test]
async fn replicated_ensure_is_not_reconciled_away_from_its_project_home() {
    ensure_scenarios::replicated_ensure_is_not_reconciled_away_from_its_project_home().await;
}

#[tokio::test]
async fn resolved_default_branch_dependency_change_retries_admission_before_deadline() {
    ensure_scenarios::resolved_default_branch_dependency_change_retries_admission_before_deadline().await;
}

#[tokio::test]
async fn standing_backing_inspection_holds_empty_evidence_after_provisioning_started() {
    ensure_scenarios::standing_backing_inspection_holds_empty_evidence_after_provisioning_started().await;
}

#[tokio::test]
async fn project_snapshot_refuses_conflicting_observed_default_branches() {
    ensure_scenarios::project_snapshot_refuses_conflicting_observed_default_branches().await;
}

#[tokio::test]
async fn standing_ensure_applies_agent_overrides_to_the_admitted_workflow_snapshot() {
    ensure_scenarios::standing_ensure_applies_agent_overrides_to_the_admitted_workflow_snapshot().await;
}

#[tokio::test]
async fn standing_ensure_does_not_capture_another_projects_bare_workflow_but_accepts_a_global_builtin() {
    ensure_scenarios::standing_ensure_does_not_capture_another_projects_bare_workflow_but_accepts_a_global_builtin().await;
}

#[tokio::test]
async fn standing_ensure_holds_after_three_failed_generations_and_resumes_when_attention_is_cleared() {
    ensure_scenarios::standing_ensure_holds_after_three_failed_generations_and_resumes_when_attention_is_cleared().await;
}

#[tokio::test]
async fn standing_ensure_holds_failed_convoy_while_backing_is_live_then_restarts_after_verified_death() {
    ensure_scenarios::standing_ensure_holds_failed_convoy_while_backing_is_live_then_restarts_after_verified_death().await;
}

#[tokio::test]
async fn standing_ensure_records_admitted_config_and_surfaces_drift_without_replacing_work() {
    ensure_scenarios::standing_ensure_records_admitted_config_and_surfaces_drift_without_replacing_work().await;
}

#[tokio::test]
async fn standing_ensure_retries_convoy_that_failed_before_provisioning() {
    ensure_scenarios::standing_ensure_retries_convoy_that_failed_before_provisioning().await;
}

#[tokio::test]
async fn standing_ensure_without_agent_overrides_preserves_the_workflow_selector() {
    ensure_scenarios::standing_ensure_without_agent_overrides_preserves_the_workflow_selector().await;
}

#[tokio::test]
async fn standing_presence_inherits_role_shape_and_delivers_charter_artifact() {
    ensure_scenarios::standing_presence_inherits_role_shape_and_delivers_charter_artifact().await;
}

#[tokio::test]
async fn standing_readmission_writes_a_new_brief_artifact() {
    ensure_scenarios::standing_readmission_writes_a_new_brief_artifact().await;
}

#[tokio::test]
async fn statusless_ensured_generation_is_live_even_when_address_labels_are_missing() {
    ensure_scenarios::statusless_ensured_generation_is_live_even_when_address_labels_are_missing().await;
}

#[tokio::test]
async fn two_origins_admit_identical_placements_without_authorship_collision() {
    ensure_scenarios::two_origins_admit_identical_placements_without_authorship_collision().await;
}

#[tokio::test(start_paused = true)]
async fn ensure_has_one_acting_home() {
    for refused in [false, true] {
        ensure_scenarios::ensure_has_one_acting_home(refused, &[2, 1, 0, 1, 2, 0]).await;
    }
}

// Arbitrary repeated host passes leave one acting home, for successful and refused admissions.
// Hegel charges each case's store scenario to generation time, and CPU scheduling is not a
// generation-cost oracle; keep the other health checks.
#[hegel::test(suppress_health_check = [hegel::HealthCheck::TooSlow])]
fn generated_ensure_has_one_acting_home(tc: hegel::TestCase) {
    use hegel::generators as gs;
    let refused = tc.draw(gs::booleans());
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(8));
    let passes: Vec<usize> = (0..count).map(|_| tc.draw(gs::integers::<usize>().min_value(0).max_value(2))).collect();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(ensure_scenarios::ensure_has_one_acting_home(refused, &passes));
}
