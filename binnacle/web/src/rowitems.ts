// Row Actions and the row menu: the catalogue a Table Source or the host
// gives, each action's availability for one row, the popover the widget
// draws from the Grid's row menu (`WebGrid.row_menu`), which `x`, a right
// press on a cell or the context menu key opens, and the dialogs it draws
// from the parameter form (`WebGrid.row_form`) and the Confirming prompt
// (`WebGrid.row_confirm`). The Grid owns them: their keys, cursor, entries,
// fields and targets; this module only draws them and passes input on.
//
// Row Menu Items, the hook Row Actions replace, are here too: the items a
// host adds to the column menu's row menu. They are deprecated.

import type { AxisName } from "./codes";

/** What a Row Action does: run on the row (`invoke`), or open it (`open`, one of its Facets). */
export type ActionKind = "invoke" | "open";

/** A Row Action of a catalogue: `id` names it to `onAction`, and is unique across the Table Source's and the host's. */
export interface RowAction {
  id: string;
  kind: ActionKind;
  label: string;
  help?: string | null;
  /** The key that runs it while the row menu is open. */
  key?: string | null;
  /** Which rows it takes: one, each on its own, or all as one set. */
  picks?: "one" | "each" | "set";
  /** What to ask before it runs, filled from each target's cells. */
  confirm?: string | null;
  destructive?: boolean;
  /** Makes it what Activate (Enter, a double-click) runs on a row where it is available. */
  default?: boolean;
  /** Why it can't run on any row: greyed wherever a row takes it. */
  broken?: string | null;
  /** What its form asks for before it runs. */
  params?: ActionParam[];
}

/**
 * A parameter an action's form asks for, named `name` in `onAction`'s
 * `values`: text, a number, `true` or `false`, one of `options`, or a
 * subject of address kind `kind`. A subject's field takes any text, an
 * address or a name the server resolves, sent as typed; with
 * `GridOptions.onPickSubject` it offers the Subject Picker over table
 * `view` (else the kind's root table) narrowed by the `where` clause.
 * `default` fills its field when the form opens.
 */
export interface ActionParam {
  name: string;
  label: string;
  type: "text" | "number" | "boolean" | "enum" | "subject";
  options?: string[];
  required?: boolean;
  default?: string | null;
  kind?: string;
  view?: string | null;
  where?: string | null;
}

/** Whether a row can take an action now. */
export type Availability =
  | { type: "available" }
  | { type: "inapplicable"; condition: string }
  | { type: "broken"; reason: string };

/**
 * What gives Row Actions: a catalogue, and for one row each action of it
 * the row takes, by id, with its availability; an action a row doesn't
 * take is left out. The widget asks only for the focused row, when the row
 * menu opens or Activate is pressed. Answer every request, `{}` when the row
 * takes nothing: Activate waits on it (a throw or a rejection counts as `{}`).
 */
export interface RowActionProvider<RowId = unknown> {
  catalogue(): readonly RowAction[];
  rowActions(rowId: RowId): Readonly<Record<string, Availability>> | Promise<Readonly<Record<string, Availability>>>;
}

/** Where an action comes from: the Table Source's `actions`, or the widget's. */
export type ActionOrigin = "source" | "host";

/** An action the user ran, as `GridOptions.onAction` gets it. */
export interface ActionInvoked<RowId = unknown> {
  action: string;
  /** The rows it runs on: the targets (the picks the view shows, else the focused row) it applies to. */
  rowIds: RowId[];
  /** Its form's values by parameter name, the same for every row; empty fields are left out. */
  values: Record<string, string | number | boolean>;
}

/**
 * A row's state while a Row Action acts on it, set by the Table Source:
 * pending (drawn once it has held about 150 ms, with `progress` when given)
 * or failed with the reason, until the source clears it.
 */
export type ActionMark = { type: "pending"; progress?: string | null } | { type: "failed"; reason: string };

