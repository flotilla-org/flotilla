// The Subject Picker through the wasm Grid: a subject field offering one
// asks with `PickSubject`, and a picker Grid over an In-Memory Table Source
// ends the pick: Enter fills the field with the focused row's address,
// sorted as the user sorted it and whatever Space picked, and Esc leaves
// the field as it was.

import { beforeAll, expect, test } from "vitest";
import { AXIS_CODE, FOCUS_STEP } from "../src/codes";
import { isEffect, type Effect } from "../src/effects";
import { createKeymap } from "../src/keymap";
import { endPick, isCancel } from "../src/picker";
import { isRowForm, ORIGIN_CODE, type RowAction } from "../src/rowitems";
import { fromRows } from "../src/rows";
import { Harness } from "./harness";
import { loadForTests } from "./wasm";

beforeAll(loadForTests);

const resume: RowAction = {
  id: "resume",
  kind: "invoke",
  label: "Resume",
  key: "r",
  params: [{ name: "vessel", label: "Vessel", type: "subject", kind: "vessel", where: "state == 'open'" }],
};

/** The form of `resume` open on the second of five convoys, its field typed `typed`. */
function form(typed: string) {
  const rows = [0, 1, 2, 3, 4].map((i) => ({ name: `c${i}` }));
  const h = new Harness(fromRows(rows, [{ key: "name" }]));
  h.grid.set_row_actions(ORIGIN_CODE.source, [resume]);
  h.frame();
  h.grid.set_focus(1n, 0n);
  h.frame();
  h.drain();
  h.grid.open_row_menu();
  h.grid.row_actions_answered(ORIGIN_CODE.source, 1n, { resume: { type: "available" } });
  h.grid.type_text("r");
  h.grid.fill_param(0, typed);
  h.grid.poll_effects();
  return h;
}

function field(h: ReturnType<typeof form>): string | undefined {
  const open: unknown = h.grid.row_form();
  if (!isRowForm(open)) throw new Error("the form closed");
  return open.fields[0];
}

/** Asks for the picker on the vessel field: the `PickSubject` it emits. */
function ask(h: ReturnType<typeof form>): Effect {
  const open: unknown = h.grid.row_form();
  expect(isRowForm(open) && open.pickers).toEqual([true]);
  h.grid.pick_subject(0);
  const picks = (h.grid.poll_effects() as unknown[]).filter(isEffect).filter((e) => e.type === "PickSubject");
  expect(picks).toEqual([
    {
      type: "PickSubject",
      action: "resume",
      param: "vessel",
      kind: "vessel",
      view: null,
      where: "state == 'open'",
      subject: null,
      generation: expect.any(Number),
    },
  ]);
  return picks[0]!;
}

const VESSELS = [{ name: "work" }, { name: "aft" }, { name: "keel" }, { name: "bow" }];

/** The picker's Grid over the vessels, focused on the first, sorted by name: aft, bow, keel, work. */
function picker() {
  const p = new Harness(fromRows(VESSELS, [{ key: "name" }]));
  p.frame();
  const name = p.feed.colKey("name");
  p.grid.set_focus(p.feed.rowKey(0), name);
  p.grid.cycle_sort(AXIS_CODE.rows, name, false);
  for (let i = 0; i < 3; i++) {
    p.drain();
    p.frame();
  }
  return p;
}

const chord = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };

/** Enter on the picker's grid, as the widget takes it: the keymap's Activate, then the address of the row it activates. */
function enter(p: ReturnType<typeof picker>): string | null {
  expect(createKeymap({ platform: "other" }).lookup({ key: "Enter", ...chord })).toEqual({ type: "Activate" });
  p.grid.activate();
  const activated = (p.grid.poll_effects() as unknown[]).filter(isEffect).find((e) => e.type === "Activated");
  const rowId = activated?.type === "Activated" ? p.feed.rowId(activated.row) : undefined;
  return rowId === undefined ? null : `vessel:${VESSELS[rowId]!.name}`;
}

test("Enter fills the field with the focused row's address, whatever Space picked", () => {
  const h = form("typed");
  ask(h);
  const p = picker();
  // Focus stays on work, now last: up to keel, which Space picks, then up to
  // bow, Enter coming before the next frame.
  const up = () => p.grid.move_focus(AXIS_CODE.rows, FOCUS_STEP.item, false, false);
  up();
  p.grid.pick(AXIS_CODE.rows, p.frame().rows.focus!.key!);
  up();
  endPick(h.grid, enter(p));
  expect(field(h)).toBe("vessel:bow");
  // The pick is over: the field takes text again.
  h.grid.fill_param(0, "vessel:bow!");
  expect(field(h)).toBe("vessel:bow!");
  p.destroy();
  h.destroy();
});

test("Esc leaves the field unchanged", () => {
  const h = form("typed");
  ask(h);
  expect(isCancel({ key: "Escape", ...chord })).toBe(true);
  expect(isCancel({ key: "Escape", ...chord, altKey: true })).toBe(false);
  endPick(h.grid, null);
  expect(field(h)).toBe("typed");
  h.grid.fill_param(0, "typed!");
  expect(field(h)).toBe("typed!");
  h.destroy();
});
