import { expect, test, type Page } from "@playwright/test";
import { colours, compare, drawing, drawn, open, type Counts } from "./demo";

const counts = <T>(page: Page, read: string) =>
  page.evaluate((read) => new Function("counts", `return ${read}`)((window as unknown as { counts: Counts }).counts) as T, read);

test("attributes, underlines and their colours are drawn", async ({ page }) => {
  await open(page, "styles");
  const plain = await colours(page, 0, 0);
  expect(plain).toContain("#ffffff");
  // "inverse" has a light ground, and "hidden" has no ink.
  expect((await colours(page, 25, 0))[0]).toBe("#ffffff");
  expect(await colours(page, 32, 0)).toEqual(["#000000"]);
  for (const row of [2, 3, 4, 5, 6]) {
    expect(await colours(page, [8, 8, 7, 8, 8][row - 2]!, row), `row ${row}`).toContain("#ff5f5f");
  }
  // A direct colour, and one of the 256.
  expect(await colours(page, 0, 14)).toEqual(["#ff8000"]);
  expect(await colours(page, 5, 10)).toEqual(["#0000ff"]);
});

test("a wide character and an emoji take two cells, and an emoji keeps its colours", async ({ page }) => {
  await open(page, "wide");
  expect((await colours(page, 1, 7)).length + (await colours(page, 2, 7)).length).toBeGreaterThan(20);
  const saturated = (await colours(page, 1, 7)).some((colour) => parseInt(colour.slice(1, 3), 16) - parseInt(colour.slice(5), 16) > 100);
  expect(saturated).toBe(true);
});

test("images are drawn over and under the text", async ({ page }) => {
  await open(page, "image");
  const { images } = await drawing(page);
  expect(images.map((image) => image.belowText)).toEqual([true, false, false, false]);
  // White text shows whole over the one below it only.
  const row = 7;
  const over = await Promise.all([33, 34, 35, 36, 37].map((col) => colours(page, col, row)));
  const under = await Promise.all([10, 11, 12, 13, 14].map((col) => colours(page, col, row)));
  expect(over.flat()).toContain("#ffffff");
  expect(under.flat()).not.toContain("#ffffff");
  expect(under.flat().length).toBeGreaterThan(100);
});

test("losing the drawing context costs no more than how it is drawn", async ({ page }) => {
  await open(page, "image");
  await compare(page);
  await page.evaluate(() => {
    const [gl] = (window as unknown as { counts: Counts }).counts.contexts;
    Object.assign(window, { lose: gl!.getExtension("WEBGL_lose_context") });
    return new Promise((resolve) => {
      gl!.canvas.addEventListener("webglcontextlost", resolve, { once: true });
      (window as unknown as { lose: WEBGL_lose_context }).lose.loseContext();
    });
  });
  await drawn(page);
  const apart = await compare(page);
  expect(apart).toBeGreaterThan(0);
  expect(apart).toBeLessThan(2);

  await page.evaluate(
    () =>
      new Promise((resolve) => {
        const [gl] = (window as unknown as { counts: Counts }).counts.contexts;
        gl!.canvas.addEventListener("webglcontextrestored", resolve, { once: true });
        (window as unknown as { lose: WEBGL_lose_context }).lose.restoreContext();
      }),
  );
  await drawn(page);
  expect(await compare(page)).toBe(0);
});

test("without WebGL2 it is drawn all the same", async ({ page }) => {
  await page.addInitScript(() => (OffscreenCanvas.prototype.getContext = () => null));
  await page.goto("/?show=styles&at=end");
  await page.waitForFunction(() => "demo" in window);
  await drawn(page);
  expect(await colours(page, 0, 14)).toEqual(["#ff8000"]);
  expect(await colours(page, 8, 2)).toContain("#ff5f5f");
});

test("many terminals share one context, and those out of sight are not drawn until they are seen", async ({ page }) => {
  // Two rows of the six are in sight: each one drawn takes long on a machine without a GPU.
  await page.setViewportSize({ width: 1280, height: 400 });
  await open(page, "many", "&count=36&of=styles");
  expect(await counts(page, "counts.contexts.length")).toBe(1);
  const lastIsBlank = (expected: boolean) => {
    const last = [...document.querySelectorAll<HTMLCanvasElement>(".cleat-terminal > canvas")].at(-1)!;
    const blank = last.getContext("2d")!.getImageData(5, 5, 60, 60).data.every((value, i) => i % 4 === 3 || value === 0);
    return blank === expected;
  };
  expect(await page.evaluate(lastIsBlank, true)).toBe(true);
  await page.locator(".cleat-terminal").last().scrollIntoViewIfNeeded();
  // All that came into sight is drawn in one frame, and a busy machine without a GPU takes seconds
  // over it: this looks again at each frame, with no limit but the test's own.
  await page.waitForFunction(lastIsBlank, false);
});

test("nothing runs while nothing changes", async ({ page }) => {
  await open(page, "shell");
  const before = await counts<number>(page, "counts.frames");
  // Frames that say nothing new.
  await page.evaluate(async () => {
    const last = (await window.demo.load("shell")).at(-1)!;
    for (let i = 0; i < 3; i++) window.demo.widgets[0]!.receive(last.bytes);
  });
  const seen = await counts<number>(page, "counts.frames");
  await drawn(page);
  // `drawn` asks for two itself.
  expect((await counts<number>(page, "counts.frames")) - seen).toBe(2);
  expect(seen - before).toBeLessThanOrEqual(1);
});

test("a screen reader has the rows on the screen", async ({ page }) => {
  await open(page, "wide");
  const screen = page.getByRole("region", { name: "wide screen" });
  await expect(screen).toContainText("漢字かな交じり文");
  await expect(screen.locator("div")).toHaveCount(30);
  await expect(page.getByRole("textbox", { name: "wide" })).toBeAttached();
});
