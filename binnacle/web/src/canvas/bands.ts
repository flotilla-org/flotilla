// The header bands: column headers along the top, row numbers down the left,
// and the corner where they meet.

import { VALUES_FIELD, type AxisName } from "../codes";
import type { Outline } from "../source";
import { itemSpan, type HeaderPlacement, type KeyedOutline, type Rect, type Snapshot, type SortDirection } from "../snapshot";
import { PAD, clip, summaryStyle, type PaintContext } from "./context";
import { markBeat, paintShimmer } from "./pending";

/** The sort marker's triangle, CSS px. */
const MARKER = 7;
/** Room a sorted header keeps for its marker (and its place in a multi-column sort). */
export const MARKED = MARKER + 14;
/** The column menu's button at a header's right end (a row menu's at its left), CSS px square, and the funnel drawn in it. */
const BUTTON = 18;
const FUNNEL = 10;
/** A grouped row band's indent per level, and the room its disclosure mark takes, CSS px. */
const INDENT = 14;
const DISCLOSURE = 14;

/** How far an outlined row's label starts past the band's padding: its indent and any disclosure mark's room. */
export function outlineInset(outline: KeyedOutline): number {
  return outline.depth * INDENT + (outline.kind === "grandTotal" ? 0 : DISCLOSURE);
}

/** Whether a header's item can be filtered by, so its menu's button draws a funnel. */
function filters(h: HeaderPlacement): boolean {
  return h.support.text !== null || h.support.compare !== null;
}

/**
 * Whether a header shows its menu's button: a menu is mounted for its band
 * and its item can be filtered by, or (on the rows) the menu has the host's
 * items for it (`rowItems`).
 */
export function hasFilterButton(filterButtons: boolean, h: HeaderPlacement, rowItems?: ((key: bigint) => boolean) | null): boolean {
  return filterButtons && h.key !== null && (filters(h) || (rowItems?.(h.key) ?? false));
}

/**
 * Where a header's menu button sits: square, centred across the band, at a
 * column header's right end or a row header's left end (clear of its
 * right-aligned label).
 */
export function filterButtonRect(band: AxisName, h: HeaderPlacement): Rect {
  const size = Math.min(BUTTON, h.rect.height);
  const x = band === "cols" ? h.rect.x + h.rect.width - 3 - size : h.rect.x + 3;
  return { x, y: h.rect.y + (h.rect.height - size) / 2, width: size, height: size };
}

/** The room a filtered row's plain mark takes from its label. */
const MARK_ROOM = FUNNEL + 3;

/**
 * The most room a row header's button or filter mark can take from its
 * label: the button's while hovered, if a row menu is mounted; else the
 * plain mark's, if the columns can be filtered by the row (or already are).
 */
export function rowFilterRoom(filterButtons: boolean, h: HeaderPlacement, rowItems?: ((key: bigint) => boolean) | null): number {
  if (hasFilterButton(filterButtons, h, rowItems)) return Math.min(BUTTON, h.rect.height) + 3;
  const { filtered, notApplied, pending } = h.filter;
  const filterable = h.support.text !== null || h.support.oneOf;
  return filterable || filtered || notApplied || pending ? MARK_ROOM : 0;
}

/**
 * How a header shows the conditions that read its item (the rows' for a
 * column header, the columns' for a row header): filtered (where the latest
 * request leaves it) and whether that is pending.
 */
function filterMark(s: Snapshot, band: AxisName, h: HeaderPlacement): { filtered: boolean; pending: boolean } {
  // A condition asked for and not applied marks the header too.
  if (!h.filter.pending) return { filtered: h.filter.filtered || h.filter.notApplied, pending: false };
  // A pending change shows where it is going, faded.
  const filtered = band === "cols" ? "rows" : "cols";
  const requested = s.requestedView?.[filtered].filter.conditions.some((c) => c.key === h.key) ?? false;
  return { filtered: requested, pending: true };
}

function funnel(ctx: CanvasRenderingContext2D, cx: number, cy: number, size: number): void {
  const half = size / 2;
  ctx.beginPath();
  ctx.moveTo(cx - half, cy - half * 0.8);
  ctx.lineTo(cx + half, cy - half * 0.8);
  ctx.lineTo(cx + half * 0.2, cy + half * 0.1);
  ctx.lineTo(cx + half * 0.2, cy + half * 0.9);
  ctx.lineTo(cx - half * 0.2, cy + half * 0.6);
  ctx.lineTo(cx - half * 0.2, cy + half * 0.1);
  ctx.closePath();
}

