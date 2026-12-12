// Effects as `WebGrid.poll_effects()` returns them: plain tagged objects with
// Keys as `bigint`. The union is hand-written against
// `crates/binnacle-wasm/src/effect.rs`; the agreement tests keep them in step.

import type { AxisName, PinEdge } from "./codes";
import type { SubjectPick } from "./picker";
import type { AggregateValue, GroupedAxis } from "./source";
import type { FindMatch, KeyedCondition, KeyedFindQuery, KeyedTextQuery, KeyedViewSpec, SortColumn } from "./snapshot";

type Stamped<T> = T & { generation: number };

/** Positions `start..end`. */
export interface Run {
  start: number;
  end: number;
}

/** The cause of a requested View Spec, a hint: the spec alone is the request. `Other` is one this build does not know. */
export type KeyedViewEdit =
  | { type: "CycleSort"; axis: AxisName; key: bigint; multi: boolean }
  | { type: "SetQuickFilter"; axis: AxisName; query: KeyedTextQuery | null }
  /** The host asked for a whole View Spec. */
  | { type: "Replace" }
  /** Items of `axis` were shown or hidden, so a quick filter searching the shown ones asks again. */
  | { type: "ShownChanged"; axis: AxisName }
  | { type: "AddCondition"; axis: AxisName; condition: KeyedCondition }
  /** The first condition of `axis` equal to `condition` was removed. */
  | { type: "RemoveCondition"; axis: AxisName; condition: KeyedCondition }
  /** The first condition of `axis` equal to `from` became `to`, in place. */
  | { type: "ReplaceCondition"; axis: AxisName; from: KeyedCondition; to: KeyedCondition }
  /** The user asked for the same View Spec again, so rows their edits left unmatched are filtered. */
  | { type: "Reapply" }
  /** These items of `axis` were hidden, beside any hidden already. */
  | { type: "Hide"; axis: AxisName; keys: bigint[] }
  /** These hidden items of `axis` were shown again. */
  | { type: "Show"; axis: AxisName; keys: bigint[] }
  /** `axis` was grouped by the base field `field` as its innermost level. */
  | { type: "Group"; axis: AxisName; field: bigint }
  /** Every level of `axis` was removed. */
  | { type: "Ungroup"; axis: AxisName }
  /** The group of `axis` headed by the Group Item `key` was opened, or closed. */
  | { type: "Expand"; axis: AxisName; key: bigint }
  | { type: "Collapse"; axis: AxisName; key: bigint }
  /** The group headed by `key` was opened with every group under it the Grid knows. */
  | { type: "ExpandAll"; axis: AxisName; key: bigint }
  /** Every group of `axis` was opened to `depth` levels, its exceptions cleared. */
  | { type: "ExpandTo"; axis: AxisName; depth: number | "all" }
  /** `condition` was added to the grouping's slicers, which filter the base rows before aggregating. */
  | { type: "AddSlicer"; condition: KeyedCondition }
  /** The first slicer equal to `condition` was removed. */
  | { type: "RemoveSlicer"; condition: KeyedCondition }
  /** The first slicer equal to `from` became `to`, in place. */
  | { type: "ReplaceSlicer"; from: KeyedCondition; to: KeyedCondition }
  /** `axis` was drawn in `form`: an outline column, or spanning headers. */
  | { type: "SetForm"; axis: AxisName; form: GroupedAxis["form"] }
  /** The level of `axis` grouping by `field` was removed, or moved to the other axis; `null` is the values pseudo-level. */
  | { type: "RemoveLevel"; axis: AxisName; field: bigint | null }
  | { type: "MoveLevel"; axis: AxisName; field: bigint | null }
  /** `value` joined the values, after the others, or left them. */
  | { type: "AddValue"; value: AggregateValue<bigint> }
  | { type: "RemoveValue"; value: AggregateValue<bigint> }
  | { type: "Other" };

