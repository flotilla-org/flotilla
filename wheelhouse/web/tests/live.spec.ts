import { expect, test, type Page, type WebSocketRoute } from "@playwright/test";
import { decode, encode, type Item } from "./cbor";
import { conversations, notClosed, recorded, said, type Event } from "./conversations";

declare const Buffer: { from(bytes: number[]): any };

type Row = { [field: string]: Item };
const text = (name: string, more: Row = {}): Row => ({ name, type: "string", ...more });

const CONVOY = "project:p/convoy:c";
const session = (role: string, n: number, state: string): Row => ({
  name: `${role}#${n}`,
  convoy: "c",
  role,
  state,
  inbox: `${CONVOY}/role:${role}`,
  address: `host:h/convoy:c/role:${role}/session:${role}%23${n}`,
});
const crew = (role: string): Row => ({ address: `${CONVOY}/role:${role}`, role, takes: "message.send" });
const [CODER, REVIEWER] = [session("coder", 1, "Live"), session("reviewer", 4, "Live")];

const verb = { default: true, effect: "write", idempotent: true, picks: "one", when: [], reads: [], source: "builtin" };
const TABLES: Record<string, { schema: Item; rows: Row[] }> = {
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
      const { schema, rows: all } = TABLES[table];
      const only = /^address == "(.*)"$/.exec(String((sent.scope as Item[] | undefined)?.[0]))?.[1];
      const rows = only === undefined ? all : all.filter((row) => row.address === only);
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
    const lines = [{ type: "table", schema: TABLES[table].schema }, { type: "rows", rows }];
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
    upsert(table: string, key: string, row: Row, sequence: number) {
      const now = watches.filter((watch) => watch.table === table && watch.socket === sockets.at(-1));
      for (const { socket, id } of now) send(socket, { type: "upsert", id, sequence, key: [key], row });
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
    /// Refuses every verb from here on.
    refuse(why: string) {
      refused = why;
    },
    /// The clauses `table` is read within.
    shown: (table: string) => watches.filter((watch) => watch.table === table).at(-1)?.scope,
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
  fleet.upsert("convoys", "c", { name: "c", phase: "Landed", project: "p", address: "project:p/convoy:c" }, 2);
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
  await expect(page.locator(".conversation h1")).toHaveText("c");
  expect(fleet.sockets).toHaveLength(2);
  expect(errors).toEqual([]);
});

// A reply half written outlives any change to its item, is sent once however
// often it is pressed, and goes when it is answered. What has the keyboard
// keeps it as the page is drawn again.
test("a reply is kept while it is written and sent once", async ({ page }) => {
  const fleet = await flotillad(page);
  await page.goto("/");
  await page.locator(".inbox .message").click();
  const words = page.getByLabel("Words");
  await words.fill("The north");
  await words.focus();
  fleet.upsert("inbox", "m", { id: "m", subject: "Which berth, then?", state: "waiting", to: "person:me", address: "message:m" }, 2);
  await expect(page.locator(".inbox h3")).toHaveText("Which berth, then?");
  await expect(words).toHaveValue("The north");
  await expect(words).toBeFocused();

  const answer = fleet.hold();
  const reply = page.getByRole("button", { name: "Reply" });
  await page.locator(".inbox form").evaluate((form: HTMLFormElement) => {
    form.requestSubmit();
    form.requestSubmit();
  });
  await expect(reply).toBeDisabled();
  await expect.poll(() => fleet.runs).toHaveLength(1);
  answer();
  await expect(reply).toBeEnabled();
  await expect(words).toHaveValue("");
  expect(fleet.runs).toMatchObject([{ path: "/verbs/message.reply", body: { subjects: ["message:m"], params: { words: "The north" } } }]);

  const tab = page.locator(".inbox .tabs button").last();
  await tab.press("Enter");
  await expect(tab).toHaveAttribute("aria-pressed", "true");
  await expect(tab).toBeFocused();
});