/** Three dots across the middle of `r`: the button of a row menu that only has the host's items. */
function dots(ctx: CanvasRenderingContext2D, r: Rect): void {
  const cy = r.y + r.height / 2;
  ctx.beginPath();
  for (const dx of [-4, 0, 4]) {
    ctx.moveTo(r.x + r.width / 2 + dx + 1.5, cy);
    ctx.arc(r.x + r.width / 2 + dx, cy, 1.5, 0, 2 * Math.PI);
  }
}

/**
 * The column menu's button, or (with no menu mounted) a plain mark on a
 * filtered column. With a menu, an unfiltered column's funnel is a faint
 * outline, brighter while hovered, and a filtered one is solid on a tinted
 * square; without one, a filtered column's funnel is small and solid in the
 * header's text colour. A pending change shows faded; a condition the Table
 * Source did not apply, in the error colour. A row header, short of room,
 * shows the button only while hovered, else just the plain mark if
 * filtered. Returns the room it took.
 */
function paintFilter(p: PaintContext, band: AxisName, h: HeaderPlacement): number {
  const { ctx, s, theme } = p;
  const mark = filterMark(s, band, h);
  const button = hasFilterButton(p.filterButtons[band], h, band === "rows" ? p.rowItems : null) && (band === "cols" || h.hovered);
  if (!button && !mark.filtered) return 0;
  const r = filterButtonRect(band, h);
  // A row header's plain mark hugs its left edge.
  const compact = band === "rows" && !button;
  const cx = compact ? r.x + FUNNEL / 2 : r.x + r.width / 2;
  const cy = r.y + r.height / 2;
  ctx.save();
  if (mark.pending) ctx.globalAlpha = 0.4;
  const colour = h.filter.notApplied ? theme.error : theme.sortMarker;
  if (!button) {
    ctx.fillStyle = h.filter.notApplied ? theme.error : theme.header.color;
    funnel(ctx, cx, cy, FUNNEL - 2);
    ctx.fill();
  } else if (mark.filtered) {
    ctx.fillStyle = colour;
    ctx.globalAlpha *= 0.16;
    ctx.beginPath();
    ctx.roundRect(r.x, r.y, r.width, r.height, 4);
    ctx.fill();
    ctx.globalAlpha /= 0.16;
    funnel(ctx, cx, cy, FUNNEL);
    ctx.fill();
  } else if (!filters(h)) {
    ctx.fillStyle = h.hovered ? theme.headerHovered.color : theme.loading;
    dots(ctx, r);
    ctx.fill();
  } else {
    ctx.strokeStyle = h.hovered ? theme.headerHovered.color : theme.loading;
    ctx.lineWidth = 1.2;
    ctx.lineJoin = "round";
    funnel(ctx, cx, cy, FUNNEL);
    ctx.stroke();
  }
  ctx.restore();
  return compact ? MARK_ROOM : r.width + 3;
}

/**
 * The direction to mark a header with, and whether it is only requested so
 * far: a column header shows the rows' sort, a row header the columns'.
 */
function marker(
  s: Snapshot,
  h: HeaderPlacement,
  sorted: AxisName,
): { direction: SortDirection; place: number; pending: boolean; multi: boolean } | null {
  if (h.sort.pending) {
    const sort = s.requestedView?.[sorted].sort ?? [];
    const index = sort.findIndex((c) => c.key === h.key);
    const requested = sort[index];
    // A pending removal shows nothing; a pending change shows where it is going.
    return requested ? { direction: requested.direction, place: index, pending: true, multi: sort.length > 1 } : null;
  }
  const multi = s.appliedView[sorted].sort.length > 1;
  return h.sort.applied && { direction: h.sort.applied.direction, place: h.sort.applied.index, pending: false, multi };
}

function paintMarker(
  p: PaintContext,
  h: HeaderPlacement,
  mark: NonNullable<ReturnType<typeof marker>>,
  inset: number,
): void {
  const { ctx, theme } = p;
  const right = h.rect.x + h.rect.width - Math.max(PAD, inset + 2);
  const y = h.rect.y + h.rect.height / 2;
  ctx.save();
  if (mark.pending) ctx.globalAlpha = 0.4;
  ctx.fillStyle = theme.sortMarker;
  const { multi } = mark;
  const x = multi ? right - 8 - MARKER : right - MARKER;
  const half = MARKER / 2;
  ctx.beginPath();
  if (mark.direction === "ascending") {
    ctx.moveTo(x, y + half * 0.6);
    ctx.lineTo(x + MARKER, y + half * 0.6);
    ctx.lineTo(x + half, y - half * 0.6);
  } else {
    ctx.moveTo(x, y - half * 0.6);
    ctx.lineTo(x + MARKER, y - half * 0.6);
    ctx.lineTo(x + half, y + half * 0.6);
  }
  ctx.fill();
  if (multi) {
    ctx.font = `600 9px ${theme.headerFont.replace(/^.*?px\s*/, "")}`;
    ctx.textAlign = "right";
    ctx.fillText(String(mark.place + 1), right, y);
  }
  ctx.restore();
}

