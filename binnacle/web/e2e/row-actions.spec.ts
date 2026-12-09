// Row Actions end to end: `x`, a right press on a cell and the context menu
// key open the row menu the Grid holds, drawn under the row: the Open
// actions, then the Table Source's, then the host's, greyed ones with their
// condition. Its keys and clicks run an entry, reported through `onAction`;
// Esc closes it. Over picks it splits each entry, and an action that asks
// first opens a dialog. Enter runs the row's default action, else its first
// Open action, else activates as without actions. A row's Failed Action
// Mark heads its menu and is its band's tooltip, until Esc dismisses it.

import { expect, test, type Page } from "@playwright/test";

const HEADER = 28;
const ROW = 24;

/** Runs `body` in the page with the fixture as `f`; returns what it returns. */
const run = <T = unknown>(page: Page, body: string) =>
  page.evaluate(`(async (f) => { ${body} })(window.fixture)`) as Promise<T>;

const menu = (page: Page) => page.getByRole("menu", { name: "Row actions" });
const dialog = (page: Page) => page.getByRole("alertdialog", { name: "Abandon" });

/** Focuses the first cell of `rowId`, the grid holding the keyboard. */
async function focusRow(page: Page, rowId: string) {
  await run(page, `await f.widget.focus(${JSON.stringify(rowId)}, "state")`);
  await page.locator("#grid textarea").focus();
}

const actions = (page: Page) => run<{ action: string; rowIds: string[] }[]>(page, "return f.actions");

test.beforeEach(async ({ page }) => {
  await page.goto("/e2e/fixtures/row-actions.html");
  await expect(page.locator("#grid")).toHaveAttribute("data-painted", "true");
});

test("x opens the row menu in menu order, greyed entries with their condition", async ({ page }) => {
  await focusRow(page, "row-2");
  await page.keyboard.press("x");
  await expect(menu(page)).toBeVisible();
  await expect(menu(page).getByRole("menuitem")).toHaveText([
    "lOpen logs",
    "rRestart (state is idle)",
    "aAbandon (state is idle)",
    "cCopy link",
  ]);
  await expect(menu(page).getByRole("menuitem", { name: /Restart/ })).toHaveAttribute("aria-disabled", "true");
  // A greyed entry's key runs nothing; the menu stays.
  await page.keyboard.press("a");
  await expect(menu(page)).toBeVisible();
  expect(await actions(page)).toEqual([]);
  // Esc closes it, and typing goes back to the cells.
  await page.keyboard.press("Escape");
  await expect(menu(page)).toHaveCount(0);
  expect(await run(page, "return f.committed")).toEqual([]);
});

test("a key runs its entry, the source's or the host's", async ({ page }) => {
  await focusRow(page, "row-5");
  await page.keyboard.press("x");
  await expect(menu(page).getByRole("menuitem")).toHaveCount(4);
  await page.keyboard.press("a");
  await expect(menu(page)).toHaveCount(0);
  await expect(dialog(page)).toContainText("row-5.state since row-5.since");
  await page.keyboard.press("y");
  await expect(dialog(page)).toHaveCount(0);
  await expect.poll(async () => (await actions(page)).length).toBe(1);
  await page.keyboard.press("x");
  await expect(menu(page).getByRole("menuitem")).toHaveCount(4);
  await page.keyboard.press("c");
  await expect(menu(page)).toHaveCount(0);
  expect(await actions(page)).toEqual([
    { action: "abandon", rowIds: ["row-5"] },
    { action: "copy-link", rowIds: ["row-5"] },
  ]);
  // No key typed into the menu started an edit.
  expect(await run(page, "return f.frame.editing")).toBeNull();
});

test("the arrows move the menu's cursor and Enter runs the entry under it", async ({ page }) => {
  await focusRow(page, "row-5");
  await page.keyboard.press("x");
  const items = menu(page).getByRole("menuitem");
  await expect(items).toHaveCount(4);
  await page.keyboard.press("ArrowDown");
  await expect(items.nth(1)).toHaveAttribute("data-cursor", "");
  await expect(menu(page)).toContainText("Starts it again");
  await page.keyboard.press("Enter");
  await expect(menu(page)).toHaveCount(0);
  expect(await actions(page)).toEqual([{ action: "restart", rowIds: ["row-5"] }]);
  // Focus stayed on the row the menu was on.
  expect(await run(page, "return f.frame.focusIds")).toEqual({ row: "row-5", col: "state" });
});