// A convoy a verb made opens as its conversation, and a subject that has none
// as its row, and nothing is said to have gone wrong.
test("a subject opens as its conversation or its row", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  const fleet = await flotillad(page);
  await page.goto("/");
  const grid = page.locator(".table .grid");
  await expect(grid.getByRole("gridcell", { name: "Active" })).toBeAttached();
  const box = (await grid.locator("canvas").first().boundingBox())!;
  await page.mouse.click(box.x + 80, box.y + 28 + 12, { button: "right" });
  await page.getByRole("menuitem", { name: "Split" }).click();
  await expect(page).toHaveURL(/subject=project%3Ap%2Fconvoy%3Amade/);
  await expect(page.locator(".conversation")).toContainText("This crew isn't listed any more.");

  await page.getByLabel("Table").selectOption("projects");
  await expect(grid.getByRole("gridcell", { name: "Harbour" })).toBeAttached();
  await page.mouse.click(box.x + 80, box.y + 28 + 12, { button: "right" });
  await page.getByRole("menuitem", { name: "Follow Address" }).click();
  await expect.poll(() => fleet.shown("projects")).toEqual(['address == "project:p"']);
  await expect(grid.getByRole("gridcell", { name: "Harbour" })).toBeAttached();
  await expect(page.locator(".conversation")).toBeHidden();
  await expect(page.locator(".sidebar .error")).toHaveCount(0);
  expect(errors).toEqual([]);
});

const [coder, reviewer] = [CODER, REVIEWER].map((session) => session.address as string);
const HISTORY = ["parallel-tools", "edit-patch", "checklist", "split-messages", "task-notification", "mixed-record", "parallel-tools"];
/// How the conversation stands.
const follows = (page: Page, is: string) => expect(page.locator(".conversation")).toHaveAttribute("data-follows", is);

// A convoy opens the conversation of its newest running session, with the
// others a press away, each named by the address bar. What comes shows, and
// what came before it is loaded page by page as the reader goes back, though
// the server's count of it is wrong.
test("a crew opens as its conversation, which follows and loads what came before", async ({ page }) => {
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(error.message));
  await flotillad(page);
  const talk = await conversations(page, { [coder]: said("c", "assistant", "The coder's own words.", 20), [reviewer]: recorded(HISTORY) });
  await page.goto("/");
  await page.locator(".sidebar .label", { hasText: /^c$/ }).click();
  await expect(page).toHaveURL(/subject=project%3Ap%2Fconvoy%3Ac$/);
  await expect(page.locator(".table .grid")).toBeHidden();
  await follows(page, "live");
  await expect(page.locator(".crew button")).toHaveText(["coder", "reviewer"]);
  await expect(page.locator('.crew [aria-pressed="true"]')).toHaveText("reviewer");
  expect(talk.requests[0]).toMatchObject({ session: reviewer, after: undefined, before: undefined });

  const events = page.locator(".events .fn-scroller");
  talk.say(reviewer, said("new", "assistant", "The north berth is clear.", 90_000));
  await expect(events).toContainText("The north berth is clear.");

  const pages = () => talk.requests.filter((request) => request.before !== undefined).map((request) => request.before);
  await expect(async () => {
    await events.press("Home");
    // The first `seq` is not the least there could be, so an empty page is the last.
    expect(pages().at(-1)).toBe(8);
  }).toPass();
  await events.press("Home");
  await expect(events.locator(".fn-user").first()).toContainText("Find where the config is loaded and run the tests.");
  expect(new Set(pages()).size).toBe(pages().length);

  await page.getByRole("button", { name: "coder" }).click();
  await expect(events).toContainText("The coder's own words.");
  await expect(page).toHaveURL(/session%3Acoder%25231$/);
  await expect.poll(() => [...talk.open].map((stream) => stream.session)).toEqual([coder]);
  expect(errors).toEqual([]);
});

// The sidebar marks what the page shows, and only that: a session under its
// convoy, though it is collapsed, and one that finished, which has no row
// till it is opened. The Tables menu names a table only while one is shown.
test("the sidebar marks what is open", async ({ page }) => {
  const fleet = await flotillad(page);
  await conversations(page, { [reviewer]: recorded(["parallel-tools"]), [coder]: [] });
  await page.goto("/");
  const current = page.locator(".sidebar [aria-current]");
  const tables = page.getByRole("combobox", { name: "Table" });
  const convoy = page.locator(".sidebar .label", { hasText: /^c$/ });
  await expect(convoy).toBeVisible();
  await expect(tables).toHaveValue("convoys");
  await expect(current).toHaveCount(0);
  await expect(page.locator(".variables label")).toHaveCount(0);

  await convoy.click();
  await expect(current).toHaveText(["c"]);
  await expect(tables).toHaveValue("");
  await expect(tables.locator("option:checked")).toHaveText("Tables");
  await page.getByRole("navigation", { name: "Crew" }).getByRole("button", { name: "coder" }).click();
  await expect(current).toHaveText(["coder"]);
  fleet.upsert("agent_session", "coder#1", session("coder", 1, "Ended"), 2);
  await expect(page.locator(".crew button").first()).toHaveText("coder (finished)");
  await expect(current).toHaveText(["coder"]);

  await convoy.click();
  await expect(current).toHaveText(["c"]);
  await expect(page.locator(".sidebar .label", { hasText: "coder" })).toHaveCount(0);
  await tables.selectOption("projects");
  await expect(tables).toHaveValue("projects");
  await expect(current).toHaveCount(0);
  await expect(page.locator(".conversation")).toBeHidden();
});

