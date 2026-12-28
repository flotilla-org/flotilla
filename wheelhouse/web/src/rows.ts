// One table of the fleet's, in binnacle's grid.
import { createColumnMenu, fromDescribed, GridWidget, type Availability, type DescribedTable, type Opened } from "@flotilla-org/binnacle";
import type { Page, WebDescribed, WebGrid } from "./core/wheelhouse_wasm";

/// The action that follows what a column's cell names.
const FOLLOW = "follow:";

export interface Links {
  openSubject(address: string): void;
  say(text: string): void;
}

interface Shown {
  table: DescribedTable;
  widget?: GridWidget<bigint, string, unknown>;
}

export function createRows(root: HTMLElement, page: Page, links: Links, asked: () => void) {
  let shown: Shown | undefined;

  function close() {
    shown?.widget?.destroy();
    shown?.table.destroy();
    shown = undefined;
    root.replaceChildren();
  }

  /// Shows table `name`, or only its row of the subject at `address`.
  async function open(name: string, address: string | undefined) {
    close();
    const table = fromDescribed(name, page.openRows(address, performance.now()), { actions: true });
    const mine: Shown = { table };
    shown = mine;
    const linked = (row: bigint, column: string) => {
      const [[value]] = table.source.cells([row], [column], new AbortController().signal) as unknown[][];
      const leads = typeof value === "string" ? page.leads(value) : undefined;
      return leads && { leads, to: value as string };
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
        if (link?.leads === "page") window.open(link.to, "_blank", "noopener");
        else if (link) links.openSubject(link.to);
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
    const layout = page.takeLayout();
    if (layout === undefined) return;
    widget.restoreLayout(JSON.parse(layout));
    widget.actionsChanged();
  }

  /// Shows no table, and reads none.
  function leave() {
    close();
    page.openRows(undefined, performance.now());
  }

  return { open, exchange, leave };
}
