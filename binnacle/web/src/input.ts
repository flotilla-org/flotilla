// DOM input into the Grid: a persistent transparent textarea at the focused
// cell holds DOM focus and takes keys through the keymap; pointer events go
// to the Grid's raw pointer input with the widget's own click count. Typing,
// composing and the edit keys go to the editor (see `editing.ts`).
//
// Touch pans the native scroller (`touch-action: pan-x pan-y`), so a touch on
// the body becomes a press only once it ends as a tap. The header bands are
// covered by elements with `touch-action: none`, where a finger drags like a
// mouse: resizing and moving headers work by touch too.

import { createClickCounter } from "./clicks";
import { AXIS_CODE, FOCUS_STEP, POINTER, modifierBits, type AxisName, type PinEdge } from "./codes";
import { createEditing, type EditHost, type Editing } from "./editing";
import type { Effect } from "./effects";
import type { Action, Keymap } from "./keymap";
import { shownItems, type Cursor, type Rect, type Snapshot } from "./snapshot";
import type { WebGrid } from "./wasm";

export interface InputHost {
  grid: WebGrid;
  /** The element covering the Grid's viewport: pointer coordinates are relative to it. */
  layer: HTMLElement;
  keymap: Keymap;
  /** After each DOM input: drain Effects and schedule a frame. */
  changed(): void;
  /**
   * Before a key or typed text: runs the frame now if one is due. A Change
   * Notice drops the Keys in view until the next frame fetches them, and a
   * key that came first would find no focused cell to edit.
   */
  catchUp(): void;
  /** The widget gained or lost DOM focus. */
  focusChanged(): void;
  /** The last frame's Snapshot. */
  snapshot(): Snapshot | null;
  /** What the editor needs from the widget. */
  edits: Pick<EditHost, "editable" | "value" | "text" | "editor" | "commit" | "theme">;
  /** Whether (x, y) is on a column or row menu button. */
  menuButtonAt(x: number, y: number): boolean;
  /** A press at (x, y), before the Grid sees it: `true` if a menu button took it. */
  menuPress(x: number, y: number): boolean;
  /**
   * A press at (x, y) with `button`, before the Grid sees it: `true` if a level name in the corner took it, a primary
   * press sorting by its level (with `shift`, keeping the rest of the sort), a secondary one opening its menu.
   */
  cornerPress(x: number, y: number, button: number, shift: boolean): boolean;
  /** A press at (x, y), before the Grid sees it: `true` if a Group Item's disclosure mark took it, toggling its group. */
  markPress(x: number, y: number): boolean;
  /** Opens the focused column's menu: `false` if there is none to open. */
  openColumnMenu(): boolean;
  /** Whether the Grid's row menu of Row Actions, or its confirm prompt, is open, holding the keys. */
  rowMenuOpen(): boolean;
  /** Opens the focused row's menu: `false` if there is none to open. */
  openRowMenu(): boolean;
  /** Pins the focused item of `axis` to `edge` or unpins it (see `pinFocused`); with no `edge`, only unpins it. */
  pin(axis: AxisName, edge: PinEdge | null): void;
  /** Freezes `axis` up to its focused item (see `freezeFocused`). */
  freeze(axis: AxisName): void;
  /** Opens the find bar, or steps while find is open: `false` if there is no find bar or find is closed. */
  find(action: "open" | "next" | "previous"): boolean;
  /** Hides the chosen items of `axis` (the picks, else the selection, else the focused item): `false` if the axis does not hide. */
  hide(axis: AxisName): boolean;
  /** Opens the focused item's menu at the hidden items of `axis`: `false` if there is no menu or the axis does not hide. */
  showHidden(axis: AxisName): boolean;
  /** Opens the chooser of `axis`: `false` if none is mounted or the axis does not hide. */
  openChooser(axis: AxisName): boolean;
}

