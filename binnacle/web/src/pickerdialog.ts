// The Subject Picker on the web: a modal Grid over a Table Source the host
// builds for a `PickSubject` request, with sort, find and filters as any
// grid has them. Enter (or a double-click) on a row picks its subject's
// address; Esc goes back with the field unchanged. Picks made with Space do
// nothing.

import { isCancel } from "./picker";
import type { TableSource } from "./source";
import { GridWidget, type GridOptions } from "./widget";

/** How `openSubjectPicker` shows the picker: the grid's own options, and each row's subject. */
export interface SubjectPickerOptions<RowId, ColId, V> extends Omit<GridOptions<RowId, ColId, V>, "source"> {
  /** The address of the row's subject, which picking it fills the field with; `null` for a row that has none. */
  subject(rowId: RowId): string | null;
  /** The dialog's accessible name and title. */
  title: string;
}

const OVERLAY_STYLE = "position: absolute; inset: 0; z-index: 50; display: flex; align-items: center; justify-content: center; background: rgb(15 23 42 / 0.25);";
const DIALOG_STYLE =
  "display: flex; flex-direction: column; width: min(640px, 92%); height: min(380px, 86%); box-sizing: border-box; " +
  "padding: 10px 12px 12px; border-radius: 8px; background: Canvas; color: CanvasText; " +
  "box-shadow: 0 10px 30px rgb(15 23 42 / 0.18), 0 2px 6px rgb(15 23 42 / 0.08);";

/**
 * Shows the Subject Picker over `parent` (a positioned element, the
 * widget's, say): a dialog holding a Grid over `source`, focused on its
 * first row. Resolves with the picked row's subject address, or `null` once
 * Esc closes it; a row with no subject picks nothing. The dialog is gone
 * when it resolves, and focus is back where it was when it opened.
 */
export async function openSubjectPicker<RowId, ColId, V>(
  parent: HTMLElement,
  source: TableSource<RowId, ColId, V>,
  options: SubjectPickerOptions<RowId, ColId, V>,
): Promise<string | null> {
  const { subject, title, ...gridOptions } = options;
  const back = document.activeElement;
  const overlay = document.createElement("div");
  overlay.className = "binnacle-subject-picker";
  overlay.style.cssText = OVERLAY_STYLE;
  const dialog = document.createElement("div");
  dialog.setAttribute("role", "dialog");
  dialog.setAttribute("aria-modal", "true");
  dialog.setAttribute("aria-label", title);
  dialog.style.cssText = DIALOG_STYLE;
  const heading = document.createElement("div");
  heading.style.cssText = "font-weight: 600; margin-bottom: 6px;";
  heading.textContent = title;
  const host = document.createElement("div");
  host.style.cssText = "flex: 1; min-height: 0; position: relative;";
  const keys = document.createElement("div");
  keys.style.cssText = "margin-top: 6px; font-size: 0.85em; opacity: 0.75;";
  keys.textContent = "Enter pick · Esc cancel";
  dialog.append(heading, host, keys);
  overlay.append(dialog);
  // Presses stay in the dialog, so the grid under it does not take them.
  overlay.addEventListener("pointerdown", (e) => e.stopPropagation());
  parent.append(overlay);

  let widget: GridWidget<RowId, ColId, V> | undefined;
  try {
    let done: (address: string | null) => void = () => {};
    const picked = new Promise<string | null>((resolve) => (done = resolve));
    // Enter or a double-click activates the row; picks play no part.
    widget = await GridWidget.create(host, {
      ...gridOptions,
      source,
      onActivate: ({ rowId }) => {
        const address = subject(rowId);
        if (address !== null) done(address);
        return true;
      },
    });
    // Esc on the grid itself; a bar or popup over it keeps its own.
    dialog.addEventListener(
      "keydown",
      (e) => {
        if (!(e.target instanceof HTMLElement) || !e.target.classList.contains("binnacle-input")) return;
        if (!isCancel(e)) return;
        e.preventDefault();
        e.stopPropagation();
        done(null);
      },
      true,
    );
    // The first row is only where focus starts: the grid shows a source's failure itself.
    const first = await Promise.resolve()
      .then(() => source.rows.window(0, 1, new AbortController().signal))
      .then(
        (w) => (Array.isArray(w) ? w : w.ids)[0],
        () => undefined,
      );
    if (first !== undefined) await widget.focus(first).catch(() => {});
    host.querySelector<HTMLElement>(".binnacle-input")?.focus({ preventScroll: true });
    return await picked;
  } finally {
    // A rejection (the grid failing to start) also takes the dialog away; the
    // widget then ends the pick with the field unchanged.
    widget?.destroy();
    overlay.remove();
    if (back instanceof HTMLElement) back.focus({ preventScroll: true });
  }
}
