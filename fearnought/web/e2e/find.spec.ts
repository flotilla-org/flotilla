import { expect, test, type Page } from "@playwright/test";
import { open, scroller } from "./demo";

const marked = (page: Page, name: string) =>
  page.evaluate((name) => [...(CSS.highlights.get(name) ?? [])].map((range) => (range as Range).toString()), name);

test("find reads the whole conversation, and goes to what is folded and far away", async ({ page }) => {
  await open(page, "long");
  await scroller(page).focus();
  await page.keyboard.press("ControlOrMeta+f");
  const box = page.getByRole("searchbox", { name: "Find in conversation" });
  await expect(box).toBeFocused();
  // In the output of a tool call that is folded within a folded run, once in each of 30 rounds.
  await box.fill("fn load_config() {}");
  const status = page.getByRole("search").getByRole("status");
  await expect(status).toHaveText("30");
  await expect(page.getByText("fn load_config() {}")).toHaveCount(0);

  await page.keyboard.press("Enter");
  await expect(status).toHaveText(/^\d+ of 30$/);
  await expect(page.getByText("fn load_config() {}").first()).toBeInViewport();
  await expect.poll(() => marked(page, "fearnought-find-current")).toEqual(["fn load_config() {}"]);

  const first = await status.textContent();
  await page.keyboard.press("Enter");
  await expect(status).not.toHaveText(first!);
  await page.keyboard.press("Shift+Enter");
  await expect(status).toHaveText(first!);
  await expect(page.getByText("fn load_config() {}").first()).toBeInViewport();

  await page.keyboard.press("Escape");
  await expect(page.getByRole("search")).toBeHidden();
  await expect.poll(() => marked(page, "fearnought-find-current")).toEqual([]);
  await expect(scroller(page)).toBeFocused();
});

test("find takes case and patterns into account", async ({ page }) => {
  await open(page, "tools");
  await page.getByRole("button", { name: "Find", exact: true }).click();
  const box = page.getByRole("searchbox");
  const status = page.getByRole("search").getByRole("status");
  await box.fill("LOOKING");
  await expect(status).toHaveText("1");
  await expect.poll(() => marked(page, "fearnought-find")).toEqual(["Looking"]);
  await page.getByRole("button", { name: "Match case" }).click();
  await expect(status).toHaveText("No results");
  await page.getByRole("button", { name: "Regular expression" }).click();
  await box.fill("L[o]+king in");
  await expect.poll(() => marked(page, "fearnought-find")).toEqual(["Looking in"]);
  // Nothing of the find before it is left.
  await box.fill("L[o]+king (");
  await expect(status).toHaveText("Not a pattern");
  await expect.poll(() => marked(page, "fearnought-find")).toEqual([]);
});

test("what comes in during a find is found too", async ({ page }) => {
  await open(page, "streaming", "&by=hand");
  const append = (seq: number, delta: string) =>
    page.evaluate(
      ([seq, delta]) => {
        const start = { type: "TextMessageStart", threadId: "t", seq: 1, messageId: "m", role: "assistant" };
        const text = { type: "TextMessageContent", threadId: "t", seq, messageId: "m", delta };
        window.demo.widget()!.append(window.demo.jsonl(seq === 2 ? [start, text] : [text]));
      },
      [seq, delta] as const,
    );
  await append(2, "one buoy");
  await page.getByRole("button", { name: "Find", exact: true }).click();
  await page.getByRole("searchbox").fill("buoy");
  const status = page.getByRole("search").getByRole("status");
  await expect(status).toHaveText("1");
  await append(3, ", and another buoy");
  await expect(status).toHaveText("2");
});

test("a stream that starts over replaces what is drawn, and the find goes on in it", async ({ page }) => {
  await open(page, "streaming", "&by=hand");
  const start = (text: string) =>
    page.evaluate((delta) => {
      const hello = { type: "Hello", contract: 2, threadId: "t", snapshot: { earlierItems: 0, oldestSeq: 1 } };
      const message = { threadId: "t", messageId: "m" };
      window.demo.widget()!.append(
        window.demo.jsonl([
          hello,
          { ...message, type: "TextMessageStart", seq: 1, role: "assistant" },
          { ...message, type: "TextMessageContent", seq: 2, delta },
        ]),
      );
    }, text);
  await start("one buoy");
  await page.getByRole("button", { name: "Find", exact: true }).click();
  await page.getByRole("searchbox").fill("buoy");
  const status = page.getByRole("search").getByRole("status");
  await expect(status).toHaveText("1");
  await start("a buoy beside a buoy");
  await expect(page.locator(".fn-paragraph")).toHaveText("a buoy beside a buoy");
  await expect(status).toHaveText("2");
});