// However long the titles are, a row is one line, and those at one depth
// begin at one place, whether or not they open.
for (const colorScheme of ["light", "dark"] as const) {
  test(`the sidebar's titles are one line and line up in ${colorScheme}`, async ({ page }) => {
    await page.emulateMedia({ colorScheme });
    const fleet = await flotillad(page);
    await conversations(page, { [reviewer]: recorded(["parallel-tools"]) });
    await page.goto("/");
    const labels = page.locator(".sidebar .row > .label");
    const convoy = (n: number, title: string): Row => ({ name: title, phase: "Active", project: "p", address: `project:p/convoy:c${n}` });
    const long = "Mend the north quay before the spring tides, and say which berths can be used while it is shut";
    await expect(labels.filter({ hasText: /^c$/ })).toBeVisible();
    fleet.upsert("convoys", long, convoy(2, long), 2);
    fleet.upsert("convoys", "Dredge", convoy(3, "Dredge"), 3);
    fleet.upsert("agent_session", "s#7", { ...session("diver", 7, "Live"), convoy: long }, 2);
    const cut = labels.filter({ hasText: long });
    await expect(cut).toHaveAttribute("title", long);
    await expect(page.getByRole("button", { name: long, exact: true })).toHaveCount(1);
    await expect(labels.filter({ hasText: "Dredge" })).toBeVisible();

    const drawn = await labels.evaluateAll((all) =>
      all.map((label) => {
        const [box, line] = [label.getBoundingClientRect(), parseFloat(getComputedStyle(label).lineHeight)];
        return { convoy: label.matches("ul ul .label"), left: box.left, lines: Math.round(box.height / line), cut: label.scrollWidth > label.clientWidth };
      }),
    );
    expect(drawn.map(({ lines }) => lines)).toEqual(drawn.map(() => 1));
    expect(drawn.filter(({ cut }) => cut)).toHaveLength(1);
    const convoys = drawn.filter(({ convoy }) => convoy);
    expect(convoys).toHaveLength(3);
    expect(new Set(convoys.map(({ left }) => left)).size).toBe(1);

    await cut.click();
    await expect(cut).toHaveAttribute("aria-current", "true");
    await expect(cut).toBeFocused();
    const behind = cut.locator("..").evaluate((row) => getComputedStyle(row).backgroundColor);
    expect(await behind).not.toBe("rgba(0, 0, 0, 0)");
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    await expect(cut).toBeFocused();
    expect(await cut.evaluate((label) => getComputedStyle(label).outlineStyle)).not.toBe("none");
  });
}

// A dropped stream leaves what was read, says so, and is taken up from the
// last whole event, with nothing lost or said twice.
test("a conversation outlives its connection", async ({ page }) => {
  await flotillad(page);
  const talk = await conversations(page, { [reviewer]: recorded(["parallel-tools"]) });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  const last = recorded(["parallel-tools"]).at(-1)!.seq + 1;
  talk.say(reviewer, [{ type: "StateSnapshot", threadId: "t", seq: last, key: "status", snapshot: "running" }]);
  await expect(page.getByText("Working…")).toBeVisible();
  talk.cut();
  talk.refuse(503, { error: "its machine is away" });
  await follows(page, "lost");
  const says = page.locator(".conversation .follows");
  await expect(says).toContainText("its machine is away");
  // Each try gives its reason, and the last is said until the next.
  const tries = talk.requests.length;
  await expect.poll(() => talk.requests.length).toBeGreaterThan(tries + 1);
  await expect(says).toContainText("its machine is away");
  // The user need not wait for the next.
  await expect(page.getByRole("button", { name: "Try again" })).toBeVisible();
  // Whether the agent is working isn't known now.
  await expect(page.getByText("Working…")).toBeHidden();
  talk.refuse(404, { error: "no such session" });
  await expect(says).toContainText("no such session");
  const events = page.locator(".events .fn-scroller");
  await expect(events).toContainText("Looking in three places at once.");
  talk.say(reviewer, said("missed", "assistant", "Said while nobody listened.", last + 10));
  talk.refuse();
  await follows(page, "live");
  await expect(events.getByText("Said while nobody listened.")).toHaveCount(1);
  await expect(events.getByText("Looking in three places at once.")).toHaveCount(1);
  expect(talk.requests.at(-1)).toMatchObject({ session: reviewer, after: last });
});

