// Seam 2 for Row Actions: catalogues and availability cross into the wasm
// Grid, and its row menu and Effects come back as `rowitems.ts` reads them.

import { beforeAll, expect, test } from "vitest";
import { isEffect, type Effect } from "../src/effects";
import { createKeymap } from "../src/keymap";
import { isRowMenu, ORIGIN_CODE, type Availability, type RowAction } from "../src/rowitems";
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
