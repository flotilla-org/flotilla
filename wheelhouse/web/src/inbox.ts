// The reader's inbox: its tabs, its rows, and the one chosen with what can be
// done with it.
import type { InboxAct, InboxItem, InboxRow, InboxView, Page } from "./core/wheelhouse_wasm";
import { button, element, place, say } from "./dom";

export function createInbox(root: HTMLElement, page: Page, openSubject: (address: string) => void, acted: () => void) {
  const tabs = element("nav", "tabs");
  const status = element("p", "says");
  const list = element("ul", "messages");
  const more = element("p", "says");
  const chosen = element("article");
  root.replaceChildren(element("h2", "", "Inbox"), tabs, status, list, more, chosen);

  const rows = new Map<string, { li: HTMLLIElement; draw(row: InboxRow, chosen: boolean): void }>();
  function rowOf(key: string) {
    const li = element("li");
    const press = button("message", "", () => {
      page.inboxChoose(key);
      acted();
    });
    const [title, line, time] = [element("span", "title"), element("span", "line"), element("span", "time")];
    press.append(title, line, time);
    li.append(press);
    return {
      li,
      draw(row: InboxRow, chosen: boolean) {
        say(title, row.title);
        say(line, row.line);
        say(time, row.time);
        press.setAttribute("aria-pressed", String(chosen));
      },
    };
  }

  function form(act: InboxAct, index: number, wrong: HTMLElement) {
    const at = element("form", "act");
    const inputs = act.fields.map((field) => {
      const label = element("label", "", field.label);
      const input = field.kind === "text" ? element("textarea") : field.kind === "choice" ? element("select") : element("input");
      if (input instanceof HTMLSelectElement) {
        const options = field.required ? field.options : ["", ...field.options];
        input.append(...options.map((option) => new Option(option, option)));
      }
      if (input instanceof HTMLInputElement && field.kind === "number") input.inputMode = "decimal";
      input.value = field.default;
      input.required = field.required;
      label.append(input);
      at.append(label);
      return input;
    });
    const run = element("button", "", act.label);
    run.disabled = act.unavailable !== "";
    run.title = act.unavailable || act.help;
    at.append(run);
    at.addEventListener("submit", (event) => {
      event.preventDefault();
      if (act.confirm && !window.confirm(act.confirm)) return;
      say(wrong, page.inboxRun(index, inputs.map((input) => input.value)) ?? "");
      acted();
    });
    return at;
  }

  // Made again only when the item or its acts change, so a reply being typed
  // stays as rows come and go around it.
  let made = "";
  const outcome = element("p", "says");
  function drawItem(item: InboxItem | undefined) {
    const { pending, failed, ...lasting } = item ?? { pending: false, failed: "" };
    const now = JSON.stringify(lasting);
    if (now !== made) {
      made = now;
      const wrong = element("p", "error");
      chosen.replaceChildren(
        ...(item
          ? [
              element("h3", "", item.title),
              element("p", "text", item.text),
              ...item.about.map((address) => button("link", address, () => openSubject(address))),
              ...item.acts.map((act, index) => form(act, index, wrong)),
              wrong,
              outcome,
            ]
          : []),
      );
    }
    say(outcome, pending ? "Running…" : failed ? `Failed: ${failed}` : "");
  }

  return (view: InboxView) => {
    const labels = view.tabs.map((label, index) => {
      const tab = button("", label, () => {
        page.inboxTab(index);
        acted();
      });
      tab.setAttribute("aria-pressed", String(view.tab === index));
      return tab;
    });
    tabs.replaceChildren(...labels);
    say(status, view.status || view.empty);
    say(more, view.more > 0 ? `and ${view.more} more` : "");
    const keys = new Set(view.rows.map((row) => row.key));
    for (const key of rows.keys()) if (!keys.has(key)) rows.delete(key);
    place(
      list,
      view.rows.map((row) => {
        const at = rows.get(row.key) ?? rowOf(row.key);
        rows.set(row.key, at);
        at.draw(row, view.item?.key === row.key);
        return at.li;
      }),
    );
    drawItem(view.item ?? undefined);
  };
}
