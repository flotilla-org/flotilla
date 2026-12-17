// Seam 2 for Action Marks: marks set across the wasm boundary paint in the
// row band, a pending one only once it has held 150 ms, and Cancel on a
// Failed row comes back as its dismissal.

import { afterEach, beforeAll, expect, test, vi } from "vitest";
import { light } from "../src";
import { createCanvasPainter } from "../src/canvas/painter";
import { MARK_DELAY } from "../src/canvas/pending";
import { isEffect } from "../src/effects";
import { fromRows } from "../src/rows";
import { readActionMarks } from "../src/rowitems";
import { fakeDocument, type DrawCall } from "./canvas";
import { Harness } from "./harness";
import { loadForTests } from "./wasm";

const calls: DrawCall[] = [];

beforeAll(async () => {
  await loadForTests();
  fakeDocument(calls);
});

afterEach(() => vi.restoreAllMocks());

function harness() {
  const rows = [0, 1, 2, 3, 4].map((i) => ({ name: `n${i}` }));
  return new Harness(fromRows(rows, [{ key: "name" }]));
}

test("a pending mark paints its progress once it has held 150 ms, a failed one its `!` at once", () => {
  const h = harness();
  const painter = createCanvasPainter(light);
  painter.resize(h.width, h.height, 1);
  painter.actionMarks = () => readActionMarks(h.grid.action_marks());
  h.grid.set_action_mark(1n, { type: "pending", progress: "2 of 5" });
  h.grid.set_action_mark(3n, { type: "failed", reason: "refused" });
  const now = vi.spyOn(performance, "now");
  const paint = (at: number) => {
    now.mockReturnValue(at);
    const s = h.frame();
    calls.length = 0;
    const again = painter.paint(s, h.feed.content(s));
    const marks = calls.filter((c) => c.name === "fillText" && (c.args[0] === "!" || c.args[0] === "2 of 5"));
    return { again, marks: marks.map((c) => ({ text: c.args[0], fill: c.fill })) };
  };
  expect(paint(1000)).toEqual({ again: true, marks: [{ text: "!", fill: light.error }] });
  expect(paint(1000 + MARK_DELAY - 1).marks).toEqual([{ text: "!", fill: light.error }]);
  expect(paint(1000 + MARK_DELAY).marks).toEqual([
    { text: "2 of 5", fill: light.loading },
    { text: "!", fill: light.error },
  ]);
  // Held still, a drawn mark wants no more frames.
  painter.motion = false;
  expect(paint(1000 + MARK_DELAY).again).toBe(false);
  painter.motion = true;
  h.grid.set_action_mark(1n, null);
  h.grid.set_action_mark(3n, null);
  expect(paint(2000)).toEqual({ again: false, marks: [] });
  h.destroy();
});

test("Cancel on a Failed row reports its dismissal, and the mark stays until cleared", () => {
  const h = harness();
  h.grid.set_action_mark(2n, { type: "failed", reason: "refused" });
  h.grid.set_focus(2n, 0n);
  h.frame();
  h.drain();
  h.grid.cancel();
  const effects = (h.grid.poll_effects() as unknown[]).filter(isEffect);
  expect(effects).toEqual([{ type: "ActionMarkDismissed", row: 2n, generation: expect.any(Number) }]);
  expect(readActionMarks(h.grid.action_marks()).get(2n)).toEqual({ type: "failed", reason: "refused" });
  expect(() => h.grid.set_action_mark(2n, { type: "done" })).toThrow(/not an Action Mark/);
  h.destroy();
});
