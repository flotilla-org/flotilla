// The reader's inbox: its tabs and its rows, each of which opens its message.
import type { InboxRow, InboxView, Page } from "./core/wheelhouse_wasm";
import { button, element, place, say } from "./dom";

export function createInbox(root: HTMLElement, page: Page, openSubject: (address: string) => void, acted: () => void) {
  const tabs = element("nav", "tabs");
  const status = element("p", "says");
  const list = element("ul", "messages");
  const more = element("p", "says");
  root.replaceChildren(element("h2", "", "Inbox"), tabs, status, list, more);

  const rows = new Map<string, { li: HTMLLIElement; address: string; draw(row: InboxRow): void }>();
  let open: string | undefined;
  const mark = (at: { li: HTMLLIElement; address: string }) => {
    const press = at.li.firstElementChild!;
    if (at.address === open) press.setAttribute("aria-current", "true");
    else press.removeAttribute("aria-current");
  };
  function rowOf() {
    const li = element("li");
    const press = button("message", "", () => openSubject(made.address));
    const [title, line, time] = [element("span", "title"), element("span", "line"), element("span", "time")];
    press.append(title, line, time);
    li.append(press);
    const made = {
      li,
      address: "",
      draw(row: InboxRow) {
        made.address = row.address;
        say(title, row.title);
        say(line, row.line);
        say(time, row.time);
        mark(made);
      },
    };
    return made;
  }

  const tabbed: HTMLElement[] = [];
  /// Marks the message the page shows.
  const opened = (address: string | undefined) => {
    open = address;
    rows.forEach(mark);
  };
  const draw = (view: InboxView) => {
    view.tabs.forEach((label, index) => {
      const tab = (tabbed[index] ??= button("", "", () => {
        page.inboxTab(index);
        acted();
      }));
      say(tab, label);
      tab.setAttribute("aria-pressed", String(view.tab === index));
    });
    place(tabs, tabbed.slice(0, view.tabs.length));
    say(status, view.status || view.empty);
    say(more, view.more > 0 ? `and ${view.more} more` : "");
    const keys = new Set(view.rows.map((row) => row.key));
    for (const key of rows.keys()) if (!keys.has(key)) rows.delete(key);
    place(
      list,
      view.rows.map((row) => {
        const at = rows.get(row.key) ?? rowOf();
        rows.set(row.key, at);
        at.draw(row);
        return at.li;
      }),
    );
  };
  return { draw, opened };
}
