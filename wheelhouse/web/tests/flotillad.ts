// flotillad as the page meets it, played by a test.
import type { Page, WebSocketRoute } from "@playwright/test";
import { decode, encode, type Item } from "./cbor";

declare const Buffer: { from(bytes: number[]): any };

export type Row = { [field: string]: Item };
export const text = (name: string, more: Row = {}): Row => ({ name, type: "string", ...more });

export const CONVOY = "project:p/convoy:c";
export const session = (role: string, n: number, state: string): Row => ({
  name: `${role}#${n}`,
  convoy: "c",
  role,
  state,
  inbox: `${CONVOY}/role:${role}`,
  address: `host:h/convoy:c/role:${role}/session:${role}%23${n}`,
});
export const crew = (role: string): Row => ({ address: `${CONVOY}/role:${role}`, role, takes: "message.send" });
export const [CODER, REVIEWER] = [session("coder", 1, "Live"), session("reviewer", 4, "Live")];

export const verb = { default: true, effect: "write", idempotent: true, picks: "one", when: [], reads: [], source: "builtin" };
export type Tables = Record<string, { schema: Item; rows: Row[] }>;
const TABLES: Tables = {
  projects: {
    schema: { fields: [text("name", { title: "Name" }), text("title", { title: "Title", roles: ["caption"] }), text("address")], primaryKey: ["name"], subject: { kind: "project", field: "address" } },
    rows: [{ name: "p", title: "Harbour", address: "project:p" }],
  },
  convoys: {
    schema: {
      fields: [text("name", { title: "Name", roles: ["caption"] }), text("phase", { title: "Phase", roles: ["state"] }), text("project"), text("address")],
      primaryKey: ["name"],
      subject: { kind: "convoy", field: "address" },
      foreignKeys: [{ fields: ["project"], reference: { resource: "projects", fields: ["name"] }, relation: "parent" }],
    },
    rows: [{ name: "c", phase: "Active", project: "p", address: "project:p/convoy:c" }],
  },
  agent_session: {
    schema: {
      fields: [text("name"), text("convoy"), text("role", { roles: ["caption"] }), text("state", { roles: ["state"] }), text("inbox", { roles: ["inbox"] }), text("address")],
      primaryKey: ["name"],
      subject: { kind: "session", field: "address" },
      foreignKeys: [{ fields: ["convoy"], reference: { resource: "convoys", fields: ["name"] }, relation: "parent" }],
    },
    rows: [CODER, REVIEWER],
  },
  vessels: {
    schema: {
      fields: [text("name"), text("convoy"), text("role", { roles: ["caption"] }), text("address")],
      primaryKey: ["name"],
      subject: { kind: "vessel", field: "address" },
      foreignKeys: [{ fields: ["convoy"], reference: { resource: "convoys", fields: ["name"] }, relation: "parent" }],
    },
    rows: [{ name: "c-coder", convoy: "c", role: "coder", address: "project:p/convoy:c/vessel:coder" }],
  },
  crew: {
    schema: {
      fields: [text("address"), text("role", { roles: ["caption"] }), text("takes", { roles: ["message"] })],
      primaryKey: ["address"],
      subject: { kind: "role", field: "address" },
    },
    rows: [crew("coder"), crew("reviewer")],
  },
  terminal_session: { schema: { fields: [text("name"), text("convoy"), text("role"), text("agent_session")], primaryKey: ["name"] }, rows: [] },
  inbox: {
    schema: {
      fields: [text("id"), text("subject", { roles: ["caption"] }), text("state", { roles: ["state"] }), text("to"), text("address")],
      primaryKey: ["id"],
      subject: { kind: "message", field: "address" },
    },
    rows: [{ id: "m", subject: "Which berth?", state: "waiting", to: "person:me", address: "message:m" }],
  },
  verbs: {
    schema: {
      fields: [text("name"), text("subject"), text("label"), { name: "default", type: "boolean" }, text("effect"), { name: "idempotent", type: "boolean" }, text("picks"), { name: "when", type: "array", items: { type: "string" } }, { name: "reads", type: "array", items: { type: "string" } }, text("result_subject"), text("source")],
      primaryKey: ["name"],
    },
    rows: [
      { name: "convoy.launch", subject: "convoy", label: "Launch", ...verb },
      { name: "convoy.split", subject: "convoy", label: "Split", result_subject: "convoy", ...verb },
      { name: "message.send", subject: "role", label: "Send", ...verb },
      { name: "message.reply", subject: "message", label: "Reply", ...verb },
    ],
  },
  verbs_params: {
    schema: { fields: [text("verb"), text("name"), text("label"), text("type"), { name: "required", type: "boolean" }], primaryKey: ["verb", "name"] },
    rows: [
      { verb: "message.reply", name: "words", label: "Words", type: "text", required: true },
      { verb: "message.send", name: "text", label: "Text", type: "text", required: true },
    ],
  },
};

