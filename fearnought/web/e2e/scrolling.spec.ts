import { expect, test } from "@playwright/test";
import { loaded, open, rest, scroller, scrollTo, top, wheel } from "./demo";

// Rows above are guessed at until they are drawn; the scroll goes by what is
// on the screen all the same.
test("scrolling moves the page by as much as the wheel turned", async ({ page }) => {
  await open(page, "long");
  await loaded(page);
  for (let i = 0; i < 12; i++) {
    // Something in view that stays in view.
    const mark = await scroller(page).evaluateHandle((el) => {
      const { top, height } = el.getBoundingClientRect();
      return [...el.querySelectorAll(".fn-block, .fn-section-head")].find((e) => e.getBoundingClientRect().top > top + height * 0.1)!;
    });
    const at = (await mark.boundingBox())!.y;
    await wheel(page, -240);
    expect(Math.abs((await mark.boundingBox())!.y - at - 240)).toBeLessThan(1.5);
  }
});

test("a click on a header in a far part of the conversation finds it there", async ({ page }) => {
  await open(page, "long");
  await loaded(page);
  await scroller(page).evaluate((el) => (el.scrollTop = el.scrollHeight / 2));
  await rest(page);
  const run = page.getByRole("button", { expanded: false }).filter({ visible: true });
  const inView = await run.evaluateAll((all) => all.findIndex((e) => e.getBoundingClientRect().top > 200));
  const header = run.nth(inView);
  const at = await top(header);
  const element = await header.elementHandle();
  await header.click();
  await expect.poll(() => element!.getAttribute("aria-expanded")).toBe("true");
  expect(Math.abs((await element!.boundingBox())!.y - at)).toBeLessThan(1);
});

test("older pages come as the start nears, and the reader stays put", async ({ page }) => {
  await open(page, "paged");
  await loaded(page);
  const said = page.locator("#said");
  await expect(said).toHaveText("");
  let loads = 0;
  let last = "";
  while (loads < 2) {
    const mark = await scroller(page).evaluateHandle((el) => {
      const { top, height } = el.getBoundingClientRect();
      return [...el.querySelectorAll(".fn-block, .fn-section-head")].find((e) => e.getBoundingClientRect().top > top + height * 0.1)!;
    });
    const at = (await mark.boundingBox())!.y;
    await wheel(page, -200);
    expect(Math.abs((await mark.boundingBox())!.y - at - 200)).toBeLessThan(1.5);
    const now = (await said.textContent())!;
    if (now !== last) loads += 1;
    last = now;
  }
});

test("the end is reached, and followed again", async ({ page }) => {
  await open(page, "long");
  await loaded(page);
  await scrollTo(page, "Home");
  const latest = page.getByRole("button", { name: /Latest/ });
  await expect(latest).toBeVisible();
  await scrollTo(page, "End");
  await expect(latest).toBeHidden();
});
