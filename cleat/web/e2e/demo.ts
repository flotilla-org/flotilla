import type { Page } from "@playwright/test";

/**
 * Opens the demo on recordings, each at its last frame, once they are drawn:
 * with WebGL2, though the machine may have no GPU.
 */
export async function open(page: Page, show: string, more = "") {
  await page.addInitScript(() => {
    const contexts: WebGL2RenderingContext[] = [];
    const counts = { frames: 0, contexts };
    Object.assign(window, { counts });
    const getContext = OffscreenCanvas.prototype.getContext;
    OffscreenCanvas.prototype.getContext = function (this: OffscreenCanvas, kind: "webgl2", options: object) {
      const context = getContext.call(this, kind, { ...options, failIfMajorPerformanceCaveat: false }) as WebGL2RenderingContext;
      contexts.push(context);
      return context;
    } as typeof getContext;
    const request = window.requestAnimationFrame;
    window.requestAnimationFrame = (callback) => {
      counts.frames++;
      return request.call(window, callback);
    };
  });
  await page.goto(`/?show=${show}&at=end${more}`);
  await page.waitForFunction(() => "demo" in window);
  await drawn(page);
}

/** Two frames: what was asked for in this one is drawn in the next. */
export const drawn = (page: Page) =>
  page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

/** How the first terminal is drawn. */
export const drawing = (page: Page) =>
  page.evaluate(() => {
    let drawing: ReturnType<typeof read> | undefined;
    const read = (terminal: import("../src/index").Terminal) => terminal.drawing;
    window.demo.widgets[0]!.update((terminal) => (drawing = read(terminal)));
    return drawing!;
  });

/** The middle of a cell of the first terminal, on the page. */
export async function at(page: Page, col: number, row: number): Promise<[number, number]> {
  const { cellWidth, cellHeight, panX, panY } = await drawing(page);
  const box = (await page.locator("canvas").first().boundingBox())!;
  return [box.x + (col + 0.5) * cellWidth - panX, box.y + (row + 0.5) * cellHeight - panY];
}

/** The colours in a cell of the first terminal, each once, from its top left on, as #rrggbb. */
export async function colours(page: Page, col: number, row: number): Promise<string[]> {
  const { cellWidth, cellHeight, panX, panY } = await drawing(page);
  return page.evaluate(
    ([x, y, width, height]) => {
      const ctx = document.querySelector("canvas")!.getContext("2d")!;
      const { data } = ctx.getImageData(x, y, width, height);
      const seen = new Set<string>();
      for (let i = 0; i < data.length; i += 4) {
        seen.add(`#${[...data.subarray(i, i + 3)].map((part) => part.toString(16).padStart(2, "0")).join("")}`);
      }
      return [...seen];
    },
    [col * cellWidth - panX, row * cellHeight - panY, cellWidth, cellHeight] as const,
  );
}

/** Keeps the first terminal's pixels, and says how far they are, on average, from those kept before. */
export const compare = (page: Page) =>
  page.evaluate(() => {
    const canvas = document.querySelector("canvas")!;
    const { data } = canvas.getContext("2d")!.getImageData(0, 0, canvas.width, canvas.height);
    const held = window as unknown as { kept?: Uint8ClampedArray };
    const before = held.kept ?? data;
    held.kept ??= data;
    return data.reduce((sum, value, i) => sum + Math.abs(value - before[i]!), 0) / data.length;
  });

/** What the terminal reports from now on. */
export async function reports(page: Page): Promise<() => Promise<unknown[]>> {
  await page.evaluate(() => {
    const said: unknown[] = [];
    Object.assign(window, { said });
    new MutationObserver(() => said.push(document.querySelector("output")!.textContent)).observe(document.querySelector("output")!, {
      childList: true,
    });
  });
  return () =>
    page.evaluate(() => (window as unknown as { said: string[] }).said.splice(0).map((line) => (/^[{"]/.test(line) ? JSON.parse(line) : line)));
}

/** What `open` counts: animation frames, and the page's WebGL contexts. */
export type Counts = { frames: number; contexts: WebGL2RenderingContext[] };