export type Effect = Stamped<
  | { type: "TextTyped"; text: string }
  /** On a Summary Item's cell, `drillDown` lists the conditions picking out the base rows under it: the slicers, then a OneOf per group on its path. */
  | { type: "Activated"; row: bigint; col: bigint; drillDown: KeyedCondition[] | null }
  /** Copy the cells where the items at `rows` cross those at `cols` (runs of Positions in drawn order); a grouped axis's labels lead with `rowLabels` or `colLabels`. */
  | { type: "CopyRequested"; rows: Run[]; cols: Run[]; rowLabels: boolean; colLabels: boolean }
  | { type: "EditRequested"; row: bigint; col: bigint }
  | { type: "EditCancelled"; row: bigint; col: bigint }
  | { type: "FocusChanged"; row: bigint; col: bigint }
  | { type: "SelectionChanged" }
  | { type: "ViewRequested"; spec: KeyedViewSpec; edit: KeyedViewEdit }
  | { type: "Locate"; axis: AxisName; key: bigint }
  | { type: "SizeChanged"; axis: AxisName; key: bigint; size: number }
  | { type: "AutoSizeRequested"; axis: AxisName; key: bigint }
  /** The Keys pinned to `edge` of `axis` are now `keys`, in pin order, dormant pins included. */
  | { type: "PinsChanged"; axis: AxisName; edge: PinEdge; keys: bigint[] }
  | { type: "BandSizeChanged"; axis: AxisName; thickness: number }
  | { type: "BandAutoSizeRequested"; axis: AxisName }
  | { type: "MoveRequested"; axis: AxisName; keys: bigint[]; to: number }
  /** The Find Query changed, or find closed (`null`): fetch the marks and the count again. */
  | { type: "FindRequested"; query: KeyedFindQuery | null }
  /** Find the next or previous match of `query` from `from` (or the start or end) and answer `find_stepped`. */
  | { type: "FindStepRequested"; query: KeyedFindQuery; from: FindMatch | null; direction: "next" | "previous" }
  /** The row menu opened, or Activate was pressed, on `rows`: answer each with `row_actions_answered`, per origin with a catalogue. */
  | { type: "RowActionsRequested"; rows: bigint[] }
  /** The user ran the Row Action `action` on `rows`, with its form's `values` by parameter name. */
  | { type: "ActionInvoked"; action: string; rows: bigint[]; values: Record<string, string | number | boolean> }
  /** The user dismissed the Failed Action Mark of `row`: the Table Source clears it with `set_action_mark`. */
  | { type: "ActionMarkDismissed"; row: bigint }
  /** Open a Facet of `subject` by running `opening`: a recipe with its endpoint fields, or a command line, without a shell. */
  | { type: "FacetOpened"; subject: FacetSubject | null; presentation: string | null; opening: FacetOpening }
  /** A verb's run named the subject at address `subject` to open. */
  | { type: "Opened"; subject: string }
  /** Fill parameter `param` of `action` from the Subject Picker, then end the pick with `fill_param` or `pick_cancelled`. */
  | ({ type: "PickSubject" } & SubjectPick)
  /** What the run `invocation` of verb `action` gave for `subject`: `result`, the JSON the server sent. */
  | { type: "ActionResult"; action: string; invocation: string; subject: string; result: string }
>;

/** What a Facet opens: the row's subject, or a related row's key fields as name and value pairs. */
export type FacetSubject =
  | { kind: "address"; address: string }
  | { kind: "related"; resource: string | null; fields: [string, string][] };

/** What the host runs to open a Facet. */
export type FacetOpening =
  | { kind: "endpoint"; recipe: string; fields: Record<string, string> }
  | { kind: "command"; argv: string[] };

export type EffectType = Effect["type"];

type Field =
  | "string"
  | "number"
  | "boolean"
  | "key"
  | "axis"
  | "edge"
  | "keys"
  | "view"
  | "edit"
  | "find"
  | "find?"
  | "from"
  | "direction"
  | "conditions?"
  | "runs"
  | "values"
  | "string?"
  | "subject?"
  | "opening";

const FIELDS: { [T in EffectType]: Record<string, Field> } = {
  TextTyped: { text: "string" },
  Activated: { row: "key", col: "key", drillDown: "conditions?" },
  CopyRequested: { rows: "runs", cols: "runs", rowLabels: "boolean", colLabels: "boolean" },
  EditRequested: { row: "key", col: "key" },
  EditCancelled: { row: "key", col: "key" },
  FocusChanged: { row: "key", col: "key" },
  SelectionChanged: {},
  ViewRequested: { spec: "view", edit: "edit" },
  Locate: { axis: "axis", key: "key" },
  SizeChanged: { axis: "axis", key: "key", size: "number" },
  AutoSizeRequested: { axis: "axis", key: "key" },
  PinsChanged: { axis: "axis", edge: "edge", keys: "keys" },
  BandSizeChanged: { axis: "axis", thickness: "number" },
  BandAutoSizeRequested: { axis: "axis" },
  MoveRequested: { axis: "axis", keys: "keys", to: "number" },
  FindRequested: { query: "find?" },
  FindStepRequested: { query: "find", from: "from", direction: "direction" },
  RowActionsRequested: { rows: "keys" },
  ActionInvoked: { action: "string", rows: "keys", values: "values" },
  ActionMarkDismissed: { row: "key" },
  FacetOpened: { subject: "subject?", presentation: "string?", opening: "opening" },
  Opened: { subject: "string" },
  PickSubject: {
    action: "string",
    param: "string",
    kind: "string",
    view: "string?",
    where: "string?",
    subject: "string?",
  },
  ActionResult: { action: "string", invocation: "string", subject: "string", result: "string" },
};

