// The live page: one loop takes in what came, shows it, and carries what the
// wasm asks for next.
import { Page, type Core, type Effect } from "./core/wheelhouse_wasm";
import { createCarrier } from "./carrier";
import { element, say } from "./dom";
import { createInbox } from "./inbox";
import { createRows } from "./rows";
import { createSidebar } from "./sidebar";

const FIRST_TABLE = "convoys";
/// How often the page is drawn again though nothing comes, for its ages.
const MOMENT = 1000;

export function live(core: Core, root: HTMLElement) {
  const page = new Page(-60 * new Date().getTimezoneOffset());
  const [side, main, aside] = [element("div", "sidebar"), element("div", "table"), element("aside", "inbox")];
  const [bar, standing, note, frame] = [element("header"), element("output", "standing"), element("output", "says"), element("div", "grid")];
  const picker = element("select");
  picker.setAttribute("aria-label", "Table");
  bar.append(picker, standing, note);
  main.append(bar, frame);
  document.body.classList.add("live");
  root.replaceChildren(side, main, aside);

  let timer = 0;
  const wake = (at: number) => {
    clearTimeout(timer);
    timer = window.setTimeout(pump, Math.max(0, at - performance.now()));
  };
  /// Everything that has come by the time the page is next idle is drawn at once.
  const soon = () => wake(0);

  const openSubject = (address: string) => {
    const table = page.tableOf(address);
    if (table === undefined) say(note, `No table lists ${address}`);
    else show(table, address);
  };
  const carryOut = (effect: Effect) => {
    switch (effect.effect) {
      case "focus":
        core.complete(effect.request, undefined, undefined);
        break;
      case "materialize":
        openSubject(effect.entity.id);
        core.complete(effect.request, undefined, "the browser can't open workspaces yet");
        break;
      case "inspect":
        openSubject(effect.entity.id);
        break;
      case "open-url":
        window.open(effect.url, "_blank", "noopener");
        break;
      case "copy-url":
        void navigator.clipboard?.writeText(effect.url);
        break;
      case "invoke-verb":
        page.run(effect.request, effect.verb, effect.entity.kind, effect.entity.id, effect.reason);
        soon();
        break;
    }
  };
  const sidebar = createSidebar(side, core, carryOut);
  const drawInbox = createInbox(aside, page, openSubject, soon);
  const rows = createRows(frame, page, { openSubject, say: (text) => say(note, text) }, soon);
  const carry = createCarrier(page, soon);

  /// Shows `table`, or only the row of the subject at `address`.
  function show(table: string, address?: string) {
    const url = new URL(location.href);
    url.searchParams.set("table", table);
    if (address === undefined) url.searchParams.delete("subject");
    else url.searchParams.set("subject", address);
    history.replaceState(null, "", url);
    say(note, address ?? "");
    choose(table);
    void rows.open(table, address === undefined ? [] : [`address == ${JSON.stringify(address)}`]);
  }
  function choose(table: string) {
    if (![...picker.options].some((option) => option.value === table)) picker.add(new Option(table, table));
    picker.value = table;
  }
  picker.addEventListener("change", () => show(picker.value));

  function pump() {
    const now = performance.now();
    // First, so that nothing thrown below ends the loop.
    wake(now + MOMENT);
    page.pump(core, now);
    sidebar.follow();
    rows.exchange(now);
    const inbox = page.inbox(now, Date.now());
    if (inbox) drawInbox(inbox);
    const stands = page.standing();
    if (stands) {
      document.body.dataset.reading = stands.reading;
      say(standing, stands.reading === "signed-out" ? `Sign in: open the link that "flotilla web login" prints. ${stands.says}` : stands.says);
    }
    const tables = page.tables();
    if (tables) {
      const table = picker.value;
      picker.replaceChildren(...tables.map((name) => new Option(name, name)));
      choose(table);
    }
    carry();
    wake(Math.min(page.due() ?? Infinity, now + MOMENT));
  }

  const { searchParams } = new URL(location.href);
  show(searchParams.get("table") ?? FIRST_TABLE, searchParams.get("subject") ?? undefined);
  pump();
}
