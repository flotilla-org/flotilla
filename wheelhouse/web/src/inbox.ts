// The reader's inbox: its tabs, its rows, and the one chosen with what can be
// done with it.
import type { ActField, InboxAct, InboxItem, InboxRow, InboxView, Page } from "./core/wheelhouse_wasm";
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

  type Input = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
  function inputFor(field: ActField): Input {
    if (field.kind === "text") return element("textarea");
    if (field.kind === "choice") return element("select");
    const input = element("input");
    if (field.kind === "number") input.inputMode = "decimal";
    return input;
  }

  // An act's form. What is typed in it stays, however the item changes, until
  // the act has run.
  function form() {
    const at = element("form", "act");
    const run = element("button");
    const wrong = element("p", "error");
    let act: InboxAct;
    let index = 0;
    let ran = false;
    let inputs: { field: ActField; label: HTMLElement; input: Input }[] = [];
    const clear = () => inputs.forEach(({ field, input }) => (input.value = field.default));
    at.addEventListener("submit", (event) => {
      event.preventDefault();
      if (act.confirm && !window.confirm(act.confirm)) return;
      const refused = page.inboxRun(index, inputs.map(({ input }) => input.value));
      say(wrong, refused ?? "");
      ran ||= refused === undefined;
      acted();
    });
    return {
      at,
      written: () => ran || inputs.some(({ field, input }) => input.value !== field.default),
      draw(now: InboxAct, at_: number, { pending, failed }: InboxItem) {
        [act, index] = [now, at_];
        inputs = act.fields.map((field) => {
          const before = inputs.find((made) => made.field.name === field.name);
          if (before && JSON.stringify(before.field) === JSON.stringify(field)) return before;
          const [label, text, input] = [element("label"), element("span", "", field.label), inputFor(field)];
          if (input instanceof HTMLSelectElement) {
            const options = field.required ? field.options : ["", ...field.options];
            input.append(...options.map((option) => new Option(option, option)));
          }
          input.value = before && before.input.value !== before.field.default ? before.input.value : field.default;
          input.required = field.required;
          label.append(text, input);
          return { field, label, input };
        });
        if (ran && !pending) {
          if (!failed) clear();
          ran = false;
        }
        say(run, act.label);
        run.disabled = pending || act.unavailable !== "";
        run.title = act.unavailable || act.help;
        place(at, [...inputs.map(({ label }) => label), run, wrong]);
      },
    };
  }

  const [title, text] = [element("h3"), element("p", "text")];
  const outcome = element("p", "says");
  const links = new Map<string, HTMLElement>();
  /// Each item's forms, by verb.
  const forms = new Map<string, Map<string, ReturnType<typeof form>>>();
  let last: string | undefined;
  function drawItem(item: InboxItem | undefined) {
    if (last !== undefined && last !== item?.key) {
      const left = [...(forms.get(last)?.values() ?? [])];
      if (!left.some((form) => form.written())) forms.delete(last);
      links.clear();
    }
    last = item?.key;
    if (!item) return place(chosen, []);
    const its = forms.get(item.key) ?? new Map<string, ReturnType<typeof form>>();
    forms.set(item.key, its);
    say(title, item.title);
    say(text, item.text);
    say(outcome, item.pending ? "Running…" : item.failed ? `Failed: ${item.failed}` : "");
    const about = [...new Set(item.about)].map((address) => {
      const link = links.get(address) ?? button("link", address, () => openSubject(address));
      links.set(address, link);
      return link;
    });
    const acts = item.acts.map((act, index) => {
      const at = its.get(act.verb) ?? form();
      its.set(act.verb, at);
      at.draw(act, index, item);
      return at.at;
    });
    place(chosen, [title, text, ...about, ...acts, outcome]);
  }

  const tabbed: HTMLElement[] = [];
  return (view: InboxView) => {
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
        const at = rows.get(row.key) ?? rowOf(row.key);
        rows.set(row.key, at);
        at.draw(row, view.item?.key === row.key);
        return at.li;
      }),
    );
    drawItem(view.item);
  };
}
