// One table of the fleet's, in binnacle's grid.
import { createColumnMenu, fromDescribed, GridWidget, type Availability, type DescribedTable, type Opened } from "@flotilla-org/binnacle";
import type { Page, WebDescribed, WebGrid } from "./core/wheelhouse_wasm";

const NAMESPACE = "flotilla";
/// The action that follows what a column's cell names.
const FOLLOW = "follow:";

export interface Links {
  openSubject(address: string): void;
  say(text: string): void;
}

interface Shown {
  table: DescribedTable;
  widget?: GridWidget<bigint, string, unknown>;
  laid: boolean;
}

export function createRows(root: HTMLElement, page: Page, links: Links, asked: () => void) {
  let shown: Shown | undefined;

  function close() {
    shown?.widget?.destroy();
    shown?.table.destroy();
    shown = undefined;
    root.replaceChildren();
  }

  async function open(name: string, wheres: string[]) {
    close();
    page.openRows(performance.now());
    const table = fromDescribed(name, { namespace: NAMESPACE, wheres }, { actions: true });
    const mine: Shown = { table, laid: false };
    shown = mine;
    const linked = (row: bigint, column: string) => {
      const [[value]] = table.source.cells([row], [column], new AbortController().signal) as unknown[][];
      if (typeof value !== "string") return undefined;
      return /^https?:\/\//.test(value) || page.tableOf(value) !== undefined ? value : undefined;
    };
    const opened = ({ subject, opening }: Opened) => {
      if (opening?.kind === "command") links.say(`Run in a terminal: ${opening.argv.join(" ")}`);
      else if (opening) links.say(`The browser can't open ${opening.recipe} yet`);
      else if (subject?.kind === "address") links.openSubject(subject.address);
    };
    const widget = await GridWidget.create(root, {
      source: table.source,
      label: `${name} table`,
      selectionUnit: "rows",
      onOpen: opened,
      actions: {
        catalogue: () =>
          table.columns().filter((column) => !column.nested).map((column) => ({
            id: FOLLOW + column.name,
            kind: "open" as const,
            label: `Follow ${column.header}`,
          })),
        rowActions: (row) =>
          Object.fromEntries(
            table
              .columns()
              .filter((column) => !column.nested && linked(row, column.name))
              .map((column): [string, Availability] => [FOLLOW + column.name, { type: "available" }]),
          ),
      },
      onAction({ action, rowIds: [row] }) {
        const link = action.startsWith(FOLLOW) && row !== undefined ? linked(row, action.slice(FOLLOW.length)) : undefined;
        if (link?.startsWith("http")) window.open(link, "_blank", "noopener");
        else if (link) links.openSubject(link);
      },
      // Where the grid says a verb failed, Escape puts it away.
      onMarkDismissed: (row) => widget.setActionMark(row, null),
    });
    if (shown !== mine) return widget.destroy();
    mine.widget = widget;
    createColumnMenu(widget);
    table.onRequest(asked);
    asked();
  }

  /// Serves the table shown.
  function exchange(now: number) {
    if (!shown?.widget) return;
    const { table, widget } = shown;
    // The classes are this module's own under both packages' names for them.
    table.exchange((source, grid) => page.exchange(source as unknown as WebDescribed, grid as unknown as WebGrid, now));
    if (shown.laid || !table.status().described) return;
    shown.laid = true;
    // As the desktop's tables start: a field without a title is bookkeeping.
    const layout = table.defaultLayout();
    const untitled = table.columns().filter((column) => column.title === null && !column.nested);
    const hidden = layout.view?.cols?.hidden;
    hidden?.push(...untitled.map((column) => column.name).filter((name) => !hidden.includes(name)));
    widget.restoreLayout(layout);
    widget.actionsChanged();
  }

  return { open, exchange };
}
