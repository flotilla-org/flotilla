# Crew store schema view

Kind tables only; the shared tables are in `crew.sql`.

| Table | Role | Columns | From enum expansion | Child tables | Indexes |
|---|---|--:|---|---|---|
| `hibernation` | root | 7 | – | – | `by_work` (convoy, launch_of) |
| `process` | root | 26 | 2: `ending` 2 | – | `live` (state_since), `by_environment` (environment), `by_holder` (holder), `by_launch` (launch_of, launch), `by_agent_session` (agent_session) |
| `process_launch_facts` | root | 7 | – | – | – |
| `terminal_launch_facts` | root | 10 | – | – | – |
| `terminal_session` | root | 28 | 8: `source` 6, `ending` 2 | `terminal_session_env` (child) | `live` (state_since), `by_environment` (environment), `by_holder` (holder), `by_launch` (launch_of, launch), `by_agent_session` (agent_session) |
| `terminal_session_env` | child | 3 | – | – | – |
| `vessel` | root | 21 | 2: `ending` 2 | `vessel_units` (child) | `live_by_host_realisation` (host, realisation), `live` (state_since), `by_launch` (convoy, launch_of, launch) |
| `vessel_units` | child | 3 | – | – | – |

Tables wider than 30 columns:
- none

States with data (one label column, then data shared by name across the labels):
- `process`.`state`: label `state` and `state_since`; data columns `failures`, `last_failure_at`, `last_failure_cause_category`, `last_failure_cause_detail`, `last_failure_retryable`, `identity`, `ending`, `ending_reason`, `cause_category`, `cause_detail`; data tables –
- `terminal_session`.`state`: label `state` and `state_since`; data columns `failures`, `last_failure_at`, `last_failure_cause_category`, `last_failure_cause_detail`, `last_failure_retryable`, `identity`, `ending`, `ending_reason`, `cause_category`, `cause_detail`; data tables –
- `vessel`.`state`: label `state` and `state_since`; data columns `failures`, `last_failure_at`, `last_failure_cause_category`, `last_failure_cause_detail`, `last_failure_retryable`, `identity`, `ending`, `ending_reason`, `cause_category`, `cause_detail`; data tables –

Interned column domains:

| Table | Column | Domain |
|---|---|---|
| `hibernation` | `launch_of` | `ln` |
| `process` | `launch_of` | `ln` |
| `process` | `holder` | `hl` |
| `process` | `harness` | `ad` |
| `process_launch_facts` | `agent_adapter` | `ad` |
| `terminal_launch_facts` | `agent_adapter` | `ad` |
| `terminal_session` | `launch_of` | `ln` |
| `terminal_session` | `holder` | `hl` |
| `terminal_session` | `role` | `rl` |
| `terminal_session` | `pool` | `tp` |
| `terminal_session` | `source_capability` | `cp` |
| `vessel` | `launch_of` | `ln` |
| `vessel` | `class` | `vc` |
| `vessel` | `host` | `hs` |
