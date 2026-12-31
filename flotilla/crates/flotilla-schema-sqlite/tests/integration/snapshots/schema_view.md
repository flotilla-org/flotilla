# Fixture schema view

Kind tables only; the shared tables are in `fixtures.sql`.

| Table | Role | Columns | From enum expansion | Child tables | Indexes |
|---|---|--:|---|---|---|
| `awaiting_reply` | root | 15 | – | – | `open_by_sender` (sender), `open_by_subject` (subject), `by_message` (message), `deadline` (deadline) |
| `agent_session` | root | 21 | – | – | `by_convoy` (convoy), `by_vessel` (vessel) |
| `convoy` | root | 23 | – | `convoy_subjects` (records), `convoy_branches` (records), `convoy_duties` (child), `convoy_seats` (records), `convoy_promises` (records), `convoy_features` (child), `convoy_retired_duties` (state data) | `unretired` (state_since), `open_by_project` (project), `open_by_role` (project, role), `by_launch` (project, launch_of, launch) |
| `convoy_subjects` | records | 6 | – | – | `by_subject` (subject) |
| `convoy_branches` | records | 5 | – | – | `by_branch` (repository, branch) |
| `convoy_duties` | child | 6 | 1: `scope` 1 | `convoy_duties_scope_promises` (child) | – |
| `convoy_duties_scope_promises` | child | 3 | – | – | – |
| `convoy_seats` | records | 11 | – | – | – |
| `convoy_promises` | records | 12 | – | `convoy_promises_submissions` (records) | `by_label` (unique convoy, label) |
| `convoy_promises_submissions` | records | 8 | – | – | `by_address` (address) |
| `convoy_features` | child | 3 | – | – | – |
| `convoy_retired_duties` | state data | 2 | – | – | – |
| `dossier` | root | 7 | – | `dossier_inputs` (child), `dossier_deliverables` (records) | – |
| `dossier_inputs` | child | 5 | 3: `tag` 3 | `dossier_inputs_items` (child) | – |
| `dossier_inputs_items` | child | 4 | – | – | – |
| `dossier_deliverables` | records | 9 | 2: `source` 2 | `dossier_deliverables_evidence` (records) | – |
| `dossier_deliverables_evidence` | records | 9 | – | `dossier_deliverables_evidence_metadata` (child) | – |
| `dossier_deliverables_evidence_metadata` | child | 5 | – | – | – |
| `message` | root | 25 | 6: `expectation` 2, `reason` 4 | `message_references` (child) | `by_inbox` (inbox, state, admitted_seq), `delivered_by_inbox` (inbox, delivered_at), `settled_by_inbox` (inbox, state_since), `deadline` (deadline), `by_reply` (in_reply_to), `by_supersedes` (supersedes) |
| `message_references` | child | 5 | – | – | – |
| `promise` | root | 8 | – | `promise_conditions` (child), `promise_tries` (records) | `by_label` (convoy, label), `by_owner` (owner) |
| `promise_conditions` | child | 7 | – | – | – |
| `promise_tries` | records | 6 | – | `promise_tries_answers` (records) | `by_address` (address) |
| `promise_tries_answers` | records | 7 | 2: `answer` 2 | – | – |
| `person` | root | 4 | – | – | – |
| `referral` | root | 24 | 12: `subject` 6, `condition_address` 6 | `referral_references` (child) | `by_session` (session, seq), `by_reply` (in_reply_to) |
| `referral_references` | child | 11 | 9: `tag` 9 | – | `repository_ref` (repository), `resource_ref` (resource) |
| `service` | root | 4 | – | – | – |
| `ticket` | root | 14 | – | `ticket_assignees` (state data), `ticket_notes` (state data) | `open_by_queue` (queue) |
| `ticket_assignees` | state data | 2 | – | – | – |
| `ticket_notes` | state data | 3 | – | – | – |
| `terminal_session` | root | 23 | 6: `source` 4, `ending` 2 | `terminal_session_env` (child), `terminal_session_labels` (child) | `by_vessel` (vessel, ordinal), `live_by_pool` (pool) |
| `terminal_session_env` | child | 3 | – | – | – |
| `terminal_session_labels` | child | 2 | – | – | – |
| `vessel` | root | 21 | 2: `ending` 2 | `vessel_units` (child) | `live_by_host_realisation` (host, realisation), `live` (state_since), `by_launch` (convoy, launch_of, launch) |
| `vessel_units` | child | 3 | – | – | – |

Tables wider than 30 columns:
- none

