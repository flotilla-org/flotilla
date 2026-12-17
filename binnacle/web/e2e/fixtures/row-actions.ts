// Row Actions: 20 rows with string IDs over two columns, editable. The
// Table Source gives "Restart" (the default where available), "Open logs"
// and "Abandon" (on each pick, with a form, asking first), greyed on even rows; the host
// adds "Copy link". "row-3" takes none of the source's; "row-11" takes
// "Assign" too, whose vessel field the Subject Picker fills from four
// vessels. With `?none` there
// are no Row Actions at all. `window.fixture` reaches the widget and records
// every action run, activation, commit and Action Mark dismissed, which it
// clears.

import {
  fromRows,
  GridWidget,
  openSubjectPicker,
  type Availability,
  type RowActionProvider,
  type SubjectPick,
  type TableSource,
} from "../../src";

const ROWS = Array.from({ length: 20 }, (_, i) => `row-${i}`);
const COLS = ["state", "since"];

const fixture = {
  widget: null as unknown as GridWidget<string, string, string>,
  actions: [] as { action: string; rowIds: string[]; values: Record<string, unknown> }[],
  activated: [] as string[],
  committed: [] as string[],
  dismissed: [] as string[],
  picks: [] as SubjectPick[],
  /** The last frame's focused cell and edit, by IDs. */
  frame: null as { focusIds: unknown; editing: unknown } | null,
};

const none = new URLSearchParams(location.search).has("none");

const source: TableSource<string, string, string> = {
  rows: {
    count: () => ROWS.length,
    window: (start, end) => ROWS.slice(start, end),
    label: (id) => id,
    locate: (id) => ({ type: "Found", position: ROWS.indexOf(id) }),
  },
  cols: {
    count: () => COLS.length,
    window: (start, end) => COLS.slice(start, end),
    locate: (id) => ({ type: "Found", position: COLS.indexOf(id) }),
  },
  cells: (rows, cols) => rows.map((r) => cols.map((c) => `${r}.${c}`)),
};
const sourceActions: RowActionProvider<string> = {
  catalogue: () => [
    { id: "restart", kind: "invoke", label: "Restart", key: "r", default: true, help: "Starts it again" },
    { id: "logs", kind: "open", label: "Open logs", key: "l" },
    {
      id: "abandon",
      kind: "invoke",
      label: "Abandon",
      key: "a",
      destructive: true,
      picks: "each",
      confirm: "{state} since {since}",
      params: [
        { name: "reason", label: "Reason", type: "text" },
        { name: "after", label: "After (hours)", type: "number" },
      ],
    },
    {
      id: "assign",
      kind: "invoke",
      label: "Assign",
      key: "g",
      params: [{ name: "vessel", label: "Vessel", type: "subject", kind: "vessel", where: "state == 'open'" }],
    },
  ],
  rowActions: (rowId) => {
    if (rowId === "row-3") return {};
    const even = ROWS.indexOf(rowId) % 2 === 0;
    const greyed: Availability = { type: "inapplicable", condition: "state is idle" };
    // Answered later, as a server would.
    return Promise.resolve({
      restart: even ? greyed : { type: "available" },
      logs: { type: "available" },
      abandon: even ? greyed : { type: "available" },
      ...(rowId === "row-11" ? { assign: { type: "available" } as Availability } : {}),
    });
  },
};

const hostActions: RowActionProvider<string> = {
  catalogue: () => [{ id: "copy-link", kind: "invoke", label: "Copy link", key: "c" }],
  rowActions: () => ({ "copy-link": { type: "available" } }),
};

const host = document.querySelector<HTMLElement>("#grid")!;
fixture.widget = await GridWidget.create(host, {
  source: none ? source : { ...source, actions: sourceActions },
  rowHeight: 24,
  columnWidth: 100,
  ...(none ? {} : { actions: hostActions }),
  onAction: (invoked) => void fixture.actions.push(invoked),
  onPickSubject: (pick) => {
    fixture.picks.push(pick);
    const vessels = ["work", "aft", "keel", "bow"].map((name) => ({ name }));
    return openSubjectPicker(fixture.widget.element, fromRows(vessels, [{ key: "name" }]), {
      title: `Pick a ${pick.kind}`,
      subject: (i) => `vessel:${vessels[i]!.name}`,
      rowHeight: 24,
      columnWidth: 120,
    });
  },
  onActivate: ({ rowId }) => void fixture.activated.push(rowId),
  onCommit: (rowId, colId, value) => void fixture.committed.push(`${rowId}.${colId}=${String(value)}`),
  onMarkDismissed: (rowId) => {
    fixture.dismissed.push(rowId);
    fixture.widget.setActionMark(rowId, null);
  },
  onFrame: (frame) => {
    fixture.frame = { focusIds: frame.focusIds, editing: frame.editing };
    if (frame.painted) host.dataset.painted = "true";
  },
});
(window as unknown as { fixture: typeof fixture }).fixture = fixture;
