// The find bar, and the marks on what it found. The browser's own find sees
// only what is on the page; this one reads the whole conversation.

import type { FindState } from "./binding";

export interface FindActions {
  find(query: string, options: { regex: boolean; caseSensitive: boolean }): void;
  next(forward: boolean): void;
  close(): void;
}

const button = (label: string, text: string, press: () => void) => {
  const el = document.createElement("button");
  el.type = "button";
  el.textContent = text;
  el.setAttribute("aria-label", label);
  el.title = label;
  el.addEventListener("click", press);
  return el;
};

export class FindBar {
  readonly el = document.createElement("div");
  private readonly query = document.createElement("input");
  private readonly status = document.createElement("output");
  private readonly options = { regex: false, caseSensitive: false };

  constructor(private readonly actions: FindActions) {
    this.el.className = "fn-find";
    this.el.setAttribute("role", "search");
    this.el.hidden = true;
    this.query.type = "search";
    this.query.placeholder = "Find in conversation";
    this.query.setAttribute("aria-label", "Find in conversation");
    this.query.addEventListener("input", () => this.start());
    this.el.addEventListener("keydown", (event) => {
      if (event.key === "Escape") this.close();
      else if (event.key === "Enter" && event.target === this.query) actions.next(!event.shiftKey);
      else return;
      event.preventDefault();
      event.stopPropagation();
    });
    const option = (label: string, text: string, name: "regex" | "caseSensitive") => {
      const el = button(label, text, () => {
        this.options[name] = !this.options[name];
        el.setAttribute("aria-pressed", String(this.options[name]));
        this.start();
      });
      el.setAttribute("aria-pressed", "false");
      return el;
    };
    this.el.append(
      this.query,
      this.status,
      option("Match case", "Aa", "caseSensitive"),
      option("Regular expression", ".*", "regex"),
      button("Previous match", "↑", () => actions.next(false)),
      button("Next match", "↓", () => actions.next(true)),
      button("Close find", "✕", () => this.close()),
    );
  }

  open() {
    const opened = this.el.hidden;
    this.el.hidden = false;
    this.query.focus();
    this.query.select();
    if (opened) this.start();
  }

  close() {
    if (this.el.hidden) return;
    this.el.hidden = true;
    this.actions.close();
  }

  show(state: FindState | undefined) {
    this.status.textContent = state && this.query.value ? state.label : "";
  }

  private start() {
    this.query.setCustomValidity("");
    try {
      this.actions.find(this.query.value, this.options);
    } catch {
      // Half a regular expression, as it is typed.
      this.query.setCustomValidity("Not a regular expression");
      this.status.textContent = "Not a pattern";
    }
  }
}

/** A widget's marks among those of every widget on the page, which share a name each. */
export class Marks {
  private marked: [Highlight, Range][] = [];

  show(ranges: Iterable<[range: Range, current: boolean]>) {
    this.clear();
    if (!("highlights" in CSS)) return;
    for (const [range, current] of ranges) {
      const name = current ? "fearnought-find-current" : "fearnought-find";
      let highlight = CSS.highlights.get(name);
      if (!highlight) CSS.highlights.set(name, (highlight = new Highlight()));
      highlight.add(range);
      this.marked.push([highlight, range]);
    }
  }

  clear() {
    for (const [highlight, range] of this.marked) highlight.delete(range);
    this.marked = [];
  }
}
