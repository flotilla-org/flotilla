# Promise schema view

Kind tables only; the shared tables are in `promise.sql`.

| Table | Role | Columns | From enum expansion | Child tables | Indexes |
|---|---|--:|---|---|---|
| `promise` | root | 8 | – | `promise_conditions` (child), `promise_tries` (records) | `by_label` (convoy, label), `by_owner` (owner) |
| `promise_conditions` | child | 7 | – | – | – |
| `promise_tries` | records | 6 | – | `promise_tries_answers` (records) | `by_address` (address) |
| `promise_tries_answers` | records | 7 | 2: `answer` 2 | – | – |

Tables wider than 30 columns:
- none

Interned column domains:

| Table | Column | Domain |
|---|---|---|
| `promise` | `label` | `pl` |
| `promise` | `owner` | `ad` |
| `promise` | `asked_by` | `ad` |
| `promise_conditions` | `name` | `cn` |
| `promise_conditions` | `waits_on` | `ad` |
| `promise_conditions` | `table` | `tb` |
| `promise_tries` | `address` | `ad` |
| `promise_tries` | `by` | `ad` |
| `promise_tries_answers` | `by` | `ad` |
