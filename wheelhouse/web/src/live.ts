// The live page: one loop takes in what came, shows it, and carries what the
// wasm asks for next.
import { Page, type Core, type Effect } from "./core/wheelhouse_wasm";
import { createCarrier } from "./carrier";
import { createConversation } from "./conversation";
import { element, say } from "./dom";
import { createInbox } from "./inbox";
import { createRows } from "./rows";
import { createSidebar } from "./sidebar";
import { flotillad } from "./streams";

const FIRST_TABLE = "convoys";
/// How often the page is drawn again though nothing comes, for its ages.
const MOMENT = 1000;

export function live(core: Core, root: HTMLElement) {
  const page = new Page(-60 * new Date().getTimezoneOffset());
  const [side, main, aside] = [element("div", "side"), element("div", "table"), element("aside", "inbox")];
  const [tree, foot] = [element("div", "sidebar"), element("footer")];
  const [bar, titled, standing, note] = [element("header"), element("h1"), element("output", "standing"), element("output", "says")];
  const frame = element("div", "grid");
  const talk = element("section", "conversation");
  const picker = element("select");
  picker.setAttribute("aria-label", "Table");
  // Shown while no table is, and not among those to choose.
  const none = new Option("Tables", "");
  none.hidden = true;
  picker.add(none);
  foot.append(picker);
  side.append(tree, foot);
  bar.append(titled, standing, note);
  main.append(bar, frame, talk);
  document.body.classList.add("live");
  root.replaceChildren(side, main, aside);

  let timer = 0;
  const wake = (at: number) => {
    clearTimeout(timer);
    timer = window.setTimeout(pump, Math.max(0, at - performance.now()));
  };
  /// Everything that has come by the time the page is next idle is drawn at once.
  const soon = () => wake(0);

  /// Shows a crew's conversation, or another subject's row: why not, where no
  /// table has one.
  const openSubject = (address: string): string | undefined => {
    if (page.converses(address)) {
      converse(address);
      return;
    }
    const table = page.tableOf(address);
    if (table === undefined) {
      say(note, `No table lists ${address}`);
      return note.textContent!;
    }
    show(table, address);
  };
  /// The subject the grid asked to open. It opens at the end of a turn, as
  /// that ends the grid, which may still be drawing what asked.
  let opening: string | undefined;
  const openNext = (address: string) => {
    opening = address;
    soon();
  };
  const carryOut = (effect: Effect) => {
    switch (effect.effect) {
      case "focus":
        core.complete(effect.request, undefined, undefined);
        break;
      case "materialize":
        core.complete(effect.request, undefined, openSubject(effect.entity.id));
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
  const sidebar = createSidebar(tree, core, carryOut);
  const drawInbox = createInbox(aside, page, openSubject, soon);
  const rows = createRows(frame, page, { openSubject: openNext, say: (text) => say(note, text) }, soon);
  const conversation = createConversation(talk, page, flotillad, openSubject, soon);
  const carry = createCarrier(page, soon);

  /// The address bar names what is shown.
  function name(table: string | undefined, subject: string | undefined) {
    const url = new URL(location.href);
    for (const [key, value] of Object.entries({ table, subject })) {
      if (value === undefined) url.searchParams.delete(key);
      else url.searchParams.set(key, value);
    }
    history.replaceState(null, "", url);
    page.show(subject);
    say(titled, table ?? "");
    [frame.hidden, talk.hidden] = [table === undefined, table !== undefined];
  }
  /// Shows `table`, or only the row of the subject at `address`.
  function show(table: string, address?: string) {
    name(table, address);
    page.converse(undefined);
    conversation.close();
    say(note, address ?? "");
    choose(table);
    void rows.open(table, address);
  }
  /// Shows the conversation of the convoy or session at `address`.
  function converse(address: string) {
    name(undefined, address);
    rows.leave();
    say(note, "");
    choose("");
    page.converse(address);
    soon();
  }
  function choose(table: string) {
    if (![...picker.options].some((option) => option.value === table)) picker.add(new Option(table, table));
    picker.value = table;
  }
  picker.addEventListener("change", () => picker.value && show(picker.value));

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
      picker.replaceChildren(none, ...tables.map((name) => new Option(name, name)));
      choose(table);
    }
    const conversed = page.conversation(now);
    if (conversed) conversation.draw(conversed);
    const next = page.follow(now);
    if (next) conversation.follow(next);
    if (opening !== undefined) {
      const address = opening;
      opening = undefined;
      openSubject(address);
    }
    carry();
    wake(Math.min(page.due() ?? Infinity, now + MOMENT));
  }

  const { searchParams } = new URL(location.href);
  const [table, subject] = [searchParams.get("table") ?? undefined, searchParams.get("subject") ?? undefined];
  if (table === undefined && subject !== undefined && page.converses(subject)) converse(subject);
  else show(table ?? FIRST_TABLE, subject);
  pump();
}
