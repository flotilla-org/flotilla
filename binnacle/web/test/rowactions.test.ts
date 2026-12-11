// Seam 2 for Row Actions: catalogues and availability cross into the wasm
// Grid, and its row menu, parameter form, Confirming prompt and Effects
// come back as
// `rowitems.ts` reads them.

import { beforeAll, expect, test } from "vitest";
import { isEffect, type Effect } from "../src/effects";
import { createKeymap } from "../src/keymap";
import { isRowConfirm, isRowForm, isRowMenu, ORIGIN_CODE, type Availability, type RowAction } from "../src/rowitems";
import { fromRows } from "../src/rows";
import { Harness } from "./harness";
import { loadForTests } from "./wasm";

beforeAll(loadForTests);

const catalogue: RowAction[] = [
  { id: "track", kind: "invoke", label: "Track", key: "t", help: "Where it is now" },
  { id: "notes", kind: "open", label: "Open notes", key: "n" },
  { id: "abandon", kind: "invoke", label: "Abandon", key: "a", destructive: true },
  { id: "explain", kind: "invoke", label: "Explain", key: "e", broken: "no params" },
];

const answer: Record<string, Availability> = {
  track: { type: "available" },
  notes: { type: "available" },
  abandon: { type: "inapplicable", condition: "state is running" },
  explain: { type: "available" },
};

/** Five rows over two columns, the second row focused, with the catalogue declared as the source's. */
function harness() {
  const rows = [0, 1, 2, 3, 4].map((i) => ({ name: `n${i}`, port: `p${i}` }));
  const h = new Harness(fromRows(rows, [{ key: "name" }, { key: "port" }]));
  h.grid.set_row_actions(ORIGIN_CODE.source, catalogue);
  h.frame();
  h.grid.set_focus(1n, 0n);
  h.frame();
  h.drain();
  return h;
}

function effects(h: ReturnType<typeof harness>): Effect[] {
  const polled = h.grid.poll_effects() as unknown[];
  return polled.filter(isEffect);
}

test("the menu asks for the focused row's availability, and lists it in menu order", () => {
  const h = harness();
  expect(h.grid.row_menu()).toBeNull();
  h.grid.open_row_menu();
  const asked = effects(h).filter((e) => e.type === "RowActionsRequested");
  expect(asked).toEqual([{ type: "RowActionsRequested", rows: [1n], generation: expect.any(Number) }]);
  const waiting: unknown = h.grid.row_menu();
  expect(isRowMenu(waiting) && waiting.answered).toBe(false);

  h.grid.row_actions_answered(ORIGIN_CODE.source, 1n, answer);
  const menu: unknown = h.grid.row_menu();
  if (!isRowMenu(menu)) throw new Error("no row menu");
  expect(menu.row).toBe(1n);
  expect(menu.answered).toBe(true);
  expect(menu.cursor).toBe(0);
  expect(menu.entries.map((e) => e.text)).toEqual([
    "Open notes",
    "Track",
    "Abandon (state is running)",
    "Explain (broken: no params)",
  ]);
  expect(menu.entries[1]).toEqual({
    id: "track",
    kind: "invoke",
    label: "Track",
    text: "Track",
    help: "Where it is now",
    key: "t",
    destructive: false,
    origin: "source",
    availability: { type: "available" },
    applies: 1,
    targets: 1,
  });
  h.destroy();
});

test("a catalogue that is not one is refused with a reason", () => {
  const h = harness();
  expect(() => h.grid.set_row_actions(ORIGIN_CODE.source, [{ id: "x", kind: "launch", label: "X" }])).toThrow(
    /not a Row Action catalogue/,
  );
  expect(() => h.grid.row_actions_answered(ORIGIN_CODE.source, 1n, { x: { type: "maybe" } })).toThrow(
    /not a Row Action answer/,
  );
  h.destroy();
});

test("x and the context menu key open the row menu", () => {
  const keymap = createKeymap({ platform: "other" });
  const chord = { ctrlKey: false, altKey: false, shiftKey: false, metaKey: false };
  expect(keymap.lookup({ key: "x", ...chord })).toEqual({ type: "OpenRowActions" });
  expect(keymap.lookup({ key: "ContextMenu", ...chord })).toEqual({ type: "OpenRowActions" });
});

