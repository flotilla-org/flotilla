// A row offers the verbs of the subject it is about: the dialog that asks
// first names that subject, not the raw `{column}`s of its table nor the
// row's own cells of the same name.

import { expect, test, type Page } from "@playwright/test";

/** What the dialog asks after `key` in the menu of row `row`. */
async function asked(page: Page, key: string, row = 0) {
  await page.evaluate(`window.fixture.widget.focus(window.fixture.rows[${row}], "name")`);
  await page.locator("#grid textarea").focus();
  await page.keyboard.press("x");
  await expect(page.getByRole("menu", { name: "Row actions" }).getByRole("menuitem")).toHaveCount(4);
  await page.keyboard.press(key);
  // The Grid takes the key at once, but the dialog is drawn in the next frame. WebKit started cold
  // on a busy machine can hold that frame back for seconds after it first paints a menu (#6101).
  await page.evaluate(() => new Promise((drawn) => requestAnimationFrame(drawn)));
  return page.getByRole("alertdialog").locator(".binnacle-row-confirm-line");
}

test.beforeEach(async ({ page }) => {
  await page.goto("/e2e/fixtures/about-verbs.html");
  await expect(page.locator("#grid")).toHaveAttribute("data-painted", "true");
  await page.waitForFunction("window.fixture");
});

test("a verb of what the row is about asks by that subject's name", async ({ page }) => {
  await expect(await asked(page, "e")).toHaveText(["End sea star?"]);
  await page.keyboard.press("n");
  await expect(await asked(page, "e", 1)).toHaveText(["End moon?"]);
});

test("the row's own name and phase never stand in for the subject's", async ({ page }) => {
  await expect(await asked(page, "k")).toHaveText(["Sink sea star?"]);
  await page.keyboard.press("n");
  await expect(await asked(page, "l")).toHaveText(["Sell sea star?"]);
});

test("the row's own verb asks with its own cells", async ({ page }) => {
  await expect(await asked(page, "b")).toHaveText(["Burn first, now unread?"]);
});
