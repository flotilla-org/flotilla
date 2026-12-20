# Convoy store schema view

Kind tables only; the shared tables are in `convoy.sql`.

| Table | Role | Columns | From enum expansion | Child tables | Indexes |
|---|---|--:|---|---|---|
| `awaiting_reply` | root | 15 | – | – | `open_by_sender` (sender), `open_by_subject` (subject), `by_message` (message), `deadline` (deadline) |
| `convoy` | root | 20 | – | `convoy_subjects` (records), `convoy_branches` (records), `convoy_duties` (child), `convoy_seats` (records), `convoy_promises` (records), `convoy_features` (child), `convoy_retired_duties` (state data) | `unretired` (state_since), `open_by_project` (project), `open_by_role` (project, role), `by_launch` (project, launch_of, launch) |
| `convoy_subjects` | records | 6 | – | – | `by_subject` (subject) |
| `convoy_branches` | records | 5 | – | – | `by_branch` (repository, branch) |
| `convoy_duties` | child | 6 | 1: `scope` 1 | `convoy_duties_scope_promises` (child) | – |
| `convoy_duties_scope_promises` | child | 3 | – | – | – |
| `convoy_seats` | records | 11 | – | – | – |
| `convoy_promises` | records | 12 | – | `convoy_promises_submissions` (records) | `by_label` (unique convoy, label) |
| `convoy_promises_submissions` | records | 8 | – | – | `by_address` (address) |
| `convoy_features` | child | 3 | – | – | – |
| `convoy_configurations` | records | 7 | – | – | – |
| `convoy_retired_duties` | state data | 2 | – | – | – |

Tables wider than 30 columns:
- none

States with data (one label column, then data shared by name across the labels):
- `awaiting_reply`.`state`: label `state` and `state_since`; data columns `reason`; data tables –
- `convoy`.`state`: label `state` and `state_since`; data columns `disposition`, `cause`, `reason`; data tables `convoy_retired_duties`

Interned column domains:

| Table | Column | Domain |
|---|---|---|
| `awaiting_reply` | `sender` | `ad` |
| `awaiting_reply` | `recipient` | `ad` |
| `awaiting_reply` | `subject` | `ad` |
| `awaiting_reply` | `kind` | `ak` |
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
| `convoy_configurations` | `workflow_ref` | `wf` |
