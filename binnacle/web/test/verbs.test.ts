// A server's verbs through the wasm bindings, end to end: the catalogue
// syncs into a Described Table's row menu, a verb goes through its form and
// prompt, is posted, and its outcomes mark the row; a 202 is followed to a
// subject to open; a Facet opens; a subject parameter's picker reads the
// invoking convoy's vessels.

import { beforeAll, expect, test } from "vitest";
import { isEffect, type Effect } from "../src/effects";
import { isRowMenu, readActionMarks } from "../src/rowitems";
import { bridge, type WebGrid } from "../src/wasm";
import { loadForTests } from "./wasm";

beforeAll(loadForTests);

const NDJSON = "application/x-ndjson";

function lines(...messages: object[]): Uint8Array {
  return new TextEncoder().encode(messages.map((m) => JSON.stringify(m) + "\n").join(""));
}

const convoys = lines(
  {
    type: "table",
    table: "convoys",
    schema: {
      fields: [
        { name: "name", type: "string" },
        { name: "address", type: "string" },
        { name: "status.phase", type: "string", roles: ["state"] },
      ],
      primaryKey: ["name"],
      subject: { kind: "convoy", field: "address" },
      facets: [{ recipe: "command", label: "Attach", argv: ["flotilla", "attach", "{address}"] }],
    },
  },
  { type: "rows", rows: [{ name: "a", address: "convoy:a", "status.phase": "Running" }] },
  { type: "synced" },
);

const verbs = lines(
  { type: "table", table: "verbs", schema: { fields: [{ name: "name", type: "string" }], primaryKey: ["name"] } },
  {
    type: "rows",
    rows: [
      {
        name: "convoy.abandon",
        subject: "convoy",
        label: "Abandon",
        key: "a",
        default: false,
        effect: "destructive",
        idempotent: false,
        picks: "each",
        when: [".status.phase != Landed"],
        confirm: "Abandon {name}?",
        reads: ["status.phase"],
        source: "builtin",
      },
      {
        name: "convoy.assign",
        subject: "convoy",
        label: "Assign",
        default: false,
        effect: "write",
        idempotent: true,
        picks: "one",
        when: [],
        reads: [],
        source: "builtin",
      },
      {
        name: "convoy.split",
        subject: "convoy",
        label: "Split",
        default: true,
        effect: "write",
        idempotent: false,
        picks: "one",
        when: [],
        reads: [],
        result_subject: "convoy",
        source: "builtin",
      },
    ],
  },
  { type: "synced" },
);

const params = lines(
  {
    type: "table",
    table: "verbs_params",
    schema: { fields: [{ name: "verb", type: "string" }, { name: "name", type: "string" }], primaryKey: ["verb", "name"] },
  },
  {
    type: "rows",
    rows: [
      { verb: "convoy.abandon", name: "reason", label: "Reason", type: "text", required: true },
      { verb: "convoy.assign", name: "vessel", label: "Vessel", type: "vessel", required: true, pick_where: "convoy == row.subject" },
    ],
  },
  { type: "synced" },
);

/** Keys as the bindings take them. */
const keys = (rows: bigint[]) => BigUint64Array.from(rows);

type Request = { kind: string; table?: string; target: string; invocation?: string; body?: string };

function setUp() {
  const b = bridge();
  const d = new b.WebDescribed("convoys", "flotilla", []);
  const v = new b.WebVerbs("flotilla");
  d.setVerbs(v);
  const asked = [v.pollRequest(), v.pollRequest()] as Request[];
  expect(asked.map((r) => [r.kind, r.table])).toEqual([
    ["openWatch", "verbs"],
    ["openWatch", "verbs_params"],
  ]);
  d.pollRequest();
  d.open(NDJSON);
  d.feed(convoys);
  for (const [table, body] of [
    ["verbs", verbs],
    ["verbs_params", params],
  ] as const) {
    v.open(table, NDJSON);
    expect(v.feed(table, body)).toBe(0);
  }
  const g = new b.WebGrid(new b.WebAxis(d.count(0), 20).header(20), new b.WebAxis(d.count(1), 80).header(20));
  d.declare(g);
  g.begin_frame(400, 200);
  const row = d.window(0, 0, 1)[0]!;
  const cols = d.window(1, 0, d.count(1));
  g.set_window(0, 0, keys([row]));
  g.set_window(1, 0, cols);
  g.snapshot();
  g.set_focus(row, cols[0]!);
  return { d, g, row };
}

/** The Grid's Effects, the source answering its part of each row menu's question. */
function pump(d: { answerRowActions(g: WebGrid, rows: BigUint64Array): void }, g: WebGrid): Effect[] {
  const out: Effect[] = [];
  for (;;) {
    const polled = (g.poll_effects() as unknown[]).filter(isEffect);
    if (polled.length === 0) return out;
    for (const e of polled) {
      if (e.type === "RowActionsRequested") d.answerRowActions(g, keys(e.rows));
      out.push(e);
    }
  }
}

function entry(g: WebGrid, id: string): number {
  const menu: unknown = g.row_menu();
  if (!isRowMenu(menu)) throw new Error("no row menu");
  return menu.entries.findIndex((e) => e.id === id);
}

