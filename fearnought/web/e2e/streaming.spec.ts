import { expect, test, type Page } from "@playwright/test";
import { drawn, open, scroller, top, wheel } from "./demo";

test.use({ viewport: { width: 700, height: 420 } });

const step = async (page: Page) => {
  await page.getByRole("button", { name: "Play on" }).evaluate((button: HTMLButtonElement) => button.click());
  await drawn(page);
};

/** The recording has about 155 events, ten to a step. */
const STEPS = 16;

const overflowing = async (page: Page) => {
  const el = scroller(page);
  while (await el.evaluate((el) => el.scrollHeight < el.clientHeight * 1.6)) await step(page);
};

test("a streamed reply is followed at the end", async ({ page }) => {
  await open(page, "streaming", "&by=hand");
  for (let i = 0; i < STEPS; i++) {
    await step(page);
    expect(await scroller(page).evaluate((el) => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
  }
  await expect(page.getByText("Read a script from")).toBeInViewport();
  await expect(page.getByRole("button", { name: /Latest|new/ })).toBeHidden();
});

test("text that comes in while the user reads above it moves nothing", async ({ page }) => {
  await open(page, "streaming", "&by=hand");
  await overflowing(page);
  await wheel(page, -120);
  const reading = page.getByRole("button", { name: /Ran 1 command/ });
  const [at, from] = [await top(reading), await scroller(page).evaluate((el) => el.scrollHeight)];
  for (let i = 0; i < STEPS; i++) {
    await step(page);
    expect(Math.abs((await top(reading)) - at)).toBeLessThan(1);
  }
  expect(await scroller(page).evaluate((el) => el.scrollHeight)).toBeGreaterThan(from + 200);

  await page.getByRole("button", { name: /Latest|new/ }).click();
  await expect(page.getByText("Read a script from")).toBeInViewport();
});

// One long paragraph, which the reader is in the middle of as it grows.
test("a paragraph that grows under the reader keeps the line they read", async ({ page }) => {
  await open(page, "streaming", "&by=hand");
  const words = (from: number, count: number) => Array.from({ length: count }, (_, i) => `word${from + i}`).join(" ") + " ";
  const append = (seq: number, delta: string) =>
    page.evaluate(
      ([seq, delta]) => {
        const { jsonl, widget } = window.demo;
        const start = { type: "TextMessageStart", threadId: "t", seq: 1, messageId: "m", role: "assistant" };
        const text = { type: "TextMessageContent", threadId: "t", seq, messageId: "m", delta };
        widget()!.append(jsonl(seq === 2 ? [{ type: "Hello", contract: 2, threadId: "t" }, start, text] : [text]));
      },
      [seq, delta] as const,
    );
  await append(2, words(0, 600));
  await drawn(page);
  await wheel(page, -500);
  /** The top of the line with `word`. */
  const lineOf = (word: string) =>
    page.locator(".fn-paragraph p").evaluate((p, word) => {
      const text = p.firstChild as Text;
      const range = document.createRange();
      range.setStart(text, text.data.indexOf(`${word} `));
      range.setEnd(text, text.data.indexOf(`${word} `) + word.length);
      return range.getBoundingClientRect().top;
    }, word);
  const at = await lineOf("word400");
  for (let i = 0; i < 8; i++) {
    await append(3 + i, words(600 + i * 40, 40));
    await drawn(page);
    expect(Math.abs((await lineOf("word400")) - at)).toBeLessThan(1);
  }
});

test("a selection in streaming text stays as the text grows", async ({ page }) => {
  await open(page, "streaming", "&by=hand");
  const words = page.getByText("They want an overview");
  await expect(async () => {
    await step(page);
    await expect(page.getByText("The parser is in")).toBeVisible({ timeout: 1 });
  }).toPass();
  await expect(words).toHaveCount(0);
  await page.getByText("two stages", { exact: true }).dblclick();
  const selected = () => page.evaluate(() => getSelection()!.toString());
  const before = await selected();
  expect(before.trim()).toMatch(/two|stages/);
  await step(page);
  await step(page);
  expect(await selected()).toBe(before);
});