// A conversation that isn't served says why, and its crew can still be
// written to; one that finished says so, and is not asked for again.
test("a conversation that can't be read says why", async ({ page }) => {
  const fleet = await flotillad(page);
  const talk = await conversations(page, { [reviewer]: recorded(["parallel-tools"]) });
  talk.refuse(501, { error: { code: "not_served", message: "Codex conversations are not served yet" } });
  await page.goto(`/?subject=${encodeURIComponent(CONVOY)}`);
  await follows(page, "refused");
  await expect(page.locator(".conversation .follows")).toContainText("Codex conversations are not served yet");
  await expect(page.getByLabel("Message reviewer")).toBeEditable();
  expect(talk.requests).toHaveLength(1);

  // Nor does the server want another of these.
  talk.refuse(500, { error: "its log is damaged" });
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(page.locator(".conversation .follows")).toContainText("its log is damaged");
  expect(talk.requests).toHaveLength(2);

  talk.refuse();
  await page.getByRole("button", { name: "Try again" }).click();
  await follows(page, "live");

  fleet.upsert("agent_session", "reviewer#4", session("reviewer", 4, "Ended"), 2);
  fleet.remove("crew", `${CONVOY}/role:reviewer`, 2);
  await follows(page, "finished");
  await expect(page.getByLabel("Message reviewer")).toBeHidden();
  talk.end();
  await expect.poll(() => talk.open.size).toBe(0);
  await expect(page.locator(".conversation .follows")).toContainText("This session has finished.");
  expect(talk.requests.filter((request) => request.before === undefined)).toHaveLength(3);
  // Its coder hasn't started.
  await page.getByRole("button", { name: "coder" }).click();
  await follows(page, "nothing-yet");
  await expect(page.locator(".conversation .follows")).toContainText("its agent has not started");
});

// A finished convoy leaves every table with its crew, and its stream breaks.
// What was read stays, under its name; its address still opens it.
test("a finished conversation that wasn't saved says so", async ({ page }) => {
  const fleet = await flotillad(page);
  const talk = await conversations(page, { [reviewer]: said("r", "assistant", "The north berth is clear.", 20) });
  await page.goto(`/?subject=${encodeURIComponent(CONVOY)}`);
  await follows(page, "live");
  // flotillad writes it for the person reading: it is all that is said.
  const why = 'The reviewer of "Berths" has ended, and its conversation was not saved.';
  talk.refuse(500, { code: "not_saved", message: why });
  fleet.remove("agent_session", "coder#1", 2);
  fleet.remove("agent_session", "reviewer#4", 3);
  fleet.remove("convoys", "c", 2);
  await follows(page, "finished");
  talk.cut();
  const says = page.locator(".conversation .follows");
  await expect(says).toHaveText(`${why}Try again`);
  await expect(page.locator(".conversation h1")).toHaveText("c");
  await expect(page.locator(".conversation .role")).toHaveText("reviewer");
  await expect(page.locator(".events")).toContainText("The north berth is clear.");

  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await expect(says).toContainText(why);
  // One that was, but is no use, isn't said to be lost.
  talk.refuse(500, { code: "unreadable", message: "its records are of another version" });
  await page.getByRole("button", { name: "Try again" }).click();
  await expect(says).toContainText("its records are of another version");
});

