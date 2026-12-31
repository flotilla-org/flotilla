// The live page: one loop takes in what came, shows it, and carries what the
// wasm asks for next.
import { Page, type Core, type Effect } from "./core/wheelhouse_wasm";
import { createCarrier } from "./carrier";
import { createConversation } from "./conversation";
import { button, element, say } from "./dom";
import { createInbox } from "./inbox";
import { createMessage } from "./message";
import { fitted, narrow } from "./phone";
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
  const [letter, answer] = [element("article", "letter"), element("section", "answer")];
  answer.setAttribute("aria-label", "Answer");
  // Where a phone, which shows one thing at a time, goes back to.
  const ways = element("nav", "ways");
  ways.setAttribute("aria-label", "Page");
  const way = { fleet: button("", "Fleet", () => go({})), inbox: button("", "Inbox", () => go({ inbox: "" })) };
  ways.append(way.fleet, way.inbox);
  const picker = element("select");
  picker.setAttribute("aria-label", "Table");
  // Shown while no table is, and not among those to choose.
  const none = new Option("Tables", "");
  none.hidden = true;
  picker.add(none);
  foot.append(picker);
  side.append(tree, foot);
  const retry = button("retry", "Try again", () => {
    page.retry();
    soon();
  });
  retry.hidden = true;
  bar.append(titled, standing, retry, note);
  main.append(bar, letter, frame, talk, answer);
  document.body.classList.add("live");
  root.replaceChildren(ways, side, main, aside);
  fitted(root);

  let timer = 0;
  const wake = (at: number) => {
    clearTimeout(timer);
    timer = window.setTimeout(pump, Math.max(0, at - performance.now()));
  };
  /// Everything that has come by the time the page is next idle is drawn at once.
  const soon = () => wake(0);

  /// Opens a message, a crew's conversation, or another subject's row: why
  /// not, where no table has one.
  const openSubject = (address: string): string | undefined => {
    if (page.opens(address) !== "row") {
      go({ subject: address });
      return;
    }
    const table = page.tableOf(address);
    if (table === undefined) {
      say(note, `No table lists ${address}`);
      return note.textContent!;
    }
    go({ table, subject: address });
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
  const inbox = createInbox(aside, page, openSubject, soon);
  const rows = createRows(frame, page, { openSubject: openNext, say: (text) => say(note, text) }, soon);
  const conversation = createConversation(talk, page, flotillad, openSubject, soon);
  const message = createMessage(letter, answer, page, openSubject, soon);
  const carry = createCarrier(page, soon);

  /// Goes to what `to` names, as the browser's next page.
  function go(to: { table?: string; subject?: string; inbox?: "" }) {
    const url = new URL(location.href);
    for (const key of ["table", "subject", "inbox"] as const) {
      const value = to[key];
      if (value === undefined) url.searchParams.delete(key);
      else url.searchParams.set(key, value);
    }
    if (url.href !== location.href) history.pushState(null, "", url);
    route();
  }
  /// Shows what the address bar names. With nothing named, a page with room
  /// beside the sidebar shows a table.
  function route() {
    const { searchParams } = new URL(location.href);
    const [table, subject] = [searchParams.get("table") ?? undefined, searchParams.get("subject") ?? undefined];
    const opens = table === undefined && subject !== undefined ? page.opens(subject) : "row";
    const nothing = table === undefined && subject === undefined;
    const shows = !nothing ? "open" : searchParams.has("inbox") ? "inbox" : "fleet";
    document.body.dataset.shows = shows;
    for (const [name, at] of Object.entries(way)) {
      if (name === shows) at.setAttribute("aria-current", "page");
      else at.removeAttribute("aria-current");
    }
    conversation.close();
    message.leave();
    say(note, "");
    page.show(subject);
    inbox.opened(opens === "message" ? subject : undefined);
    const shown = opens === "row" && !(nothing && narrow.matches) ? (table ?? FIRST_TABLE) : undefined;
    say(titled, shown ?? "");
    choose(shown ?? "");
    frame.hidden = shown === undefined;
    talk.hidden = opens !== "conversation";
    letter.hidden = answer.hidden = opens !== "message";
    if (opens === "message") page.read(subject!, performance.now());
    else page.converse(opens === "conversation" ? subject : undefined, performance.now());
    if (shown === undefined) rows.leave();
    else {
      say(note, subject ?? "");
      void rows.open(shown, subject);
    }
    soon();
  }
  window.addEventListener("popstate", route);
  narrow.addEventListener("change", () => document.body.dataset.shows !== "open" && route());
  function choose(table: string) {
    if (![...picker.options].some((option) => option.value === table)) picker.add(new Option(table, table));
    picker.value = table;
  }
  picker.addEventListener("change", () => picker.value && go({ table: picker.value }));

  function pump() {
    const now = performance.now();
    // First, so that nothing thrown below ends the loop.
    wake(now + MOMENT);
    page.pump(core, now);
    sidebar.follow();
    rows.exchange(now);
    const listed = page.inbox(now, Date.now());
    if (listed) inbox.draw(listed);
    const stands = page.standing();
    if (stands) {
      document.body.dataset.reading = stands.reading;
      retry.hidden = !stands.retry;
      say(standing, stands.reading === "signed-out" ? `Sign in: open the link that "flotilla web login" prints. ${stands.says}` : stands.says);
    }
    const tables = page.tables();
    if (tables) {
      const table = picker.value;
      picker.replaceChildren(none, ...tables.map((name) => new Option(name, name)));
      choose(table);
    }
    // Before its conversation, which its row names.
    const read = page.message(now, Date.now());
    if (read) {
      message.draw(read);
      talk.hidden = read.conversation == null;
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

  route();
  pump();
}