export interface Input {
  /** The textarea that holds DOM focus. */
  readonly element: HTMLTextAreaElement;
  /** Whether the widget has DOM focus. */
  readonly focused: boolean;
  /** Answers the edit Effects; `false` for the rest. */
  answer(effect: Effect): boolean;
  /** Follows a frame: moves the textarea to the focused cell (or the editor to the edited one), sets the pointer shape. */
  place(s: Snapshot): void;
  destroy(): void;
}

/** How far a header border reaches into the items beside it, CSS px, for a mouse and for a finger. */
const GRAB_FINE = 3;
const GRAB_COARSE = 12;

const TEXTAREA_STYLE = [
  "position: absolute",
  "margin: 0",
  "padding: 0",
  "border: 0",
  "outline: none",
  "resize: none",
  "overflow: hidden",
  "white-space: pre",
  "background: transparent",
  "color: transparent",
  "caret-color: transparent",
  "pointer-events: none",
  "z-index: 1",
].join("; ");

const BAND_STYLE = "position: absolute; left: 0; top: 0; touch-action: none;";

const CURSORS: Record<Cursor, string> = {
  default: "",
  resizeCol: "col-resize",
  resizeRow: "row-resize",
  move: "grabbing",
};

export function perform(grid: WebGrid, action: Action): void {
  switch (action.type) {
    case "MoveFocus":
      return grid.move_focus(AXIS_CODE[action.axis], FOCUS_STEP[action.by], action.forward, action.extend);
    case "SelectAll":
      return grid.select_all();
    case "SelectColumn":
      return grid.select_column();
    case "SelectRow":
      return grid.select_row();
    case "Cancel":
      return grid.cancel();
    case "Activate":
      return grid.activate();
    case "BeginEdit":
      return grid.begin_edit();
    case "Copy":
      return grid.copy();
    case "ScrollBy":
      return grid.scroll_by(AXIS_CODE[action.axis], action.items);
    case "FindNext":
      return grid.find_next();
    case "FindPrevious":
      return grid.find_previous();
    case "LeaveOutline":
      return grid.leave_outline();
    case "ExpandAll":
      return grid.type_text("*");
    case "ExpandTo":
      return grid.type_text(String(action.depth));
    case "OpenRowActions":
      return grid.open_row_menu();
    case "OpenColumnMenu":
    case "OpenRowMenu":
    case "OpenFind":
    case "Pin":
    case "Unpin":
    case "Hide":
    case "ShowHidden":
    case "Freeze":
    case "OpenChooser":
      // The widget's, not the Grid's: see `createInput`.
      return;
  }
}

interface Touch {
  id: number;
  x: number;
  y: number;
  moved: boolean;
}

