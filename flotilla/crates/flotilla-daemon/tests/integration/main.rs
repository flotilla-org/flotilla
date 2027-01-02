// Keep integration coverage in one executable to avoid linking the crate graph per module.
// Tests share a process: isolate state and keep process-wide mutations in separate targets.
mod aggregator;
mod branch_freshness;
mod branch_lookup;
mod charter_git_credential;
mod charter_order;
mod clone_refusals;
mod closed_hosts;
mod codex_accounts;
mod codex_conversations;
mod composed_vessels;
mod conversation_prompts;
mod conversations;
mod convoy_create_cli;
mod convoy_titles;
mod crew_away_from_home;
mod crew_conversations;
mod crew_either_way;
mod crew_skills;
mod daemon_crashes;
mod decision_documents;
mod default_branches;
mod drydock_docker_vessels;
mod drydockd;
mod dummy_accounts;
mod dummy_fleet;
mod dummy_fleet_writes;
mod engine_only;
mod engine_state;
mod environment_shell;
mod fearnought;
mod fed_conversations;
mod fleet_people;
mod fleet_publications;
mod fleet_roster;
mod fleets;
mod github_readers;
mod given_once;
mod gone_homes;
mod handoffs_between_homes;
mod host_cap;
mod host_faults;
mod host_room;
mod host_units;
mod inbox_view;
mod later_build;
mod message_delivery;
mod message_framing;
mod moved_crews;
mod moved_store;
mod needs_a_person;
mod older_hosts;
mod operator_commands;
mod outside_sessions;
mod overlay_replication;
mod own_runs;
mod owner_routing;
mod person_push;
mod project_cli;
mod project_clones;
mod project_directories;
mod project_home;
mod project_rekey;
mod quiet_forge;
mod random_faults;
mod reconciled_remote_turn;
mod refused_writes;
mod removed_hosts;
mod restored_homes;
mod retired_adapters;
mod session_logs;
mod session_wait;
mod stalls_over_restarts;
mod stalls_to_people;
mod stalls_to_starting_supervisors;
mod standing_ended_runs;
mod standing_roles;
mod standing_rolls;
mod standing_two_homes;
mod start_preview;
mod started_convoys;
mod store_inspection;
mod stored_corpus;
mod submitted_pull_requests;
mod supervisor_addresses;
mod test_daemon;
#[path = "../../../../tests/support/integration_modules.rs"]
mod test_module_registration;
mod unread_conversations;
mod unreadable_checkouts;
mod unreadable_records;
mod unsaved_conversations;
mod unstarted_convoys;
mod vessel_clones;
mod vessel_providers;
mod vessel_retries;
mod work_given_at_landing;

use flotilla_daemon_testkit::engine::{admit_convoy, engine, engine_environments};

/// Waits, in virtual time, until `logs` holds a line containing each of `parts`.
async fn logged(logs: &flotilla_log_testkit::Logs, parts: &[&str]) {
    for _ in 0..600 {
        if lines(logs, parts) > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    panic!("no line with {parts:?}: {}", logs.text());
}

/// How many of `logs`' lines contain each of `parts`.
fn lines(logs: &flotilla_log_testkit::Logs, parts: &[&str]) -> usize {
    logs.lines().iter().filter(|line| parts.iter().all(|part| line.contains(part))).count()
}

/// The host's own host-direct kind.
async fn host_direct_kind(daemon: &flotilla_daemon_testkit::daemon::TestDaemon) -> String {
    let kinds = daemon.list::<flotilla_resources::FulfilmentKind>().await;
    let kind = kinds.iter().find(|kind| kind.spec.realisation == flotilla_resources::FulfilmentRealisation::HostDirect);
    kind.unwrap_or_else(|| panic!("the host's host-direct kind: {kinds:?}")).metadata.name.clone()
}
use flotilla_daemon_testkit::daemon::TestDaemon;
use flotilla_protocol::table::Row;

/// Column `column` of `row` as text; empty where it has none.
fn text<'a>(row: &'a Row, column: &str) -> &'a str {
    row.get(column).and_then(serde_json::Value::as_str).unwrap_or_default()
}

/// The terminal session of `role` in convoy `convoy`, once `daemon`'s `terminal_session` table lists
/// its launch.
async fn crew_terminal(daemon: &TestDaemon, convoy: &str, role: &str) -> Row {
    daemon.wait_row("the crew's session", "terminal_session", "", |row| text(row, "convoy") == convoy && text(row, "role") == role).await
}

/// Whether `vessel`, a row of the `vessels` table, is convoy `convoy`'s and ready.
fn ready_vessel_of(convoy: &str) -> impl Fn(&Row) -> bool + '_ {
    move |vessel| text(vessel, "spec.convoy_ref") == convoy && text(vessel, "status.phase") == "Ready"
}