// A crew that finished before the page was opened is in no listing: its link
// still opens its conversation, titled, with each of its sessions and how it
// ended, and nothing to write to them with.
test("a finished crew's link opens its conversation", async ({ page }) => {
  const fleet = await flotillad(page);
  const [old, first, last] = ["coder%232", "coder%233", "reviewer%235"].map((name) => `host:h/convoy:quay%238/role:${name.split("%")[0]}/session:${name}`);
  const talk = await conversations(page, { [first]: said("c", "assistant", "The quay is mended.", 20), [last]: said("r", "assistant", "It holds.", 20) });
  fleet.leave("convoys", [{ name: "Mend the quay", phase: "Landed", project: "p", address: "project:p/convoy:quay%238", home: "h", "metadata.name": "quay#8" }]);
  const launch = (role: string, n: number): Row => ({ name: `t${n}`, convoy: "quay#8", role, agent_session: `${role}#${n}` });
  fleet.leave("terminal_session", [launch("coder", 2), launch("coder", 3), launch("reviewer", 5)]);
  await page.goto(`/?subject=${encodeURIComponent("project:p/convoy:quay%238")}`);
  await follows(page, "finished");
  await expect(page.locator(".conversation h1")).toHaveText("Mend the quay");
  await expect(page.locator(".events")).toContainText("It holds.");
  await expect(page.locator(".conversation .follows")).toContainText("This session has finished. The crew's work landed.");
  await expect(page.locator(".crew button")).toHaveText(["coder (finished)", "reviewer (finished)"]);
  await expect(page.locator(".reply")).toBeHidden();

  await page.getByRole("button", { name: "coder" }).click();
  await expect(page.locator(".events")).toContainText("The quay is mended.");
  await expect(page.locator(".conversation h1")).toHaveText("Mend the quay");
  expect(talk.requests.map((request) => request.session)).not.toContain(old);

  // One that nothing keeps, as with a flotillad that finds no such rows.
  await page.goto(`/?subject=${encodeURIComponent("project:p/convoy:pier%239")}`);
  await expect(page.locator(".conversation h1")).toHaveText("pier#9");
  const says = page.locator(".conversation .follows output");
  await expect(says).toHaveText("This crew isn't listed any more. It may have finished some time ago, or the link may be wrong.");
  await expect(page.locator(".reply")).toBeHidden();
});

// A log saved without its end is read as far as it goes and closes: it stays,
// what may be missing is said, and nothing is asked for again, though the
// tables still have its session as running.
test("a saved conversation without its end says so", async ({ page }) => {
  await page.clock.install();
  await flotillad(page);
  const start: Event[] = [{ type: "RunStarted", threadId: "t", seq: 10, runId: "r" }, { type: "StateSnapshot", threadId: "t", seq: 11, key: "status", snapshot: "running" }];
  const talk = await conversations(page, { [reviewer]: [...start, ...said("r", "assistant", "The north berth is clear.", 20)] });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  await expect(page.getByText("Working…")).toBeVisible();
  talk.say(reviewer, notClosed(100));
  await expect(page.locator(".events")).toContainText("The end of this conversation was not saved. What followed may be missing.");
  await expect(page.getByText("Working…")).toBeHidden();
  talk.end();
  await follows(page, "finished");
  await expect(page.locator(".conversation .follows")).toHaveText(/^This session has finished\.(Try again)?$/);
  await expect(page.locator(".events")).toContainText("The north berth is clear.");
  await expect(page.getByRole("button", { name: "Try again" })).toBeHidden();
  // Longer than the first wait before a lost one is asked for again.
  await page.clock.runFor(60_000);
  expect(talk.requests.filter((request) => request.before === undefined)).toHaveLength(1);
});

// What came before a finished conversation can't be had by its old numbers:
// why is said though there is no reply box, and opening it again reads it by
// its new ones, back to its start.
test("a finished conversation whose earlier messages can't be loaded is opened again", async ({ page }) => {
  const fleet = await flotillad(page);
  const talk = await conversations(page, { [reviewer]: recorded(HISTORY) });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  fleet.upsert("agent_session", "reviewer#4", session("reviewer", 4, "Ended"), 2);
  fleet.remove("crew", `${CONVOY}/role:reviewer`, 2);
  await follows(page, "finished");
  talk.end();
  await expect.poll(() => talk.open.size).toBe(0);
  await expect(page.getByLabel("Message reviewer")).toBeHidden();

  const why = "This conversation was numbered anew when its crew finished. Open it again.";
  talk.renumber(reviewer, recorded(HISTORY, 100_000), { code: "unreadable", message: why });
  const events = page.locator(".events .fn-scroller");
  const asked = () => talk.requests.filter((request) => request.before !== undefined).map((request) => request.before!);
  await expect(async () => {
    await events.press("Home");
    expect(asked()).not.toEqual([]);
  }).toPass();
  await expect(page.getByText(why)).toBeVisible();

  await page.getByRole("button", { name: "Open again" }).click();
  await expect(page.getByText(why)).toBeHidden();
  await expect.poll(() => talk.requests.filter((request) => request.before === undefined)).toEqual([
    { session: reviewer, after: undefined, before: undefined },
    { session: reviewer, after: undefined, before: undefined },
  ]);
  await follows(page, "finished");
  talk.end();
  await expect(async () => {
    await events.press("Home");
    expect(asked().at(-1)).toBe(100_007);
  }).toPass();
  await events.press("Home");
  await expect(events.locator(".fn-user").first()).toContainText("Find where the config is loaded and run the tests.");
  const again = talk.requests.map((request) => request.before).lastIndexOf(undefined);
  expect(talk.requests.slice(again + 1).filter((request) => request.before! < 100_007)).toEqual([]);
  await expect(page.getByRole("button", { name: "Open again" })).toBeHidden();
});

