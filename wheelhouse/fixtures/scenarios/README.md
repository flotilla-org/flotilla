# Frozen connector scenarios

The scenario JSON files are the query-row inputs used to generate
`fixtures/rail-scene.jsonl`, `fixtures/scripted-roll.jsonl`,
`fixtures/scripted-gap.jsonl` and `fixtures/scripted-restart.jsonl`.
The generator used Flotilla's catalog projection at revision `87f03e9`.
That projection API was removed upstream, so Wheelhouse keeps the outputs as
frozen captures for the core replay tests. The inputs are retained for a
future generator in the merged tree.

Each input entry has a monotonic `offset_ms`. Omitted query-row lists were
treated as empty. A `refresh: true` entry requested a full TTL reassertion.

- `rail-scene` captures projects, convoy and vessel workloads, unattached
  triage work and issues. The earlier `rail-scene-legacy.jsonl` and
  `flotilla-connector-patches.jsonl` captures also cover replay compatibility.
- `scripted-roll` shows a coder attempt failing at 1000 ms and generation two
  arriving at 2000 ms. The replay tests check stable role placement, the
  changed primary target and subsequent TTL expiry.
- `scripted-gap` retains the standing role declaration while convoy rows
  disappear. `scripted-restart` publishes empty query rows at 1000 ms and
  reasserts the same attempt at 2000 ms. Both reproduce the role placement
  regression. The corresponding `declared_role_stays` tests are ignored
  while that defect remains. The passing control removes the one project
  withdrawal patch and verifies that the role stays on its project.
