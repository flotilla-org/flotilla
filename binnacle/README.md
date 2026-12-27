# binnacle

A toolkit-agnostic table/grid core, extracted from [druid_table](https://github.com/rjwittams/druid_table), to be driven from a TUI (ratatui), the web (wasm) and native GUIs over a C ABI (first: [wheelhouse](https://github.com/flotilla-org/wheelhouse)).

Status: planning. The design is being worked out as a wayfinder map: the issue labelled `wayfinder:map`, with decision tickets as its sub-issues.

## Layout

- `crates/binnacle-core/`: the Grid and every type on its boundary. No toolkit dependencies.
- `crates/binnacle-chart/`: the Chart, a sans-IO chart view controller beside the Grid, fed by the same Table Sources.
- `crates/binnacle-format/`: Typed Values and the shared formatter every host draws them with. Pure and sans-IO, with no dependency on the Grid.
- `crates/binnacle-group/`: the Grouping Layer and the grouped In-Memory Table Source, and in `items` the shared Presentation model's data side: the Item Source (Relations, snapshot plus deltas), Structures and grouped queries, and the in-memory Grouping Engine that answers them.
- `crates/binnacle-memory/`: Table Sources for in-memory data (so far the identity source).
- `crates/binnacle-ratatui/`: the ratatui adapter and the demo (`buck2 run //binnacle:binnacle-ratatui-bin-binnacle-demo`, and the Typed Values with `--bin binnacle-values`), and a live chart, bar, stat or gauge (`buck2 run //binnacle:binnacle-ratatui-example-bar-chart`).
- `crates/binnacle-ffi/`: the internal C API for wheelhouse, declared by hand in `include/binnacle.h`.
- `crates/binnacle-layout/`: the portable Layout document (a table's View Spec, order, pins, sizes and band thicknesses) as JSON or CBOR, with its JSON Schema in `layout.schema.json`.
- `crates/binnacle-testkit/`: the scenario harness and Snapshot text renderer that tests share (not published).
- `docs/research/`: cited research notes that feed the map's decisions.

## License

Dual-licensed under the Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE)) or the MIT license ([LICENSE-MIT](LICENSE-MIT)), at your option.