// Scrolling asks again for what may come the next time, and not for what the
// server says it can't give.
test("earlier messages are asked for again only where that may help", async ({ page }) => {
  await flotillad(page);
  const talk = await conversations(page, { [reviewer]: recorded(HISTORY) });
  let lost = true;
  await page.route(/before=/, (route) => (lost ? route.abort() : route.fallback()));
  const answers: string[] = [];
  page.on("requestfailed", (request) => request.url().includes("before=") && answers.push("lost"));
  page.on("response", (response) => response.url().includes("before=") && answers.push(String(response.status())));
  talk.refuseEarlier(503, { message: "its machine is away" });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  const events = page.locator(".events .fn-scroller");
  const back = async () => {
    await events.press("End");
    await events.press("Home");
  };
  const until = (answer: string) =>
    expect(async () => {
      await back();
      expect(answers).toContain(answer);
    }).toPass();
  await until("lost");
  lost = false;
  await until("503");
  await expect(page.getByText("its machine is away")).toBeVisible();
  talk.refuseEarlier(500, { message: "its log is damaged" });
  await until("500");
  await expect(page.getByText("its log is damaged")).toBeVisible();

  const asked = () => talk.requests.filter((request) => request.before !== undefined).length;
  const before = asked();
  for (let i = 0; i < 5; i++) {
    await back();
    await events.hover();
    await page.mouse.wheel(0, -200);
  }
  // Drawn, and so after any request the scrolling made.
  talk.say(reviewer, said("new", "assistant", "The north berth is clear.", 90_000));
  await events.press("End");
  await expect(events.getByText("The north berth is clear.")).toBeVisible();
  expect(asked()).toBe(before);

  talk.refuse();
  await page.getByRole("button", { name: "Open again" }).click();
  await until("200");
  await expect(page.getByText("its log is damaged")).toBeHidden();
});

// Opening again leaves a reply as it is typed, and what was asked for before
// it counts for nothing after.
test("opening a conversation again keeps the reply and drops what was on its way", async ({ page }) => {
  await flotillad(page);
  const talk = await conversations(page, { [reviewer]: recorded(HISTORY) });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  const events = page.locator(".events .fn-scroller");
  const asked = () => talk.requests.filter((request) => request.before !== undefined).length;
  const back = async (than: number) =>
    expect(async () => {
      await events.press("End");
      await events.press("Home");
      expect(asked()).toBeGreaterThan(than);
    }).toPass();
  talk.refuseEarlier(503, { message: "its log is damaged" });
  await back(0);
  const failed = page.getByText("its log is damaged");
  await expect(failed).toBeVisible();
  const words = page.getByLabel("Message reviewer");
  await words.fill("The north");
  await expect(failed).toBeVisible();

  const held = talk.holdEarlier();
  await back(asked());
  held.pass();
  talk.refuse();
  const earlier = (status: number) => page.waitForResponse((response) => response.url().includes("before=") && response.status() === status);
  const [late, loaded] = [earlier(503), earlier(200)];
  await page.getByRole("button", { name: "Open again" }).click();
  await expect(failed).toBeHidden();
  await follows(page, "live");
  // It loads a page of its own, which would take back what the old one says.
  await (await loaded).finished();
  held.answer();
  await (await late).finished();
  talk.say(reviewer, said("new", "assistant", "The north berth is clear.", 90_000));
  await expect(events.getByText("The north berth is clear.")).toHaveCount(1);
  await expect(failed).toBeHidden();
  await expect(words).toHaveValue("The north");
});