function isStrings(v: unknown): v is string[] {
  return Array.isArray(v) && v.every((s) => typeof s === "string");
}

function isFacetSubject(v: unknown): v is FacetSubject {
  if (!isRecord(v)) return false;
  if (v.kind === "address") return typeof v.address === "string";
  const pairs = Array.isArray(v.fields) && v.fields.every((f) => isStrings(f) && f.length === 2);
  return v.kind === "related" && (v.resource === null || typeof v.resource === "string") && pairs;
}

function isFacetOpening(v: unknown): v is FacetOpening {
  if (!isRecord(v)) return false;
  if (v.kind === "command") return isStrings(v.argv);
  return v.kind === "endpoint" && typeof v.recipe === "string" && isRecord(v.fields) && isStrings(Object.values(v.fields));
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null;
}

function isSortColumn(v: unknown): v is SortColumn {
  return isRecord(v) && typeof v.key === "bigint" && (v.direction === "ascending" || v.direction === "descending");
}

function isTextQuery(v: unknown): v is KeyedTextQuery {
  if (!isRecord(v)) return false;
  const searches = v.searches === null || (Array.isArray(v.searches) && v.searches.every((k) => typeof k === "bigint"));
  return typeof v.text === "string" && typeof v.caseSensitive === "boolean" && typeof v.regex === "boolean" && searches;
}

function isAxis(v: unknown): v is AxisName {
  return v === "rows" || v === "cols";
}

function isFindQuery(v: unknown): v is KeyedFindQuery {
  return isRecord(v) && isTextQuery(v.query) && isAxis(v.by);
}

function isFindMatch(v: unknown): v is FindMatch {
  return isRecord(v) && typeof v.row === "bigint" && typeof v.col === "bigint";
}

const COMPARE_OPS = new Set(["equal", "notEqual", "less", "atMost", "greater", "atLeast"]);

function isScalar(v: unknown): boolean {
  return isRecord(v) && (v.type === "number" || v.type === "date") && typeof v.value === "number";
}

function isComparison(v: unknown): boolean {
  if (!isRecord(v)) return false;
  if (v.op === "between") return isScalar(v.low) && isScalar(v.high);
  return COMPARE_OPS.has(v.op as string) && isScalar(v.value);
}

function isCondition(v: unknown): v is KeyedCondition {
  if (!isRecord(v) || typeof v.key !== "bigint" || typeof v.not !== "boolean" || !isRecord(v.kind)) return false;
  const listed = (values: unknown) =>
    Array.isArray(values) && values.every((t) => t === null || typeof t === "string");
  return (
    (v.kind.type === "Text" && isTextQuery(v.kind.query)) ||
    (v.kind.type === "OneOf" && listed(v.kind.values)) ||
    (v.kind.type === "Compare" && isComparison(v.kind.comparison)) ||
    (v.kind.type === "Native" && typeof v.kind.text === "string") ||
    v.kind.type === "Other"
  );
}

function isAxisView(v: unknown): boolean {
  if (!isRecord(v) || !isRecord(v.filter)) return false;
  const quick = v.filter.quick === null || isTextQuery(v.filter.quick);
  const conditions = Array.isArray(v.filter.conditions) && v.filter.conditions.every(isCondition);
  const sorted = Array.isArray(v.sort) && v.sort.every(isSortColumn);
  return quick && conditions && sorted && isKeys(v.hidden);
}

function isKeys(v: unknown): v is bigint[] {
  return Array.isArray(v) && v.every((k) => typeof k === "bigint");
}

const PLACEMENT = ["before", "after", "off"];

function isBucket(v: unknown): boolean {
  // wasm leaves out an empty `params`.
  if (!isRecord(v) || typeof v.name !== "string") return false;
  return v.params === undefined || (Array.isArray(v.params) && v.params.every((p) => typeof p === "string"));
}

function isLevel(v: unknown): boolean {
  if (!isRecord(v)) return false;
  if (v.values === true) return true;
  return typeof v.field === "bigint" && PLACEMENT.includes(v.subtotal as string) && (v.bucket === undefined || isBucket(v.bucket));
}

function isGroupedAxis(v: unknown): boolean {
  if (!isRecord(v) || !isRecord(v.expand)) return false;
  const depth = v.expand.depth === "all" || typeof v.expand.depth === "number";
  const form = v.form === "outline" || v.form === "header";
  return PLACEMENT.includes(v.grandTotal as string) && form && depth && isKeys(v.expand.except);
}

