# Forge observation store schema view

Kind tables only; the shared tables are in `forge_observation.sql`.

| Table | Role | Columns | From enum expansion | Child tables | Indexes |
|---|---|--:|---|---|---|
| `change_request` | root | 17 | – | `change_request_failing_checks` (child) | `by_subject` (service, scope, number), `by_branch` (service, scope, head_branch) |
| `change_request_failing_checks` | child | 5 | – | – | – |
| `issue` | root | 11 | – | – | `by_subject` (service, scope, number) |

Tables wider than 30 columns:
- none