test("over picks the menu splits, and the dialog runs on the picks an action applies to", async ({ page }) => {
  const b = await page.locator(".binnacle-layer").boundingBox();
  if (!b) throw new Error("no grid");
  const mod = await page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    return /mac/i.test(nav.userAgentData?.platform ?? nav.platform) ? "Meta" : "Control";
  });
  await page.keyboard.down(mod);
  for (const row of [4, 5, 7, 9]) await page.mouse.click(b.x + 200, b.y + HEADER + row * ROW + ROW / 2);
  await page.keyboard.up(mod);
  await page.locator("#grid textarea").focus();
  await page.keyboard.press("x");
  await expect(menu(page).getByRole("menuitem")).toHaveText([
    "lOpen logs (acts on one row)",
    "rRestart (acts on one row)",
    "aAbandon 3 of 4 (1 doesn't apply)",
    "cCopy link (acts on one row)",
  ]);
  await page.keyboard.press("a");
  await expect(dialog(page).locator(".binnacle-row-confirm-line")).toHaveText([
    "3 rows",
    "row-5.state since row-5.since",
    "row-7.state since row-7.since",
    "row-9.state since row-9.since",
  ]);
  // Enter cancels a destructive action.
  await page.keyboard.press("Enter");
  await expect(dialog(page)).toHaveCount(0);
  expect(await actions(page)).toEqual([]);
  await page.keyboard.press("x");
  await expect(menu(page).getByRole("menuitem")).toHaveCount(4);
  await page.keyboard.press("a");
  await dialog(page).getByRole("button", { name: "Abandon (y)" }).click();
  await expect(dialog(page)).toHaveCount(0);
  await expect.poll(() => actions(page)).toEqual([{ action: "abandon", rowIds: ["row-5", "row-7", "row-9"] }]);
});

test("a right press on a cell focuses its row and opens its menu; a click runs an entry", async ({ page }) => {
  const b = await page.locator(".binnacle-layer").boundingBox();
  if (!b) throw new Error("no grid");
  await page.mouse.click(b.x + 200, b.y + HEADER + 7 * ROW + ROW / 2, { button: "right" });
  await expect(menu(page)).toBeVisible();
  await expect(menu(page).getByRole("menuitem")).toHaveCount(4);
  await menu(page).getByRole("menuitem", { name: /Open logs/ }).click();
  await expect(menu(page)).toHaveCount(0);
  expect(await actions(page)).toEqual([{ action: "logs", rowIds: ["row-7"] }]);
});

test("the context menu key opens the row menu", async ({ page }) => {
  await focusRow(page, "row-4");
  await page.keyboard.press("ContextMenu");
  await expect(menu(page)).toBeVisible();
  await page.keyboard.press("x");
  await expect(menu(page)).toHaveCount(0);
});

test("Enter runs the default action, else the first Open action, else activates", async ({ page }) => {
  await focusRow(page, "row-1");
  await page.keyboard.press("Enter");
  await expect.poll(() => actions(page)).toEqual([{ action: "restart", rowIds: ["row-1"] }]);
  // On an even row Restart is greyed: Open logs runs.
  await focusRow(page, "row-2");
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await actions(page)).length).toBe(2);
  expect((await actions(page))[1]).toEqual({ action: "logs", rowIds: ["row-2"] });
  // row-3 takes none of the source's: Enter activates.
  await focusRow(page, "row-3");
  await page.keyboard.press("Enter");
  await expect.poll(() => run(page, "return f.activated")).toEqual(["row-3"]);
  expect(await actions(page)).toHaveLength(2);
});

test("focus leaving the grid closes the row menu", async ({ page }) => {
  await focusRow(page, "row-5");
  await page.keyboard.press("x");
  await expect(menu(page)).toBeVisible();
  await page.mouse.click(800, 500);
  await expect(menu(page)).toHaveCount(0);
  expect(await actions(page)).toEqual([]);
});

test("a Failed row heads its menu with the reason, shows it on hover, and Esc dismisses it", async ({ page }) => {
  await run(page, `f.widget.setActionMark("row-5", { type: "failed", reason: "state is done" })`);
  await focusRow(page, "row-5");
  await page.keyboard.press("x");
  await expect(menu(page).locator(".binnacle-row-menu-failed")).toHaveText("Failed: state is done");
  // The first Esc closes the menu, the next dismisses the mark.
  await page.keyboard.press("Escape");
  await expect(menu(page)).toHaveCount(0);
  const box = (await page.locator("#grid").boundingBox())!;
  await page.mouse.move(box.x + 10, box.y + HEADER + 5 * ROW + ROW / 2);
  await expect(page.locator("#grid .binnacle")).toHaveAttribute("title", "Failed: state is done");
  expect(await run(page, "return f.dismissed")).toEqual([]);
  await page.keyboard.press("Escape");
  await expect.poll(() => run(page, "return f.dismissed")).toEqual(["row-5"]);
  await expect(page.locator("#grid .binnacle")).not.toHaveAttribute("title");
});

test("without Row Actions, x types into the cell as any letter", async ({ page }) => {
  await page.goto("/e2e/fixtures/row-actions.html?none");
  await expect(page.locator("#grid")).toHaveAttribute("data-painted", "true");
  await focusRow(page, "row-5");
  await page.keyboard.press("x");
  await expect(menu(page)).toHaveCount(0);
  await expect.poll(() => run(page, "return f.frame.editing")).toEqual({ row: "row-5", col: "state" });
  await page.keyboard.press("Enter");
  await expect.poll(() => run(page, "return f.committed")).toEqual(["row-5.state=x"]);
});