function isValue(a: unknown): boolean {
  return (
    isRecord(a) &&
    (a.field === null || typeof a.field === "bigint") &&
    typeof a.aggregate === "string" &&
    (a.params === undefined || (Array.isArray(a.params) && a.params.every((p) => typeof p === "string")))
  );
}

function isGrouping(v: unknown): boolean {
  if (v === null) return true;
  if (!isRecord(v) || !Array.isArray(v.rowLevels) || !Array.isArray(v.colLevels)) return false;
  const values = Array.isArray(v.values) && v.values.every(isValue);
  const slicers = Array.isArray(v.slicers) && v.slicers.every(isCondition);
  const levels = v.rowLevels.every(isLevel) && v.colLevels.every(isLevel);
  return levels && values && slicers && isGroupedAxis(v.rowAxis) && isGroupedAxis(v.colAxis);
}

function isEdit(v: unknown): v is KeyedViewEdit {
  if (!isRecord(v)) return false;
  switch (v.type) {
    case "CycleSort":
      return isAxis(v.axis) && typeof v.key === "bigint" && typeof v.multi === "boolean";
    case "SetQuickFilter":
      return isAxis(v.axis) && (v.query === null || isTextQuery(v.query));
    case "ShownChanged":
      return isAxis(v.axis);
    case "AddCondition":
    case "RemoveCondition":
      return isAxis(v.axis) && isCondition(v.condition);
    case "ReplaceCondition":
      return isAxis(v.axis) && isCondition(v.from) && isCondition(v.to);
    case "Hide":
    case "Show":
      return isAxis(v.axis) && isKeys(v.keys);
    case "Group":
      return isAxis(v.axis) && typeof v.field === "bigint";
    case "Ungroup":
      return isAxis(v.axis);
    case "Expand":
    case "Collapse":
    case "ExpandAll":
      return isAxis(v.axis) && typeof v.key === "bigint";
    case "ExpandTo":
      return isAxis(v.axis) && (v.depth === "all" || (typeof v.depth === "number" && Number.isInteger(v.depth) && v.depth >= 0));
    case "AddSlicer":
    case "RemoveSlicer":
      return isCondition(v.condition);
    case "ReplaceSlicer":
      return isCondition(v.from) && isCondition(v.to);
    case "SetForm":
      return isAxis(v.axis) && (v.form === "outline" || v.form === "header");
    case "RemoveLevel":
    case "MoveLevel":
      return isAxis(v.axis) && (v.field === null || typeof v.field === "bigint");
    case "AddValue":
    case "RemoveValue":
      return isValue(v.value);
    case "Replace":
    case "Reapply":
    case "Other":
      return true;
    default:
      return false;
  }
}

function fits(field: Field, v: unknown): boolean {
  switch (field) {
    case "string":
      return typeof v === "string";
    case "number":
      return typeof v === "number";
    case "boolean":
      return typeof v === "boolean";
    case "conditions?":
      return v === null || (Array.isArray(v) && v.every(isCondition));
    case "runs":
      return Array.isArray(v) && v.every((r) => isRecord(r) && typeof r.start === "number" && typeof r.end === "number");
    case "values":
      return isRecord(v) && Object.values(v).every((x) => ["string", "number", "boolean"].includes(typeof x));
    case "key":
      return typeof v === "bigint";
    case "axis":
      return v === "rows" || v === "cols";
    case "edge":
      return v === "leading" || v === "trailing";
    case "keys":
      return isKeys(v);
    case "view":
      return isRecord(v) && isAxisView(v.rows) && isAxisView(v.cols) && isGrouping(v.grouping);
    case "edit":
      return isEdit(v);
    case "find":
      return isFindQuery(v);
    case "find?":
      return v === null || isFindQuery(v);
    case "from":
      return v === null || isFindMatch(v);
    case "direction":
      return v === "next" || v === "previous";
    case "string?":
      return v === null || typeof v === "string";
    case "subject?":
      return v === null || isFacetSubject(v);
    case "opening":
      return isFacetOpening(v);
  }
}

/** Whether `v` is an Effect of a known type with every field it needs. */
export function isEffect(v: unknown): v is Effect {
  if (typeof v !== "object" || v === null) return false;
  const e = v as Record<string, unknown>;
  if (typeof e.type !== "string" || !Object.hasOwn(FIELDS, e.type)) return false;
  if (typeof e.generation !== "number") return false;
  const fields = FIELDS[e.type as EffectType];
  return Object.entries(fields).every(([name, field]) => fits(field, e[name]));
}