/** Whether `outline` is of a group whose value is null: its label draws dim, as a null cell does. */
const nullGroup = (outline: Outline<unknown, unknown> | null): boolean =>
  outline !== null && outline.kind !== "leaf" && !!outline.group && outline.group.field !== VALUES_FIELD && outline.group.value === null;

export function paintColumnHeaders(p: PaintContext): void {
  const { ctx, s, theme, measure, left, top } = p;
  if (top <= 0) return;
  ctx.save();
  clip(ctx, left, 0, p.width - left, top);
  ctx.fillStyle = theme.header.background;
  ctx.fillRect(left, 0, p.width - left, top);
  ctx.font = theme.headerFont;
  for (const [i, h] of s.cols.headers.entries()) {
    const outline = s.cols.strip[i]?.outline ?? null;
    const item = { position: h.position, key: h.key, offset: h.rect.x, size: h.rect.width, outline, togglePending: false };
    const loading = h.key === null;
    const text = loading ? "…" : p.content.label("cols", item);
    // A scrolling header slides under the pinned ones.
    const span = itemSpan(s.cols, i);
    ctx.save();
    clip(ctx, span.start, 0, span.end - span.start, top);
    const role = summaryStyle(theme, outline);
    if (h.hovered || role) {
      ctx.fillStyle = h.hovered ? theme.headerHovered.background : role!.background;
      ctx.fillRect(h.rect.x, h.rect.y, h.rect.width, h.rect.height);
    }
    if (h.sort.pending || h.movePending) paintShimmer(p, h.rect);
    const mark = marker(s, h, "rows");
    const inset = paintFilter(p, "cols", h);
    const room = h.rect.width - 2 * PAD - (mark ? MARKED : 0) - inset;
    const color = h.hovered ? theme.headerHovered.color : nullGroup(outline) ? theme.dim : (role?.color ?? theme.header.color);
    ctx.fillStyle = loading ? theme.loading : color;
    // In header form a header starts past the tiers its spans take.
    ctx.fillText(measure.fit(text, theme.headerFont, room), h.rect.x + PAD, h.rect.y + h.rect.height / 2);
    if (mark) paintMarker(p, h, mark, inset);
    ctx.restore();
  }
  ctx.restore();
}

export function paintRowNumbers(p: PaintContext): void {
  const { ctx, s, theme, measure, left, top } = p;
  if (left <= 0) return;
  ctx.save();
  clip(ctx, 0, top, left, p.height - top);
  ctx.fillStyle = theme.rowNumber.background;
  ctx.fillRect(0, top, left, p.height - top);
  ctx.font = theme.font;
  ctx.textAlign = "right";
  // On a grouped axis an item has no label until the source says what it is.
  const grouped = (s.appliedView.grouping?.rowLevels.length ?? 0) > 0;
  const header = s.rows.tiers.length > 0;
  for (const [i, h] of s.rows.headers.entries()) {
    const outline = s.rows.strip[i]?.outline ?? null;
    const togglePending = s.rows.strip[i]?.togglePending ?? false;
    const item = { position: h.position, key: h.key, offset: h.rect.y, size: h.rect.height, outline, togglePending };
    const loading = grouped && h.key === null;
    const text = loading ? "…" : p.content.label("rows", item);
    const span = itemSpan(s.rows, i);
    ctx.save();
    clip(ctx, 0, span.start, left, span.end - span.start);
    const role = summaryStyle(theme, outline);
    if (h.hovered || role) {
      ctx.fillStyle = h.hovered ? theme.headerHovered.background : role!.background;
      ctx.fillRect(h.rect.x, h.rect.y, h.rect.width, h.rect.height);
    }
    // A Group Item's label that is the current match, as a cell would be.
    const found = s.findMatch;
    if (found && found.row === h.key && outline?.kind === "group" && outline.group?.field === found.col) {
      ctx.fillStyle = theme.findCurrent.background;
      ctx.fillRect(h.rect.x, h.rect.y, h.rect.width, h.rect.height);
    }
    if (h.sort.pending || h.movePending) paintShimmer(p, h.rect);
    const inset = paintFilter(p, "rows", h);
    // A row the columns sort by ends in its marker, as a column header does.
    const mark = marker(s, h, "cols");
    const acting = p.actionMark(h.key);
    const actingText = acting?.type === "failed" ? "!" : acting ? (acting.progress ?? "⋯") : "";
    const actingWidth = acting ? measure.width(actingText, theme.headerFont) + PAD : 0;
    const room = left - 2 * PAD - (mark ? MARKED : 0) - inset - actingWidth;
    const color = loading ? theme.loading : h.hovered ? theme.headerHovered.color : nullGroup(outline) ? theme.dim : (role?.color ?? theme.rowNumber.color);
    const y = h.rect.y + h.rect.height / 2;
    // In header form the spans stand for the groups: a Summary Item's label
    // starts where its header does, past them.
    if (header && outline && outline.kind !== "leaf") {
      // A closed group's Subtotal sits under its span, which names it; one
      // of a value names the value.
      if (!underOwnSpan(s, h.position, outline)) paintSummary(p, h, text, color, y);
      else if (outline.group?.field === VALUES_FIELD) paintSummary(p, h, outline.group.value ?? "", color, y);
    }
    else if (outline && !header) paintOutline(p, outline, text, color, y, room, p.markPending(h.key));
    else {
      ctx.fillStyle = color;
      ctx.fillText(measure.fit(text, theme.font, room), left - PAD - (mark ? MARKED : 0) - actingWidth, y);
    }
    // A row's Action Mark sits before its marker: `!` while it failed, its
    // progress (else `⋯`) pulsing while pending.
    if (acting) {
      ctx.save();
      ctx.textAlign = "right";
      ctx.font = theme.headerFont;
      ctx.fillStyle = acting.type === "failed" ? theme.error : theme.loading;
      if (acting.type === "pending") ctx.globalAlpha = markBeat(p);
      ctx.fillText(actingText, left - PAD - (mark ? MARKED : 0), y);
      ctx.restore();
    }
    if (mark) paintMarker(p, h, mark, 0);
    ctx.restore();
  }
  ctx.restore();
}

