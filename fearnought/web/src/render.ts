// Draws what the wasm side placed as nested page elements, and keeps them:
// only what is new or changed is touched, so a selection, the focus and what
// a screen reader is on stay where they are.

import type { Header, Match, Node, Placed, Run } from "./binding";
import { FormView, type FormInput } from "./form";

export interface Events {
  toggle(key: bigint): void;
  answer(key: bigint, id: string, input: FormInput, value: string): void;
  open(target: OpenTarget, event: MouseEvent): void;
  /** Whether the host opens files and subagents' threads. */
  opens(): boolean;
  /** Whether the host takes answers. */
  answers(): boolean;
}

export type OpenTarget =
  /** The browser follows it, unless the event's default is prevented. */
  | { kind: "url"; url: string }
  /** A file named by a link, on the conversation's own machine. */
  | { kind: "path"; path: string }
  /** A subagent's conversation. */
  | { kind: "thread"; thread: string };

/** A place in a Block's text, in UTF-16 code units. */
export interface Place {
  key: bigint;
  at: number;
}

interface DrawnRun {
  run: Run;
  outer: globalThis.Node;
  text: Text;
}

interface Drawn {
  key: bigint;
  node: Node;
  el: HTMLElement;
  /** Where its children go, for a container. */
  body?: HTMLElement;
  /** Its runs of text, a list for each element that holds some. */
  lines: DrawnRun[][];
  form?: FormView;
}

function make<K extends keyof HTMLElementTagNameMap>(tag: K, className = "", text = ""): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  if (className) el.className = className;
  if (text) el.textContent = text;
  return el;
}

const FOLLOWING = 4; // Node.DOCUMENT_POSITION_FOLLOWING: Node here is the wasm side's.

const color = (name: string) => (name.startsWith("#") ? name : `var(--_${name})`);

const sameStyle = (a: Run, b: Run) =>
  a.at === b.at &&
  a.href === b.href &&
  a.path === b.path &&
  a.color === b.color &&
  a.background === b.background &&
  (a.tags?.join() ?? "") === (b.tags?.join() ?? "");

export class Page {
  readonly content = make("div", "fn-content");
  private readonly drawn = new Map<bigint, Drawn>();
  private readonly texts = new WeakMap<globalThis.Node, { drawn: Drawn; run: DrawnRun }>();

  constructor(private readonly events: Events) {}

  /** Draws `placed` and returns the height of each row it shows. */
  draw(placed: Placed[]): Float32Array {
    for (const { form } of this.drawn.values()) form?.takes(this.events.answers());
    const keys = new Set(placed.map((p) => p.key));
    for (const [key, drawn] of this.drawn) {
      if (keys.has(key)) continue;
      drawn.el.remove();
      this.drawn.delete(key);
    }

    interface Open {
      body: HTMLElement;
      last: HTMLElement | null;
      /** Where the rows in it end. */
      end: HTMLElement;
      foot: boolean;
    }
    const open: Open[] = [{ body: this.content, last: null, end: this.content, foot: false }];
    /** The tops of the rows in order: an element's own, or for a footer its body's end. */
    const rows: [HTMLElement, "top" | "bottom"][] = [];
    const close = (depth: number) => {
      while (open.length > depth + 1) {
        const { end, foot } = open.pop()!;
        if (foot) rows.push([end, "bottom"]);
      }
    };
    for (const p of placed) {
      close(p.depth);
      const drawn = this.update(p);
      const parent = open[open.length - 1]!;
      const next = parent.last ? parent.last.nextSibling : parent.body.firstChild;
      if (next !== drawn.el) parent.body.insertBefore(drawn.el, next);
      parent.last = drawn.el;
      if (parent.body.tagName !== "DIV" && !p.held) parent.end = drawn.el;
      drawn.el.toggleAttribute("data-head", p.head);
      drawn.el.toggleAttribute("data-foot", p.foot);
      drawn.el.toggleAttribute("data-held", p.held);
      if (p.head || (!drawn.body && !p.held)) rows.push([drawn.el, "top"]);
      if (drawn.body) open.push({ body: drawn.body, last: null, end: drawn.body, foot: p.foot });
    }
    close(0);

    // A row is as high as the way to the next one, whatever a host's styles
    // put between them.
    const tops = rows.map(([el, edge]) => el.getBoundingClientRect()[edge]);
    tops.push(this.content.getBoundingClientRect().bottom);
    return Float32Array.from(rows, (_, i) => tops[i + 1]! - tops[i]!);
  }

