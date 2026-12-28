// A question's form as native controls. The wasm side holds its state: each
// input goes there, and what comes back is shown.

import type { Item } from "./binding";

export type FormInput = "press" | "choose" | "check" | "text";

interface Control {
  item: Item;
  el: HTMLElement;
  /** Where the items one deeper go. */
  body?: HTMLElement;
  show(item: Item): void;
}

/** The Button that rich-text's forms send their fields with; any other is a choice. */
const SUBMIT = "submit";

let forms = 0;

const element = <K extends keyof HTMLElementTagNameMap>(tag: K, className: string): HTMLElementTagNameMap[K] => {
  const el = document.createElement(tag);
  el.className = className;
  return el;
};

export class FormView {
  readonly el = element("form", "fn-questions");
  private readonly name = `fearnought-form-${++forms}`;
  private controls: Control[] = [];
  private sent = false;

  constructor(
    private readonly input: (id: string, input: FormInput, value: string) => void,
    private answerable: boolean,
  ) {
    this.el.addEventListener("submit", (event) => event.preventDefault());
  }

  update(items: Item[]) {
    const same =
      items.length === this.controls.length &&
      items.every((item, i) => {
        const was = this.controls[i]!.item;
        return was.id === item.id && was.kind === item.kind && was.depth === item.depth && was.variant === item.variant;
      });
    if (!same) this.build(items);
    items.forEach((item, i) => {
      const control = this.controls[i]!;
      control.item = item;
      control.show(item);
    });
    if (this.sent || !this.answerable) this.disable(true);
  }

  /** Whether the host takes answers: without that the form only shows what is asked. */
  takes(answers: boolean) {
    if (answers === this.answerable) return;
    this.answerable = answers;
    const items = this.controls.map(({ item }) => item);
    this.build(items);
    this.update(items);
  }

  /** Takes no input while its answer is on its way. */
  answered(sent: boolean) {
    if (sent === this.sent) return;
    this.sent = sent;
    this.disable(sent || !this.answerable);
    // A button may have been disabled before.
    if (!sent) for (const control of this.controls) control.show(control.item);
  }

  private disable(disabled: boolean) {
    for (const el of this.el.querySelectorAll<HTMLInputElement>("button, input, textarea")) el.disabled = disabled;
  }

  private build(items: Item[]) {
    this.el.replaceChildren();
    const open: { depth: number; body: HTMLElement }[] = [];
    this.controls = items.map((item) => {
      const control = this.control(item);
      while (open.length > 0 && open[open.length - 1]!.depth >= item.depth) open.pop();
      (open[open.length - 1]?.body ?? this.el).append(control.el);
      if (control.body) open.push({ depth: item.depth, body: control.body });
      return control;
    });
  }

  private control(item: Item): Control {
    const { id, variant } = item;
    switch (item.kind) {
      case "row":
      case "column":
      case "card": {
        const el = element("div", `fn-${item.kind}`);
        return { item, el, body: el, show: () => {} };
      }
      case "divider":
        return { item, el: element("hr", ""), show: () => {} };
      case "button": {
        if (!this.answerable) {
          const el = element("span", id === SUBMIT ? "" : "fn-choice");
          el.hidden = id === SUBMIT;
          return { item, el, show: ({ text }) => void (el.textContent = text) };
        }
        const el = element("button", `fn-button ${variant ? `fn-${variant}` : ""}`);
        el.type = "button";
        el.addEventListener("click", () => this.input(id, "press", ""));
        return {
          item,
          el,
          show: ({ text, enabled }) => {
            el.textContent = text;
            el.disabled = !enabled;
          },
        };
      }
      case "picker": {
        const el = element("fieldset", "fn-picker");
        const legend = element("legend", "");
        el.append(legend);
        return {
          item,
          el,
          body: el,
          show: ({ label }) => {
            legend.textContent = label;
            legend.hidden = !label;
          },
        };
      }
      case "choice":
      case "check-box": {
        const choice = item.kind === "choice";
        const el = element("label", "fn-choice");
        const box = element("input", "");
        box.type = choice && variant !== "multiple" ? "radio" : "checkbox";
        if (box.type === "radio") box.name = `${this.name}-${id}`;
        const [text, detail] = [element("span", "fn-choice-label"), element("span", "fn-detail")];
        el.append(box, text, detail);
        const control: Control = {
          item,
          el,
          show: (now) => {
            box.checked = now.on;
            text.textContent = choice ? now.text : now.label;
            detail.textContent = now.detail;
          },
        };
        box.addEventListener("change", () =>
          choice ? this.input(id, "choose", control.item.value) : this.input(id, "check", String(box.checked)),
        );
        return control;
      }
      case "text-field": {
        const el = element("label", "fn-field");
        const label = element("span", "fn-choice-label");
        const field = variant === "long-text" ? element("textarea", "") : element("input", "");
        if (field instanceof HTMLInputElement && variant === "obscured") field.type = "password";
        if (field instanceof HTMLInputElement && variant === "number") field.inputMode = "decimal";
        el.append(label, field);
        field.addEventListener("input", () => this.input(id, "text", field.value));
        return {
          item,
          el,
          show: (now) => {
            label.textContent = now.label;
            field.placeholder = now.detail === now.label ? "" : now.detail;
            if (!now.label) field.setAttribute("aria-label", now.detail || "Answer");
            if (field.value !== now.text) field.value = now.text;
          },
        };
      }
      default: {
        const el = element("p", variant === "caption" ? "fn-detail" : "");
        return {
          item,
          el,
          show: ({ text, strong }) => {
            el.textContent = item.kind === "unsupported" ? "This part of the question can't be shown here." : text;
            el.classList.toggle("fn-strong", strong);
          },
        };
      }
    }
  }
}
