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
  return page.getByRole("alertdialog").locator(".binnacle-row-confirm-line");
}

const t0 = Date.now();
test.beforeEach(async ({ page }, info) => {
  const say = (...a: unknown[]) => console.log("DIAG", info.title.slice(0, 22), Date.now() - t0, ...a);
  page.on("framenavigated", (f) => say("NAV", f.url()));
  page.on("console", (m) => say("page:", m.text()));
  page.on("pageerror", (e) => say("ERROR", e.message));
  page.on("websocket", (w) => {
    say("ws open");
    w.on("framereceived", (f) => say("ws <-", String(f.payload).slice(0, 200)));
    w.on("close", () => say("ws close"));
  });
  await page.addInitScript(() => {
    const at = (e: Event) => {
      const t = e.target instanceof Element ? e.target.className || e.target.tagName : e.target === window ? "window" : "document";
      const menu = document.querySelector('[role="menu"]') ? "menu" : "-";
      console.log(Math.round(performance.now()), e.type, (e as KeyboardEvent).key ?? "", t, `hasFocus=${document.hasFocus()}`, menu);
    };
    for (const k of ["keydown", "keyup", "input", "focusin", "focusout", "focus", "blur", "pagehide", "visibilitychange", "pointerdown", "contextmenu"])
      addEventListener(k, at, true);
  });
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

test.afterEach(async ({ page }, info) => {
  const state = await page.evaluate(() => [document.hasFocus(), document.activeElement?.className, document.querySelector("#grid")?.textContent, performance.now()]);
  console.log("DIAG", info.title.slice(0, 22), info.status, JSON.stringify(state));
});
