import { expect, test } from "@playwright/test";
import { at, drawing, drawn, open, reports } from "./demo";

test("keys and text go out as Cleat's input", async ({ page }) => {
  await open(page, "shell");
  await page.mouse.click(...(await at(page, 3, 3)));
  const said = await reports(page);
  await page.keyboard.type("a");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Control+c");
  await expect(page.getByRole("textbox")).toHaveValue("");
  const events = (await said()) as Record<string, Record<string, unknown>>[];
  const brief = events.map(({ Text, Key }) => Text?.["text"] ?? [Key!["key"], Key!["action"], Key!["physical_key"]]);
  expect(brief).toEqual([
    "a",
    [{ Named: "Enter" }, "Press", "Enter"],
    [{ Named: "Enter" }, "Release", "Enter"],
    [{ UnicodeScalar: 99 }, "Press", "KeyC"],
    [{ UnicodeScalar: 99 }, "Release", "KeyC"],
  ]);
});

test("a composition shows at the cursor and goes out once it is done", async ({ page }) => {
  await open(page, "shell");
  await page.mouse.click(...(await at(page, 3, 3)));
  const said = await reports(page);
  const ime = await page.context().newCDPSession(page);
  await ime.send("Input.imeSetComposition", { text: "に", selectionStart: 1, selectionEnd: 1 });
  await ime.send("Input.imeSetComposition", { text: "にほん", selectionStart: 3, selectionEnd: 3 });
  const input = page.getByRole("textbox");
  await expect(input).toHaveCSS("opacity", "1");
  await expect(input).toHaveValue("にほん");
  const { cursor } = await drawing(page);
  const [box, root] = [await input.boundingBox(), await page.locator(".cleat-terminal").boundingBox()];
  expect(box!.x - root!.x).toBe(cursor![0]);
  expect(await said()).toEqual([]);
  await ime.send("Input.insertText", { text: "日本" });
  await expect(input).toHaveCSS("opacity", "0");
  expect(await said()).toEqual([{ Text: { text: "日本" } }]);
  await expect(input).toHaveValue("");
});

test("a drag selects, and the selection is copied", async ({ page, context }) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"]);
  await open(page, "wide");
  await page.mouse.move(...(await at(page, 1, 1)));
  await page.mouse.down();
  await page.mouse.move(...(await at(page, 8, 1)));
  await page.mouse.up();
  await drawn(page);
  expect(await page.evaluate(() => window.demo.widgets[0]!.selectedText)).toBe("漢字かな");
  expect((await drawing(page)).overlay).toHaveLength(1);
  await page.keyboard.press("Control+Shift+C");
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe("漢字かな");

  const said = await reports(page);
  await page.keyboard.press("Control+Shift+V");
  await expect.poll(said).toEqual([{ Paste: { text: "漢字かな" } }]);
  expect(await page.evaluate(() => window.demo.widgets[0]!.selectedText)).toBe("");
});

test("a link says where it goes, and Ctrl-click opens it", async ({ page, context }) => {
  await open(page, "styles", "&size=11");
  const tip = page.getByRole("tooltip");
  const link = await at(page, 2, 21);
  await page.mouse.move(...link);
  await expect(tip).toHaveText("https://example.com/docs\nCtrl-click to open");
  await context.route("https://example.com/**", (route) => route.fulfill({ body: "docs" }));
  const opened = context.waitForEvent("page");
  await page.keyboard.down("Control");
  await page.mouse.click(...link);
  expect((await opened).url()).toBe("https://example.com/docs");
  await page.bringToFront();
  await page.mouse.move(...(await at(page, 12, 21)));
  await expect(tip).toContainText("Opening this destination is disabled");
  await page.mouse.move(...(await at(page, 60, 21)));
  await expect(tip).toBeHidden();
});

test("a new size is asked for, and what is there is drawn at once", async ({ page }) => {
  await open(page, "shell");
  const said = await reports(page);
  await page.setViewportSize({ width: 600, height: 400 });
  await expect.poll(async () => (await said()).at(-1)).toMatch(/^shell has room for 7\d×1\d$/);
  await drawn(page);
  const [canvas, root] = await page.evaluate(() => [
    document.querySelector("canvas")!.width,
    document.querySelector(".cleat-terminal")!.getBoundingClientRect().width,
  ]);
  expect(Math.abs(canvas! - root!)).toBeLessThan(1);
});

test("a large grid is panned with the wheel, zoomed about the pointer, and shown whole", async ({ page }) => {
  await open(page, "large");
  const said = await reports(page);
  const point = await at(page, 20, 10);
  await page.mouse.move(...point);
  await page.mouse.wheel(300, 200);
  await expect.poll(async () => (await drawing(page)).panX).toBe(300);
  expect((await drawing(page)).panY).toBe(200);
  // Past its edge the wheel is the program's.
  expect(await said()).toEqual([]);
  await page.mouse.wheel(0, 5000);
  await expect.poll(async () => JSON.stringify(await said())).toContain('"kind":"Wheel"');

  await page.keyboard.down("Control");
  const before = (await drawing(page)).cellWidth;
  await page.mouse.wheel(0, -200);
  await expect.poll(async () => (await drawing(page)).cellWidth).toBeGreaterThan(before);
  await page.keyboard.up("Control");

  await page.evaluate(() => window.demo.widgets[0]!.fit());
  const { cols, rows, cellWidth, cellHeight, panX, panY } = await drawing(page);
  const root = (await page.locator(".cleat-terminal").boundingBox())!;
  expect(cols * cellWidth).toBeLessThanOrEqual(root.width);
  expect(rows * cellHeight).toBeLessThanOrEqual(root.height);
  expect([panX, panY]).toEqual([0, 0]);
});

test("fingers pan, pinch and tap", async ({ page }) => {
  await open(page, "large");
  const touch = await page.context().newCDPSession(page);
  const fingers = (type: "touchStart" | "touchMove" | "touchEnd", ...points: [number, number][]) =>
    touch.send("Input.dispatchTouchEvent", { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
  await fingers("touchStart", [400, 300]);
  await fingers("touchMove", [300, 250]);
  await fingers("touchMove", [250, 200]);
  await fingers("touchEnd");
  const { panX, panY, cellWidth } = await drawing(page);
  expect([panX, panY]).toEqual([150, 100]);
  await expect(page.getByRole("textbox")).not.toBeFocused();

  await fingers("touchStart", [300, 300], [400, 300]);
  await fingers("touchMove", [200, 300], [500, 300]);
  await fingers("touchEnd");
  expect((await drawing(page)).cellWidth).toBeGreaterThan(cellWidth * 2);

  await fingers("touchStart", [300, 300]);
  await fingers("touchEnd");
  await expect(page.getByRole("textbox")).toBeFocused();
});
