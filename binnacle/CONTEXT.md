# Binnacle

A toolkit-agnostic table/grid core: the view controller that hosts (TUI, web, native GUIs over a C ABI) drive, with all data and data operations left to the host's source.

## Language

### The two sides

**Grid**:
The core's view controller: geometry, interaction and view state for a table, holding no cell values and nothing proportional to the number of rows or columns.
_Avoid_: Table, table view, widget, core (in prose about behaviour)

**Table Source**:
The host-side owner of a table's data and every operation on it (sort, filter, roll-up, pivot, reordering), which supplies the Grid with counts and keys.
_Avoid_: Storage, data source, model, backend

**Effect**:
A request the Grid emits for its host or Table Source to act on, such as a requested View Spec, a column move or the start of an edit.
_Avoid_: Callback, event, command

**Action**:
A semantic input the host sends the Grid on the user's behalf (move focus, select all, activate, cancel, typed text), mapped from native keys by the host's keymap.
_Avoid_: Command, key event, shortcut

**Mode**:
The single interaction the Grid is in the middle of: idle, dragging a selection, resizing, moving headers or editing.
_Avoid_: State, gesture, tool

**Strip**:
One axis's list of visible items in a Snapshot (Position, Key, offset, size), which the host crosses with the other axis's Strip to draw cells. Its items come in drawn order: the leading pinned items, the scrolling ones in Position order, then the trailing pinned ones. The web's ARIA table reads them in that order, pins included, and numbers each (`aria-rowindex`, `aria-colindex`) by its place in it, not by its Position.
_Avoid_: Band, row list, track

**Snapshot**:
The Grid's per-frame, read-only description of what to draw (cell and header placements with Keys and flags, selection, scroll extents, damage), stamped with a generation.
_Avoid_: Frame, render list, view model

**Change Notice**:
A message from the Table Source telling the Grid how an axis changed (reset, reordered, refiltered, inserted, removed, content changed, and on a grouped axis collapsed and expanded). Refiltered means the same Keys, now a subset or superset and possibly reordered, so focus, picks, Size Overrides and the scroll position follow their Keys; Reset promises nothing about Keys. A group toggle answered with Refiltered keeps the group in view: if the Scroll Anchor's item was in the group, the anchor goes to where the group now starts (its Group Item, or in header form the first item it spans), and focus that was in the group and left goes there too, as with Collapsed.
_Avoid_: Invalidation, update event, data changed

**Typed Value**:
A cell's value with its kind (null, bool, integer, number, text, bytes, date, category, JSON tree, or invalid: what the source could not read as the kind its column expects), as a described table gives it, and drawn by every host through the one shared formatter with its column's unit, role and options, so the same value shows the same text everywhere. `Value` in `binnacle-format`, `TypedValue` in TypeScript.
_Avoid_: Cell value (as a term), datum, variant

**Zone**:
The local time zone a host hands the formatter, as a lookup from an instant to its offset from UTC, so each date draws in the offset in force at that date, across daylight-saving changes. It supersedes the single `utc_offset` the #296 brief gave `FormatContext`. `Zone` and `FixedOffset` in `binnacle-format`; a function from ms to seconds east in TypeScript. An `interval` Bucket names its zone instead, and the source resolves the name through a resolver the host sets (`Zones` in `binnacle-group`, from a name to a Zone): `UTC` and fixed offsets (`+01:00`) are built in, the web resolves the rest through `Intl`, and a C host passes a callback (`binnacle_described_source_set_zones`). A Bucket naming a zone the source cannot resolve is not applied.
_Avoid_: UTC offset (for the zone as a whole), timezone offset

**Stable Text**:
A Typed Value's text as search, filters, copy and assistive tech read it: the formatted text with every date absolute, so it never goes stale as time passes. `format_stable` in `binnacle-format`.
_Avoid_: Plain text, display text

### Charts

**Chart**:
The core's view controller for one chart, beside the Grid in `binnacle-chart`: geometry, scales and marks, holding values only for the Window of bands it shows. Like the Grid it is sans-IO: it compiles its Chart Spec to a Grouping and asks for it as a requested View Spec Effect, and the Table Source fills the Chart's Windows with Keys and each mark's values (as Typed Values). It never aggregates. A state timeline also takes an optional history source, which it reads through a second View Spec Effect on open.
_Avoid_: Plot, graph, chart widget