States with data (one label column, then data shared by name across the labels):
- `awaiting_reply`.`state`: label `state` and `state_since`; data columns `reason`; data tables –
- `agent_session`.`state`: label `state` and `state_since`; data columns `channel`, `activity`, `activity_since`, `activity_cause`, `stop_notice`, `stop_resets_at`, `harness`, `thread_id`, `reason`; data tables –
- `convoy`.`state`: label `state` and `state_since`; data columns `disposition`, `cause`, `reason`; data tables `convoy_retired_duties`
- `message`.`state`: label `state` and `state_since`; data columns `receiver_kind`, `receiver_id`, `receiver_host`, `delivered_at`, `reason`, `reason_by`, `reason_authority`, `reason_detail`, `watermark`; data tables –
- `ticket`.`state`: label `state` and `state_since`; data columns `priority`, `owner`, `hold_by`, `hold_until`, `reason`, `closed_by`, `signature_who`, `signature_at`; data tables `ticket_assignees`, `ticket_notes`
- `terminal_session`.`state`: label `state` and `state_since`; data columns `failures`, `last_failure_at`, `last_failure_cause_category`, `last_failure_cause_detail`, `last_failure_retryable`, `identity`, `ending`, `ending_reason`, `cause_category`, `cause_detail`; data tables –
- `vessel`.`state`: label `state` and `state_since`; data columns `failures`, `last_failure_at`, `last_failure_cause_category`, `last_failure_cause_detail`, `last_failure_retryable`, `identity`, `ending`, `ending_reason`, `cause_category`, `cause_detail`; data tables –

Interned column domains:

| Table | Column | Domain |
|---|---|---|
| `awaiting_reply` | `sender` | `ad` |
| `awaiting_reply` | `recipient` | `ad` |
| `awaiting_reply` | `subject` | `ad` |
| `awaiting_reply` | `kind` | `ak` |
| `agent_session` | `role` | `rl` |
| `agent_session` | `started_by_harness` | `hn` |
| `agent_session` | `started_by_session` | `ad` |
| `agent_session` | `on_behalf_of` | `ad` |
| `convoy` | `launch_of` | `ln` |
| `convoy` | `role` | `rl` |
| `convoy` | `workflow_ref` | `wf` |
| `convoy` | `project` | `ad` |
| `convoy` | `started_by_harness` | `hn` |
| `convoy` | `started_by_session` | `ad` |
| `convoy_subjects` | `subject` | `ad` |
| `convoy_branches` | `repository` | `rp` |
| `convoy_branches` | `branch` | `br` |
| `convoy_duties` | `owner_role` | `rl` |
| `convoy_duties` | `owner_seat` | `st` |
| `convoy_seats` | `role` | `rl` |
| `convoy_seats` | `seat` | `st` |
| `convoy_seats` | `parent_role` | `rl` |
| `convoy_seats` | `parent_seat` | `st` |
| `convoy_seats` | `supervised_by` | `ad` |
| `convoy_promises` | `label` | `pl` |
| `convoy_promises` | `kind` | `pk` |
| `convoy_promises` | `target` | `ad` |
| `convoy_promises` | `owner_role` | `rl` |
| `convoy_promises` | `owner_seat` | `st` |
| `convoy_promises_submissions` | `address` | `ad` |
| `convoy_promises_submissions` | `by_role` | `rl` |
| `convoy_promises_submissions` | `by_seat` | `st` |
| `dossier_deliverables` | `label` | `lb` |
| `dossier_deliverables` | `source_step` | `st` |
| `dossier_deliverables_evidence` | `verdict_by` | `wr` |
| `message` | `sender` | `ad` |
| `message` | `inbox` | `ad` |
| `message` | `expectation_condition` | `ad` |
| `message` | `delivery_condition` | `ad` |
| `message` | `receiver_id` | `rn` |
| `message` | `receiver_host` | `hm` |
| `message` | `reason_by` | `ad` |
| `message` | `reason_authority` | `ad` |
| `message_references` | `address` | `ad` |
| `promise` | `label` | `pl` |
| `promise` | `owner` | `ad` |
| `promise` | `asked_by` | `ad` |
| `promise_conditions` | `name` | `cn` |
| `promise_conditions` | `waits_on` | `ad` |
| `promise_conditions` | `table` | `tb` |
| `promise_tries` | `address` | `ad` |
| `promise_tries` | `by` | `ad` |
| `promise_tries_answers` | `by` | `ad` |
| `referral` | `sender` | `ag` |
| `referral` | `subject_service` | `sv` |
| `referral` | `condition_address_service` | `sv` |
| `referral_references` | `service` | `sv` |
| `ticket` | `queue` | `qu` |
| `ticket` | `owner` | `wr` |
| `ticket` | `closed_by` | `wr` |
| `ticket` | `signature_who` | `wr` |
| `terminal_session` | `role` | `rl` |
| `terminal_session` | `pool` | `pl` |
| `terminal_session` | `source_selector` | `sl` |
| `vessel` | `launch_of` | `ln` |
| `vessel` | `class` | `vc` |
| `vessel` | `host` | `hs` |