  private update(p: Placed): Drawn {
    let drawn = this.drawn.get(p.key);
    const node = p.node;
    if (!node) return drawn!;
    if (!drawn || !this.redraw(drawn, node)) {
      const next = this.create(p.key, node);
      drawn?.el.replaceWith(next.el);
      drawn = next;
      this.drawn.set(p.key, drawn);
    }
    drawn.node = node;
    return drawn;
  }

  private create(key: bigint, node: Node): Drawn {
    const container = (el: HTMLElement, head: HTMLElement | null, body: HTMLElement): Drawn => {
      if (head) el.append(head);
      if (body !== el) el.append(body);
      const drawn: Drawn = { key, node, el, body, lines: [] };
      this.redraw(drawn, node);
      return drawn;
    };
    const block = (inner: HTMLElement, name: string): Drawn => {
      const el = make("div", `fn-block fn-${name}`);
      el.append(inner);
      return { key, node, el, lines: [] };
    };
    switch (node.kind) {
      case "turn":
        return container(make("article"), make("div", "fn-turn-head"), make("div", "fn-body"));
      case "section": {
        const head = make("div", "fn-section-head");
        const toggle = make("button", "fn-toggle");
        toggle.type = "button";
        toggle.addEventListener("click", () => this.events.toggle(key));
        head.append(toggle);
        return container(make("section"), head, make("div", "fn-body"));
      }
      case "list": {
        // Only its items may be in it, so it is its own body.
        const el = make(node.ordered ? "ol" : "ul", "fn-list");
        return container(el, null, el);
      }
      case "item":
        return container(make("li", "fn-item"), make("div", "fn-task"), make("div", "fn-body"));
      case "quote":
        return container(make("blockquote", "fn-quote"), make("div", "fn-alert"), make("div", "fn-body"));
      case "footnote":
        return container(make("div", "fn-footnote"), make("div", "fn-footnote-label"), make("div", "fn-body"));
      case "rule":
        return block(make("hr"), "rule");
      case "text": {
        const drawn = block(document.createElement(node.tag), node.block);
        this.redraw(drawn, node);
        return drawn;
      }
      case "table": {
        const drawn = block(make("table"), "table");
        this.redraw(drawn, node);
        return drawn;
      }
      case "form": {
        const form = new FormView((id, input, value) => this.events.answer(key, id, input, value), this.events.answers());
        const drawn = block(form.el, "form");
        drawn.form = form;
        form.update(node.items);
        return drawn;
      }
    }
  }

  /** Makes `drawn` show `node`; false if it takes another element. */
  private redraw(drawn: Drawn, node: Node): boolean {
    const was = drawn.node;
    const { el } = drawn;
    if (was.kind !== node.kind) return false;
    switch (node.kind) {
      case "turn":
        el.className = `fn-turn fn-${node.role}`;
        el.setAttribute("aria-label", node.label);
        el.firstElementChild!.textContent = node.pending ? `${node.label} · ${node.pending}` : node.label;
        return true;
      case "section":
        el.className = `fn-section fn-${node.section}`;
        this.header(el.firstElementChild as HTMLElement, node.header, node.collapsed);
        return true;
      case "list":
        return node.ordered === (was as typeof node).ordered;
      case "item":
        this.item(el as HTMLLIElement, node.number, node.done);
        return true;
      case "quote":
        el.dataset.alert = node.alert ?? "";
        el.firstElementChild!.textContent = node.alert ?? "";
        return true;
      case "footnote":
        el.firstElementChild!.textContent = node.label;
        return true;
      case "rule":
        return true;
      case "text": {
        const previous = was as typeof node;
        if (previous.tag !== node.tag || previous.block !== node.block) return false;
        drawn.lines[0] = this.runs(drawn, el.firstElementChild!, drawn.lines[0] ?? [], node.runs);
        if (node.language) el.dataset.language = node.language;
        return true;
      }
      case "table":
        this.table(drawn, el.firstElementChild as HTMLTableElement, node.rows);
        return true;
      case "form":
        drawn.form!.update(node.items);
        return true;
    }
  }