/// flotillad at the page's origin, with `tables` in place of its own.
export async function flotillad(page: Page, tables: Tables = {}) {
  const served = { ...TABLES, ...tables };
  const sockets: WebSocketRoute[] = [];
  const watches: { table: string; id: Item; resumed: boolean; scope: Item; socket: WebSocketRoute }[] = [];
  const runs: { path: string; body: any }[] = [];
  const send = (socket: WebSocketRoute, message: Row) => socket.send(Buffer.from(encode(message)));
  const within = (scope: Item, row: Row) => {
    const only = /^address == "(.*)"$/.exec(String((scope as Item[] | undefined)?.[0]))?.[1];
    return only === undefined || row.address === only;
  };
  await page.routeWebSocket("**/v1/surface", (socket) => {
    sockets.push(socket);
    socket.onMessage((frame) => {
      const sent = decode(new Uint8Array(frame as any)) as Row;
      if (sent.type !== "subscribe") return;
      const { id, table } = sent as { id: Item; table: string };
      watches.push({ table, id, resumed: sent.cursor !== undefined, scope: sent.scope, socket });
      const { schema, rows: all } = served[table];
      const rows = all.filter((row) => within(sent.scope, row));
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
        { kind: "Convoy", root: "convoys", tables: ["convoys"], subjects: ["convoys"] },
        { kind: "Vessel", root: "vessels", tables: ["vessels"], subjects: ["vessels"] },
        { kind: "AgentSession", root: "agent_session", tables: ["agent_session"], subjects: ["agent_session"] },
        { kind: "TerminalSession", root: "terminal_session", tables: ["terminal_session"], facets: ["terminal_session"] },
      ],
    },
  };
  await page.route(
    (url) => url.pathname in reads,
    (route) => (route.request().resourceType() === "fetch" ? route.fulfill({ json: reads[new URL(route.request().url()).pathname] }) : route.fallback()),
  );
  const left: Record<string, Row[]> = {};
  await page.route(/\/tables\/(convoys|terminal_session)\/rows/, (route) => {
    const url = new URL(route.request().url());
    const table = url.pathname.split("/")[2];
    const only = /^(\w+) == "(.*)"$/.exec(url.searchParams.get("where")!)!;
    const rows = (left[table] ?? []).filter((row) => row[only[1]] === only[2]);
    const lines = [{ type: "table", schema: served[table].schema }, { type: "rows", rows }];
    return route.fulfill({ body: lines.map((line) => `${JSON.stringify(line)}\n`).join("") });
  });
  let held = Promise.resolve();
  let refused: string | undefined;
  await page.route("**/verbs/*", async (route) => {
    const body = route.request().postDataJSON();
    runs.push({ path: new URL(route.request().url()).pathname, body });
    await held;
    const outcomes = body.subjects.map((subject: string) => (refused === undefined ? { subject, status: "done", result: "project:p/convoy:made" } : { subject, status: "refused", reason: refused }));
    return route.fulfill({ json: { invocation: body.invocation, outcomes } });
  });
  return {
    sockets,
    watches,
    runs,
    upsert(table: string, key: string | string[], row: Row, sequence: number) {
      const now = watches.filter((watch) => watch.table === table && watch.socket === sockets.at(-1) && within(watch.scope, row));
      for (const { socket, id } of now) send(socket, { type: "upsert", id, sequence, key: [key].flat(), row });
    },
    remove(table: string, key: string, sequence: number) {
      const { socket, id } = watches.filter((watch) => watch.table === table).at(-1)!;
      send(socket, { type: "delete", id, sequence, key: [key] });
    },
    /// `table`'s rows that it no longer lists, and still finds.
    leave(table: string, rows: Row[]) {
      left[table] = rows;
    },
    /// Answers no verb until what this gives is called.
    hold() {
      let answer!: () => void;
      held = new Promise((resolve) => (answer = resolve));
      return answer;
    },
    /// Refuses every verb from here on, or none.
    refuse(why?: string) {
      refused = why;
    },
    /// The clauses `table` is read within.
    shown: (table: string) => watches.filter((watch) => watch.table === table).at(-1)?.scope,
  };
}
