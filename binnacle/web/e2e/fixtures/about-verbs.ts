// A Described Table of notes, each with a name and phase of its own, about a
// convoy, with its server's verbs of both kinds. The confirm templates of
// the convoy's verbs name columns of the convoys' table. `window.fixture`
// reaches the widget.

import { fromDescribed, GridWidget, loadBinnacle } from "../../src";
import { bridge } from "../../src/wasm";

const NDJSON = "application/x-ndjson";
const lines = (...messages: object[]) => new TextEncoder().encode(messages.map((m) => JSON.stringify(m) + "\n").join(""));
const fields = (...names: string[]) => names.map((name) => ({ name, type: "string" }));

const verb = (name: string, key: string, label: string, confirm: string) => ({
  name,
  subject: name.split(".")[0],
  label,
  key,
  default: false,
  effect: "destructive",
  idempotent: false,
  picks: "each",
  when: [],
  confirm,
  reads: [],
  source: "builtin",
});

await loadBinnacle();
const table = fromDescribed("notes", { namespace: "flotilla" }, { actions: true });
table.pollRequest();
table.open(NDJSON);
table.feed(
  lines(
    {
      type: "table",
      table: "notes",
      schema: {
        fields: fields("name", "phase", "address", "convoy"),
        primaryKey: ["name"],
        subject: { kind: "note", field: "address" },
        about: [{ kind: "convoy", field: "convoy" }],
      },
    },
    {
      type: "rows",
      rows: [
        { name: "first", phase: "unread", address: "note:first", convoy: "convoy:sea%20star" },
        { name: "second", phase: "unread", address: "note:second", convoy: "convoy:moon" },
      ],
    },
    { type: "synced" },
  ),
);

const verbs = new (bridge().WebVerbs)("flotilla");
const catalogue = {
  verbs: lines(
    { type: "table", table: "verbs", schema: { fields: fields("name"), primaryKey: ["name"] } },
    {
      type: "rows",
      rows: [
        verb("convoy.end", "e", "End convoy", "End {metadata.name}?"),
        verb("convoy.sink", "k", "Sink", "Sink {name}?"),
        verb("convoy.sell", "l", "Sell", "Sell {name}, now {phase}?"),
        verb("note.burn", "b", "Burn", "Burn {name}, now {phase}?"),
      ],
    },
    { type: "synced" },
  ),
  verbs_params: lines(
    { type: "table", table: "verbs_params", schema: { fields: fields("verb", "name"), primaryKey: ["verb", "name"] } },
    { type: "synced" },
  ),
};
for (const [name, body] of Object.entries(catalogue)) {
  verbs.open(name, NDJSON);
  verbs.feed(name, body);
}

const host = document.querySelector<HTMLElement>("#grid")!;
const widget = await GridWidget.create(host, {
  source: table.source,
  rowHeight: 24,
  columnWidth: 100,
  onFrame: (frame) => {
    if (frame.painted) host.dataset.painted = "true";
  },
});
table.exchange((described, grid) => {
  described.setVerbs(verbs);
  described.declareActions(grid);
  return undefined;
});
(window as unknown as { fixture: unknown }).fixture = { widget, rows: table.source.rows.window(0, 2, new AbortController().signal) };
