import type { Locator, Page } from "@playwright/test";

export type Show = "long" | "streaming" | "tools" | "question" | "paged";

/** Opens the demo on a conversation, once it is drawn. */
export async function open(page: Page, show: Show, more = "") {
  await page.goto(`/?show=${show}${more}`);
  await page.waitForFunction(() => "demo" in window);
  await drawn(page);
}

/** Until the frames asked for so far have been drawn. */
export const drawn = (page: Page) =>
  page.evaluate(async () => {
    for (let i = 0; i < 3; i++) await new Promise(requestAnimationFrame);
  });

export const scroller = (page: Page) => page.getByRole("region", { name: "Conversation" });

export const top = async (locator: Locator) => (await locator.boundingBox())!.y;

/** Until the scroller has come to rest where the frames put it. */
export async function rest(page: Page) {
  await scroller(page).evaluate(async (el) => {
    for (let still = 0, at = NaN; still < 5; ) {
      await new Promise(requestAnimationFrame);
      still = el.scrollTop === at ? still + 1 : 0;
      at = el.scrollTop;
    }
  });
}

/** Turns the wheel over the conversation, which must have room to scroll, until it comes to rest. */
export async function wheel(page: Page, delta: number) {
  await scroller(page).hover();
  const scrolled = await scroller(page).evaluateHandle((el) => ({
    done: new Promise((resolve) => el.addEventListener("scroll", resolve, { once: true })),
  }));
  await page.mouse.wheel(0, delta);
  await scrolled.evaluate(({ done }) => done.then(() => undefined));
  await rest(page);
}

/** Until a log opened from its end is read to its start. */
export async function loaded(page: Page) {
  await scroller(page).evaluate(async (el) => {
    for (let still = 0, height = NaN; still < 10; ) {
      await new Promise(requestAnimationFrame);
      still = el.scrollHeight === height ? still + 1 : 0;
      height = el.scrollHeight;
    }
  });
}

/** Scrolls to the start or the end and waits there, however far the guesses were out. */
export async function scrollTo(page: Page, end: "Home" | "End") {
  await loaded(page);
  await scroller(page).evaluate((el, end) => {
    el.scrollTop = end === "Home" ? 0 : el.scrollHeight;
  }, end);
  await rest(page);
}