/** The drawn rows' Action Marks by Key, from `WebGrid.action_marks`. */
export function readActionMarks(v: unknown): Map<bigint, ActionMark> {
  const marks = new Map<bigint, ActionMark>();
  if (!Array.isArray(v)) return marks;
  for (const item of v as { row: unknown; mark: ActionMark }[]) if (typeof item.row === "bigint") marks.set(item.row, item.mark);
  return marks;
}

/** One entry of the open row menu, as `WebGrid.row_menu` gives it. */
export interface RowMenuEntry {
  id: string;
  kind: ActionKind;
  label: string;
  /** The label, with the condition or "broken: " and the reason when greyed. */
  text: string;
  help: string | null;
  key: string | null;
  destructive: boolean;
  origin: ActionOrigin;
  availability: Availability;
  /** How many of the targets it is available for, of `targets`. */
  applies: number;
  targets: number;
}

/** The open row menu, as `WebGrid.row_menu` gives it. */
export interface RowMenu {
  row: bigint;
  cursor: number;
  /** Whether every origin has answered; the entries are empty until then. */
  answered: boolean;
  entries: RowMenuEntry[];
}

/** The Confirming prompt, as `WebGrid.row_confirm` gives it. */
export interface RowConfirm {
  label: string;
  destructive: boolean;
  targets: bigint[];
  /** With several targets the count, then the first five targets' lines, then "…and N more". */
  lines: string[];
}

/** The parameter form, as `WebGrid.row_form` gives it. */
export interface RowForm {
  label: string;
  params: { name: string; label: string; type: ActionParam["type"]; options: string[]; required: boolean }[];
  /** Each parameter's field text. */
  fields: string[];
  /** The field the Grid's cursor is on. */
  field: number;
  /** Why each field holds no value yet ("required", "not a number", …), `null` where it does. */
  problems: (string | null)[];
  /** Whether each field offers the Subject Picker. */
  pickers: boolean[];
}

/** Whether `v` is a parameter form as `WebGrid.row_form` gives it. */
export function isRowForm(v: unknown): v is RowForm {
  if (typeof v !== "object" || v === null) return false;
  const f = v as Record<string, unknown>;
  const lists = Array.isArray(f.params) && Array.isArray(f.fields) && Array.isArray(f.problems) && Array.isArray(f.pickers);
  return typeof f.label === "string" && lists;
}

/** An origin's code for `WebGrid.set_row_actions` and `row_actions_answered`. */
export const ORIGIN_CODE: Record<ActionOrigin, number> = { source: 0, host: 1 };

/** Whether `v` is a row menu as `WebGrid.row_menu` gives it. */
export function isRowMenu(v: unknown): v is RowMenu {
  if (typeof v !== "object" || v === null) return false;
  const m = v as Record<string, unknown>;
  return typeof m.row === "bigint" && typeof m.cursor === "number" && typeof m.answered === "boolean" && Array.isArray(m.entries);
}

/** Whether `v` is a Confirming prompt as `WebGrid.row_confirm` gives it. */
export function isRowConfirm(v: unknown): v is RowConfirm {
  if (typeof v !== "object" || v === null) return false;
  const c = v as Record<string, unknown>;
  return typeof c.label === "string" && typeof c.destructive === "boolean" && Array.isArray(c.targets) && Array.isArray(c.lines);
}

/** The colours the row menu draws in, from the widget's Theme. */
export interface MenuColors {
  font: string;
  color: string;
  background: string;
  border: string;
  /** Greyed entries, and the help line. */
  dim: string;
  /** Why the row's last action failed. */
  error: string;
}

export interface RowActionMenu {
  /** The popover while the menu is open, else `null`. */
  readonly element: HTMLElement | null;
  /**
   * Draws `menu` (`null` closes it) under its row, which spans `top` to
   * `bottom` (CSS px from the widget's top), at `left`; above the row where
   * it would not fit below. `failed` heads it: why the row's last action
   * failed.
   */
  draw(menu: RowMenu | null, row: { top: number; bottom: number; left: number }, colors: MenuColors, failed?: string | null): void;
  destroy(): void;
}