**Chart Spec**:
What a chart shows: its type and channels, each naming a base field by Key (for `bar`, a category `x`, the aggregates `y` and an optional `series`; for `stat`, one aggregate; for `gauge`, aggregates, an optional `label`, `min`, `max` and a `style` of gauge or bar gauge; for `time-series`, a time `x` with an optional `interval` bucket, measures `y`, an optional `series`, a `style` of line, area, points or bars, `stack` and a `window`; for `histogram`, a number `value` binned by a width or about a count of bins, and an optional `series`; for `state-timeline`, the entity `row`, its `state`, `time` naming the current run's start field, an optional `end` and a `window`). Every type also takes a `colors` option: Colours by label, ahead of every other colour rule. It compiles to a pivot Grouping, the category (or `label`, bucket or bin) channel on the rows and the series and values on the columns; with no row channel the one row is the Grand Total. A time series with no bucket compiles to none: it reads its rows raw, sorted by time, each a point.
As a document (`binnacle_layout::chart`, the web's `ChartSpec`) its `type` is one of a closed list (`bar`, `stat`, `gauge`, `time-series`, `histogram`, `state-timeline`), each channel an object naming a field by column ID (`{"field": "stage"}`, with an aggregate's `aggregate` and `params`, a time `x`'s `bucket`, a histogram value's `bins`, a measure's `fill`), the drawing choices in `options` (`colors`; a gauge's `style`, `min` and `max`; a time series's `style`, `stack` and `detail`), and an optional `filter` and `window` (`{"last": "PT6H"}` or `{"from", "to"}` in milliseconds). A type, channel or option it does not define is a parse error. Any channel may be left out: opening the spec (`ChartSpec::open`) takes the required channels and value lists it leaves out from the best of the schema's suggestions of its type that agrees with those it names, and the Chart fills its optional ones. A required channel naming a field the source does not have, or left out with no suggestion to fill it, keeps the spec but opens no chart: the host shows it unavailable, naming the channel and field. An optional one, one of several values, or a filter's condition naming one is left out as not applied. Saving (`ChartSpec::from_spec` over `Chart::spec`) writes every channel back, so a saved chart keeps its meaning when the rules change; a user's save writes the window shown (`Chart::save`). A spec also stands alone, for a chart a host or agent opens with no Layout, linked to a Grid (following its filter, `set_linked_filter`) or standalone; the link is chosen at open, not stored.
_Avoid_: Chart config, chart options

**Chart Spec filter**:
A Chart Spec's own filter, in the View Spec's filter form: its Conditions, never its quick filter, since a Drill-Down Spec carries only Conditions and a chart drills into the rows each mark aggregates. A value whose whole text is `bind.<name>` (a OneOf element, a Text Query's text or a Native condition) is a variable the host binds with `set_binding`; text inside a longer value is never read, and a Comparison's scalars cannot hold one. A chart with a variable unbound is unavailable, naming it, and asks for nothing. Bound, it is ANDed with the linked view's filter (`set_linked_filter`) and goes out as the rows filter of the View Spec the chart requests, so an in-process source applies it. Ruled on #483.
_Avoid_: Chart query, chart where clause

**Slice**:
An aggregated Mark picked in a chart, held by its Keys (the Summary Item's Path Key and its series'). A Slice whose band leaves the source stays picked until cleared, as a row pick does, and shows again if the band comes back. Slices stay per chart (`SlicesChanged`) and reach other views only as Conditions, through a Drill-Down Spec; row picks, by contrast, are one set per source that the host pushes to every view (`set_picks`, `PicksChanged`).
_Avoid_: Selection (for slices), chart pick

**Band axis**:
A chart axis of one band per Summary Item (a bar chart's categories, a gauge chart's labels), built on the Grid's Axis API: Positions, Keys, a fixed band size, a Window and a Strip. Bands keep their least width (a character for a bar) and scroll past the plot rather than squeeze; focus moving past the bands in view scrolls them, and the Chart reads only the Window's.
_Avoid_: Category scale, x scale (for a scrolling one)

**Continuous axis**:
A chart axis placed by value rather than in bands: a time series's time, a histogram's numbers. It keeps a fixed scale from its range (a Time Window's, else the data's), and scrolling pans it; a time series reads only the rows of its window and half a window either side, as a range Condition on its time field, and asks again once the window moves past them, so rows age out through ordinary Change Notices and nothing is held in a ring buffer. Where the Grouping answers no bucket or bin the chart fills one: zero for a `count` or `sum`, a gap otherwise, unless the measure's `fill` says (`zero`, `gap` or `previous`); a histogram fills zeros across its range.
_Avoid_: Value axis (for x), timeline (for a time series)

**Time Window**:
The range of time a time series shows: the last duration up to now (live, moving with the clock the host supplies each frame; the chart reads none) or a fixed range. A live window's end snaps up to the end of the bucket holding now (the dot column's, for raw rows, or the pixel-wide bucket's), so it holds now and none of its end, and its start to a bucket or column edge, so it moves a whole bucket or column at a time. The Chart Spec's window is the default; zooming, panning, a drag or `pause` show another, which pauses the chart, and `0` (or a Live control) returns to the default. The host sets the default with `set_time_window` and hears the user's changes as `WindowChanged`.
_Avoid_: Time range (for the window), viewport

**Level of Detail**:
Whether a raw time series draws its rows or pixel-wide buckets. It draws rows while they are at most one a logical column (CSS pixels on the web, points in Wheelhouse, dot columns in a terminal), counted across all series over the window and over all it holds with the overscan; past that, buckets one device column wide with each measure's first, last, minimum and maximum (M4), which light the same pixels as every row would. It switches to buckets above 1.0 rows a column and back below 0.7, at a frame boundary. Bucket edges are whole multiples of their width from the epoch and the window spans a whole number of them, so panning and a live window keep the buckets held and ask only for the columns newly in view. A spec's `detail` pins it: `auto` (the default), `rows` (never buckets, and the Snapshot says when they are dense), or `buckets`. The Snapshot's `Shown` carries the resolution, which hosts show quietly (`rows`, `M4 13s`), and a bucket's tooltip gives its rows, first, last, minimum and maximum. A series with a `bucket` of its own is bucketed by it.
_Avoid_: Decimation, downsampling, LOD (spelled out)

**Chart Snapshot**:
The Chart's per-frame, read-only description of what to draw: the plot area, the Marks, the tick and legend texts with their measured widths, the band axis's Strip, scroll state (`Thumb`) and scrollbar rect, stamped with a generation and `layout`, `marks` and `overlay` damage.
_Avoid_: Chart frame, render list

**Mark**:
One drawn datum in a Chart Snapshot, such as a bar (a bar gauge's fill is one, over its track), a gauge's ring sector (an arc with its fill share) or a time series's point (with its base, and whether its line breaks before it): placed in host units at the host's resolution, with the Key of the Summary Item it shows (or, raw, of its row), the value it plots, its Paint and flags (hovered, picked, focused, pending). A raw Mark is a row: picking it picks the row, its pick shows as `picked`, and `x` asks the host for its row menu (`RowMenuRequested`). A bucket the chart filled has a Key of its own making.
_Avoid_: Shape, glyph, element

**Paint**:
A Mark's colour as the Snapshot carries it: a series or category index, or a level (`ok`, `warn`, `critical`, `neutral`), that the host's theme maps to a colour, or a declared colour (`Paint::Declared`, an index into the Snapshot's `colors`, each light and dark), which the host draws as it is. The colour rules decide it, first match wins: the Chart Spec's `colors` for the mark's label; a declared colour, its category's `color` or its field's Colour Source's value; a level, its category's or a threshold's step (the highest threshold at or below a bar's or gauge's value); else the palette by index. Each label takes its palette index when first painted and keeps it while the chart is open, so a series that goes and returns has its old colour and a new one never repaints the others; a category with a declared order uses its place in it, and the rest go past the declared ones. A host saves the indexes with the chart's live state (`Chart::series_colors`) and gives them back on reopening (`restore_series_colors`). Past the palette's six, colours cycle with a second channel, the Mark's `Variant`: lines dash (`[6, 3]`, then `[2, 2]`, each dash at least twice the stroke) and fills hatch; strokes are 1.5 host units, 2 past four line series. The default colours are `binnacle_format::palette`, checked once for colour-blind separation (Machado simulation) and contrast.
_Avoid_: Colour (for what a Mark carries), fill, style

**Colours** (the `colors` option):
A Chart Spec's colour choices by label, the Stable Text the legend shows for a series, a category or a state (Keys do not outlive a session): each a colour (`#rrggbb` for both themes, or a light and a dark), a level's name, or a palette index from 0 to 5. A matching Mark paints it ahead of every other rule; a label nothing has is kept and ignored, and an entry that does not read is a parse error (`ColorChoice::parse`, `pair` and `palette`).
_Avoid_: Colour overrides, colour map

**Colour Source**:
A `color`-role field that another field names (its field-level `color` property) for its values' colours: each series or state of the naming field takes the colour its rows carry there, read as `#rrggbb`. A raw chart reads it beside each row; a grouped one splits each series' columns by it, the level after the series, and the host hands the Chart those values with `set_colors` (`Chart::color_level` says where they are in a column's path). A schema's names one only where the source can split columns by it; `Chart::set_color_source` names one directly.
_Avoid_: Colour field, colour column

**Field Facts**:
What a schema says about a field's data, for every chart: its default `aggregate` (which makes it a measure; none, a dimension), `counter` (it only goes up, so charts show its rate), its natural `range`, `thresholds` (each a value and a semantic level), each category's `level` and `color`, a time field's expected `interval` or that it is `irregular`, and for an `end` field the `start` field it pairs with. A described field declares them as properties (`binnacle_format::facts`), and keeps any it does not know. Choices for one chart are the Chart Spec's, never the schema's.
_Avoid_: Chart hints, field metadata (for these)

**Value axis**:
A chart's axis of values, at most two: the first left of the plot, a second right of it. Each value's unit is its aggregate's by a fixed table (`sum`, `average`, `minimum`, `maximum`, `first`, `last`, `percentile` and `median` keep the field's, `count` has none, a counter's `rate` is its unit per second); compatible units (`ms` and `s`) share an axis in the first one's unit, converted, and another unit takes the second axis; the spec's first value's unit goes on the left. A third unit's measure is not applied. Bars, areas and stacks start at zero; lines and points start at zero unless every value on the axis is of a declared measure that neither sums nor counts, which spans its values. Tooltips write each value in its own unit.
_Avoid_: y scale, second axis (for one in a compatible unit)

**Inference**:
The pure rules that turn a schema and its Grouping Support into Chart Specs: `suggest` ranks the charts a schema suggests (`best`, `good`, `ok`, each with a reason), and only where the source can answer them; `fill` gives a spec the channels it leaves out by the same rules (a series from the primary key less the time, a gauge's range from its field's, a timeline's start from its `since` field, else its `time` field); `check` finds what a spec names that the source cannot give. A required channel it cannot give makes the chart unavailable, naming it, and the chart draws nothing; an optional one is not applied, and the chart draws the rest. A chart runs `fill` and `check` when the host gives it the schema (`set_schema`) and saves the filled spec. Inference runs only when someone asks for a chart, and servers never override it.
_Avoid_: Auto-charting, recommendations

**State timeline**:
A chart of each entity's runs of states over time, an entity row each. Its source is a current-state table: a row per entity, which scrolls as a band axis through a Window; `row` labels the band, `time` names the current run's start (inference fills it from the `since` role) and `end`, when given, ends it. A run is an entity, a start, an optional end and a state. Past runs come from the table's per-kind log (flotilla's `<kind>.log`, a row per change with `from`, `to` and `at`), an optional second history source the host hands in, which the chart asks for once on open: its rows in the window (a range Condition on `at`), at most 10,000. After that the chart records live changes from the main source itself, for the rows it reads: a row read in a new state starts a run (from its `since`, else from when the chart saw it) and ends the last one there, and `Removed` ends the last one at the delete. Runs are the chart's one model of history, fed by the log and by recording, so a later source of history (metrics, in long form) is only another feeder. Recorded history is live state, bounded by the window and never saved. Level of detail is per entity row: its runs while they are at most one a logical column, else each device column's last state, a column the state changed in shown mixed (`neutral`, hatched, `░` in a terminal) with its count of changes. Runs are coloured by their category's level where it declares one, else by the category's index; a run shows its state where it fits, and a `critical` one too narrow for it a `!`.
_Avoid_: Gantt, swimlanes, state chart

**Run**:
One entity's stretch in one state on a State timeline: the entity, a start, an optional end (none while it is the current state) and the state. Runs are the chart's one model of history, live state it holds and never saves, at most 4,096 an entity, the oldest dropped first, and kept for at most 4,096 deleted entities, the longest gone dropped first. A Run Mark is one drawn.
_Avoid_: Span, segment, interval

**Mixed run**:
A device column of a bucketed entity row that the state changed in: drawn `neutral` (hatched, `░` in a terminal) and carrying its count of changes, where a column with one state is drawn as that state's run.
_Avoid_: Mixed bucket, busy cell

**History source**:
A State timeline's optional second Table Source, handed in by the host (`Chart::set_history`): a log with a row per change, naming the entity, the state it went to, when, and optionally the state it came from (`History`, found by the `transition-to`, `time` and `transition-from` roles). The chart reads it once on open, through a View Spec Effect (`HistoryRequested`) with a range Condition on `at` over its window, and treats it as a snapshot: later notices from it are ignored.
_Avoid_: Audit table, event source

### Described tables

**Described Table**:
A table its server describes on the wire: a `table` message carries a Frictionless-style schema (fields with a type, title, roles, unit, categories and constraints, a primary key and foreign keys), then rows come as maps from field name to value, as newline-delimited JSON or a CBOR sequence, with live changes after. Its Table Source (`DescribedSource` in `binnacle-described`) reads each value once, as it comes, as a Typed Value of its field's type, and keys each row by its primary key.
_Avoid_: Remote table, schema table, dynamic table

**Scope**:
What a Described Table's rows are read within: a namespace, which every request needs (one without gets no rows, and no error), and fixed clauses in the condition language flotillad speaks (`rigging-condition`), sent as `scope` clauses. A Described Table source can't be built without one. The source sends its rows' Conditions and Slicers as `where` clauses, each where one keeps every row the Condition keeps and the field's `whereOperators` allow it, and asks for the watch again when those clauses change; it filters every row that comes again, so what shows never depends on the `where` clauses. The watch's `count` message gives the rows' Totals (the rows the `scope` clauses keep), and its `values` messages the Distinct Values of each column that allows `in`, so the source asks for the watch again once the columns are known.
_Avoid_: Namespace (for the whole), query, filter (for the `where` clauses)

**Subject**:
What each row of a Described Table is about, when its description names one: the address kind (ADR 0066) of the rows' subjects, and the field holding each row's canonical address. A table of subjects of more than one kind names no kind, and each row's kind is that of its address's last segment (`project:p/convoy:c` is a convoy). Rows with the same subject address, from one table or several, are one entity, whose parents are the union of the rows'. That field is an ordinary column, shown, sorted and filtered like any other; a row whose address is null or not text has none. A subject naming a field the table lacks is none, and the table loads as if it named none. `Subject` in `binnacle-described`, read through `DescribedSource::subject`, `DescribedSource::row_subject` and `DescribedSource::row_subject_kind`.
_Avoid_: Row address (for the whole), target, entity

**Parent**:
The row a Described Table row sits under in the tree a surface shows (an agent session under its convoy, a convoy under its project), named by a foreign key whose `relation` is `parent`. A key relates a row only where all its fields are non-null, so a table may give several parent keys and each row the first one it sets. Nothing points back from parent to child: a surface follows the keys. `DescribedSource::row_parent`.
_Avoid_: Owner, container

**Facet**:
One way a Described Table row can be opened, from the description's `facets`: a recipe (`cleat-session`, `agent-session`, `jackstay`, `url`, `command`; open), the columns holding the recipe's fields or a command line of templates, and which states mean it can be reached. It may name the presentation it opens (`terminal`, `conversation`); Facets of one subject that name the same one are routes to it, and one naming none is a presentation of its own (`group_by_presentation`). A row's Facet opens the row its `facet-of` key refers to when that key relates it, else the row's own Subject. A table whose description has Facets is a facet table; one naming a Subject is a subject table, and the listing (`GET /tables`) marks both. `Facet` and `Listing` in `binnacle-described`, read in a row through `DescribedSource::row_facets`.
_Avoid_: Link, view (a Facet opens; starting and resuming are verbs, and in a row's menu a Facet is an Open Row Action)

**Described Source Handle**:
A Described Table source behind the C API (`BinnacleDescribedSource` in `binnacle.h`): it takes the rows stream's messages, pumps and fills the Grid it drives, and gives a native renderer each cell's Typed Value and formatted text, each column's description, and Distinct Values. Like the source it holds, it is used from one thread. A Rust host builds one from its own source with `BinnacleDescribedSource::from_source`.
_Avoid_: Described grid, table handle

**Resync**:
A Described Table source starting its rows again without showing the table empty: after a `resync` message, or when its stream ends or its filter changes the `where` clauses it sends and it asks to open the watch again, every row is unconfirmed; the `table`, `rows` and `synced` that follow replace the rows in place, each row that comes confirmed and keeping its Key, and `synced` removes those still unconfirmed. A page that changes more than 256 held rows at once applies as one Reset, so rows the user moved go back to the source's order. A `table` message once the columns are known is diffed by field name the same way.
_Avoid_: Reload, refresh, reconnect (for the whole)

**Selection**:
What the CLI's inline table hands back when the user presses Enter: the picked rows' Keys if any are picked, in the order the rows show (not the order picked, nor Key order; picks the view leaves out follow, in Key order), else the focused row's. Esc or `q` hands back none, as does Enter in an empty table; Ctrl-C or a signal hands back none and says the table was interrupted, so the CLI exits 130 (128 and the signal's number). `cli::Selection` in `binnacle-cli` (re-exported by `binnacle-ratatui`), inside `cli::Exit`.
_Avoid_: Choice, result, pick (for the whole)

**Presentation**:
Where the CLI's live table session shows: inline, in a viewport below the prompt at most its height, or full screen, on the alternate screen at the terminal's size. `f` switches between them while it runs, and both show the one Grid, so rows, focus, picks, sort, filters, find and the Layout carry over; back inline it takes the same lines below the prompt. Whichever it ends in, the rows the inline viewport would show stay behind as aligned text. `cli::Presentation` in `binnacle-ratatui`.
_Avoid_: Mode (the Grid's input state), screen, runner (for full screen)

**Fake Table Server**:
`fake-tables` in `binnacle-testkit` (behind the feature of that name): a stand-in for flotillad's table API, serving recorded fixtures or generated tables, and playing a script of live changes (upserts, deletes, resyncs, schema changes, stream ends, slowness and errors) to its watches, for tests in process and for demos as a binary.
_Avoid_: Mock server, stub, test server

### Axes and identity

**Axis**:
A run of items along one dimension, described by a count, a size measure, a Window of Keys, a Scroll Anchor and pins, from which it lays out its Strips. The Grid has two symmetric ones (rows and columns); a chart's band axis is one on its own, driven through the same public API. `AxisState` in `binnacle-core`; the `Axis` enum names which of the Grid's two.
_Avoid_: Dimension, direction

**Position**:
An index along an axis in the Table Source's current order, from zero to the axis count, gapless by definition.
_Avoid_: Visual index, row number, offset

**Key**:
An opaque 64-bit identity the Table Source assigns to a row or column, compared only for equality and used for Grid state that must survive reordering.
_Avoid_: ID, logical index, handle

**Key Interner**:
A Table Source helper that maps the host's own identities (composite or string keys) to Keys without collisions.
_Avoid_: Key hasher, ID map

**Window**:
The span of positions on an axis that the Grid currently needs keys for (the visible range plus overscan), filled in by the Table Source.
_Avoid_: Page, viewport, chunk

**Scroll Anchor**:
The Grid's scroll state on one axis: a Position plus an offset into that item, used instead of an absolute coordinate so huge tables stay precise.
_Avoid_: Scroll offset, scroll position

**Size Override**:
A size set for one item on an axis (by a user resize, auto-size or restored layout) that replaces the axis default size.
_Avoid_: Custom width, stored width

**Gap**:
The gridline thickness between items on an axis, part of the Grid's layout and hit testing.
_Avoid_: Border, padding, gutter

**Header Band**:
The band of headers leading an axis, whose thickness the host sets and the user can drag or fit: the column header band leads the row axis (it runs along the top), and the row-number band leads the column axis (it runs down the left).
_Avoid_: Header row, header column, gutter

**View Spec**:
The declared view a Table Source should present for a whole table, one part per axis, each with a filter and a sort, and a whole-table grouping part (row levels, column levels, values and Slicers, all naming the source's base fields; absent for a plain table); the Grid holds the one the source last applied and the latest one requested.
_Avoid_: View state, query, view model

**View Edit**:
The named cause of a requested View Spec, such as cycling a column's sort, applied by the Grid to the latest requested spec and carried with it as a hint; a Table Source must be correct from the spec alone.
_Avoid_: View change, view event, view command

**Layout**:
The portable, versioned document of how a table is presented, by the Table Source's IDs: its View Spec, a partial order of its items per axis (those listed first, the rest in the source's order), its pins, its Size Overrides, its Header Band thicknesses and its `charts`, each part optional. A source ships one as its default view and a user's saved layout is another, laid over it part by part (the source and area Rungs of the ladder, which shared and instance Rungs extend): each part the user's sets replaces the default's (a user's `charts` the default's whole list), but the order layers per axis and Size Overrides merge per item. Its IDs name every item of their axis, Group Items included. `charts` is a list of Chart Specs, each with an `id` unique in the Layout that keys its live state and a host's placement; the Grid neither restores nor reads them, and a layout read after a restore keeps them (`Layout::keeping`, `readLayout`). It is version 3; versions 1 (less the order) and 2 (less the charts) still read. It reads and writes as JSON (the web's and the Rust crate's alike) or CBOR.
_Avoid_: Saved layout (as a term), view state, preset, profile

**Default View**:
The Layout a server or host ships for a table, which a user's Layout sits on. Under it a Described Table has its generic default Layout (`default_layout`: its Nested columns, its addresses and, where a caption names the row, its key hidden; its caption, or its key without one, and its state columns pinned leading), which is not a Default View; the server's Default View lays over that, and the user's Layout over both, part by part. A Default View names columns by field name and rows by primary-key tuple, when the table has one, so it loads onto any table that has them and skips the names it lacks.
_Avoid_: Preset, template, saved view

**Arrangement**:
The items placed first on an axis, in order, as a restored Layout's order and the header moves the Table Source made since leave them, whether or not they are in view: what a Layout saves as the axis's order.
_Avoid_: Column order (the source's whole order), user order

**Sort Spec**:
The sort part of one axis of a View Spec: the ordered list of items on the other axis (columns, for the rows) and directions to sort by.
_Avoid_: Sort order, remap spec

**Sort Order**:
The one total order every In-Memory Table Source sorts each column by. Nulls are the lowest value: first ascending, last descending. NaN is the greatest number, and all NaNs are equal. Integers compare exactly, signed or unsigned. Byte strings and text compare lexicographically by bytes (for UTF-8, code-point order), with no locale or natural ordering. In a column of Typed Values, invalid values sit between the nulls and the typed values, comparing as text among themselves. Descending reverses the whole order, nulls included. Items that tie on every Sort Spec column break the tie on their Key, ascending in both directions, whether sorted from scratch or merged in after a base change.
_Avoid_: Collation

**Filter Spec**:
The filter part of one axis of a View Spec: which of its items the Table Source keeps, as the parts it holds (the quick filter, a Text Query across the other axis's items, and the Conditions) all keeping an item. An empty Filter Spec keeps every item.
_Avoid_: Filter state, predicate

**Condition**:
One test in a Filter Spec on the value an item has in one item of the other axis (a column, for the rows), such as a Text Query searching that column alone, OneOf (the value is exactly one of those listed, blank among them or not) or a comparison, kept or with `not` inverted. Conditions AND with each other and with the quick filter, and one column may hold several. A Table Source declares per item which kinds it takes, and leaves out of the applied View Spec any it does not.
_Avoid_: Column filter, criterion, rule

**Comparison**:
A Condition comparing the value with a number or a date: equal, not equal, less, at most, greater, at least, or between two (both ends included). A date is an instant in milliseconds since the Unix epoch, UTC; a date without a time is its midnight. An item compares numbers or dates, as its Table Source declares; a blank, a NaN or a value of the other kind never passes, so `not` keeps it, and a comparison of the other kind is left out.
_Avoid_: Range filter, numeric filter, predicate

**Native Condition**:
A Condition holding text in the Table Source's own query language, passed to it unchanged (an SQL source might take `port LIKE 'A%'`). Only a field whose Table Source declares `native` takes one; an adapter shows its text as typed, in `‹ ›`. A Native Condition with no text asks for nothing.
_Avoid_: Raw filter, SQL condition, custom condition

**Distinct Values**:
The values one item of the other axis holds across an axis (a column's values, for the rows), as a Table Source lists them for a checklist: in the item's natural order, each with how many items hold it, blanks apart, narrowed by the filter in force less the item's own Conditions, and capped, saying when there were more. A Described Table lists a column whose values its server sends from them: the server counts them over the `where` clauses that read another field, so while a Condition kept client-side only (a Text Condition, the quick filter, one with no clause) is in force on another item, a count can exceed the rows shown. A null reads `(null)` and an empty string `(empty)`, apart, in the list, in a chip and in a group's label (the null one dim, as a null cell is).
_Avoid_: Unique values, facets

**Text Query**:
Text to look for in the items of the other axis, with whether case matters, whether it is a regex in the Table Source's own syntax, and which items it searches (the shown ones, or named ones). The quick filter is one; a Find Query holds another.
_Avoid_: Search string, pattern, quick filter text

**Find Query**:
What find looks for: a Text Query, and the order find steps through the matching cells (by rows, along each row in turn, or by columns, down each column). The Table Source works out which cells match, the next match from a cell and how many there are; the Grid holds the Find Query and the current match, and draws the matching cells as marks without changing the view.
_Avoid_: Search, find string, highlight query

**Totals**:
Each axis's count before any filter, as the Table Source gives it with the View Spec it applied, so "1,204 of 5,001" can be shown; unknown when the source does not say.
_Avoid_: Unfiltered count, base count

**Unmatched Row**:
A row the Table Source keeps in view after the user's edit stopped the filter keeping it, until the next View Spec it applies (a re-apply asks for the same one again); the source flags it for the rows shown, like find marks, and the adapters draw it dimmed. Changes from the data itself and inserted rows are filtered as they arrive instead. In grouped rows the same rule holds for an edit to a grouping field: the Leaf stays in its old group, dimmed, while every figure the edited row is counted in follows the edit at once (`ContentChanged`), a pivot's cells among them; over an async backend those figures draw pending until it answers. The next View Spec groups the Leaf anew.
_Avoid_: Stale row, held row, edited row (as a term)

### Grouping

**Leaf**:
An item of a grouped axis that is the data itself (a row of the table), keeping the Key it has when the axis is not grouped.
_Avoid_: Detail row, data row, child

**Group Item**:
The Summary Item heading one group of a level: drawn in outline form at its own Position, with an indent and a disclosure mark, opening onto its children. In header form it has no Position (a group with no children to open keeps one) and is drawn as a Header Span instead.
_Avoid_: Group row, group header, parent row

**Subtotal**:
The Summary Item holding a group's figures, placed before or after the group's items or left out, per level; it does not open. Its Outline sits one level below its Group Item, which is its parent. While a group is open and its Subtotal placed, the Group Item draws only its label and count, the figures being the Subtotal's; a closed Group Item carries them itself. A group above the values pseudo-level has one Subtotal per value instead, labelled by its group then its value ("Q1 sum(weight)"), each a Summary Item at its own Key interned from the group's path and the value's identity; closed, such a group shows them (after its Group Item in outline form), and its Group Item draws no figures, as the column Grand Total splits per value and as in Excel.
_Avoid_: Group total, footer row

**Grand Total**:
The Summary Item holding the figures for a whole grouped axis, placed before or after it or left out; at depth 0 with no ancestors. Its Key is a fixed one (`GRAND_TOTAL`), so the Grid pins it to the trailing edge whenever the axis's placement turns to after, before any Window lists it; the user may unpin it, and it stays unpinned while the placement stays after. Not to be confused with Totals, the unfiltered count.
_Avoid_: Total row, overall total

**All Column**:
A column Grand Total, labelled "All". Where the column axis splits the values (the values pseudo-level among its levels) each value has its own All column, a Summary Item at its own Key interned from the value's identity, at the top level with no ancestors, and the Grid pins each to the trailing edge on sight.
_Avoid_: Total column, grand total column

**Pivot**:
A grouping with column levels, or with the values pseudo-level among its row levels: both axes are then the Grouping Layer's, each item a Summary Item and each cell the figure where a row's path and a column's path cross. The innermost groups don't open (there are no Leaves), the columns follow the column Sort Spec and can't be moved, and any change to them is answered with Refiltered (or Reset), never Removed. A group above the values pseudo-level shows no figure of its own: its Subtotals, one per value, carry them. Either axis sorts and filters by the other's Summary Items: the rows by a Pivot Column's figures, the columns by a row's (a comparison on the Grand Total row's figure drops the quarters it fails, HAVING across). A sort term or comparison naming an item the data lacks for now is left out of the applied View Spec; the Grid keeps such a sort term asked for, not applied, while the grouping applied pivots, and it applies again when the item returns.
_Avoid_: Cross-tab, matrix

**Pivot Column**:
A column a Pivot builds from the data: its Key is interned from its path (each column level's field and value, then the value's identity when the columns split the values), so state on it (a Size Override, a pin) survives re-sorting and data changes. In TypeScript, `fromRows` with `pivots: true` gives them negative IDs.

**Path Key**:
A Key the Grouping Layer interns from a path of group values: a Summary Item's or a Pivot Column's. State the Grid holds on one (a Size Override, a pin, a hidden Key, a sort term or condition naming it) survives any change of data and goes when the levels change so its path no longer fits them: the Table Source says which Keys still fit (`fits`), and after each View Spec lands the host asks it of the Grid's held Keys and has the Grid forget the rest, never to come back. A Leaf Key always fits.
_Avoid_: Group key, summary id
_Avoid_: Dynamic column, generated column

**Values Pseudo-Level**:
The level of a grouping that spreads the values along an axis, one item per value, placeable at any depth of either axis. Its path step's field is `VALUES_FIELD` (`null` in TypeScript Outlines) and its value the value's identity: the aggregate over the field ID, "sum(3)", or the aggregate alone, "count()".
_Avoid_: Measures level, data level

**Summary Item**:
Any item a grouped axis shows that the source computes rather than holds: a Group Item, a Subtotal or the Grand Total. Its Key is interned from its path (each level's field and value, outermost first), so state on it survives sorting, filtering and data changes.
_Avoid_: Aggregate row, synthetic row, virtual row

**Outline**:
Where an item sits in a grouped axis, given with each Window item: its kind (Leaf or which Summary Item), its depth, its ancestors' Keys from the outermost Group Item down to its parent, whether it is open, on a Group Item or Subtotal its level's field and value, its path (each ancestor's field and value, outermost first), on a Group Item its span (how many items are shown under it, its Subtotal included; 0 while closed), and its Set Position. The span is what a click on a Group Item's header selects; the path is what its Drill-Down Spec names.
_Avoid_: Tree info, hierarchy, node

**Set Position**:
An item's place among its parent's children, as a tree reads it: its index and the set's size. A group's children are its child groups or Leaves, with its Subtotal first or last where its level places one; the top's are the top groups, with a placed Grand Total first or last. It holds whether or not the parent is open, and in either form. The web's ARIA treegrid reads it as `aria-posinset` and `aria-setsize`. `SetPosition` in code.
_Avoid_: Sibling index

**Collapsed / Expanded**:
The Change Notices for a group closing or opening: `Collapsed { at, n }` hides the `n` items from Position `at`, under the Group Item at `at - 1`, and `Expanded { at, n }` shows `n` there. Position-precise like Removed and Inserted, but the hidden items stay alive: their Size Overrides and pins are kept (the pins dormant), focus and range corners inside pull to the Group Item, picks inside are dropped, and the Scroll Anchor moves to the Group Item. In header form, where no Group Item stands before them, they pull instead to the Subtotal of the deepest group beside the hidden run, and the Scroll Anchor goes there too. A change touching several groups comes as Refiltered.
_Avoid_: Fold, hide (for a group), Removed (for a closed group's items)

**Expand State**:
Which groups of an axis are open, part of the grouping in the View Spec and so saved in layouts: a default depth (how many levels open; 0 shows only the top groups) and `except`, the Group Item Keys the other way, capped like the hidden Keys. Toggling a group adds or removes its Key; setting the depth clears `except`. A Key stays while its path fits the levels and is pruned when the levels change so that it cannot.
_Avoid_: Collapse state, open set, tree state

**Outline Form / Header Form**:
The two ways a grouped axis draws its levels, chosen per axis in the grouping (`form`). Outline form gives each Group Item its own Position, indented in one column; header form gives each level a Tier of the Header Band and each group a Header Span over its items. In header form a closed group shows only its Subtotal, under its span, and an open group's own Subtotal sits after or before its span, labelled in band with the group's value ("Felixstowe total").
_Avoid_: Tabular form, compact form, pivot layout

**Tier**:
One level's slice of a Header Band in header form, laid from the band's outer edge: its thickness the host sets per level (`set_tiers`), levels it gives none sharing what is left. Past the tiers an item's spans take, the band heads the item itself.
_Avoid_: Header row, header level, band column

**Header Span**:
One group drawn in header form: a cell of its level's Tier over the run of neighbouring items under it in one Strip, merged by ancestor Key. A group whose items cross a pinned edge has a span in each Strip; a span clipped by the viewport, the Window or a pinned edge is cut on that side, and its label stays in the part drawn. `HeaderSpan` in code.
_Avoid_: Merged cell, group cell, spanning header

**Pending Toggle**:
A Group Item whose open state a request still due changes: its disclosure mark draws pending (adapters wait about 150 ms first, so a fast source never flickers), and a second toggle before the answer takes the first back.
_Avoid_: Loading group, spinner

**Outline Column**:
The row Header Band of rows grouped in outline form, as a column focus can enter (Left from the first column, or a click on a row header): there the arrows walk the tree (Right opens a closed group or steps to its first child, Left closes an open one or steps to the parent), Enter toggles, `*` opens everything under the focused group, a digit opens the rows to that depth, and Tab leaves for the body. In header form focus sits on a row and a Tier: Right opens the closed span there or steps one Tier in (from the last, to the body), Left closes the open span or steps one Tier out, and Enter, `*` and digits act on the span's group; a click on a Tier focuses it.

Grouped columns, always in header form, have the same keys turned: Up from the first row enters the innermost Tier of the column Header Band over the focused column, where Right opens the closed span or steps one Tier in (from the last, to the body), Left closes the open span or steps one Tier out, Up steps one Tier out, Down leaves for the body, and Enter, `*` and digits act on the columns. A closed column span shows its total column under it. Either band holding focus is the axis's band focus (`band_focused(axis)` in a Snapshot).
_Avoid_: Tree column, row header focus, column header focus

**Pending Item**:
An item of a grouped axis whose Key its Window has not had answered yet, the backend still due: the band draws it pending (a "…" in the loading colour) and its cells loading. The Window answers the items it holds and comes again for the rest.
_Avoid_: Loading row, placeholder row

**Grouping Layer**:
The optional sans-IO module (`binnacle-group`) that answers a grouped View Spec as a Table Source over a backend that only answers Aggregate Queries: it owns the structure, interns Summary Item Keys and holds the open groups and a bounded cache of pages (closed groups and runs of Leaves, least recently read let go first, never those the latest two Windows read), so its memory grows with what the user opens, never with the rows. A closed group takes one Position whether fetched or not, so the axis's length is known before its pages are. Hosts reach it from Rust, from TypeScript through wasm (`groupedSource`) and from C (`binnacle_group_layer_*`).
_Avoid_: Group engine, tree builder, pivot engine

**Aggregate Query**:
One request the Grouping Layer sends its backend, in a batch carrying an id: the groups (values, counts and figures) under one path of a level, or the Leaves of one group, over a range; the figures of a whole group; or where one Leaf is. A Window asks for everything it lacks in one batch. A backend may answer by id in any order, in parts, jointly or with more than asked; a query is done once an answer names it or what was answered covers it, and answers for a batch a newer View Spec superseded are dropped.
_Avoid_: Group query, rollup request

**Value Caption**:
The name of the one value a grouped axis shows, drawn in the corner so the figures need no column label: its aggregate over its field's name, with any parameters after it ("sum(weight)", "quantile(weight, 0.9)"), or the aggregate alone for a count of items. With several values there is none.
_Avoid_: Measure label, value header

**Slicer**:
A Condition in the grouping part of a View Spec on a base field, applied before aggregating (`WHERE`), even on a field not shown, hidden or grouped by. Slicers outlive the levels: a grouping with Slicers and no levels is a plain table, sliced. Adding, replacing and removing one are View Edits. The rows' own Conditions differ: a comparison there on a field a value aggregates acts on the groups by that value's figure (`HAVING`), leaving out a group whose figure fails it and everything under it while the figures above stay; any other Condition acts on the Leaves. A group whose child groups all fail drops out too, Group Item and Subtotal alike: an empty group has nothing to total.
_Avoid_: Pre-filter, where clause

**Bucket**:
What a level on a field may group by instead of its values: a name with parameters, the field's values falling into ranges, each group named by its range's start and only the ranges with rows answered. The standard ones are `interval` over datetimes (an ISO 8601 duration and a Zone's name; the calendar units `P1D`, `P1W` and `P1M` start in local time in that zone, a week on Monday, and a range's start is the first instant whose local time falls in it, which settles a midnight daylight saving skips or repeats) and `width` over numbers (a width and an optional origin). The level's field stays among the columns, its values differing within a group.
_Avoid_: Bin, histogram bucket, time bucket

**Grouping Support**:
What a Table Source declares per field for grouping: whether the rows group by it, whether the columns pivot by it, where its Subtotals may go (before, after, both or neither; off is always allowed), whether it takes Native Conditions, and separately the aggregates it offers over it, each named with its parameters, and the Buckets a level on it may group by, each named with its parameters' names. A count of items needs no field and is always offered. A source declaring no field that groups shows no grouping or Slicer controls. A level, value or Slicer beyond what it supports is left out of the applied View Spec and listed as not applied, so restoring a layout asking for one never fails.
_Avoid_: Pivot capabilities, aggregation support

**Corner Grid**:
Where the two Header Bands meet, as a grid: one row per Tier of the column Header Band, one column per Tier of the row Header Band, each band's own headers taking the last (an axis in outline form, or not grouped, has one, naming every level of the axis). Each Tier names its level's field, the values pseudo-level marked as having none. Adapters draw it in the Tiers layout: the values caption and the values pseudo-level's name on the top row, each column level's name right-aligned in its Tier with an arrow, and the row levels' names along the bottom row, one per level column in header form or joined with `›` in outline form. A click on a level name sorts the axis by its field (`cycle_sort`), as a click on that field's header would; a right-click opens its Grouping Menu. `CornerGrid` in code.
_Avoid_: Top-left corner, pivot corner

**Grouping Menu**:
The menu that changes a grouping where it shows, built on each adapter's column menu. From a column of the table it groups the rows by the column, adds it as a column level, or adds a value over it; from a Pivot Column (for the column level it is a group of) or a level's name in the Corner Grid it removes the level, moves it to the other axis, collapses to it or expands through it, removes a value, adds one, or groups by a base field no level uses. A level joins its axis innermost but for the values pseudo-level, which the grouping keeps innermost on the columns while there are column levels and two or more values, and drops with fewer than two; a field groups one level at most. Removing the last field level of both axes makes the table plain, its values and any values pseudo-level going with it, unless a Slicer remains (the values pseudo-level alone is no level). A line is offered only where the Table Source supports it: `group` for a row level, `pivot` for a column level, and the aggregates it declares over a field for a value (a count of items always). The column chooser lists the fields the rows group by as "grouped": they have left the body.
_Avoid_: Pivot pane, field list

**Drill-Down Spec**:
What activating a Summary Item's cell hands the app with the `Activated` Effect (`DrillDown`): the Slicers in force plus a OneOf for each field and value on the row's and column's paths, picking the Leaves behind the cell. Only a cell whose row or column is a Summary Item carries one; a Leaf's cell carries none and may begin an edit. binnacle builds no drill-down view.
_Avoid_: Detail query, drill-through

**Hidden Match**:
A find match inside a closed group: counted with the others and named apart ("3 of 12, 5 in collapsed groups"), and stepped to as if every group were open. The source answers the step with the match's closed ancestors, and the Grid opens each with an Expand (the Keys staying as ordinary `except` entries) before focusing it. Find matches a Group Item's label, at its level's field, and never the figures, unless the source says it searches them.
In header form, where a group has no Group Item, a match on its label lands on the row that carries the label in the band: the first row of its span when it is open (past its own Subtotal placed before, which sits outside the span), or its Subtotal standing in for it when it is closed. Each label is counted once, and find never answers with an item that cannot be shown: the groups the source names above a match are those that must open to show it, so a Subtotal standing in names only the groups above its own. Focus takes the label in its level's Tier.
_Avoid_: Collapsed match, buried match

**Row Menu Item**:
An item a host adds to a row's menu in an adapter: a name and a label, given per row, so a host can leave them off Summary Items (`RowTarget` in ratatui, the row ID on the web). Choosing one reports the name and the row back to the host (`RowChoice` in ratatui, `onRowItem` on the web); there is no Effect, so the C and wasm boundaries do not carry it. A hook, deprecated by Row Actions (#431): the host gives its own as a host action provider instead. It is removed in the release after.
_Avoid_: Row action, context-menu entry

**Row Action**:
Something a row's menu offers to do with the row, or with the picks the view shows: Invoke (a server's verb for the row's subject kind, or a host's own action) or Open (one of the row's Facets). A Table Source gives a catalogue per table and a host action provider adds its own to it; asked only for the focused row and the picks, when the row menu opens or a key is pressed, each gives each action's availability: available, inapplicable with the failing condition, or broken with the reason, leaving out the actions a row doesn't take. The Grid owns the row menu (`x`, a right-click, the context-menu key), which lists the Open actions, then the source's, then the host's, greyed entries with their reason, each run by its key while the menu is open; it owns the targets, confirming and the parameter form too, and emits `ActionInvoked`. Activate runs the row's default action, else its first available Open action, else emits `Activated`. `RowAction`, `ActionOrigin` and `Availability` in `binnacle-core`. Ruled in #289.
_Avoid_: Command, operation, Row Menu Item (the hook it replaces), verb (for a host's own action or a Facet)

**Action Mark**:
A row's state while a Row Action acts on it, set by the source: pending (drawn after about 150 ms, until the subject's outcome comes, a 202's included) or failed with the reason (until the row next changes, the user dismisses it, or it is invoked again). A verb's `done` clears it; work that goes on after shows in the subject's own state.
_Avoid_: Busy flag, spinner, error row

**Subject Picker**:
A modal second Grid a host shows over the table to fill a Row Action's subject parameter: rows of the parameter's address kind from its `pick_view` table (else the kind's root table), narrowed by its `pick_where` clause, in which `row.subject` is the invoking row's address. A subject field is a text field, sent as typed, and the picker only fills it: Enter fills it with the focused row's subject address, Esc leaves it as it was, and picks made with Space do nothing. Alt+Down (Alt+ArrowDown or a "Pick…" button on the web) emits `PickSubject`, never a move into the field; the form then takes no other input until the host ends the pick with `fill_param` or `pick_cancelled`. A clause naming `row.subject` offers no picker with several targets. The server reads `row.subject` from the watch's `bind.row.subject`. `PickSubject` in `binnacle-core`, `DescribedSource::picker` for its source, `SubjectPicker` in `binnacle-ratatui`, `openSubjectPicker` on the web. Ruled in the #289 addendum.
_Avoid_: Chooser (the hidden-items list), lookup, autocomplete

**Refused Drop**:
A drop target the source turns down as the user drags, with why: between groups (a Leaf moves only within its own group) or a Summary Item (Group Items and totals never move). The adapters draw the drop line in the error colour with a caption, and nothing moves on release. Editing a Summary Item's figures is refused the same way, the edit cancelled.
_Avoid_: Invalid drop, blocked move

### Items and Structure

The shared Presentation model's data side (flotilla-org/wheelhouse#960, #966, #973): a table, the overview and the sidebar are each a Presentation of an Item Source through a Structure. It lives in `binnacle_group::items`.

**Item Source**:
A described set of items that answers grouped queries: its description (each field with its Attribute, the kinds it holds and the field naming each item's kind, and its Relations), its items as a snapshot followed by deltas keyed by stable id (a snapshot plus the deltas since equals a fresh snapshot; a source that no longer has the deltas says so, and the client takes a snapshot again), and the answer to a grouped Query. A server table (`DescribedSource`) and a local source (Wheelhouse's workspace subjects, through `ItemRead`) implement it alike. `ItemSource`, with `ItemStore` the one in memory.
_Avoid_: Data source, provider, model (for the whole)

**Item**:
One thing an Item Source holds, keyed by a stable id (a Key) that view state follows: per field, none, one or several values and a number or date, and per Relation the item it refers to. A Group is drawn as an item too, but is the Structure's, not the source's.
_Avoid_: Row (outside a table), record, entity (for this)

**Relation**:
A field whose values refer to other items: `parent` (the tree a surface shows), `facet-of` (what the item opens), or with none named a reference column. It names the item by its id whether or not the source holds it; a Described Table's row Key is a hash of its primary-key tuple, so a key on its own table or another names the same Key that table gives the row. `Relation` and `RelationField`; a Described Table reads its foreign keys as them.
_Avoid_: Link, foreign key (for the model's term)

**Attribute**:
What a field's values are to a level: categorical (a value from a set) or continuous (a number or a date). A grouping level takes one categorical attribute; a level given a continuous one is not applied. Bucketing and projection, which would translate between them, come later.
_Avoid_: Field type (the wire's), dimension, measure

**Structure**:
What a Presentation shows of an Item Source and in what order: the slicers (a kind filter among them), the levels, the values each group carries, the groups' order and the members' sort. How things look (Layouts, Item Views, Profiles) is never in it, so switching a Profile never hides or moves an item.
_Avoid_: Query (for the whole), view, grouping (for the whole)

**Structure Level**:
One level of a Structure: by field, an item's values in one categorical field, or by relation, the item its Relation refers it to (its parent). Consecutive levels on one relation walk up the tree, the innermost by the parent, the next by the parent's parent; an item whose chain stops short has none there. An ancestor level counts from the other end: the item's ancestor a given depth below the root of its chain (the item itself at its own depth), so items at mixed depths group by the same level of their trees, a project and then a convoy, say. A first-of level takes the groups of the first of its alternatives that places the item: a local grouping if the item has one, else its tree. `GroupBy`.
_Avoid_: Tier (a Header Band's), depth

**Category order**:
An optional list of values for a categorical Structure level (`GroupBy::OrderedField`). In ascending key order the listed values come first, then unlisted values in key order. Descending reverses ordinary keys. Mixed and overflow remain last. The first-value policy chooses the earliest listed value present, falling back to the source's first if none are listed. Reversing the display order does not change membership. A first-of alternative uses the list for choosing a value, while the combined level still sorts by its own keys.

**Value Policy**:
What a by-field level does with an item holding several values there, `each` (the default: a copy in the group of each value), `mixed` (one group of such items) or `first`; and with an item holding none, at any level, `overflow` (the default: an N/A group, sorted last, after the mixed group) or `hide` (in no group, counted as hidden). `Several` and `Missing`.
_Avoid_: Multi-value mode, null handling

**Group**:
One group of a Structure Level in a grouped response: its key (a value, a parent item, mixed or overflow), its count of items (each once), its figures over them and its Narrowed Source. Group counts include copies, so siblings' counts may sum past their parent's; the parent's totals count distinct ids, with how many items no group holds (hidden) and how many several do (copies).
_Avoid_: Group Item (a grouped Grid's Summary Item), bucket, cluster

**Narrowed Source**:
A Group's members, as the query the response links it to: the same Structure narrowed through the group's key. Followed, it answers the next level's Groups, or past the last level a page of the group's members in the Structure's sort; members open lazily and page on their own. Clients follow these links and never build a query. `Group::members`, a `Query`.
_Avoid_: Drill-down (a Grid cell's), child query, subquery

**Membership**:
Where one Item belongs under a Structure, as the keys of each applied level. The same item can belong to several groups at a level. A hidden child still counts in its parent. Test a Narrowed Source's path without paging in members or materialising every combination of keys. Recompute on a change of Structure or source facts. A Profile change leaves membership alone. See `binnacle_group::items::membership`.

**Grouping Engine**:
The one in-memory implementation of grouped queries (`binnacle_group::items::answer`), over any items read through `ItemRead`: `ItemStore`, a small table (`GroupedMemory::query`, which a Described Table answers through) and a host's own store. Its figures are the In-Memory Table Source's own aggregate arithmetic.
_Avoid_: Group engine (for the Grouping Layer), aggregator

**Rung**:
One step of the layering ladder a Layout is laid up: built-in (a kind's or a Layout's), source (a server's Default View), shared (a team's, then a project's), area (a Presentation level's, or a user's saved Layout) and instance (one group's or item's own). Each rung lays over those below field by field as `Layout::layered` lays two (`Layout::ladder` over `Rungs`); a Described Table's generic default Layout is under its built-in rung (`presentation_ladder`).
_Avoid_: Layer (for one step), level, precedence

### Inside an In-Memory Table Source

**In-Memory Table Source**:
The shared Table Source implementation for simple sources: it holds no cell data, only the Remap and the machinery to sort, filter and move from keys and results the host feeds it. In Rust it is `InMemoryTableSource`, and `MemorySource<R>` is its type name when wrapped with closures over the host's rows; both type names are fine in code and prose about code.
_Avoid_: Memory source (as a prose term), default source, engine

**Logical Index**:
The index of a base row or column in the host's data, as an In-Memory Table Source tracks it; never seen by the Grid.
_Avoid_: Base index, storage index

**Remap**:
An In-Memory Table Source's mapping from Position to Logical Index, produced by its sort, filter and moves.
_Avoid_: Permutation, view mapping
