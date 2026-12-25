// The package from a consumer's side: consumer/ imports it through the
// workspace, type-checks against the shipped types and builds with Vite.

import { expect, test, type Page } from "@playwright/test";

/** The second of playwright.config.ts's ports serves the consumer. */
const CONSUMER = `http://127.0.0.1:${process.env.FEARNOUGHT_E2E_PORTS!.split(",")[1]}`;

const modules = (page: Page) => {
  const loaded: string[] = [];
  page.on("response", (r) => {
    if (r.url().endsWith(".wasm") && r.ok()) loaded.push(new URL(r.url()).pathname);
  });
  return loaded;
};

test("the package alone brings its own wasm", async ({ page }) => {
  const loaded = modules(page);
  await page.goto(CONSUMER);
  await expect(page.getByRole("article").locator("strong")).toHaveText("when");
  expect(loaded).toEqual([expect.stringMatching(/^\/assets\/fearnought_wasm_bg-[\w-]+\.wasm$/)]);
});

test("a host's own module serves the component, and is the only one loaded", async ({ page }) => {
  const loaded = modules(page);
  await page.goto(`${CONSUMER}/host.html`);
  await expect(page.locator("#status")).toHaveText("one module");
  await expect(page.getByRole("article").locator("strong")).toHaveText("when");
  expect(loaded).toEqual([expect.stringMatching(/^\/assets\/fearnought_wasm_host_bg-[\w-]+\.wasm$/)]);
});

test("a wasm download that failed is tried again by the next conversation", async ({ page }) => {
  const wasm = /fearnought_wasm_bg\.wasm/;
  await page.route(wasm, (route) => route.abort(), { times: 1 });
  const failed = page.waitForEvent("requestfailed", (request) => wasm.test(request.url()));
  await page.goto("/");
  await failed;
  const entry = "/src/index.ts";
  await page.evaluate(async (entry) => {
    const { ConversationWidget } = (await import(entry)) as typeof import("../src/index");
    await ConversationWidget.create(document.querySelector("main")!);
  }, entry);
  await expect(page.getByRole("region", { name: "Conversation" })).toBeVisible();
});