const MENU_STYLE =
  "position: absolute; z-index: 40; min-width: 220px; max-width: 360px; box-sizing: border-box; padding: 6px; " +
  "border-radius: 8px; box-shadow: 0 10px 30px rgb(15 23 42 / 0.18), 0 2px 6px rgb(15 23 42 / 0.08);";
const ITEM_STYLE =
  "display: flex; align-items: center; gap: 8px; width: 100%; font: inherit; color: inherit; text-align: start; " +
  "padding: 4px 8px; border: 0; border-radius: 6px; background: transparent; cursor: pointer;";
const KEY_STYLE = "min-width: 1ch; font: 12px ui-monospace, Menlo, monospace; opacity: 0.8;";
const NOTE_STYLE = "margin: 4px 8px 2px; font-size: 11px;";

/**
 * The row menu's popover in `parent`. A click on an entry calls `choose`
 * with its index; the Grid runs it if it is available. A press on the
 * popover goes no further, so the Grid does not take it for a press on the
 * cells under it.
 */
export function createRowActionMenu(parent: HTMLElement, choose: (index: number) => void): RowActionMenu {
  let element: HTMLElement | null = null;
  let drawn = "";
  const close = () => {
    element?.remove();
    element = null;
    drawn = "";
  };
  return {
    get element() {
      return element;
    },
    draw(menu, row, colors, failed = null) {
      if (!menu) return close();
      const key = JSON.stringify([menu, row, colors, failed], (_, v: unknown) => (typeof v === "bigint" ? String(v) : v));
      if (key === drawn) return;
      drawn = key;
      element?.remove();
      const el = document.createElement("div");
      el.className = "binnacle-row-menu";
      el.setAttribute("role", "menu");
      el.setAttribute("aria-label", "Row actions");
      el.style.cssText = MENU_STYLE;
      Object.assign(el.style, {
        top: `${row.bottom}px`,
        left: `${row.left}px`,
        font: colors.font,
        color: colors.color,
        background: colors.background,
        border: `1px solid ${colors.border}`,
      });
      el.addEventListener("pointerdown", (e) => {
        e.stopPropagation();
        e.preventDefault();
      });
      el.addEventListener("contextmenu", (e) => e.preventDefault());
      if (failed) {
        const note = document.createElement("div");
        note.className = "binnacle-row-menu-failed";
        note.style.cssText = NOTE_STYLE;
        note.style.color = colors.error;
        note.textContent = `Failed: ${failed}`;
        el.append(note);
      }
      if (!menu.answered || menu.entries.length === 0) {
        const note = document.createElement("div");
        note.className = "binnacle-row-menu-note";
        note.style.cssText = NOTE_STYLE;
        note.style.color = colors.dim;
        note.textContent = menu.answered ? "Nothing to do here" : "…";
        el.append(note);
      }
      menu.entries.forEach((entry, i) => {
        const item = document.createElement("button");
        item.type = "button";
        item.className = "binnacle-row-menu-item";
        item.style.cssText = ITEM_STYLE;
        item.setAttribute("role", "menuitem");
        item.dataset.action = entry.id;
        const available = entry.availability.type === "available";
        if (!available) {
          item.setAttribute("aria-disabled", "true");
          item.style.color = colors.dim;
          item.style.cursor = "default";
        }
        if (i === menu.cursor) {
          item.dataset.cursor = "";
          item.style.background = colors.border;
        }
        const k = document.createElement("span");
        k.style.cssText = KEY_STYLE;
        k.textContent = entry.key ?? "";
        const text = document.createElement("span");
        text.textContent = entry.text;
        item.append(k, text);
        if (entry.help) item.title = entry.help;
        item.addEventListener("click", () => choose(i));
        el.append(item);
      });
      const help = menu.entries[menu.cursor]?.help;
      if (help) {
        const note = document.createElement("div");
        note.className = "binnacle-row-menu-help";
        note.style.cssText = NOTE_STYLE;
        note.style.color = colors.dim;
        note.textContent = help;
        el.append(note);
      }
      parent.append(el);
      element = el;
      if (row.bottom + el.offsetHeight > parent.clientHeight) {
        el.style.top = `${Math.max(0, row.top - el.offsetHeight)}px`;
      }
    },
    destroy: close,
  };
}

