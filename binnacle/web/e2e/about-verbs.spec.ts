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
  if (process.env.NEW) await page.evaluate(() => new Promise((done) => requestAnimationFrame(done)));
  return page.getByRole("alertdialog").locator(".binnacle-row-confirm-line");
}

test.beforeEach(async ({ page }, info) => {
  page.on("console", (m) => m.text().startsWith("T ") && console.log("DIAG", info.title.slice(0, 22), m.text()));
  await page.addInitScript((hold: number) => {
    const log = (...a: unknown[]) => console.log("T", Math.round(performance.now()), ...a);
    const raf = window.requestAnimationFrame.bind(window);
    const cancel = window.cancelAnimationFrame.bind(window);
    // HOLD: from the first menu on, no frame comes for that long.
    let until = 0;
    const waiting = new Map<number, ReturnType<typeof setTimeout>>();
    let ids = 1e6;
    window.requestAnimationFrame = (run) => {
      const asked = performance.now();
      const ran = (t: number) => {
        const late = performance.now() - asked;
        if (late > 200) log("FRAME LATE", Math.round(late));
        run(t);
        if (hold && !until && document.querySelector('[role="menu"]')) until = performance.now() + hold;
      };
      const wait = until - asked;
      if (wait <= 0) return raf(ran);
      const id = ids++;
      waiting.set(id, setTimeout(() => raf(ran), wait));
      return id;
    };
    window.cancelAnimationFrame = (id) => (waiting.has(id) ? clearTimeout(waiting.get(id)) : cancel(id));
    addEventListener("keydown", (e) => log("keydown", e.key), true);
    let last = "", tick = performance.now();
    setInterval(() => {
      const now = performance.now();
      if (now - tick > 200) log("TIMERS LATE", Math.round(now - tick));
      tick = now;
      const grid = (window as any).fixture?.widget.grid;
      const is = grid ? `grid: menu=${grid.row_menu() !== null} prompt=${grid.row_confirm(() => undefined) !== null}; drawn: menu=${!!document.querySelector('[role="menu"]')} prompt=${!!document.querySelector('[role="alertdialog"]')}` : "";
      if (is !== last) log((last = is));
    }, 20);
  }, Number(process.env.HOLD ?? 0));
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