  private header(head: HTMLElement, header: Header, collapsed: boolean) {
    const toggle = head.firstElementChild as HTMLButtonElement;
    toggle.setAttribute("aria-expanded", String(!collapsed));
    const part = (name: string, text: string) => (text ? [make("span", `fn-${name}`, text), " "] : []);
    toggle.replaceChildren(
      ...part("kind", header.tool),
      ...part("label", header.label),
      ...part("detail", header.detail),
      ...part("failed", header.failed),
      ...part(`status fn-status-${header.status}`, header.status),
      ...part("duration", header.duration),
    );
    head.querySelector(".fn-open")?.remove();
    if (header.thread && this.events.opens()) {
      const open = make("button", "fn-open", "Open");
      open.type = "button";
      open.setAttribute("aria-label", `Open ${header.thread}`);
      open.addEventListener("click", (event) => this.events.open({ kind: "thread", thread: header.thread }, event));
      head.append(open);
    }
  }

  private item(el: HTMLLIElement, number: number | undefined, done: boolean | undefined) {
    if (number === undefined) el.removeAttribute("value");
    else el.value = number;
    const task = el.firstElementChild!;
    el.toggleAttribute("data-task", done !== undefined);
    if (done === undefined) {
      task.replaceChildren();
      return;
    }
    const box = make("input");
    box.type = "checkbox";
    box.disabled = true;
    box.checked = done;
    box.setAttribute("aria-label", done ? "Done" : "To do");
    task.replaceChildren(box);
  }

  private table(drawn: Drawn, table: HTMLTableElement, rows: (Node & { kind: "table" })["rows"]) {
    let line = 0;
    while (table.rows.length > rows.length) table.deleteRow(-1);
    rows.forEach((cells, r) => {
      const row = table.rows[r] ?? (r === 0 ? table.createTHead() : (table.tBodies[0] ?? table.createTBody())).insertRow();
      while (row.cells.length > cells.length) row.lastElementChild!.remove();
      cells.forEach((cell, c) => {
        let el = row.cells[c];
        if (!el) {
          el = make(r === 0 ? "th" : "td");
          if (r === 0) el.scope = "col";
          row.append(el);
        }
        el.style.textAlign = cell.align;
        // A streamed table grows at its end, so a cell keeps its number.
        const old = drawn.lines[line]?.filter((run) => el.contains(run.text)) ?? [];
        if (old.length === 0) el.replaceChildren();
        drawn.lines[line] = this.runs(drawn, el, old, cell.runs);
        line += 1;
      });
    });
    drawn.lines.length = line;
  }

  private runs(drawn: Drawn, parent: Element, old: DrawnRun[], runs: Run[]): DrawnRun[] {
    const out: DrawnRun[] = [];
    for (const [i, run] of runs.entries()) {
      const was = i === out.length ? old[i] : undefined;
      if (!was || !sameStyle(was.run, run)) break;
      if (was.run.text !== run.text) {
        // Streamed text grows: a selection in it stays.
        if (run.text.startsWith(was.run.text)) was.text.appendData(run.text.slice(was.run.text.length));
        else was.text.data = run.text;
        was.run = run;
      }
      out.push(was);
    }
    for (const gone of old.slice(out.length)) (gone.outer as ChildNode).remove();
    for (const run of runs.slice(out.length)) {
      const text = document.createTextNode(run.text);
      const made: DrawnRun = { run, text, outer: this.styled(run, text) };
      this.texts.set(text, { drawn, run: made });
      parent.append(made.outer);
      out.push(made);
    }
    return out;
  }