export interface ConfirmDialog {
  /** The dialog while the prompt is open, else `null`. */
  readonly element: HTMLElement | null;
  /** Draws `prompt` (`null` closes it) centred over the widget. */
  draw(prompt: RowConfirm | null, colors: MenuColors): void;
  destroy(): void;
}

const DIALOG_STYLE =
  "position: absolute; z-index: 41; top: 50%; left: 50%; transform: translate(-50%, -50%); min-width: 260px; " +
  "max-width: min(440px, 90%); box-sizing: border-box; padding: 12px 14px; border-radius: 8px; " +
  "box-shadow: 0 10px 30px rgb(15 23 42 / 0.18), 0 2px 6px rgb(15 23 42 / 0.08);";
const BUTTON_STYLE = "font: inherit; color: inherit; padding: 4px 12px; border-radius: 6px; cursor: pointer;";

/**
 * The Confirming prompt's dialog in `parent`. Its buttons call `answer`;
 * the keys stay with the grid, which takes `y`, `n`, Esc and Enter. A press
 * on it goes no further, so the Grid does not take it for a press on the
 * cells under it.
 */
export function createConfirmDialog(parent: HTMLElement, answer: (yes: boolean) => void): ConfirmDialog {
  let element: HTMLElement | null = null;
  let drawn = "";
  const close = () => {
    element?.remove();
    element = null;
    drawn = "";
  };
  return {
    get element() {
      return element;
    },
    draw(prompt, colors) {
      if (!prompt) return close();
      const key = JSON.stringify([prompt, colors], (_, v: unknown) => (typeof v === "bigint" ? String(v) : v));
      if (key === drawn) return;
      drawn = key;
      element?.remove();
      const el = document.createElement("div");
      el.className = "binnacle-row-confirm";
      el.setAttribute("role", "alertdialog");
      el.setAttribute("aria-label", prompt.label);
      el.style.cssText = DIALOG_STYLE;
      Object.assign(el.style, {
        font: colors.font,
        color: colors.color,
        background: colors.background,
        border: `1px solid ${colors.border}`,
      });
      el.addEventListener("pointerdown", (e) => {
        e.stopPropagation();
        e.preventDefault();
      });
      const title = document.createElement("div");
      title.style.fontWeight = "600";
      title.textContent = prompt.label;
      el.append(title);
      prompt.lines.forEach((line) => {
        const p = document.createElement("div");
        p.className = "binnacle-row-confirm-line";
        p.style.marginTop = "4px";
        p.textContent = line;
        el.append(p);
      });
      const buttons = document.createElement("div");
      buttons.style.cssText = "display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px;";
      const button = (text: string, yes: boolean) => {
        const b = document.createElement("button");
        b.type = "button";
        b.textContent = text;
        b.dataset.answer = yes ? "yes" : "no";
        b.style.cssText = BUTTON_STYLE;
        b.style.background = colors.background;
        b.style.border = `1px solid ${colors.border}`;
        b.addEventListener("click", () => answer(yes));
        return b;
      };
      buttons.append(button("Cancel (n)", false), button(`${prompt.label} (y)`, true));
      el.append(buttons);
      parent.append(el);
      element = el;
    },
    destroy: close,
  };
}

export interface FormDialog {
  /** The dialog while the form is open, else `null`. */
  readonly element: HTMLElement | null;
  /** Draws `form` (`null` closes it) centred over the widget. */
  draw(form: RowForm | null, colors: MenuColors): void;
  destroy(): void;
}

/** What the form dialog's input does: fill field `index`, submit, cancel, or ask for the Subject Picker for field `index`, where the host has one. */
export interface FormAnswers {
  fill(index: number, text: string): void;
  submit(): void;
  cancel(): void;
  pick?(index: number): void;
}