/** Where a Group Item's disclosure mark sits in its band cell, which a click toggles; `null` for one that can't open. */
export function disclosureRect(outline: KeyedOutline, rect: Rect): Rect | null {
  if (outline.kind !== "group" || outline.open === "cantOpen") return null;
  return { x: PAD + outline.depth * INDENT - 3, y: rect.y, width: DISCLOSURE, height: rect.height };
}

/**
 * A grouped row's band in outline form, left-aligned: an indent per level,
 * then a Group Item's disclosure mark (none if it can't open; pulsing while
 * a toggle waits for its answer) and its label in the header font, or a
 * Leaf's label past the mark's room. The Grand Total sits flush.
 */
function paintOutline(
  p: PaintContext,
  outline: KeyedOutline,
  text: string,
  color: string,
  y: number,
  room: number,
  pending: boolean,
): void {
  const { ctx, theme, measure } = p;
  ctx.textAlign = "left";
  if (outline.kind === "group" && outline.open !== "cantOpen") {
    ctx.save();
    ctx.fillStyle = theme.disclosure;
    ctx.font = theme.headerFont;
    if (pending) ctx.globalAlpha = markBeat(p);
    ctx.fillText(outline.open === "closed" ? "▸" : "▾", PAD + outline.depth * INDENT, y);
    ctx.restore();
  }
  const x = PAD + outlineInset(outline);
  const font = outline.kind === "leaf" ? theme.font : theme.headerFont;
  ctx.font = font;
  ctx.fillStyle = color;
  ctx.fillText(measure.fit(text, font, room - (x - PAD)), x, y);
  ctx.textAlign = "right";
  ctx.font = theme.font;
}

/** Whether a Subtotal in header form stands under its own group's span: the group is closed. */
function underOwnSpan(s: Snapshot, position: number, outline: KeyedOutline): boolean {
  const group = outline.ancestors.at(-1);
  if (outline.kind !== "subtotal" || group === undefined) return false;
  const tier = outline.ancestors.length - 1;
  return s.rows.spans.some((sp) => sp.key === group && sp.tier === tier && sp.first <= position && position <= sp.last);
}

/** A Summary Item's label in header form, left-aligned in its header in the header font, clear of its filter button. */
function paintSummary(p: PaintContext, h: HeaderPlacement, text: string, color: string, y: number): void {
  const { ctx, theme, measure } = p;
  const { rect } = h;
  const inset = rowFilterRoom(p.filterButtons.rows, h, p.rowItems);
  ctx.save();
  ctx.textAlign = "left";
  ctx.font = theme.headerFont;
  ctx.fillStyle = color;
  ctx.fillText(measure.fit(text, theme.headerFont, rect.width - 2 * PAD - inset), rect.x + PAD + inset, y);
  ctx.restore();
}