  private styled(run: Run, text: Text): globalThis.Node {
    let outer: globalThis.Node = text;
    const wrap = <E extends HTMLElement>(el: E): E => {
      el.append(outer);
      outer = el;
      return el;
    };
    for (const tag of [...(run.tags ?? [])].reverse()) wrap(document.createElement(tag));
    if (run.color || run.background) {
      const span = wrap(make("span"));
      if (run.color) span.style.color = color(run.color);
      if (run.background) span.style.backgroundColor = color(run.background);
    }
    const { href, path } = run;
    if (href !== undefined) {
      const link = wrap(make("a"));
      link.href = href;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.addEventListener("click", (event) => this.events.open({ kind: "url", url: href }, event));
    } else if (path !== undefined && this.events.opens()) {
      const link = wrap(make("a", "fn-path"));
      link.setAttribute("role", "link");
      link.tabIndex = 0;
      link.addEventListener("click", (event) => this.events.open({ kind: "path", path }, event));
      link.addEventListener("keydown", (event) => event.key === "Enter" && link.click());
    }
    return outer;
  }

  /** The place of the boundary point `offset` into `node`, or of the first text after it. */
  placeOf(node: globalThis.Node, offset: number): Place | undefined {
    const known = this.texts.get(node);
    if (known) return { key: known.drawn.key, at: known.run.run.at + offset };
    const walker = document.createTreeWalker(this.content, NodeFilter.SHOW_TEXT);
    const from = node.childNodes[offset];
    let last: Place | undefined;
    for (let text = walker.nextNode(); text; text = walker.nextNode()) {
      const { drawn, run } = this.texts.get(text) ?? {};
      if (!drawn || !run) continue;
      const after = from
        ? from === text || from.contains(text) || !!(from.compareDocumentPosition(text) & FOLLOWING)
        : !node.contains(text) && !!(node.compareDocumentPosition(text) & FOLLOWING);
      if (after) return { key: drawn.key, at: run.run.at };
      last = { key: drawn.key, at: run.run.at + run.run.text.length };
    }
    return last;
  }

  /** Only the forms `keys` have an answer on its way. */
  sent(keys: bigint[]) {
    for (const { key, form } of this.drawn.values()) form?.answered(keys.includes(key));
  }

  isTable(key: bigint): boolean {
    return this.drawn.get(key)?.node.kind === "table";
  }

  /** The boundary point at a place, if its Block is drawn. */
  pointAt({ key, at }: Place): [globalThis.Node, number] | undefined {
    const drawn = this.drawn.get(key);
    if (!drawn) return undefined;
    const runs = drawn.lines.flat();
    const run = runs.findLast((r) => r.run.at <= at) ?? runs[0];
    if (!run) return [drawn.el, 0];
    return [run.text, Math.max(0, Math.min(at - run.run.at, run.text.length))];
  }

  rangeOf({ key, start, end }: Match): Range | undefined {
    const from = this.pointAt({ key, at: start });
    const to = this.pointAt({ key, at: end });
    if (!from || !to) return undefined;
    const range = document.createRange();
    range.setStart(...from);
    range.setEnd(...to);
    return range;
  }

  /**
   * The top of the line with the text at `at`, then the start and the top of
   * the line `depth` into the Block; tops are from the Block's own.
   */
  line(key: bigint, at: number, depth: number): Float64Array | undefined {
    const drawn = this.drawn.get(key);
    const runs = drawn?.lines.flat() ?? [];
    const last = runs[runs.length - 1];
    if (!drawn || !last) return undefined;
    const origin = drawn.el.getBoundingClientRect().top;
    const range = document.createRange();
    const topOf = (place: number) => {
      const run = runs.findLast((r) => r.run.at <= place) ?? runs[0]!;
      const start = Math.min(place - run.run.at, Math.max(0, run.text.length - 1));
      range.setStart(run.text, Math.max(0, start));
      range.setEnd(run.text, Math.min(Math.max(0, start) + 1, run.text.length));
      return range.getBoundingClientRect().top - origin;
    };
    const held = topOf(at);
    let [low, high] = [runs[0]!.run.at, last.run.at + last.text.length];
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      if (topOf(middle) <= depth) low = middle;
      else high = middle - 1;
    }
    // The first place on that line.
    const top = topOf(low);
    let [first, found] = [runs[0]!.run.at, low];
    while (first < found) {
      const middle = Math.floor((first + found) / 2);
      if (topOf(middle) >= top - 1) found = middle;
      else first = middle + 1;
    }
    return Float64Array.of(held, first, top);
  }
}
