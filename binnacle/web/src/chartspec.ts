// A Chart Spec as a Layout holds it (`charts`) or a host opens one alone:
// its type, its channels naming fields by column ID, an optional filter in
// the View Spec's filter form, and its drawing choices in `options`. The
// Rust `binnacle-layout` crate reads and writes the same JSON
// (`binnacle_layout::chart`), and `crates/binnacle-layout/layout.schema.json`
// is its schema. Every channel may be left out: opening a spec fills them
// from the schema, and saving writes them back.

import type { AggregateValue, Bucket, FilterSpec } from "./source";

/** A channel naming a field by its column ID. */
export interface ChartField<Id> {
  field: Id;
}

/**
 * A colour for a label (the Stable Text a legend shows): `#rrggbb` for
 * both themes, a light and a dark one, a level's name (`ok`, `warn`,
 * `critical`, `neutral`) or a palette index from 0 to 5.
 */
export type ChartColor = string | number | { light: string; dark: string };

/** Drawing choices every type takes: colours by label, ahead of every other colour rule. */
export interface ChartOptions {
  colors?: Record<string, ChartColor>;
}

/** The time shown by default: the last ISO 8601 duration up to now, or a fixed range in milliseconds since the epoch, `to` after `from` (the Rust reader refuses one that runs backwards). Left out, all rows. */
export type ChartWindow = { last: string } | { from: number; to: number };

interface ChartBase<Id> {
  /** Unique in a Layout, keying the chart's live state and a host's placement; a spec alone needs none. */
  id?: string;
  filter?: FilterSpec<Id>;
}

/** Aggregates `y` of each category `x`, split by an optional `series`. */
export interface BarChartSpec<Id> extends ChartBase<Id> {
  type: "bar";
  x?: ChartField<Id>;
  y?: AggregateValue<Id>[];
  series?: ChartField<Id>;
  options?: ChartOptions;
}

/** One number: an aggregate. */
export interface StatChartSpec<Id> extends ChartBase<Id> {
  type: "stat";
  value?: AggregateValue<Id>;
  options?: ChartOptions;
}

/** Aggregates against a range, one gauge each or one per `label`. */
export interface GaugeChartSpec<Id> extends ChartBase<Id> {
  type: "gauge";
  value?: AggregateValue<Id>[];
  label?: ChartField<Id>;
  options?: ChartOptions & { style?: "gauge" | "bar-gauge"; min?: number; max?: number };
}

/** A time series measure, and how a bucket with no rows draws. */
export interface ChartMeasure<Id> extends AggregateValue<Id> {
  fill?: "zero" | "gap" | "previous";
}

/** Measures `y` over a time `x`, bucketed (or raw, with no bucket), split by an optional `series`. */
export interface TimeSeriesChartSpec<Id> extends ChartBase<Id> {
  type: "time-series";
  x?: ChartField<Id> & { bucket?: Bucket };
  y?: ChartMeasure<Id>[];
  series?: ChartField<Id>;
  window?: ChartWindow;
  options?: ChartOptions & {
    style?: "line" | "area" | "points" | "bars";
    stack?: boolean;
    detail?: "auto" | "rows" | "buckets";
  };
}

/** The counts of a number `value`'s bins, of a width or about a count of them, split by an optional `series`. */
export interface HistogramChartSpec<Id> extends ChartBase<Id> {
  type: "histogram";
  value?: ChartField<Id> & { bins?: { width: number } | { count: number } };
  series?: ChartField<Id>;
  options?: ChartOptions;
}

/** Each entity `row`'s `state` over time, its current run starting at `time`, with an optional `end`. */
export interface StateTimelineChartSpec<Id> extends ChartBase<Id> {
  type: "state-timeline";
  time?: ChartField<Id>;
  row?: ChartField<Id>;
  state?: ChartField<Id>;
  end?: ChartField<Id>;
  window?: ChartWindow;
  options?: ChartOptions;
}

/** What a chart shows, by column ID. A type, channel or option not listed here is an error to the Rust reader. */
export type ChartSpec<Id> =
  | BarChartSpec<Id>
  | StatChartSpec<Id>
  | GaugeChartSpec<Id>
  | TimeSeriesChartSpec<Id>
  | HistogramChartSpec<Id>
  | StateTimelineChartSpec<Id>;