test("a verb runs from the menu through its form and prompt, and its outcomes mark the row", () => {
  const { d, g, row } = setUp();
  const answer = (target: string, status: number, body: object) => {
    const r = d.pollRequest() as Request;
    expect(r.target).toBe(target);
    d.verbAnswered(g, r.invocation!, status, new TextEncoder().encode(JSON.stringify(body)));
    return r;
  };
  g.open_row_menu();
  pump(d, g);
  g.choose_row_action(entry(g, "convoy.abandon"));
  g.fill_param(0, "stale");
  g.submit_params();
  expect(g.row_confirm((_: bigint, name: string) => (name === "name" ? "a" : undefined))).toMatchObject({ lines: ["Abandon a?"] });
  g.confirm_row_action(true);
  const invoked = pump(d, g).find((e) => e.type === "ActionInvoked");
  expect(invoked).toMatchObject({ action: "convoy.abandon", rows: [row], values: { reason: "stale" } });
  if (invoked?.type !== "ActionInvoked") throw new Error("not invoked");
  expect(d.invoke(g, invoked.action, keys(invoked.rows), invoked.values)).toBe(true);
  expect(readActionMarks(g.action_marks()).get(row)).toEqual({ type: "pending", progress: null });
  const posted = answer("/verbs/convoy.abandon", 200, { invocation: "i", outcomes: [{ subject: "convoy:a", status: "done" }] });
  expect(JSON.parse(posted.body!)).toMatchObject({ subjects: ["convoy:a"], params: { reason: "stale" } });
  expect(readActionMarks(g.action_marks()).size).toBe(0);

  expect(d.invoke(g, "host.thing", keys([row]), {})).toBe(false);

  d.invoke(g, "convoy.abandon", keys([row]), { reason: "x" });
  answer("/verbs/convoy.abandon", 200, { invocation: "i", outcomes: [{ subject: "convoy:a", status: "refused", reason: "policy" }] });
  expect(readActionMarks(g.action_marks()).get(row)).toEqual({ type: "failed", reason: "policy" });
  d.invoke(g, "convoy.abandon", keys([row]), { reason: "x" });
  d.verbLost(g, (d.pollRequest() as Request).invocation!);
  expect(readActionMarks(g.action_marks()).get(row)).toEqual({ type: "failed", reason: "lost contact" });
});

test("a 202 is followed through its command to the subject to open", () => {
  const { d, g, row } = setUp();
  d.invoke(g, "convoy.split", keys([row]), {});
  const posted = d.pollRequest() as Request;
  expect(posted.kind).toBe("invokeVerb");
  d.verbAnswered(g, posted.invocation!, 202, new TextEncoder().encode(JSON.stringify({ invocation: "i", command: "c1" })));
  const follow = d.pollRequest() as Request;
  expect([follow.kind, follow.target, follow.invocation]).toEqual(["followCommand", "/v1/commands/c1", posted.invocation]);
  const done = { invocation: "i", outcomes: [{ subject: "convoy:a", status: "done", result: "convoy:a2" }] };
  d.verbAnswered(g, follow.invocation!, 200, new TextEncoder().encode(JSON.stringify(done)));
  expect(pump(d, g)).toContainEqual({ type: "Opened", subject: "convoy:a2", generation: expect.any(Number) });
});

test("a Facet opens with the command its row fills", () => {
  const { d, g } = setUp();
  g.open_row_menu();
  pump(d, g);
  const menu: unknown = g.row_menu();
  if (!isRowMenu(menu)) throw new Error("no row menu");
  g.choose_row_action(menu.entries.findIndex((e) => e.kind === "open"));
  const opened = pump(d, g).find((e) => e.type === "FacetOpened");
  expect(opened).toMatchObject({ subject: { kind: "address", address: "convoy:a" }, opening: { kind: "command", argv: ["flotilla", "attach", "convoy:a"] } });
});

test("a subject parameter asks for a picker over the invoking row's vessels, which fills it or is cancelled", () => {
  const { d, g } = setUp();
  g.open_row_menu();
  pump(d, g);
  g.choose_row_action(entry(g, "convoy.assign"));
  g.pick_subject(0);
  const pick = pump(d, g).find((e) => e.type === "PickSubject");
  expect(pick).toMatchObject({ action: "convoy.assign", param: "vessel", kind: "vessel", where: "convoy == row.subject", subject: "convoy:a" });

  const listing = JSON.stringify({ kinds: [{ kind: "Vessel", root: "vessels", tables: ["vessels"] }] });
  const picker = d.picker(pick, listing);
  const watch = picker?.pollRequest() as Request;
  expect(watch.table).toBe("vessels");
  expect(watch.target).toContain("&scope=convoy%20%3D%3D%20row.subject&bind.row.subject=convoy%3Aa");
  expect(d.picker({ ...pick, subject: undefined }, listing)).toBeUndefined();
  expect(d.picker(pick, JSON.stringify({ kinds: [] }))).toBeUndefined();

  // Cancelled, the field takes text again; a pick is the field's text.
  g.pick_cancelled();
  g.fill_param(0, "typed");
  expect(g.row_form()).toMatchObject({ fields: ["typed"] });
  g.pick_subject(0);
  g.fill_param(0, "vessel:v2");
  g.submit_params();
  expect(pump(d, g).find((e) => e.type === "ActionInvoked")).toMatchObject({ action: "convoy.assign", values: { vessel: "vessel:v2" } });
});
