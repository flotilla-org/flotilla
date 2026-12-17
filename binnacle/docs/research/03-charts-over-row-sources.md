# Charts over row sources: what a shared chart core should look like

Research question: binnacle will want charts over its row sources, built the way the table is built (one Rust core, with ratatui, web and C adapters, the C one for Wheelhouse). What should a chart core over live, typed, keyed row sources look like? Grafana is the main guide to chart types. The survey covers Grafana, Vega-Lite (with Vega's dataflow), Observable Plot, Perspective, Superset, Kibana Lens, ratatui and plotext, ECharts' `dataset` plus `encode`, and egui_plot. It ends with recommendations and open questions for binnacle, not decisions.

The same questions were asked of every system:

- How typed columns map to visual channels, which column types and roles exist, and whether the mapping is inferred.
- Which chart types exist, and the data shape each needs.
- Where grouping, aggregation and binning happen.
- How live data flows: append or keyed upsert and delete, windows, re-render cadence, incremental or full recompute.
- Whether the spec is declarative and serializable.
- Whether the core produces geometry for a renderer or draws directly.

## Sources

Primary sources only: source code at a pinned tag, the docs that live in each repo at that tag, and official docs sites where the repo has no copy. Repos were shallow-cloned and read on 2026-12-10. Nothing was built or run, so where a behaviour is inferred from reading code rather than shown by a test, the note says so.

| System | Pin | Link prefix |
|---|---|---|
| Grafana | `v13.4.0` (`4382f47`) | https://github.com/grafana/grafana/blob/v13.4.0/ |
| Grafana data plane contract | grafana.com, fetched 2026-12-10, not versioned | https://grafana.com/developers/dataplane/timeseries |
| Vega-Lite | `v6.5.0` (`e415f44`) | https://github.com/vega/vega-lite/blob/v6.5.0/ |
| Vega | `v6.4.0` (`adf0ae7`) | https://github.com/vega/vega/blob/v6.4.0/ |
| Observable Plot | `v0.6.19` (`1cc0395`) | https://github.com/observablehq/plot/blob/v0.6.19/ |
| Perspective | `v5.12.0` (`d6fd124`) | https://github.com/finos/perspective/blob/v5.12.0/ |
| Superset | `6.1.0` (`c83fb2b`) | https://github.com/apache/superset/blob/6.1.0/ |
| Kibana (Lens) | `v9.6.0` (`7cd2c77`) | https://github.com/elastic/kibana/blob/v9.6.0/ |
| ratatui | `ratatui-v0.30.2` (`e665c36`), the version in binnacle's `Cargo.lock` | https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ |
| plotext | `6.1.0` (`e51c92a`) | https://github.com/piccolomo/plotext/blob/6.1.0/ |
| Apache ECharts | `6.1.0` (`c5a48f5`) | https://github.com/apache/echarts/blob/6.1.0/ |
| egui_plot | `0.39.0` (`ac7a50f`) | https://github.com/emilk/egui_plot/blob/0.39.0/ |
| binnacle | `6819ec0a` (this branch's base) | repository-relative paths |

Note on Perspective: `docs/research/11-described-tables.md` (on `research/described-tables`) read Perspective at `v3.8.0`, when its charts were the d3fc plugin. At `v5.12.0` the chart plugin is `@perspective-dev/viewer-charts`, a WebGL renderer in a worker, so this note reads that instead. Grafana's published docs site (grafana.com/docs) was not fetched; the same Markdown is in the repo under `docs/sources/`, which is cited. The data plane contract is not in the repo, and its page was the one non-repo source fetched.

## Summary of conclusions

1. **Every system that handles typed tables well classifies columns into a few roles before it picks a chart.** Grafana: `time`, `number`, `string`, `boolean`, `enum` plus per-frame counts of each [G1][G6]. Vega-Lite: quantitative, temporal, ordinal, nominal [V1]. Kibana Lens: `dataType` plus `isBucketed` (dimension or measure) plus `scale` (ordinal, interval, ratio) [K1]. Plot infers ordinal, utc or linear from the first non-null value [O2]. binnacle already has most of this in the schema (`type`, `roles`, `unit`, `categories`); what it lacks is the dimension/measure split and a default aggregate per field.
2. **Chart types reduce to a handful of data shapes.** One time field plus N numbers (Grafana time series, wide); long rows with a series field that a pivot turns wide; one category plus N numbers (bar, bar gauge, pie); a single reduced value (stat, gauge); time plus entity plus state (state timeline, status history); one number binned (histogram, heatmap). Grafana's panels each test these shapes from a `PanelDataSummary` [G6][G7].
3. **Aggregation lives upstream of the drawing in every system that scales.** Perspective's charts are fed by the same `View` (group_by, split_by, aggregates) as its grid, and each chart type only names the role `group_by` and `split_by` play [P1][P2]. Vega-Lite compiles `aggregate`, `bin` and `timeUnit` in an encoding into Vega dataflow transforms [V2][VG3]. Superset and Lens push aggregation into the query [S2][K2]. Grafana is the exception: transformations (groupBy, reduce, partitionByValues, prepare time series) run in the browser over frames [G9]. For binnacle this argues for lowering chart aggregation into the existing Grouping spec, answered by the Grouping Layer and the same backends.
4. **Binning is the one aggregation step binnacle's grouping lacks.** Every system has it: Vega-Lite `bin` and `timeUnit` [V2], Plot `binX` [O3], Perspective's `bucket()` expression [P5], Grafana's histogram and heatmap buckets [G8]. binnacle's `Level::Field` groups by exact values only.
5. **Almost every chart library is append-only; keyed upsert and delete is rare.** Grafana's `StreamingDataFrame` appends and trims by `maxLength` and `maxDelta` [G10]; plotext, ratatui and Plot re-render from scratch [O4]. Vega removes by tuple identity or predicate and modifies tuples in place, with incremental aggregates [VG1][VG2]. Perspective is the only one with upsert and remove by primary key (`index`) and incrementally maintained views [P3][P4], and it conflates updates and redraws at most once per animation frame [P6]. Binnacle's described tables are keyed, so Perspective is the model.
6. **The cleanest core/renderer splits hand over plain data.** Vega builds a scenegraph that canvas, SVG or a `none` renderer consume [VG4]; Perspective's chart runs in a worker behind a message protocol and reads columns as typed arrays [P6][P7]; egui_plot items emit shapes against a transform [EP1]. Grafana, Plot and ECharts draw directly. A binnacle chart core can do what the Grid does: a per-frame Chart Snapshot of scales, ticks, keyed marks and legend as plain arrays, with text measured by the host.
7. **The terminal can draw the v1 set.** ratatui has line, scatter, bar and area datasets over `(f64, f64)` points with braille and sub-cell markers, a `u64`-valued `BarChart`, `Sparkline`, `Gauge` and a `Canvas` [R1][R2][R3]. It has no tick generation and needs explicit bounds and labels, which a core should supply anyway.
8. **Chart config is most useful when it is the table's view config plus a little more.** Perspective saves one token holding `plugin`, `plugin_config` and the view (`group_by`, `split_by`, `columns`, `aggregates`, `filter`, `sort`) [P8]. Grafana saves per-panel `options`, `fieldConfig` (defaults plus overrides) and `transformations` [G4][G9]. binnacle's Layout document already holds the View Spec, so a chart spec belongs beside it, naming fields by name.

## Grafana

### Catalogue and the shape each panel needs

The panel plugins at the tag are under `public/app/plugins/panel/` and their docs under `docs/sources/visualizations/panels-visualizations/visualizations/`. Each doc has a "Supported data formats" section; the table below summarises those sections and the suggestion suppliers that decide whether a panel is offered for some data.

| Panel | Data shape (docs) | Offered when (suggestions code) |
|---|---|---|
| Time series | Rows of measurements ordered in time; at least one numeric field, each plotted as a line, points or bars; unique timestamps per series [G7a] | a time field and a number field and at least 2 rows; not an instant query [G6a] |
| Trend | Like time series but the x field is a sequential number that is not time [G7b] | (no supplier) |
| Bar chart | One string or time field labelling the bars, plus at least one numeric field [G7c] | exactly one frame, a number and a string field, at most 50 rows [G6b] |
| Stat | Single values (number, string, boolean), or time series reduced by a calculation; "All values" shows one stat per row [G7d] | string only, number plus time, or string plus number in one frame, under 50 stats [G6c] |
| Gauge, bar gauge | At least one numeric field, one gauge per field; text or time fields only label [G7e] | a number field; at most 10 gauges or 30 bars [G6d] |
| Histogram | Time series or any table with one or more numeric fields; accepts precomputed buckets [G7f] | (no supplier) |
| Heatmap | Time series, bucketed in the panel ("Calculate from data") or precomputed as `heatmap-rows` or `heatmap-cells` frames [G7g][G2] | `HeatmapRows` or `HeatmapCells` frame type scores Best [G6e] |
| State timeline, status history | Timestamps (optionally an end time), an entity name, and a state value (string, number or boolean); a state lasts until the next one or a null [G7h] | (no supplier) |
| Pie chart | Numeric values in rows, columns or both; one pie whatever the data [G7i] | a number field, 2 to 30 slices [G6f] |
| XY chart | Any table with at least two numeric fields; x may be time [G7j] | an automatic x/y mapping yields a valid series [G6g] |
| Candlestick | Time plus open, high, low, close [G7k] | a time field and 2 to 10 numbers [G6h] |
| Table, geomap, logs, traces, node graph, flame graph, canvas, text and others | not chart types for this note | |

The pattern is that a panel asks a few questions of a `PanelDataSummary` (row count, frame count, counts of fields by `FieldType`, frame types present, preferred visualisation) and returns zero or more scored suggestions (`Best = 100`, `Good = 70`, `OK = 50`) [G5][G6].

### Data frame model

A `DataFrame` is `{name?, fields: Field[], length}` with all fields of equal length [G1c]. A `Field` is `{name, type: FieldType, config: FieldConfig, values: T[], labels?}` plus computed `display` and `state` [G1b]. `FieldType` is `time`, `number`, `string`, `boolean`, `trace`, `geo`, `enum`, `other`, `frame` and `nestedFrames` [G1a]. `FieldConfig` carries display properties: `displayName`, `unit`, `decimals`, `min`, `max`, `interval` (the expected spacing of time values), `mappings` (value, range, regex and special-value mappings to text, color and icon), `thresholds` (absolute or percentage steps, each a value and a color), `color`, `nullValueMode`, `links`, `actions`, `noValue`, and a plugin-specific `custom` [G1d][G3]. A panel stores `fieldConfig: {defaults, overrides}`, where each override is a matcher (by name, type, regex, frame) plus properties [G4].

Frames also carry a declared type in `meta.type`: `timeseries-wide`, `timeseries-long`, `timeseries-multi`, `numeric-wide`, `numeric-long`, `numeric-multi`, `heatmap-rows`, `heatmap-cells`, `histogram`, `log-lines` and others [G2]. The data plane contract defines the time series ones [G11]:

- **Wide**: one frame, one time field as the index, sorted ascending, no duplicate timestamps; each numeric field is a series named by the field and identified by its `labels`.
- **Multi**: one series per frame (time plus numeric value, labels on the value field); the only form that can hold the others without data manipulation.
- **Long**: SQL-like, one sample per row; series identity comes from string fields, whose names are dimension keys and whose values are label values. "The labels property of fields is not used." Duplicate timestamps are allowed.

Long is what a SQL table, or a binnacle Described Table, naturally is: `(time, host, metric_value)` rows. Wide is what a line chart draws.

### How a panel decides which fields to plot

`prepareGraphableFields` (time series, trend, state timeline, candlestick) walks each frame's fields by type: `time` fields are kept as x; `number` fields are kept with any non-finite value replaced by null; `boolean` becomes 0/1 with a step interpolation and the `bool` unit; `enum` counts as a value; `string` is carried for labels. A frame is kept only if it has a time field (or a numeric x when asked) and a value field. Frames with null timestamps are refused with a warning [G12]. The bar chart takes `xField` (default: the first string or time field) and every numeric field as a bar [G13]. The XY chart has an `auto` mapping and a `manual` one of `{frame, x, y, color, size}` matchers per series [G14].

So Grafana infers the mapping from field types and field order, with options (`xField`, XY's manual matchers, overrides) to pin it.

### Transformations: where grouping and reshaping happen

Transformations run in the browser over the query's frames, in a list saved with the panel [G9]. The ones that matter for charts:

- `groupBy`: per field either `groupby` or `aggregate` with a list of reducers [G9a].
- `reduce`: series to rows, or each field reduced to one value, with any of the `ReducerID`s (`sum`, `max`, `min`, `mean`, `last`, `lastNotNull`, `first`, `count`, `distinctCount`, `range`, `delta`, `diff`, percentiles `p1` to `p99`, and more) [G9b][G9c].
- `joinByField`: outer or inner join of frames on a field, which is how multi becomes wide [G9d].
- `partitionByValues`: split one frame into one frame per distinct value of some fields, which is how long becomes multi [G9e].
- `prepareTimeSeries`: convert to wide, long or multi; "Stretch data frames from the wide format into the long format" in its own words, and in code it converts long to multi before joining into wide [G9f].
- `histogram` and `calculateHeatmap` for binning [G9g].

Each transformer is an rxjs operator over the stream of frame arrays, so it reruns on every emission (inferred from the `operator: ... source.pipe(map(...))` shape [G9f]). Stat panels reduce in the panel itself (the "Calculation" option) [G7d].

### Live data

`StreamingDataFrame` is a `DataFrame` that "will append and periodically slice the front" [G10]. Options are `maxLength` (default 1000), `maxDelta` (how much time to keep, default unbounded) and `action`, `append` (default) or `replace` [G10a][G10b]. Each push runs `circPush`, which appends the new columns and drops from the front whatever exceeds the length or the time span [G10c]. A `labels` push mode reshapes long packets into one field per label set [G10d]. `LiveDataStream` holds one such buffer per subscribed channel and forwards each packet's info (append or replace) to subscribers [G15]. A `CircularDataFrame` with a fixed `capacity` also exists [G10e]. There is no update or delete by key anywhere in the streaming path.

### Spec and rendering split

The panel JSON (`type`, `options`, `fieldConfig`, `transformations`, `targets`) is declarative and serializable; the options are generated from CUE schemas (`panelcfg.cue`, `panelcfg.gen.ts`) per panel [G13][G14]. Rendering is not headless: time-axis panels build a uPlot configuration with `UPlotConfigBuilder` (scales, axes, series, thresholds) and uPlot draws on canvas [G16]. What is reusable without a browser is the data model and transformations, not geometry.

[G1a]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/dataFrame.ts#L18-L33
[G1b]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/dataFrame.ts#L154-L198
[G1c]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/dataFrame.ts#L272-L278
[G1d]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/dataFrame.ts#L41-L126
[G1]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/dataFrame.ts
[G2]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/dataFrameTypes.ts#L7-L47
[G3]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/thresholds.ts#L1-L36
[G4]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/fieldOverrides.ts#L16-L64
[G5]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/types/suggestions.ts#L52-L130
[G6]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/panel/suggestions/getPanelDataSummary.ts#L5-L40
[G6a]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/timeseries/suggestions.ts#L82-L101
[G6b]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/barchart/suggestions.ts#L45-L57
[G6c]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/stat/suggestions.ts#L33-L100
[G6d]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/gauge/suggestions.ts#L41-L77
[G6e]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/heatmap/suggestions.ts#L19-L60
[G6f]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/piechart/suggestions.ts#L29-L63
[G6g]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/xychart/suggestions.ts#L9-L28
[G6h]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/candlestick/suggestions.ts#L10-L28
[G7a]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/time-series/index.md#L75-L81
[G7b]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/trend/index.md#L30-L41
[G7c]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/bar-chart/index.md#L60-L64
[G7d]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/stat/index.md#L62-L124
[G7e]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/bar-gauge/index.md#L51-L63
[G7f]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/histogram/index.md#L51-L54
[G7g]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/heatmap/index.md#L60-L106
[G7h]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/state-timeline/index.md#L41-L49
[G7i]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/pie-chart/index.md#L53-L61
[G7j]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/xy-chart/index.md#L44-L46
[G7k]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/candlestick/index.md#L70-L78
[G7]: https://github.com/grafana/grafana/blob/v13.4.0/docs/sources/visualizations/panels-visualizations/visualizations/
[G8]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/histogram/panelcfg.gen.ts#L15-L36
[G9]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/transformations/transformers/
[G9a]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/transformations/transformers/groupBy.ts#L15-L27
[G9b]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/transformations/transformers/reduce.ts#L15-L27
[G9c]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/transformations/fieldReducer.ts#L8-L43
[G9d]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/transformations/transformers/joinByField.ts#L17-L30
[G9e]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/features/transformers/partitionByValues/partitionByValues.ts#L43-L50
[G9f]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/features/transformers/prepareTimeSeries/prepareTimeSeries.ts#L30-L335
[G9g]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/features/transformers/calculateHeatmap/
[G10]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/dataframe/StreamingDataFrame.ts#L69-L72
[G10a]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/dataframe/StreamingDataFrame.ts#L18-L30
[G10b]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/dataframe/StreamingDataFrame.ts#L476-L481
[G10c]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/dataframe/StreamingDataFrame.ts#L344-L367
[G10d]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/dataframe/StreamingDataFrame.ts#L294-L300
[G10e]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-data/src/dataframe/CircularDataFrame.ts#L1-L20
[G11]: https://grafana.com/developers/dataplane/timeseries
[G12]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/timeseries/utils.ts#L107-L300
[G13]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/barchart/panelcfg.gen.ts#L15-L55
[G14]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/plugins/panel/xychart/panelcfg.gen.ts#L20-L98
[G15]: https://github.com/grafana/grafana/blob/v13.4.0/public/app/features/live/centrifuge/LiveDataStream.ts#L129-L215
[G16]: https://github.com/grafana/grafana/blob/v13.4.0/packages/grafana-ui/src/components/uPlot/config/UPlotConfigBuilder.ts#L51

## Vega-Lite (and Vega underneath)

**Columns to channels.** A unit spec is `data`, `mark` and `encoding`, where each encoding channel names a `field` and a measurement `type`: `quantitative`, `temporal`, `ordinal`, `nominal` (or `geojson`) [V1]. Marks are `arc`, `area`, `bar`, `image`, `line`, `point`, `rect`, `rule`, `text`, `tick`, `trail`, `circle`, `square` and `geoshape` [V3]. Channels include position (`x`, `y`, `x2`, `y2`, offsets, polar `theta` and `radius`) and non-position (`color`, `fill`, `stroke`, `opacity`, `size`, `shape`, `strokeDash`, `text`, `detail`, `order`, `time` and more) [V4]. Type is a semantic, not a storage, type: "numeric data can represent quantitative, ordinal, or nominal data" [V5].

**Inference.** The type is partly inferred from the encoding, never from the data: `defaultType` returns `temporal` if there is a `timeUnit`, `quantitative` if there is a `bin` or an `aggregate`, `nominal` for `shape` or `row`, `ordinal` for a custom sort, and otherwise `nominal` [V6]. The scale type then follows from type, channel and mark: nominal and ordinal become `band` or `point`, temporal `time`, quantitative `linear` [V7]. So a field that is quantitative must say so unless an aggregate or bin implies it.

**Excerpt.** A stacked count of weather by month [V8]:

```json
{"mark": "bar",
 "encoding": {"x": {"timeUnit": "month", "field": "date", "type": "ordinal"},
              "y": {"aggregate": "count", "type": "quantitative"},
              "color": {"field": "weather", "type": "nominal"}}}
```

**Aggregation and binning** sit in the encoding (`aggregate`, `bin`, `timeUnit`) or in a top-level `transform` array (`aggregate`, `bin`, `timeunit`, `window`, `joinaggregate`, `pivot`, `fold`, `filter`, `stack`, `impute`, `density`, `quantile`, `regression`, `loess` and others) [V2]. Both are compiled into a Vega dataflow, so the chart spec drives an aggregation engine rather than containing one.

**Live data.** A named data source can be changed at runtime through Vega's `view.change(name, vega.changeset().insert(...).remove(...)).run()` [V9][VG5]. A changeset has `insert`, `remove` (by tuple object or by predicate), `modify(tuple, field, value)` (by tuple or predicate), `reflow` and `clean` [VG1]. Identity is an internal tuple id stamped on each object, not a key in the data [VG6]. The streaming tutorial removes old points by predicate, `t.x < minimumX`, which is a time window expressed as a filter [V9]. Vega's `Aggregate` transform is incremental: it visits a pulse's removed tuples, then its added ones, adjusting each cell's measures [VG2]. Rendering is incremental too: "Any scenegraph elements modified during dataflow evaluation will automatically be re-rendered", with dirty items tracked for incremental rendering [VG5].

**Rendering split.** Vega builds a scenegraph of marks and items, then a renderer draws it: `canvas`, `svg`, or `none` (headless) [VG4]. `toSVG`, `toCanvas` and `toImageURL` export the same scenegraph [VG7]. This is the clearest scene-as-data design in the survey, though the scenegraph is a JS object tree, not a wire format.

[V1]: https://github.com/vega/vega-lite/blob/v6.5.0/src/type.ts#L42-L49
[V2]: https://github.com/vega/vega-lite/blob/v6.5.0/site/docs/transform/
[V3]: https://github.com/vega/vega-lite/blob/v6.5.0/src/mark.ts#L12-L27
[V4]: https://github.com/vega/vega-lite/blob/v6.5.0/src/channel.ts#L129-L160
[V5]: https://github.com/vega/vega-lite/blob/v6.5.0/src/channeldef.ts#L305-L330
[V6]: https://github.com/vega/vega-lite/blob/v6.5.0/src/channeldef.ts#L1018-L1058
[V7]: https://github.com/vega/vega-lite/blob/v6.5.0/src/compile/scale/type.ts#L27-L140
[V8]: https://github.com/vega/vega-lite/blob/v6.5.0/examples/specs/stacked_bar_weather.vl.json
[V9]: https://github.com/vega/vega-lite/blob/v6.5.0/site/tutorials/streaming.md#L14-L40
[VG1]: https://github.com/vega/vega/blob/v6.4.0/packages/vega-dataflow/src/ChangeSet.js#L8-L60
[VG2]: https://github.com/vega/vega/blob/v6.4.0/packages/vega-transforms/src/Aggregate.js#L60-L80
[VG3]: https://github.com/vega/vega/blob/v6.4.0/packages/vega-transforms/src/Aggregate.js
[VG4]: https://github.com/vega/vega/blob/v6.4.0/packages/vega-scenegraph/src/modules.js#L1-L25
[VG5]: https://github.com/vega/vega/blob/v6.4.0/docs/docs/api/view.md#L194-L244
[VG6]: https://github.com/vega/vega/blob/v6.4.0/packages/vega-dataflow/src/Tuple.js#L1-L51
[VG7]: https://github.com/vega/vega/blob/v6.4.0/packages/vega-view/src/View.js#L387-L389

(`view.change` itself is documented at [view.md L473-L490](https://github.com/vega/vega/blob/v6.4.0/docs/docs/api/view.md#L473-L490).)

## Observable Plot

**Columns to channels.** A plot is a list of marks; each mark has channels (`x`, `y`, `fill`, `stroke`, `r`, `opacity`, `text`, `z` and others) given as a column name, a function or an array, while some options can only be constants [O1]. A string that is not a CSS color names a column; a CSS color is a literal [O1]. Data may be an array of objects, parallel arrays or an Arrow table [O1].

**Inference.** Scale type comes from values: "strings and booleans imply an *ordinal* scale; dates imply a *utc* scale; anything else is *linear*", judged "solely on the first non-null, non-undefined value" [O2]. Plot's docs recommend typing the data on load, since a numeric string would otherwise read as ordinal [O2]. `Plot.auto` goes further and picks the mark from the channel types: ordinal x and y give a `cell`, ordinal x a `barY`, monotonic x a `lineY`, otherwise a `dot`; it groups when the binned axis is ordinal and bins when it is quantitative [O5].

**Transforms** are functions wrapped around mark options: `groupX` with reducers (`count`, `sum`, `mean`, `mode`, `proportion`, `first`, `last` and more), `binX` and `bin`, `window` (rolling means, minimums, maximums), `stack`, `normalize`, `dodge`, `hexbin` [O3]. Aggregation is in the chart spec, computed on every render.

**Live data and spec.** No incremental path: "to update your plot ... simply throw away the old plot ... and then replace it with a new one" [O4]. The spec is JavaScript calls that may contain functions, so it is not serializable in general.

**Rendering.** `Plot.plot` builds SVG elements directly through a `document`, which can be a virtual DOM for server-side rendering [O6]. Nothing headless sits between data and SVG.

[O1]: https://github.com/observablehq/plot/blob/v0.6.19/docs/features/marks.md#L246-L402
[O2]: https://github.com/observablehq/plot/blob/v0.6.19/docs/features/scales.md#L571-L577
[O3]: https://github.com/observablehq/plot/blob/v0.6.19/docs/transforms/group.md#L330-L375
[O4]: https://github.com/observablehq/plot/blob/v0.6.19/docs/getting-started.md#L218
[O5]: https://github.com/observablehq/plot/blob/v0.6.19/src/marks/auto.js#L15-L250
[O6]: https://github.com/observablehq/plot/blob/v0.6.19/src/plot.js#L22-L156

(Type inference in code: `inferScaleType` and `isOrdinal`/`isTemporal` at [scales.js L395-L455](https://github.com/observablehq/plot/blob/v0.6.19/src/scales.js#L395-L455) and [options.js L472-L485](https://github.com/observablehq/plot/blob/v0.6.19/src/options.js#L472-L485). The window transform is at [window.md L21-L25](https://github.com/observablehq/plot/blob/v0.6.19/docs/transforms/window.md#L21-L25).)

## Perspective

The closest system to binnacle in spirit: a streaming engine over typed tables, a grid and charts fed by the same view, and a serializable config.

**Types.** A column is one of `integer`, `float`, `string`, `boolean`, `date`, `datetime`, fixed at table creation; Arrow types map onto them [P9].

**Columns to channels: chart types declare slots, not types.** Each chart type is a `ChartTypeConfig`: `name`, `category`, `selectMode` (`select` for one column per slot, `toggle` for several), `initial: {count, names, aggregates?}` (the minimum column count, the slot names, and a suggested aggregate per slot), `max_cells`, `max_columns`, and `group_by_role` and `split_by_role`, which say what the view's `group_by` and `split_by` draw in this chart [P1]. The catalogue [P2]:

| Chart | Category | Column slots | `group_by` draws | `split_by` draws |
|---|---|---|---|---|
| X Bar, Y Bar, Y Line, Y Scatter, Y Area | Series | 1+ values (Y Axis or X Axis) | X Axis (Y Axis for X Bar) | Series |
| X/Y Scatter | Cartesian | X, Y, Color, Size, Label, Tooltip | (aggregation key only) | |
| X/Y Line | Cartesian | X, Y, Tooltip; connects points in row order | | |
| Density | Cartesian | X, Y, Color, Tooltip | | |
| Treemap, Sunburst | Hierarchical | Size, Color, Tooltip | Hierarchy | Facets |
| Heatmap | Hierarchical | Color | X Axis | Y Axis |
| Box | Financial | Median, Q1, Q3, Low, High (suggested aggregates `median`, `q1`, `q3`, `min`, `max`) | X Axis | Series |
| Candlestick, OHLC | Financial | Open, Close, High, Low (suggested `first`, `last`, `high`, `low`) | X Axis | Series |
| Map Scatter, Map Line, Map Density | Map | Longitude, Latitude, ... | | |

The column types a slot accepts are not declared; a chart draws what the view gives it, and column types come from the post-aggregation `view.schema()` [P7]. The same static description is mirrored in Rust as `PluginStaticConfig` (`config_column_names`, `config_column_aggregates`, `min_config_columns`, `group_by_role`, `split_by_role`, `connects_row_order`) [P10].

**Aggregation is the view's.** `group_by` rows, `split_by` columns, per-column `aggregates`, `filter`, `sort`, `expressions` (including `bucket(dt, 'h')` for datetimes and `bucket(x, 10)` for numbers) and, new in this line, `windows` (rolling and cumulative computations per partition) are all `ViewConfig` fields [P11][P5][P12]. The chart only maps the result: in the README's ridgeline example, binning, counting and filtering are all view config, and the chart adds `facet_mode` [P13].

**Live data.** Without an `index`, `update()` appends; with one, rows sharing an index value are updated in place, partial columns allowed, and `remove()` deletes by index; composite indexes are supported [P3]. A `limit` table instead overwrites the oldest rows, a ring buffer, and cannot be combined with `index` [P4]. Views are live: each "will (within a conflation window) update with the latest state as its parent `Table` updates, including incrementally recalculating all aggregates, pivots, filters" [P14]. `view.on_update` can deliver only changed rows as Arrow (`mode: "row"`) [P15].

The chart's own redraw is not incremental at the data level: `update(view)` and `draw(view)` share one path that re-reads the view (`draw` additionally resets zoom and the expanding domain), and the worker fetches all columns through `with_typed_arrays` as zero-copy typed arrays and dictionary-encoded strings, uploads them to the GPU and renders [P6][P7]. Render requests "collapse to one `_fullRender` per RAF" [P16]. So upstream recompute is incremental, downstream redraw is full but cheap and frame-coalesced.

**Spec.** `viewer.save()` returns one token: `plugin`, `plugin_config` (chart options such as legend and facet mode), `columns_config` (per-column styling), plus the view config fields [P8]. `restore()` takes the same token, so a chart is a view config plus a plugin name.

**Rendering split.** The plugin is a custom element that talks to a worker over a control protocol (`loadAndRender`, `resize`, `hitTest`, `snapshotPng`, interaction messages one way; `zoomChanged`, `userClick`, `pinTooltip` the other) [P17]. The worker owns the view, the WebGL context and hit testing. That is a core/host split by message, though the core renders pixels itself rather than handing geometry back.

[P1]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/src/ts/plugin/charts.ts#L26-L100
[P2]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/src/ts/plugin/charts.ts#L343-L492
[P3]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/table/update_and_remove.md#L31-L80
[P4]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/table/options.md#L1-L94
[P5]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/view/config/expressions.md#L150-L156
[P6]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/src/ts/plugin/plugin.ts#L955-L1008
[P7]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/src/ts/data/view-reader.ts#L1-L80
[P8]: https://github.com/finos/perspective/blob/v5.12.0/rust/perspective-client/src/rust/config/viewer/viewer_config.rs#L57-L93
[P9]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/table/schema.md#L1-L33
[P10]: https://github.com/finos/perspective/blob/v5.12.0/rust/perspective-viewer/src/rust/config/plugin_static_config.rs#L46-L179
[P11]: https://github.com/finos/perspective/blob/v5.12.0/rust/perspective-client/src/rust/config/view_config.rs#L116-L160
[P12]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/view/config/windows.md#L1-L22
[P13]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/README.md#L48-L75
[P14]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/view.md#L7-L15
[P15]: https://github.com/finos/perspective/blob/v5.12.0/docs/md/explanation/view/advanced.md#L205-L235
[P16]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/src/ts/charts/chart.ts#L21-L60
[P17]: https://github.com/finos/perspective/blob/v5.12.0/packages/viewer-charts/src/ts/transport/protocol.ts#L1-L60

## Apache Superset

**Types and roles.** Query results carry `coltypes` from a four-value `GenericDataType`: `Numeric`, `String`, `Temporal`, `Boolean` [S1]. The roles that matter are the form controls: an `x_axis` column, `groupby` dimensions and `metrics` (aggregate expressions). That is a dimension/measure split made by the user in the form, not inferred.

**Catalogue.** The ECharts plugin alone has Timeseries (line, area, step, bar, scatter), Mixed timeseries, BigNumber, Box plot, Bubble, Funnel, Gantt, Gauge, Graph, Heatmap, Histogram, Pie, Radar, Sankey, Sunburst, Tree, Treemap and Waterfall; table, pivot table and legacy plugins sit beside it [S3]. Each chart registers `ChartMetadata` with a `category` (Timeseries is "Evolution"), `tags` and `behaviors`, which drive the chart gallery; there is no type-driven suggestion [S4].

**Aggregation** is in the database. A chart's `buildQuery` turns form data into a query object with `columns` (x axis plus group by), `series_columns` and `metrics`, then a list of pandas `post_processing` operations on the result: `pivot`, `rolling`, `cum`, `resample`, `compare`, `contribution`, `sort`, `flatten`, `histogram`, `boxplot`, `prophet` and others [S2][S5]. The Timeseries query pivots long results to wide before ECharts sees them [S2].

**Live data**: none beyond re-running queries; the spec (form data) is serializable JSON; rendering is ECharts in the browser.

[S1]: https://github.com/apache/superset/blob/6.1.0/superset-frontend/packages/superset-core/src/common/index.ts#L128-L133
[S2]: https://github.com/apache/superset/blob/6.1.0/superset-frontend/plugins/plugin-chart-echarts/src/Timeseries/buildQuery.ts#L44-L110
[S3]: https://github.com/apache/superset/blob/6.1.0/superset-frontend/plugins/plugin-chart-echarts/src/
[S4]: https://github.com/apache/superset/blob/6.1.0/superset-frontend/packages/superset-ui-core/src/chart/models/ChartMetadata.ts#L33-L58
[S5]: https://github.com/apache/superset/blob/6.1.0/superset-frontend/packages/superset-ui-core/src/query/types/PostProcessing.ts#L70-L238

## Kibana Lens

Lens is the best precedent for suggesting a chart from column metadata.

**Column metadata.** Each column of a suggested table is `{columnId, operation}`, and an operation carries `dataType` (`string`, `number`, `date`, `boolean`, plus field-only types), `isBucketed` (a dimension, produced by a terms, date histogram or range bucket) or not (a metric), and an optional `scale`: `ordinal`, `interval` or `ratio` [K1]. A `TableSuggestion` adds `isMultiRow` and a `changeType` (`initial`, `unchanged`, `reduced`, `extended`, `reorder`, `layers`) saying how it differs from the current table [K1].

**Suggestions.** Every visualization implements `getSuggestions({table, state, ...})`. The XY one rejects a table with no number column or with an unbucketed non-number column; with one or two bucketed columns, the first is x and the rest split the series, and metrics become y [K2]. A date x prefers a line, an ordinal x keeps bars [K2]. Metric and partition (pie) charts do the same with their own rules [K3].

**Aggregation** is in the Elasticsearch or ES|QL query the datasource builds from the bucketed operations; the chart only sees the aggregated table. Not a live system.

[K1]: https://github.com/elastic/kibana/blob/v9.6.0/src/platform/packages/shared/kbn-lens-common/types.ts#L273-L619
[K2]: https://github.com/elastic/kibana/blob/v9.6.0/x-pack/platform/plugins/shared/lens/public/visualizations/xy/xy_suggestions.ts#L73-L175
[K3]: https://github.com/elastic/kibana/blob/v9.6.0/x-pack/platform/plugins/shared/lens/public/visualizations/metric/suggestions.ts#L20-L45

(The ordinal-x rule for bars is at [xy_suggestions.ts L329](https://github.com/elastic/kibana/blob/v9.6.0/x-pack/platform/plugins/shared/lens/public/visualizations/xy/xy_suggestions.ts#L329).)

## ratatui, and terminal charting

**What ratatui draws** (all in `ratatui-widgets` at 0.30.2):

- `Chart`: several `Dataset`s, each a slice of `(f64, f64)` points with a name, a `Marker` and a `GraphType` of `Scatter`, `Line`, `Bar` or `Area` (filled to a given y), plus a legend position [R1]. Each `Axis` needs explicit `bounds: [f64; 2]` and its own label list; points outside the bounds are dropped and there is no tick generation [R1a].
- `Marker`: `Dot`, `Block`, `Bar`, `Braille` (2x4 dots per cell), `HalfBlock`, `Quadrant`, `Sextant`, `Octant`, so a cell holds up to 8 sub-pixels [R2].
- `BarChart` of `BarGroup`s of `Bar`s, vertical or horizontal; a bar's value is a `u64` with an optional text label [R3].
- `Sparkline` of `SparklineBar { value: Option<u64> }`, with absent values and a render direction [R4].
- `Gauge` (a `ratio: f64`, optionally with sub-cell unicode) and `LineGauge` [R5].
- `Canvas`: a painter over a sub-cell grid with `Points`, `Line`, `Rectangle`, `Circle`, `Map` shapes, layers and text at chart coordinates [R6].

None of these is live or keyed; the caller rebuilds the widget each frame from slices it owns, as with ratatui's `Table`. A state timeline or heatmap has no widget; it is coloured cells, which `Canvas` or direct buffer writes can draw.

**plotext** (Python) shows what terminal users expect: scatter, line and stem; simple, multiple and stacked bars; histograms and box plots; error bars, event plots, heatmaps and confusion matrices; a datetime axis and candlesticks; all rasterised to a matrix of coloured characters [X1]. It has no streaming model either.

[R1]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/chart.rs#L158-L372
[R1a]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/chart.rs#L30-L80
[R2]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-core/src/symbols/marker.rs#L8-L56
[R3]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/barchart/bar.rs#L34-L100
[R4]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/sparkline.rs#L66-L95
[R5]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/gauge.rs#L45-L150
[R6]: https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/canvas.rs#L51-L640
[X1]: https://github.com/piccolomo/plotext/blob/6.1.0/README.md#L14-L24

(`SparklineBar` is at [sparkline.rs L253-L260](https://github.com/ratatui/ratatui/blob/ratatui-v0.30.2/ratatui-widgets/src/sparkline.rs#L253-L260).)

## Apache ECharts: `dataset` plus `encode`

ECharts separates a table from its mapping. A `dataset` is rows (`arrayRows`, `objectRows`) or columns (`keyedColumns`), with optional `dimensions`, each `{name, type, displayName}`, where type is `float`, `int`, `ordinal`, `number` or `time` [E1][E2]. Each series has an `encode` mapping coordinate dimensions (`x`, `y`, `value`, `angle`, ...) and visual ones (`tooltip`, `label`, `itemName`, `itemId`, `itemGroupId`, `seriesName`) to dataset dimensions by name or index, one or several [E3]; `seriesLayoutBy` says whether series run down columns or across rows [E1]. Where `encode` is absent, defaults are guessed: for an axis coordinate system the first dimension is the category if it looks ordinal (`guessOrdinal` reads values), the rest are values [E4].

`itemId` gives marks a stable identity used for transitions between updates, which is the nearest thing to keyed marks in the survey; drilldown animation uses `groupId` [E3]. Updates are `setOption` (a full cycle) or `appendData` for a few series types, "a special case, where only data can be modified" [E5]. Rendering is ZRender on canvas or SVG, with an `ssr` mode that renders to an SVG string [E6]. Not headless at the geometry level.

[E1]: https://github.com/apache/echarts/blob/6.1.0/src/util/types.ts#L722-L747
[E2]: https://github.com/apache/echarts/blob/6.1.0/src/data/DataStore.ts#L50-L59
[E3]: https://github.com/apache/echarts/blob/6.1.0/src/util/types.ts#L936-L953
[E4]: https://github.com/apache/echarts/blob/6.1.0/src/data/helper/sourceHelper.ts#L99-L104
[E5]: https://github.com/apache/echarts/blob/6.1.0/src/core/echarts.ts#L255-L275
[E6]: https://github.com/apache/echarts/blob/6.1.0/src/core/echarts.ts#L449-L574

(`guessOrdinal` is at [sourceHelper.ts L341-L360](https://github.com/apache/echarts/blob/6.1.0/src/data/helper/sourceHelper.ts#L341-L360); `appendData` at [Series.ts L355-L360](https://github.com/apache/echarts/blob/6.1.0/src/model/Series.ts#L355-L360).)

## egui_plot

Immediate mode, as egui is: each frame the app calls `Plot::show(ui, |plot_ui| ...)` and adds items [EP2]. Data is `PlotPoints`, owned, borrowed or a generator function sampled over the visible x range [EP3]. Items (line, points, bar chart, box plot, filled area, heatmap, polygon, text, spans) implement `PlotItem::shapes(ui, transform, &mut Vec<Shape>)`: given the plot-to-screen transform they emit egui shapes, which egui paints [EP1]. There is no data model, aggregation or streaming; the app owns everything. What it shows is a useful seam: items produce geometry against a transform, and the painter is separate.

[EP1]: https://github.com/emilk/egui_plot/blob/0.39.0/egui_plot/src/items/mod.rs#L101-L104
[EP2]: https://github.com/emilk/egui_plot/blob/0.39.0/egui_plot/src/plot.rs#L826
[EP3]: https://github.com/emilk/egui_plot/blob/0.39.0/egui_plot/src/data.rs#L16-L61

## Comparison

| | Column roles | Mapping inferred | Aggregation | Live model | Spec serializable | Core hands over |
|---|---|---|---|---|---|---|
| Grafana | FieldType + frame type | yes, from field types and order | browser transformations, panel reducers | append + trim (`maxLength`, `maxDelta`) | yes (panel JSON) | nothing; uPlot draws |
| Vega-Lite / Vega | q/t/o/n per encoding | type from encoding, scale from type | spec compiles to incremental dataflow | insert/remove/modify by tuple or predicate | yes (JSON) | scenegraph (`none` renderer) |
| Observable Plot | from first value | yes, and `auto` picks marks | in-spec transforms | re-render | no (JS) | SVG DOM |
| Perspective | 6 storage types | slots by order; no type checks | upstream view (incremental) | upsert/remove by index, or ring `limit` | yes (`save()` token) | worker draws; message protocol |
| Superset | 4 generic types | no; form controls | SQL + pandas post-processing | none | yes (form data) | ECharts |
| Kibana Lens | dataType + isBucketed + scale | yes, `getSuggestions` | query | none | yes | Elastic Charts |
| ratatui | none | n/a | caller | caller rebuilds | n/a | widgets draw cells |
| ECharts | 5 dimension types | defaults when `encode` absent | none (dataset transforms are basic) | `setOption`, `appendData`; `itemId` for transitions | yes (option JSON) | ZRender |
| egui_plot | none | n/a | caller | immediate mode | n/a | shapes against a transform |

## What this means for binnacle

These are recommendations and open questions for a chart design ticket, not decisions.

### What binnacle has already

The described schema already carries most of what chart inference needs. A `Field` has `name`, `field_type` (`string`, `integer`, `number`, `boolean`, `datetime`, `object`, `array`, or other), `title`, `roles` ("`key`, `time`, `state` and others"), `required`, `categories` (each a value and an optional label) and `unit` as a UCUM code ([message.rs L122-L186](../../crates/binnacle-described/src/message.rs)). `binnacle-format` already formats a Typed Value with its unit and role, and knows `Role::Time` ([format.rs L88-L115](../../crates/binnacle-format/src/format.rs)). The stream already sends a `Count` (rows matching) and `Values` (a field's most frequent values, each with a count, updated incrementally) ([message.rs L17-L53](../../crates/binnacle-described/src/message.rs)). The Grouping spec has row and column levels by field, aggregate values (`count`, `sum`, `average`, `minimum`, `maximum`, `distinct count` and declared ones with parameters) and Slicers ([grouping.rs](../../crates/binnacle-core/src/grouping.rs)), answered by `GroupedMemory` in process or by the Grouping Layer over Aggregate Queries. The Layout document holds the View Spec, order, pins, sizes and bands ([binnacle-layout lib.rs L50-L75](../../crates/binnacle-layout/src/lib.rs)).

Note one behaviour that matters for charts: a described source with a grouping refreshes the whole grouping on each upsert or delete and answers `Reset` ([source.rs L1547-L1557](../../crates/binnacle-described/src/source.rs)). That is fine for a grid that redraws a window, but a chart over grouped figures would recompute everything per delta unless deltas are coalesced.

### A v1 chart set, guided by Grafana

Grafana's catalogue, read against binnacle's sources and roles, suggests six types for v1. Each needs one of a few shapes, and each can be drawn in a terminal.

| Chart | Shape it needs from a Table Source | Where the numbers come from | Terminal rendering |
|---|---|---|---|
| **Time series** (line, area, points; stacked as an option) | One time field (role `time`, type `datetime`) and one or more number fields; or long rows with a series field (Grafana's long form), pivoted to one series per value | Raw rows in a time window, or a grouping by time bucket (and series field) with an aggregate | `Chart` with braille `Line` or `Area` datasets |
| **Bar chart** (vertical or horizontal, grouped or stacked) | One category field (string with `categories`, boolean, or a time bucket) and one or more numbers | Grouping by the category with aggregate values; the special case "count by field" is the `Values` message, already live | `BarChart` or block-symbol bars |
| **Stat** (one value, optional sparkline, threshold colour) | One number reduced to a value (`count`, `last`, `sum`, ...) | `Count` for a row count, the Grand Total for an aggregate, the newest row for `last` | text plus `Sparkline` |
| **Bar gauge / gauge** | One number per row or per group, with a min and max | Rows, or a grouping by the label field | `Gauge`, `LineGauge` or bars |
| **State timeline** | Time, an entity (role `key` or a category field), and a state (role `state`, with `categories`); an optional end time | Raw rows: each upsert of a keyed row is a state change | coloured cell runs per entity row |
| **Histogram** | One number, binned | A grouping by a numeric bucket with `count` | `BarChart` |

State timeline deserves its place because binnacle's described tables are keyed live state (flotilla's convoys, k8s-like resources): the schema already marks `key`, `state` and `time` roles, which are exactly the three fields Grafana's state timeline asks for [G7h]. Note the subtlety that a described table holds current state per key, not history. A timeline needs either a history table (key plus time in the primary key) or a chart-side recording of each upsert's state change from the moment the chart opened, which is Grafana's streaming-buffer model applied per key. Which one to support is an open question below.

Deferred, with their shapes: status history (time and entity grid of states), heatmap (two binned axes or time by bucket, counts as colour), XY scatter (two numbers, optional colour and size fields), pie or donut (category plus number; a horizontal bar of `Values` serves the same need), trend (numeric x), candlestick (time plus four numbers; Perspective's suggested `first`, `last`, `high`, `low` aggregates show it is a grouping by time bucket).

### Where chart specs should live

Recommendation: a chart is a View Spec plus an encoding, and it belongs in the Layout document, as a new part beside `view`, rather than in a separate format. Perspective's saved token is the precedent: one document holds the plugin, its options and the view, and the grid and every chart read the same view config [P8]. Grafana's panel JSON is the same idea with transformations in place of a view [G9]. Vega-Lite shows that aggregation in an encoding (`aggregate`, `bin`, `timeUnit`) can be lowered to a separate engine [V2].

A sketch, naming fields by name as the Layout does for described tables (this would be a version bump):

```json
{
  "version": 3,
  "view": { "rows": { "filter": [] } },
  "charts": [
    { "id": "states", "type": "state-timeline",
      "encode": { "time": {"field": "updated_at"}, "row": {"field": "convoy"},
                  "state": {"field": "status"} },
      "window": { "last": "PT6H" } },
    { "id": "by-status", "type": "bar",
      "encode": { "x": {"field": "status"}, "y": {"aggregate": "count"} } },
    { "id": "latency", "type": "time-series",
      "encode": { "x": {"field": "at", "bucket": "PT1M"},
                  "y": [{"field": "latency_ms", "aggregate": "average"}],
                  "series": {"field": "host"} },
      "options": { "stack": false, "thresholds": [{"value": 500, "color": "warn"}] } }
  ]
}
```

What each entry would carry:

- **`type`** from a closed v1 list, with Grafana's names.
- **`encode`**: channel to `{field, aggregate?, aggregate params?, bucket?}`, with channels named per type (`x`, `y`, `series`, `color`, `size`, and for state timeline `time`, `row`, `state`, `end`). A channel holding several values is a list, as Perspective's slots and ECharts' `encode` allow.
- **`window`**: a time range relative to now for time charts (Grafana's dashboard time range, Perspective has none, Vega's predicate removal), applied as a Condition so the source can answer it.
- **`options`**: per-type display options (stacking, orientation, interpolation, legend, thresholds, min and max), like Grafana's `options` plus `fieldConfig.defaults`.
- **Overrides** keyed by field name, as Grafana's `fieldConfig.overrides`, only if needed later.

Missing encodings should be filled by inference from the schema, recorded back into the spec on save so that a saved chart does not change meaning when inference rules change. Lens's `isBucketed`/`dataType`/`scale` rules and Grafana's suppliers are the two precedents for the inference [K2][G6].

Open questions here:

- Does a chart share the table's View Spec (filter and Slicers) or carry its own? Perspective panels each have their own view; Grafana panels each have their own query. Sharing the filter and owning the grouping seems the useful middle, so a filter applied in the grid narrows the chart.
- Should a server's `default_view` be able to ship default charts, as it ships default Layouts? It fits the layering in `presentation`, and it is where flotilla would describe "convoy status over time".

### Where aggregation should live

Recommendation: the chart core does not aggregate. A chart spec with aggregates or buckets is compiled to a Grouping (row levels from the category or bucket channel, column levels from `series` if pivoted, values from the aggregated channels, Slicers from the window and filters) and answered by whatever answers the grid's groupings: `GroupedMemory` in process, the Grouping Layer over a backend's Aggregate Queries, or a server. That keeps one aggregation engine, one set of declared aggregates (Grouping Support), and server push-down for free, as Superset, Lens and Perspective all have it [S2][K2][P11]. The chart then reads Summary Items and their figures, each with a Path Key, which is a stable identity for every bar or point.

Gaps this exposes in binnacle's grouping:

1. **Bucketed levels.** `Level::Field` groups by exact value. Charts need a level that groups a datetime by an interval (Vega-Lite `timeUnit`, Perspective `bucket(dt, 'h')`, Grafana heatmap buckets) and a number by a width or count (histogram) [V2][P5][G8]. This is a View Spec change and a Grouping Support declaration ("this field buckets by these intervals"), and empty buckets need defining (Perspective delivers `null` and lets the chart choose gap or zero [P13]).
2. **Order-dependent aggregates.** `first`, `last` (newest by the time field), and percentiles; Grafana's `lastNotNull` is its default reducer for stats, and candlesticks need `first` and `last` [G9c][P2]. `last` needs an ordering field, which a declared aggregate's parameters can carry.
3. **Charts without aggregation** (raw time series, scatter, state timeline) read Leaves directly. For those the chart needs every row in the time window, not a Grid-sized window of keys. That suggests a row-range read on the source by a field's value (time between a and b), which the Table Source contract does not have today; the In-Memory and described sources could offer it cheaply.

Server counts and distinct values cover two charts already: a stat of `Count` and a bar of `Values` for one field, both live without any grouping.

### How live upsert and delete should flow into a chart

Recommendation: keyed marks, damage by Change Notice, coalesced redraws.

- **Every mark has a Key.** A raw point or state run takes its row's Key; an aggregated bar or bucket point takes its Summary Item's Path Key. An upsert then replaces one mark, a delete removes one, and hover, selection and pinned tooltips survive because they hold Keys. Only Perspective (index), Vega (tuple identity) and ECharts (`itemId`, for transitions) have anything like this [P3][VG1][E3]; Grafana's append-only buffer has nothing to update in place [G10].
- **Change Notices say what moved.** The chart core can consume the same notices the Grid does: `ContentChanged` for a range re-reads those marks, `Inserted` and `Removed` add and drop them, `Refiltered` or `Reset` re-read the domain. Domains (y extent, category list) are recomputed from marks after each batch, cheaply, since marks are bounded.
- **Coalesce to the frame.** Perspective's conflation window and one render per animation frame [P14][P16], and Vega's run-after-change, are the precedents. The core should accept any number of deltas and produce one Chart Snapshot per host frame, with a generation stamp, as the Grid does. The current regroup-on-every-delta in described sources ([source.rs L1547-L1557](../../crates/binnacle-described/src/source.rs)) would need batching first (apply all pending messages, then regroup once); incremental add and remove per aggregate, as Vega's `Aggregate` does [VG2], is a later optimisation.
- **Windows are filters, not ring buffers, for keyed sources.** The server holds the truth, so "the last six hours" is a Condition on the time field that the source re-evaluates as time passes (Vega's predicate removal is the same idea [V9]). A ring buffer (`maxLength`, `maxDelta` [G10]; Perspective `limit` [P4]) is right only for unkeyed append-only streams, including the per-key state history a state timeline records while open.
- **Deletes in time series.** A deleted row removes its point; a line should not bridge silently across a deleted run if the time field's expected interval says there is a gap (Grafana's `interval` and null insertion [G12]). This needs an interval in the schema (below).

### Core and adapters: a Chart Snapshot

Recommendation: a headless `binnacle-chart` core that, like the Grid, holds view state and geometry but not data, and hands each adapter one plain-data Chart Snapshot per frame. By analogy with the Grid's Snapshot (cells, strips, flags, damage, generation):

- **Plot area and layout** in host units, given the host's size and a text measurer callback or a precomputed label-size table (the table survey found every core leaves text measurement to the host [01]).
- **Scales**: per axis, the type (time, linear, log, band or point), domain, range, and ticks, each tick a value plus Stable Text from `binnacle-format`, so every host shows the same labels.
- **Marks** grouped by series, as flat arrays: polylines (x and y in host units, a Key per vertex, break flags for gaps), rects (bars, histogram bins, state runs, heatmap cells), points, arcs later. Each mark carries a Key, a palette index or threshold step (not an RGB value, so each host themes it), and flags (hovered, picked, pending).
- **Legend** entries (series label, palette index, Key) and threshold bands.
- **Hit testing in the core**: pointer to the nearest mark's Key, and a tooltip model (the row or Summary Item's values, formatted), so the three hosts behave alike, as Perspective's worker owns hit testing [P17].
- **Damage and generation**, so a canvas host can skip a redraw.

Adapters then draw primitives only:

- **ratatui**: polylines through `Canvas` with `Braille` (or `Octant`) markers, rects as block runs, ticks and legend as text. The adapter should not use `Chart` and `BarChart` directly: `BarChart` takes `u64` values and `Chart` asks for bounds and labels the core already computed [R1][R3]. The core needs to know the host's sub-cell resolution (2x4 for braille) to place marks and avoid aliasing.
- **web (wasm + canvas)**: the TS canvas painter already draws the Grid from a Snapshot; marks as typed arrays over the wasm boundary, as Perspective hands typed arrays to WebGL [P7].
- **C (Wheelhouse)**: the same arrays through the C ABI for Core Graphics or Swift Charts to stroke and fill, with hit testing through the core so AppKit does not reimplement it.

So yes: scales plus marks as plain data, with Keys on marks, is the Snapshot analogy. Vega's scenegraph with its `none` renderer [VG4] and egui_plot's shapes-against-a-transform [EP1] are the precedents; Grafana, Plot and ECharts, which draw directly, are not.

### Column metadata the described schema would need

Present today: `type`, `roles` (`key`, `time`, `state`), `unit` (UCUM), `categories` (value and label), `required`, `title`. Candidates to add, each with a precedent:

| Need | Why | Precedent |
|---|---|---|
| Dimension or measure (or a default aggregate per field) | Chart inference: which fields go on an axis or split series, which are summed or averaged. A number is not always a measure (a port, a PID) | Lens `isBucketed` [K1]; Superset metrics vs columns [S2]; Perspective suggested aggregates per slot [P1] |
| Additive or not, and counter vs gauge | Whether `sum` across groups is meaningful (bytes yes, CPU percent no); a monotonic counter needs a rate before charting | Grafana reducers differ by panel (`lastNotNull` for stats) [G9c] |
| `min`, `max` (a soft range) | Gauges and bar gauges need a scale; percent fields know theirs | Grafana `FieldConfig.min`/`max` [G1d] |
| Thresholds | Stat and gauge colouring, threshold lines on time series | Grafana `thresholds` (absolute or percentage) [G3] |
| Category colours or severities | State timeline colours (ok, warn, failed) must be stable and meaningful, not palette order | Grafana enum and value mappings with colour [G1d] |
| A time interval or resolution on a `time` field | Gap detection, default bucket size, bar width | Grafana `FieldConfig.interval` [G1d]; data plane "no duplicate timestamps" in wide [G11] |
| An end time role | State runs with explicit ends; durations | Grafana state timeline's optional end timestamp [G7h] |
| Series identity for long tables | Which string fields name a series (Grafana long form's dimension keys) | data plane long format [G11]; often the primary key minus the time field |
| `scale` hint (ordinal, interval, ratio) | Whether zero belongs on the axis; Vega-Lite includes zero for quantitative by default for ratio data | Lens `scale` [K1]; [Vega-Lite type.md L17](https://github.com/vega/vega-lite/blob/v6.5.0/site/docs/encoding/type.md#L17) |

`binnacle-format`'s `Role` knows only `Time` today; the chart core would need `state` (and any new roles) there too, since `state` already exists in the schema and Facets read it.

### Open questions

1. **History for state timelines.** Record per-key state changes client-side from chart open (simple, loses the past), require a history table (key plus time primary key), or ask servers for a `history` facet? Flotilla's convoy tables are current state.
2. **Raw-row reads by value range.** Unaggregated time series need all rows in a time window. Is that a new Table Source operation (rows where field in range), a Grouping with a Leaf-only level, or a chart-only path on the described source?
3. **Bucket levels in the View Spec.** Should time and numeric bucketing be a `Level` variant (so the grid can group by hour too, as Perspective's grid can) or chart-only? Grid users would likely want it.
4. **Inference rules.** Adopt Lens's model (dimension or measure, plus data type, plus scale) as a small `suggest(schema) -> [ChartSpec]` in the core, scored as Grafana scores? Where would flotilla's server override it?
5. **Where the time "now" lives.** Relative windows need a clock; the Grid takes time from the host. The same rule would keep charts testable.
6. **Palette.** Marks carry palette indexes and threshold steps; who owns the palette per theme (each host, or a shared table in `binnacle-format` so the TUI and web agree)?
7. **One core or two.** Is the chart core a new crate beside `binnacle-core` sharing `Key`, `ChangeNotice` and the formatter, or part of it? The Grid holds no data; a chart must hold its marks, which are bounded by pixels, not rows, so the "nothing proportional to rows" rule could still hold if raw time series are decimated to the plot width (min/max per pixel column), which no surveyed system does in its core except by GPU brute force (Perspective).

[01]: ./01-prior-art-headless-tables.md