// A stream resumed after a number that no longer holds is started over by the
// server: only what it sends now is shown, once.
test("a conversation the server starts over leaves nothing of the old one", async ({ page }) => {
  await page.clock.install();
  await flotillad(page);
  const both = "The north berth is clear.";
  const talk = await conversations(page, { [reviewer]: [...said("a", "assistant", "Only in the old one.", 20), ...said("b", "assistant", both, 40)] });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  const events = page.locator(".events .fn-scroller");
  await expect(events).toContainText(both);
  talk.refuse(503, { message: "its machine is away" });
  talk.cut();
  await expect(page.getByText("its machine is away")).toBeVisible();
  talk.renumber(reviewer, [...said("c", "assistant", both, 5), ...said("d", "assistant", "Only in the new one.", 15)]);
  talk.refuse();
  await page.clock.fastForward(60_000);
  await expect(events).toContainText("Only in the new one.");
  expect(talk.requests.filter((request) => request.before === undefined).at(-1)).toMatchObject({ after: 49 });
  await expect(events.getByText(both)).toHaveCount(1);
  await expect(events).not.toContainText("Only in the old one.");
  await follows(page, "live");
  // It is followed by its new numbers.
  talk.say(reviewer, said("e", "assistant", "And the south.", 30));
  await expect(events).toContainText("And the south.");
});

// Each message is headed by who sent it; only the operator's are "You".
test("a message from another crew or from flotilla names its sender", async ({ page }) => {
  await flotillad(page);
  const aide = "project:p/convoy:c/role:aide";
  await conversations(page, {
    [reviewer]: [
      ...said("p", "system", "The south berth is done.", 20, { kind: "peer", name: aide }),
      ...said("o", "system", "Carry on with the north berth.", 40, { kind: "orchestrator" }),
      ...said("m", "system", "[from flotilla (rule)]\n\nTwo came.\n\n[from aide (peer)]\n\nAt once.", 50, { kind: "orchestrator", name: "flotilla" }),
      ...said("h", "user", "Measure it in metres.", 60, { kind: "human" }),
      ...said("n", "user", "And note the depth.", 80),
    ],
  });
  await page.goto(`/?subject=${encodeURIComponent(reviewer)}`);
  await follows(page, "live");
  const events = page.locator(".events .fn-scroller");
  await expect(events).toContainText("And note the depth.");
  const read = (await events.innerText()).split("\n").filter((line) => line.trim());
  expect(read).toEqual([aide, "The south berth is done.", "orchestrator", "Carry on with the north berth.", "flotilla", "[from flotilla (rule)]", "Two came.", "[from aide (peer)]", "At once.", "You", "Measure it in metres.", "You", "And note the depth."]);
});

// What is typed stays until it is accepted, and with whom it is for; it is
// sent once however often it is pressed.
test("a message to a crew is sent once and kept until it is accepted", async ({ page }) => {
  const fleet = await flotillad(page);
  await conversations(page, { [reviewer]: recorded(["parallel-tools"]), [coder]: recorded(["edit-patch"]) });
  await page.goto(`/?subject=${encodeURIComponent(CONVOY)}`);
  const words = page.getByLabel("Message reviewer");
  await words.fill("The north");
  await page.getByRole("button", { name: "coder" }).click();
  await expect(page.getByLabel("Message coder")).toHaveValue("");
  await page.getByRole("button", { name: "reviewer" }).click();
  await expect(words).toHaveValue("The north");

  const answer = fleet.hold();
  await words.press("Enter");
  await words.press("Enter");
  await page.locator(".reply").evaluate((form: HTMLFormElement) => form.requestSubmit());
  await expect(page.locator(".send")).toBeDisabled();
  await expect(words).toHaveValue("The north");
  answer();
  await expect(words).toHaveValue("");
  await expect(page.locator(".note")).toHaveText("Sent");
  expect(fleet.runs).toMatchObject([{ path: "/verbs/message.send", body: { subjects: [`${CONVOY}/role:reviewer`], params: { text: "The north" } } }]);

  fleet.refuse("they are being replaced");
  await words.fill("The south");
  await words.press("Enter");
  await expect(page.locator(".note")).toContainText("they are being replaced");
  await expect(words).toHaveValue("The south");
  await expect(words).toBeEditable();
});