test("over picks the menu splits, and the prompt fills its lines and runs on those still available", () => {
  const h = harness();
  const abandon: RowAction = { id: "abandon", kind: "invoke", label: "Abandon", key: "a", picks: "each", confirm: "{name} at {port}" };
  h.grid.set_row_actions(ORIGIN_CODE.source, [abandon]);
  for (const row of [0n, 2n, 3n]) h.grid.pick(0, row);
  h.grid.open_row_menu();
  const asked = effects(h).filter((e) => e.type === "RowActionsRequested");
  expect(asked.map((e) => e.type === "RowActionsRequested" && e.rows)).toEqual([[0n, 2n, 3n]]);
  for (const row of [0n, 2n, 3n]) {
    h.grid.row_actions_answered(ORIGIN_CODE.source, row, row === 2n ? {} : { abandon: { type: "available" } });
  }
  const menu: unknown = h.grid.row_menu();
  if (!isRowMenu(menu)) throw new Error("no row menu");
  expect(menu.entries.map((e) => [e.text, e.applies, e.targets])).toEqual([["Abandon 2 of 3 (1 doesn't apply)", 2, 3]]);

  h.grid.type_text("a");
  const prompt: unknown = h.grid.row_confirm((row: bigint, name: string) => (name === "name" ? `n${row}` : undefined));
  if (!isRowConfirm(prompt)) throw new Error("no prompt");
  expect(prompt).toEqual({ label: "Abandon", destructive: false, targets: [0n, 3n], lines: ["2 rows", "n0 at {port}", "n3 at {port}"] });

  // y looks again: row 3 no longer takes it.
  h.grid.type_text("y");
  expect(effects(h).filter((e) => e.type === "RowActionsRequested").map((e) => e.type === "RowActionsRequested" && e.rows)).toEqual([
    [0n, 3n],
  ]);
  h.grid.row_actions_answered(ORIGIN_CODE.source, 0n, { abandon: { type: "available" } });
  h.grid.row_actions_answered(ORIGIN_CODE.source, 3n, {});
  const invoked = effects(h).filter((e) => e.type === "ActionInvoked");
  expect(invoked).toEqual([{ type: "ActionInvoked", action: "abandon", rows: [0n], values: {}, generation: expect.any(Number) }]);
  expect(h.grid.row_confirm(() => undefined)).toBeNull();
  h.destroy();
});

test("the form crosses with its parameters, and its typed values come back with the action", () => {
  const h = harness();
  const hold: RowAction = {
    id: "hold",
    kind: "invoke",
    label: "Hold",
    key: "h",
    params: [
      { name: "hours", label: "Hours", type: "number", required: true },
      { name: "urgent", label: "Urgent", type: "boolean", default: "false" },
      { name: "level", label: "Level", type: "enum", options: ["low", "high"] },
    ],
  };
  h.grid.set_row_actions(ORIGIN_CODE.source, [hold]);
  h.grid.open_row_menu();
  h.grid.row_actions_answered(ORIGIN_CODE.source, 1n, { hold: { type: "available" } });
  h.grid.type_text("h");
  const form: unknown = h.grid.row_form();
  if (!isRowForm(form)) throw new Error("no form");
  expect(form).toEqual({
    label: "Hold",
    params: [
      { name: "hours", label: "Hours", type: "number", options: [], required: true, default: null },
      { name: "urgent", label: "Urgent", type: "boolean", options: [], required: false, default: "false" },
      { name: "level", label: "Level", type: "enum", options: ["low", "high"], required: false, default: null },
    ],
    fields: ["", "false", ""],
    field: 0,
    problems: ["required", null, null],
    pickers: [false, false, false],
  });

  h.grid.fill_param(0, "two");
  h.grid.submit_params();
  expect(effects(h).filter((e) => e.type === "ActionInvoked")).toEqual([]);
  expect((h.grid.row_form() as { problems: unknown[] }).problems[0]).toBe("not a number");
  h.grid.fill_param(0, "2.5");
  h.grid.fill_param(2, "high");
  h.grid.submit_params();
  // With no prompt it runs as a confirmed action does, its target asked again.
  h.grid.row_actions_answered(ORIGIN_CODE.source, 1n, { hold: { type: "available" } });
  const invoked = effects(h).filter((e) => e.type === "ActionInvoked");
  expect(invoked).toEqual([
    {
      type: "ActionInvoked",
      action: "hold",
      rows: [1n],
      values: { hours: 2.5, urgent: false, level: "high" },
      generation: expect.any(Number),
    },
  ]);
  expect(h.grid.row_form()).toBeNull();
  h.destroy();
});
