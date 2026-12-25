import { expect, test, type Page, type WebSocketRoute } from "@playwright/test";
import { decode, encode, type Item } from "./cbor";

declare const Buffer: { from(bytes: number[]): any };

type Row = { [field: string]: Item };
const text = (name: string, more: Row = {}): Row => ({ name, type: "string", ...more });

const verb = { subject: "convoy", default: true, effect: "write", idempotent: true, picks: "one", when: [], reads: [], source: "builtin" };
const TABLES: Record<string, { schema: Item; rows: Row[] }> = {
  projects: {
    schema: { fields: [text("name"), text("title", { roles: ["caption"] }), text("address")], primaryKey: ["name"], subject: { kind: "project", field: "address" } },
    rows: [{ name: "p", title: "Harbour", address: "project:p" }],
  },
  convoys: {
    schema: { fields: [text("name", { title: "Name" }), text("phase", { title: "Phase" }), text("address")], primaryKey: ["name"], subject: { kind: "convoy", field: "address" } },
    rows: [{ name: "c", phase: "Active", address: "project:p/convoy:c" }],
  },
  inbox: {
    schema: { fields: [text("id"), text("subject", { roles: ["caption"] }), text("state", { roles: ["state"] }), text("to")], primaryKey: ["id"] },
    rows: [{ id: "m", subject: "Which berth?", state: "waiting", to: "person:me" }],
  },
  verbs: {
    schema: {
      fields: [text("name"), text("subject"), text("label"), { name: "default", type: "boolean" }, text("effect"), { name: "idempotent", type: "boolean" }, text("picks"), { name: "when", type: "array", items: { type: "string" } }, { name: "reads", type: "array", items: { type: "string" } }, text("source")],
      primaryKey: ["name"],
    },
    rows: [{ name: "convoy.launch", label: "Launch", ...verb }],
  },
  verbs_params: {
    schema: { fields: [text("verb"), text("name"), text("label"), text("type"), { name: "required", type: "boolean" }], primaryKey: ["verb", "name"] },
    rows: [],
  },
};

/// flotillad as the page meets it at its origin.
async function flotillad(page: Page) {
  const sockets: WebSocketRoute[] = [];
  const watches: { table: string; id: Item; resumed: boolean; scope: Item; socket: WebSocketRoute }[] = [];
  const runs: { path: string; body: any }[] = [];
  const send = (socket: WebSocketRoute, message: Row) => socket.send(Buffer.from(encode(message)));
  await page.routeWebSocket("**/v1/surface", (socket) => {
    sockets.push(socket);
    socket.onMessage((frame) => {
      const sent = decode(new Uint8Array(frame as any)) as Row;
      if (sent.type !== "subscribe") return;
      const { id, table } = sent as { id: Item; table: string };
      watches.push({ table, id, resumed: sent.cursor !== undefined, scope: sent.scope, socket });
      const { schema, rows } = TABLES[table];
      if (sent.cursor === undefined) {
        send(socket, { type: "table", id, schema, incarnation: "a", sequence: 1 });
        send(socket, { type: "rows", id, rows, sequence: 1 });
      }
      send(socket, { type: "synced", id, sequence: 1 });
    });
  });
  const reads: Record<string, unknown> = {
    "/": { person: "person:me" },
    "/tables": {
      kinds: [
        { kind: "Project", root: "projects", tables: ["projects"], subjects: ["projects"] },
        { kind: "Convoy", root: "convoys", tables: ["convoys"], subjects: [] },
      ],
    },
  };
  await page.route(
    (url) => url.pathname in reads,
    (route) => (route.request().resourceType() === "fetch" ? route.fulfill({ json: reads[new URL(route.request().url()).pathname] }) : route.fallback()),
  );
  await page.route("**/verbs/*", (route) => {
    const body = route.request().postDataJSON();
    runs.push({ path: new URL(route.request().url()).pathname, body });
    const outcomes = body.subjects.map((subject: string) => ({ subject, status: "done" }));
    return route.fulfill({ json: { invocation: body.invocation, outcomes } });
  });
  return {
    sockets,
    watches,
    runs,
    upsert(table: string, key: string, row: Row, sequence: number) {
      const watch = watches.filter((watch) => watch.table === table).at(-1)!;
      send(watch.socket, { type: "upsert", id: watch.id, sequence, key: [key], row });
    },
  };
}

// The page follows the fleet with no reload: a changed row shows in the
// sidebar and in the table, a row's action runs its verb and
// its link opens what it names, and a lost
// connection leaves what was shown marked old until another resumes every
// table from its cursor. One WebSocket carries it all.
test("the live page follows a fleet, acts on it and outlives its connection", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const fleet = await flotillad(page);
  await page.goto("/");
  const reading = (is: string) => expect(page.locator("body")).toHaveAttribute("data-reading", is);

  await expect(page.locator(".sidebar .label", { hasText: "Harbour" })).toBeVisible();
  await expect(page.locator(".inbox .title", { hasText: "Which berth?" })).toBeVisible();
  const grid = page.locator(".table .grid");
  await expect(grid.getByRole("gridcell", { name: "Active" })).toBeAttached();
  await reading("live");
  expect(fleet.sockets).toHaveLength(1);

  fleet.upsert("projects", "p", { name: "p", title: "Quay", address: "project:p" }, 2);
  fleet.upsert("convoys", "c", { name: "c", phase: "Landed", address: "project:p/convoy:c" }, 2);
  await expect(page.locator(".sidebar .label", { hasText: "Quay" })).toBeVisible();
  await expect(grid.getByRole("gridcell", { name: "Landed" })).toBeAttached();

  const box = (await grid.locator("canvas").first().boundingBox())!;
  await page.mouse.click(box.x + 80, box.y + 28 + 12, { button: "right" });
  await page.getByRole("menuitem", { name: "Launch" }).click();
  await expect.poll(() => fleet.runs).toMatchObject([{ path: "/verbs/convoy.launch", body: { subjects: ["project:p/convoy:c"] } }]);

  const before = fleet.watches.length;
  await fleet.sockets[0].close({ code: 1001, reason: "restarting" });
  await reading("old");
  await expect(page.locator(".sidebar .label", { hasText: "Quay" })).toBeVisible();
  await reading("live");
  expect(fleet.sockets).toHaveLength(2);
  const again = fleet.watches.slice(before);
  const tables = (watches: { table: string }[]) => watches.map((watch) => watch.table).sort();
  expect(tables(again)).toEqual(tables(fleet.watches.slice(0, before)));
  expect(again.filter((watch) => !watch.resumed)).toEqual([]);

  await page.mouse.click(box.x + 80, box.y + 28 + 12, { button: "right" });
  await page.getByRole("menuitem", { name: "Follow Address" }).click();
  const row = 'address == "project:p/convoy:c"';
  await expect.poll(() => fleet.watches.filter((watch) => watch.table === "convoys").at(-1)?.scope).toEqual([row]);
  await expect(grid.getByRole("gridcell", { name: "Active" })).toBeAttached();
  expect(fleet.sockets).toHaveLength(2);
  expect(errors).toEqual([]);
});
