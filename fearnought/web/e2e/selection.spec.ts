import { expect, test, type Page } from "@playwright/test";
import { command, copied, drawn, HELLO, loaded, message, open, scroller, show, wheel } from "./demo";

test.use({ viewport: { width: 900, height: 700 } });

async function drag(page: Page, from: string, to: string) {
  const [a, b] = [(await page.getByText(from).last().boundingBox())!, (await page.getByText(to).last().boundingBox())!];
  await page.mouse.move(a.x + 1, a.y + a.height / 2);
  await page.mouse.down();
  await page.mouse.move(b.x + 40, b.y + b.height / 2, { steps: 5 });
  await page.mouse.up();
  await drawn(page);
}

test("a drag selects across blocks, and copies as text and as a document", async ({ page }) => {
  await open(page, "long");
  await loaded(page);
  await drag(page, "The builder's entry point is short:", "What is left to do:");
  const { text, html } = await copied(page);
  expect(text).toMatch(/^The builder's entry point is short:\n/);
  expect(text).toContain("    let mut builder = Builder::new(&words);\n");
  expect(text).toMatch(/Tokeniser\tsrc\/tokenise\.rs\t41/);
  expect(text).toMatch(/\nWh[^\n]*$/);
  expect(html).toContain("<table>");
  expect(html).toContain("<code>src/tokenise.rs</code>");
});

test("a selection holds what it scrolled away from", async ({ page }) => {
  await open(page, "long");
  await loaded(page);
  await drag(page, "The builder's entry point is short:", "What is left to do:");
  const before = await page.evaluate(() => getSelection()!.anchorNode!.textContent);
  for (let i = 0; i < 6; i++) {
    await wheel(page, -700);
  }
  await expect(page.getByText("What is left to do:").last()).not.toBeInViewport();
  expect(await page.evaluate(() => getSelection()!.anchorNode!.textContent)).toBe(before);
  const { text } = await copied(page);
  expect(text).toMatch(/^The builder's entry point is short:\n[^]*\nWh/);
});

test("select all takes the whole conversation, drawn or not", async ({ page }) => {
  await open(page, "long");
  await loaded(page);
  await scroller(page).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await drawn(page);
  const { text } = await copied(page);
  expect(text).toMatch(/^Run the benchmarks and the watcher in the background\./);
  expect(text).toMatch(/src\/script\.rs\s*$/);
});

test("select all copies what is shown between folded calls", async ({ page }) => {
  await open(page, "tools");
  await show(page, [HELLO, ...command("first", 1, "hidden"), ...message("m", 3, "Shown."), ...command("last", 6, "hidden")]);
  await scroller(page).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await drawn(page);
  expect((await copied(page)).text).toBe("Shown.");
});

test("a copy right after select all has it all", async ({ page }) => {
  await open(page, "tools");
  await show(page, [HELLO, ...message("one", 1, "First."), ...message("two", 4, "Second.")]);
  // Both before a frame can show the selection.
  const text = await scroller(page).evaluate((el) => {
    el.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true, cancelable: true }));
    const copy = new ClipboardEvent("copy", { clipboardData: new DataTransfer(), bubbles: true, cancelable: true });
    el.dispatchEvent(copy);
    return copy.clipboardData!.getData("text/plain");
  });
  expect(text).toBe("First.\n\nSecond.");
});

test("part of a table copies as it is highlighted", async ({ page, context, browserName }) => {
  test.skip(browserName !== "chromium", "only Chromium lets a test read the clipboard");
  await context.grantPermissions(["clipboard-read"]);
  await open(page, "tools");
  await show(page, [HELLO, ...message("m", 1, "| Vessel | Berth |\n|---|---|\n| Kestrel | four |\n| Plover | seven |\n")]);
  // From either half of the table, whose ends the wasm side would move to its start or end.
  for (const cells of [["Vessel", "Berth"], ["Plover", "seven"], ["Berth", "Plover"]] as const) {
    const [from, to] = await Promise.all(cells.map(async (cell) => (await page.getByText(cell).boundingBox())!));
    await page.mouse.move(from!.x + 14, from!.y + from!.height / 2);
    await page.mouse.down();
    await page.mouse.move(to!.x + 30, to!.y + to!.height / 2, { steps: 5 });
    await page.mouse.up();
    await drawn(page);
    const highlighted = await page.evaluate(() => getSelection()!.toString());
    expect(highlighted).not.toBe("");
    await page.keyboard.press("ControlOrMeta+c");
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(highlighted);
  }
});
