import { expect, test, type Page } from "@playwright/test";
import { append, copied, drawn, HELLO, message, open, scroller, scrollTo } from "./demo";

test.use({ viewport: { width: 700, height: 420 } });

declare global {
  interface Window {
    requests: { id: number; before: number }[];
  }
}

/** Message `n` has the `seq`s from here. */
const seq = (n: number) => 3 * n - 2;
const messages = (from: number, to: number, server = "") =>
  Array.from({ length: to - from + 1 }, (_, i) => from + i).flatMap((n) => message(`m${n}`, seq(n), `${server}${n}`));

/** Watches a stream in place of the demo's conversation, keeping what it asks for. */
async function watch(page: Page) {
  await open(page, "tools");
  await page.evaluate(async () => {
    const { ConversationWidget, widget } = window.demo;
    widget()!.destroy();
    window.requests = [];
    const watching = await ConversationWidget.create(document.querySelector("main")!, {
      onLoadEarlier: (request) => window.requests.push(request),
    });
    window.demo.widget = () => watching;
  });
}

/** What a server sends first: its messages from `from` to `to`, of which there are more before. */
const snapshot = (from: number, to: number, server = "") => [
  { ...HELLO, snapshot: { earlierItems: from - 1, oldestSeq: seq(from) } },
  ...messages(from, to, server),
];

/** Goes back to the start until `count` pages were asked for in all, and gives the last one's `before`. */
async function asked(page: Page, count: number) {
  await scrollTo(page, "Home");
  await expect.poll(() => page.evaluate(() => window.requests.length)).toBe(count);
  return page.evaluate(() => window.requests.at(-1)!.before);
}

/** Answers the `i`th page asked for with the messages from `from` to `to`. */
async function answer(page: Page, i: number, from: number, to: number, server = "") {
  const json = JSON.stringify({ events: messages(from, to, server), earlierItems: from - 1, oldestSeq: seq(from) });
  await page.evaluate(([i, json]) => window.demo.widget()!.loadedEarlier(window.requests[i]!, json), [i, json] as const);
  await drawn(page);
}

async function all(page: Page) {
  await scroller(page).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await drawn(page);
  return (await copied(page)).text.split("\n\n");
}

const numbers = (to: number, server = "") => Array.from({ length: to }, (_, i) => `${server}${i + 1}`);

test("a reconnect while the history loads leaves no gap in it", async ({ page }) => {
  await watch(page);
  await append(page, snapshot(31, 60));
  expect(await asked(page, 1)).toBe(seq(31));
  await answer(page, 0, 21, 30);
  expect(await asked(page, 2)).toBe(seq(21));

  // The connection drops with that page on its way, and the stream starts
  // over with a newer oldest message.
  await append(page, snapshot(36, 65));
  await answer(page, 1, 11, 20);

  let count = 2;
  for (let from = 36; from > 1; from = Math.max(1, from - 10)) {
    expect(await asked(page, ++count)).toBe(seq(from));
    await answer(page, count - 1, Math.max(1, from - 10), from - 1);
  }
  expect(await all(page)).toEqual(numbers(65));
});

test("a page from before a restart isn't taken for the same one of another server's numbering", async ({ page }) => {
  await watch(page);
  await append(page, snapshot(21, 50, "old "));
  expect(await asked(page, 1)).toBe(seq(21));
  await append(page, snapshot(21, 50));
  expect(await asked(page, 2)).toBe(seq(21));
  await answer(page, 0, 1, 20, "old ");
  await answer(page, 1, 1, 20);
  expect(await all(page)).toEqual(numbers(50));
});

test("a stream cut in the middle of a line resumes after the newest event it gave", async ({ page }) => {
  await watch(page);
  const dropped = () => page.evaluate(() => window.demo.widget()!.dropped());
  expect(await dropped()).toBeUndefined();
  await append(page, snapshot(1, 3));
  await page.evaluate(() => window.demo.widget()!.append('{"type":"TextMessageStart","threadId":"t","se'));
  expect(await dropped()).toBe(seq(4) - 1);
  await append(page, [HELLO, ...messages(4, 5)]);
  expect(await all(page)).toEqual(numbers(5));
});

test("a page that failed is asked for again only when the reader goes back for it", async ({ page }) => {
  await watch(page);
  await append(page, snapshot(21, 50));
  await asked(page, 1);
  await page.evaluate(() => window.demo.widget()!.loadEarlierFailed(window.requests[0]!));
  for (let n = 51; n < 56; n++) await append(page, messages(n, n));
  expect(await page.evaluate(() => window.requests.length)).toBe(1);

  // At the start already, so the wheel scrolls nothing.
  await scroller(page).hover();
  await page.mouse.wheel(0, -100);
  await expect.poll(() => page.evaluate(() => window.requests.map(({ before }) => before))).toEqual([seq(21), seq(21)]);
  await answer(page, 1, 1, 20);
  expect(await all(page)).toEqual(numbers(55));
});

test("a conversation closed by its host takes what still comes for it", async ({ page }) => {
  const errors: Error[] = [];
  page.on("pageerror", (error) => errors.push(error));
  await open(page, "question");
  await page.evaluate(() => {
    const widget = window.demo.widget()!;
    widget.update({ onAnswer: () => widget.destroy() });
  });
  await page.getByRole("radio", { name: /Two letters/ }).check();
  await page.getByRole("checkbox", { name: /Commands/ }).check();
  await page.getByRole("button", { name: "Submit" }).click();
  await expect(scroller(page)).toHaveCount(0);

  await page.evaluate(
    async (events) => {
      const { ConversationWidget, jsonl } = window.demo;
      const widget = await ConversationWidget.create(document.querySelector("main")!, {
        onLoadEarlier: (request) => {
          widget.destroy();
          widget.loadedEarlier(request, "{}");
          widget.loadEarlierFailed(request);
          widget.answerFailed("");
          widget.append("");
          widget.scrollToEnd();
          widget.openFind();
          widget.closeFind();
          widget.destroy();
        },
      });
      widget.append(jsonl(events as Parameters<typeof jsonl>[0]));
    },
    snapshot(2, 3),
  );
  await expect(scroller(page)).toHaveCount(0);
  await drawn(page);
  expect(errors).toEqual([]);
});