/**
 * The parameter form's dialog in `parent`: a text field for each text,
 * number or subject parameter and a list for each boolean or enum one, each
 * with why it holds no value yet. A subject field that offers the Subject
 * Picker, where `answers.pick` is given, has a "Pick…" button and a hint,
 * and Alt+ArrowDown in it asks for the picker too. It takes its own keys:
 * Enter submits and Esc cancels. It is built once for a form and then only updated, so a field
 * keeps focus while it is typed in; closing it hands focus to `back`.
 */
export function createFormDialog(parent: HTMLElement, answers: FormAnswers, back: () => void): FormDialog {
  let element: HTMLElement | null = null;
  let built = "";
  let controls: (HTMLInputElement | HTMLSelectElement)[] = [];
  let notes: HTMLElement[] = [];
  /** Each field's text as the Grid last had it from this dialog or gave it, so a focused field takes a fill from elsewhere (a pick) but never undoes typing. */
  let known: string[] = [];
  let submit: HTMLButtonElement | null = null;
  const close = () => {
    if (element?.contains(document.activeElement)) back();
    element?.remove();
    element = null;
    built = "";
  };
  const build = (form: RowForm, colors: MenuColors) => {
    element?.remove();
    const el = document.createElement("div");
    el.className = "binnacle-row-form";
    el.setAttribute("role", "dialog");
    el.setAttribute("aria-label", form.label);
    el.style.cssText = DIALOG_STYLE;
    Object.assign(el.style, {
      font: colors.font,
      color: colors.color,
      background: colors.background,
      border: `1px solid ${colors.border}`,
    });
    // Presses stay in the dialog, so the Grid does not take them for the cells under it.
    el.addEventListener("pointerdown", (e) => e.stopPropagation());
    el.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        answers.submit();
      } else if (e.key === "Escape") {
        e.preventDefault();
        answers.cancel();
      }
    });
    const title = document.createElement("div");
    title.style.fontWeight = "600";
    title.textContent = form.label;
    el.append(title);
    const field = { background: colors.background, color: colors.color, border: `1px solid ${colors.border}` };
    const button = (text: string, run: () => void) => {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = text;
      b.style.cssText = BUTTON_STYLE;
      Object.assign(b.style, { background: colors.background, border: `1px solid ${colors.border}` });
      b.addEventListener("click", run);
      return b;
    };
    controls = [];
    known = [...form.fields];
    notes = [];
    form.params.forEach((param, i) => {
      const row = document.createElement("label");
      row.style.cssText = "display: grid; grid-template-columns: 8em 1fr; gap: 2px 8px; align-items: center; margin-top: 8px;";
      const name = document.createElement("span");
      name.textContent = param.required ? `${param.label} *` : param.label;
      const choices = param.type === "boolean" ? ["true", "false"] : param.type === "enum" ? param.options : null;
      let control: HTMLInputElement | HTMLSelectElement;
      if (choices) {
        const select = document.createElement("select");
        for (const choice of ["", ...choices]) select.append(new Option(choice, choice));
        select.addEventListener("change", () => answers.fill(i, (known[i] = select.value)));
        control = select;
      } else {
        const input = document.createElement("input");
        input.type = "text";
        if (param.type === "number") input.inputMode = "decimal";
        input.addEventListener("input", () => answers.fill(i, (known[i] = input.value)));
        control = input;
      }
      const pick = answers.pick && form.pickers[i] ? answers.pick : null;
      let picker: HTMLButtonElement | null = null;
      if (pick && control instanceof HTMLInputElement) {
        control.placeholder = "Alt+↓ to pick";
        control.addEventListener("keydown", (e) => {
          if (e.key !== "ArrowDown" || !e.altKey) return;
          e.preventDefault();
          e.stopPropagation();
          pick(i);
        });
        picker = button("Pick…", () => pick(i));
        picker.className = "binnacle-row-form-pick";
        picker.setAttribute("aria-label", `Pick ${param.label}`);
      }
      control.className = "binnacle-row-form-field";
      control.name = param.name;
      control.style.cssText = "font: inherit; padding: 2px 4px; border-radius: 4px;";
      Object.assign(control.style, field);
      control.value = form.fields[i] ?? "";
      const note = document.createElement("span");
      note.className = "binnacle-row-form-problem";
      note.style.cssText = "grid-column: 2; font-size: 0.85em; opacity: 0.8;";
      const cell = document.createElement("span");
      cell.style.cssText = "display: flex; gap: 6px;";
      control.style.flex = "1";
      cell.append(control, ...(picker ? [picker] : []));
      row.append(name, cell, note);
      el.append(row);
      controls.push(control);
      notes.push(note);
    });
    const buttons = document.createElement("div");
    buttons.style.cssText = "display: flex; justify-content: flex-end; gap: 8px; margin-top: 12px;";
    submit = button(form.label, () => answers.submit());
    submit.dataset.answer = "submit";
    buttons.append(button("Cancel", () => answers.cancel()), submit);
    el.append(buttons);
    parent.append(el);
    element = el;
    controls[form.field]?.focus();
  };
  return {
    get element() {
      return element;
    },
    draw(form, colors) {
      if (!form) return close();
      const key = JSON.stringify([form.label, form.params, form.pickers, colors]);
      if (key !== built) {
        built = key;
        build(form, colors);
      }
      form.problems.forEach((problem, i) => {
        const control = controls[i];
        const text = form.fields[i] ?? "";
        const away = control !== document.activeElement && control?.value !== text;
        if (control && (text !== known[i] || away)) {
          control.value = text;
          known[i] = text;
        }
        if (notes[i]) notes[i].textContent = problem ?? "";
      });
      if (submit) submit.disabled = form.problems.some((p) => p !== null);
    },
    destroy: close,
  };
}

