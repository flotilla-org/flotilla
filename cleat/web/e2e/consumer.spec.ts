// The package from a consumer's side: consumer/ imports it through the
// workspace, type-checks against the shipped types and builds with Vite.

import { expect, test, type Page } from "@playwright/test";

/** The second of playwright.config.ts's ports serves the consumer. */
const CONSUMER = `http://127.0.0.1:${process.env.CLEAT_TERMINAL_E2E_PORTS!.split(",")[1]}`;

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
  await expect(page.locator("#status")).toHaveText("zoom 1");
  await expect(page.getByRole("textbox", { name: "Shell" })).toBeAttached();
  expect(loaded).toEqual([expect.stringMatching(/^\/assets\/cleat_view_wasm_bg-[\w-]+\.wasm$/)]);
});

test("a host's own module serves the component, and is the only one loaded", async ({ page }) => {
  const loaded = modules(page);
  await page.goto(`${CONSUMER}/host.html`);
  await expect(page.locator("#status")).toHaveText("one module");
  await expect(page.getByRole("textbox", { name: "Shell" })).toBeAttached();
  expect(loaded).toEqual([expect.stringMatching(/^\/assets\/cleat_view_wasm_host_bg-[\w-]+\.wasm$/)]);
});