export function createInput(host: InputHost): Input {
  const { grid, layer } = host;
  const textarea = document.createElement("textarea");
  textarea.className = "binnacle-input";
  textarea.style.cssText = TEXTAREA_STYLE;
  textarea.setAttribute("autocomplete", "off");
  textarea.setAttribute("autocorrect", "off");
  textarea.setAttribute("autocapitalize", "off");
  textarea.spellcheck = false;
  textarea.rows = 1;
  const bands = { top: band("binnacle-band-top"), left: band("binnacle-band-left") };
  layer.append(textarea, bands.top, bands.left);
  const editing: Editing = createEditing(
    {
      ...host.edits,
      grid,
      layer,
      textarea,
      refocus: () => takeFocus(),
      changed: () => host.changed(),
    },
    TEXTAREA_STYLE,
  );

  const clicks = createClickCounter();
  const cleanup: (() => void)[] = [];
  let focused = false;
  // A press is moving DOM focus: the Grid's focus comes from the press, not from tabbing in.
  let pressing = false;
  // The pointer whose press the Grid is following, until its release.
  let held: number | null = null;
  // A touch on the body, which becomes a press only if it ends as a tap.
  let touch: Touch | null = null;
  let placed = { x: NaN, y: NaN, width: NaN, height: NaN };
  let cursor = "";
  let overButton = false;

  const on = <K extends keyof HTMLElementEventMap>(
    target: HTMLElement,
    type: K,
    handler: (e: HTMLElementEventMap[K]) => void,
  ) => {
    target.addEventListener(type, handler);
    cleanup.push(() => target.removeEventListener(type, handler));
  };

  const at = (e: { clientX: number; clientY: number }) => {
    const box = layer.getBoundingClientRect();
    return { x: e.clientX - box.left, y: e.clientY - box.top };
  };

  const takeFocus = () => {
    pressing = true;
    textarea.focus({ preventScroll: true });
    pressing = false;
  };

  const send = (kind: number, e: PointerEvent, x: number, y: number, count = 1) =>
    grid.pointer(kind, x, y, e.button < 0 ? 0 : e.button, modifierBits(e), count);

  const press = (e: PointerEvent, x: number, y: number) => {
    clearSelection();
    send(POINTER.down, e, x, y, clicks.press({ time: e.timeStamp, x, y, button: e.button }));
  };

  on(textarea, "keydown", (e) => {
    if (e.isComposing) return;
    host.catchUp();
    if (editing.open) {
      if (editing.key(e)) host.changed();
      return;
    }
    const action = host.keymap.lookup(e);
    if (host.rowMenuOpen()) {
      // The row menu holds the keys: a focus move along the rows moves its
      // cursor, Enter runs, Esc closes and a character runs its entry. Its
      // confirm prompt holds them too, taking y, n, Enter and Esc.
      e.preventDefault();
      const held = ["MoveFocus", "Activate", "Cancel", "OpenRowActions"];
      if (action && held.includes(action.type)) perform(grid, action);
      else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) grid.type_text(e.key);
      host.changed();
      return;
    }
    if (!action) return;
    if (action.type === "OpenRowActions") {
      if (!grid.refuses_row_menu()) {
        e.preventDefault();
        perform(grid, action);
        host.changed();
      } else if (e.key === "ContextMenu" && host.openColumnMenu()) e.preventDefault();
      return;
    }
    // The tree keys are the Header Bands' (the outline column, the column tiers); elsewhere Tab moves on and the rest type.
    const tree = action.type === "LeaveOutline" || action.type === "ExpandAll" || action.type === "ExpandTo";
    const s = host.snapshot();
    if (tree && !(s?.rows.bandFocused || s?.cols.bandFocused)) return;
    if (action.type === "OpenColumnMenu" || action.type === "OpenRowMenu") {
      if (action.type === "OpenColumnMenu" ? host.openColumnMenu() : host.openRowMenu()) e.preventDefault();
      return;
    }
    if (action.type === "Pin" || action.type === "Unpin") {
      e.preventDefault();
      host.pin(action.axis, action.type === "Pin" ? action.edge : null);
      return;
    }
    if (action.type === "OpenChooser") {
      if (host.openChooser(action.axis)) e.preventDefault();
      return;
    }
    if (action.type === "Hide" || action.type === "ShowHidden") {
      if (action.type === "Hide" ? host.hide(action.axis) : host.showHidden(action.axis)) e.preventDefault();
      return;
    }
    if (action.type === "Freeze") {
      e.preventDefault();
      host.freeze(action.axis);
      return;
    }
    if (action.type === "OpenFind" || action.type === "FindNext" || action.type === "FindPrevious") {
      const asked = action.type === "OpenFind" ? "open" : action.type === "FindNext" ? "next" : "previous";
      if (host.find(asked)) e.preventDefault();
      return;
    }
    e.preventDefault();
    perform(grid, action);
    host.changed();
  });
  // Typing starts an edit with the typed text; read-only, the text goes nowhere.
  on(textarea, "input", (e) => {
    if (editing.open || (e as InputEvent).isComposing) return;
    host.catchUp();
    if (textarea.value) editing.type();
    if (!editing.open) textarea.value = "";
  });
  // Composing starts an edit at once, so the candidate window opens at the cell.
  on(textarea, "compositionstart", () => editing.type());
  on(textarea, "compositionend", () => {
    if (!editing.open) textarea.value = "";
  });
  on(textarea, "focus", () => {
    if (!pressing) focusFirstCell();
    host.changed();
  });
  // DOM focus may move between the textarea and a custom editor: the widget
  // has it while it is anywhere inside.
  on(layer, "focusin", () => {
    if (focused) return;
    focused = true;
    host.focusChanged();
  });
  on(layer, "focusout", (e) => {
    const to = e.relatedTarget;
    if (to instanceof Node && layer.contains(to)) return;
    // Focus leaving the page (another window) keeps the edit open; leaving the widget commits it.
    if (editing.open && document.hasFocus()) {
      editing.commit();
      host.changed();
    }
    focused = false;
    host.focusChanged();
  });

  on(layer, "pointerdown", (e) => {
    if (e.target === textarea || editing.owns(e.target)) return;
    // A press elsewhere commits the edit before the Grid sees it.
    editing.commit();
    // A frame that is due runs first: a Change Notice since the last one
    // leaves the Grid without the Keys it drew until the next fetches them.
    host.catchUp();
    const { x, y } = at(e);
    const finger = e.pointerType === "touch" && e.target !== bands.top && e.target !== bands.left;
    if (e.button === 0 && host.menuPress(x, y)) {
      e.preventDefault();
      return;
    }
    if ((e.button === 0 || e.button === 2) && host.cornerPress(x, y, e.button, e.shiftKey)) {
      e.preventDefault();
      takeFocus();
      host.changed();
      return;
    }
    if (e.button === 0 && host.markPress(x, y)) {
      e.preventDefault();
      takeFocus();
      host.changed();
      return;
    }
    if (finger) {
      // Panning is the browser's; a tap is decided on release.
      touch = { id: e.pointerId, x, y, moved: false };
      return;
    }
    e.preventDefault();
    press(e, x, y);
    if (e.button === 0) {
      held = e.pointerId;
      layer.setPointerCapture(e.pointerId);
    }
    takeFocus();
    host.changed();
  });
  // A secondary press on a corner level name opens its menu, not the
  // browser's, and one on a cell opens the row menu where there are Row
  // Actions.
  on(layer, "contextmenu", (e) => {
    const s = host.snapshot();
    const { x, y } = at(e);
    if ((s && x < s.cols.header && y < s.rows.header) || host.rowMenuOpen()) e.preventDefault();
  });
  on(layer, "pointermove", (e) => {
    if (editing.owns(e.target)) return;
    const { x, y } = at(e);
    if (touch?.id === e.pointerId) {
      touch.moved ||= Math.hypot(x - touch.x, y - touch.y) > 8;
      return;
    }
    if (e.pointerType === "touch" && held !== e.pointerId) return;
    overButton = held === null && host.menuButtonAt(x, y);
    send(POINTER.move, e, x, y);
    host.changed();
  });
  on(layer, "pointerup", (e) => {
    if (editing.owns(e.target)) return;
    const { x, y } = at(e);
    if (touch?.id === e.pointerId) {
      const tap = !touch.moved;
      touch = null;
      if (!tap) return;
      host.catchUp();
      press(e, x, y);
      send(POINTER.up, e, x, y);
      takeFocus();
      host.changed();
      return;
    }
    if (held === e.pointerId) held = null;
    send(POINTER.up, e, x, y);
    host.changed();
  });
  // A mouse press, real or made up after a tap, would move DOM focus off the textarea.
  on(layer, "mousedown", (e) => {
    if (!editing.owns(e.target)) e.preventDefault();
  });
  // The browser took the pointer away (a pan, a lost capture): end the gesture as if cancelled.
  const lost = (e: PointerEvent) => {
    if (touch?.id === e.pointerId) touch = null;
    if (held !== e.pointerId) return;
    held = null;
    grid.cancel();
    host.changed();
  };
  on(layer, "pointercancel", lost);
  on(layer, "lostpointercapture", lost);
  on(layer, "pointerleave", (e) => {
    if (held !== null || e.pointerType === "touch") return;
    // A point outside the viewport ends hover.
    grid.pointer(POINTER.move, NaN, NaN, 0, 0, 0);
    host.changed();
  });

  const coarse = matchMedia("(pointer: coarse)");
  const grab = () => grid.set_border_grab(coarse.matches ? GRAB_COARSE : GRAB_FINE);
  grab();
  coarse.addEventListener("change", grab);
  cleanup.push(() => coarse.removeEventListener("change", grab));

  /**
   * Preventing a press's default keeps DOM focus, but also stops the browser
   * collapsing the page's selection, so a press does it here. In WebKit the
   * focused textarea's caret is that selection: it gets its caret back.
   */
  function clearSelection() {
    const selection = getSelection();
    if (!selection || selection.isCollapsed) return;
    selection.removeAllRanges();
    if (document.activeElement === textarea) textarea.setSelectionRange(textarea.value.length, textarea.value.length);
  }

  /** Tabbing in with no cell focused focuses the first visible one. */
  function focusFirstCell() {
    const s = host.snapshot();
    if (!s || s.rows.focus || s.cols.focus) return;
    const first = (items: Snapshot["rows"]) => shownItems(items).find((i) => i.key !== null)?.key;
    const row = first(s.rows);
    const col = first(s.cols);
    if (row != null && col != null) grid.set_focus(row, col);
  }

  return {
    element: textarea,
    get focused() {
      return focused;
    },
    answer: (effect) => editing.answer(effect),
    place(s) {
      if (editing.open) {
        editing.place(s);
        placed = { x: NaN, y: NaN, width: NaN, height: NaN };
      }
      const r = within(s.focusRect, s) ?? { x: s.cols.header, y: s.rows.header, width: 1, height: 1 };
      if (!editing.open && (r.x !== placed.x || r.y !== placed.y || r.width !== placed.width || r.height !== placed.height)) {
        placed = r;
        Object.assign(textarea.style, {
          left: `${r.x}px`,
          top: `${r.y}px`,
          width: `${r.width}px`,
          height: `${r.height}px`,
        });
      }
      const shape = overButton && s.cursor === "default" ? "pointer" : CURSORS[s.cursor];
      if (shape !== cursor) layer.style.cursor = cursor = shape;
      size(bands.top, s.cols.extent, s.rows.header);
      size(bands.left, s.cols.header, s.rows.extent);
    },
    destroy() {
      for (const undo of cleanup) undo();
      editing.destroy();
      textarea.remove();
      bands.top.remove();
      bands.left.remove();
    },
  };
}

/** The part of `r` inside the body, past both header bands; `null` if none of it is. */
function within(r: Rect | null, s: Snapshot): Rect | null {
  if (!r) return null;
  const x0 = Math.max(r.x, s.cols.header);
  const y0 = Math.max(r.y, s.rows.header);
  const x1 = Math.min(r.x + r.width, s.cols.extent);
  const y1 = Math.min(r.y + r.height, s.rows.extent);
  return x1 > x0 && y1 > y0 ? { x: x0, y: y0, width: x1 - x0, height: y1 - y0 } : null;
}

function band(className: string): HTMLDivElement {
  const el = document.createElement("div");
  el.className = className;
  el.style.cssText = BAND_STYLE;
  return el;
}

function size(el: HTMLElement, width: number, height: number): void {
  const w = `${width}px`;
  const h = `${height}px`;
  if (el.style.width !== w) el.style.width = w;
  if (el.style.height !== h) el.style.height = h;
}