/**
 * An item a host adds to a row's menu: choosing it reports `name` and the row.
 *
 * @deprecated Row Menu Items give way to Row Actions (`GridOptions.actions`); removed in the next release.
 */
export interface RowMenuItem {
  readonly name: string;
  readonly label: string;
}

export interface ColumnMenuOptions<RowId = unknown> {
  /**
   * The items to add to row `rowId`'s menu, after the built-in ones. A row
   * with items has a menu even where the columns take no conditions on it
   * and the rows do not hide: its header draws the menu's button while
   * hovered, and Alt+ArrowRight and `openRow` open it. Summary Items are
   * asked too: under `fromRows` or `groupedSource` a Group Item's, a
   * Subtotal's or the Grand Total's row ID is negative and a row's is its
   * index (0 or more), so `rowId < 0` picks them out; another Table Source
   * gives its own IDs. It is called whenever a row's menu is checked or
   * opened and for each row header drawn, so keep it cheap and pure.
   *
   * @deprecated Row Menu Items give way to Row Actions (`GridOptions.actions`); removed in the next release.
   */
  rowItems?: (rowId: RowId) => readonly RowMenuItem[];
  /**
   * Called with the item chosen and the row whose menu it is (never the chosen set), once the menu has closed.
   *
   * @deprecated Row Menu Items give way to Row Actions (`GridOptions.onAction`); removed in the next release.
   */
  onRowItem?: (choice: { name: string; rowId: RowId }) => void;
}

/**
 * The items a menu lists: the host's for `rowId` where the menu filters the
 * columns by a row (`filtered` is `"cols"`) and is not in slicer mode, else
 * none.
 */
export function rowItemsFor<RowId>(
  options: ColumnMenuOptions<RowId> | undefined,
  filtered: AxisName,
  rowId: RowId,
  slicing: boolean,
): readonly RowMenuItem[] {
  if (slicing || filtered !== "cols") return [];
  return options?.rowItems?.(rowId) ?? [];
}

/** What choosing `item` on row `rowId` reports. */
export function rowChoice<RowId>(item: RowMenuItem, rowId: RowId): { name: string; rowId: RowId } {
  return { name: item.name, rowId };
}

/** Whether row `rowId`'s menu has host items, so it opens when nothing else would. */
export function hasRowItems<RowId>(options: ColumnMenuOptions<RowId> | undefined, rowId: RowId): boolean {
  return (options?.rowItems?.(rowId).length ?? 0) > 0;
}
