import { expect, test, type Page } from "@playwright/test";
import { drawn, HELLO, message, open, rest, scroller, top, wheel } from "./demo";

test.use({ viewport: { width: 700, height: 420 } });

const latest = (page: Page) => page.getByRole("button", { name: /Latest|new/ });
const fromEnd = (page: Page) => scroller(page).evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop);

async function append(page: Page, events: object[]) {
  await page.evaluate((events) => window.demo.widget()!.append(window.demo.jsonl(events as Parameters<typeof window.demo.jsonl>[0])), events);
  await drawn(page);
}

const messages = (from: number, to: number) =>
  Array.from({ length: to - from + 1 }, (_, i) => from + i).flatMap((n) => message(`m${n}`, 10 * n, `Message ${n}`));

/** A run under way, more than fills the view, which is followed. */
async function running(page: Page) {
  await open(page, "streaming", "&by=hand");
  await append(page, [HELLO, { type: "RunStarted", threadId: "t", seq: 1, runId: "r" }, ...messages(1, 30)]);
  await expect(page.getByText("Working…")).toBeVisible();
  await expect(latest(page)).toBeHidden();
}

async function stillFollowed(page: Page) {
  await drawn(page);
  await append(page, messages(40, 60));
  await expect(latest(page)).toBeHidden();
  expect(await fromEnd(page)).toBeLessThanOrEqual(1);
}

// The browser pulls the scroller back as the line goes and the view grows, and
// leaves it there as the page takes the room for something else.
test("a view that grows for one frame as the run ends still follows", async ({ page }) => {
  await running(page);
  await page.evaluate(
    async (events) => {
      const { widget, jsonl } = window.demo;
      const main = document.querySelector("main")!;
      const scroller = main.querySelector(".fn-scroller")!;
      const height = scroller.clientHeight;
      widget()!.append(jsonl(events as Parameters<typeof jsonl>[0]));
      // Asked for after the frame that draws it, so before the one that the new height asks for.
      await new Promise(requestAnimationFrame);
      const grew = scroller.clientHeight - height;
      await new Promise(requestAnimationFrame);
      main.style.flex = `0 0 ${main.clientHeight - 2 * grew}px`;
    },
    [{ type: "RunFinished", threadId: "t", seq: 350, runId: "r" }],
  );
  await expect(page.getByText("Working…")).toBeHidden();
  await stillFollowed(page);
});

// As a text box does that fits itself to its text: it goes small, is measured and grows back.
test("a view that is laid out higher for a moment still follows", async ({ page }) => {
  await running(page);
  await page.evaluate(() => {
    const main = document.querySelector("main")!;
    const height = main.clientHeight;
    main.style.flex = `0 0 ${height - 80}px`;
  });
  await drawn(page);
  await page.evaluate(() => {
    const main = document.querySelector("main")!;
    const flex = main.style.flex;
    main.style.flex = `0 0 ${main.clientHeight + 60}px`;
    main.querySelector(".fn-scroller")!.getBoundingClientRect();
    main.style.flex = flex;
  });
  await stillFollowed(page);
});

test("a conversation hidden by its host is where it was when it shows again", async ({ page }) => {
  await running(page);
  const main = page.locator("main");
  const hide = (hidden: boolean) => main.evaluate((el, hidden) => (el.style.display = hidden ? "none" : ""), hidden);
  await hide(true);
  await append(page, messages(31, 35));
  await hide(false);
  await stillFollowed(page);

  await wheel(page, -300);
  const inView = await scroller(page).evaluate((el) => {
    const { top } = el.getBoundingClientRect();
    return [...el.querySelectorAll(".fn-block")].find((e) => e.getBoundingClientRect().top > top + 100)!.textContent!;
  });
  const read = page.getByText(inView, { exact: true });
  const at = await top(read);
  await hide(true);
  await append(page, messages(70, 75));
  await hide(false);
  await drawn(page);
  expect(Math.abs((await top(read)) - at)).toBeLessThan(1.5);
  await expect(latest(page)).toHaveText("↓ 6 new");
});

test("a reader who scrolls up stops following while the view changes height and events come", async ({ page }) => {
  await running(page);
  const main = page.locator("main");
  const height = await main.evaluate((el) => el.clientHeight);
  const resize = (by: number) => main.evaluate((el, to) => (el.style.flex = `0 0 ${to}px`), height + by);
  await resize(-80);
  await drawn(page);

  // In the same frame as the view grows by more than they scrolled.
  await scroller(page).evaluate((el) => {
    el.scrollTop -= 20;
    const main = document.querySelector("main")!;
    main.style.flex = `0 0 ${main.clientHeight + 60}px`;
  });
  await drawn(page);
  await append(page, messages(40, 45));
  await expect(latest(page)).toHaveText("↓ 6 new");

  await latest(page).click();
  await rest(page);
  await expect(latest(page)).toBeHidden();
  await wheel(page, -60);
  for (const [i, by] of [-40, 0, -100, -20].entries()) {
    await resize(by);
    await append(page, messages(50 + i, 50 + i));
    await expect(latest(page)).toHaveText(`↓ ${i + 1} new`);
  }
});
