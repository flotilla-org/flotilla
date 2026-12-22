import { createServer, type AddressInfo } from "node:net";
import { defineConfig, devices } from "@playwright/test";

/** `count` ports nothing listens on: held together, so that they differ, then let go. */
async function freePorts(count: number): Promise<number[]> {
  const held = Array.from({ length: count }, () => createServer());
  await Promise.all(held.map((server) => new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve))));
  const ports = held.map((server) => (server.address() as AddressInfo).port);
  await Promise.all(held.map((server) => new Promise((resolve) => server.close(resolve))));
  return ports;
}

// Several runs on one machine each serve on their own ports (#5156). Playwright loads this file
// again in each worker, which finds the runner's ports in the environment it inherits.
process.env.BINNACLE_E2E_PORTS ??= (await freePorts(3)).join();
/** The demo; the consumer fixture's built app, served by `vite preview` (see consumer.spec.ts); the
 * shared fake table server the described source reads (see described.spec.ts). */
const [port, consumer, fake] = process.env.BINNACLE_E2E_PORTS.split(",");
const fixtures = "../crates/binnacle-described/tests";

export default defineConfig({
  testDir: "e2e",
  fullyParallel: true,
  reporter: "list",
  use: { baseURL: `http://127.0.0.1:${port}` },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] }, testIgnore: "webkit.spec.ts" },
    { name: "firefox", use: { ...devices["Desktop Firefox"] }, testIgnore: "webkit.spec.ts" },
    // The whole suite, plus checks for what only WebKit does (it tints a selected canvas).
    { name: "webkit", use: { ...devices["Desktop Safari"] } },
  ],
  webServer: [
    {
      command: `vite --port ${port} --strictPort --host 127.0.0.1`,
      url: `http://127.0.0.1:${port}`,
      reuseExistingServer: false,
      env: { BINNACLE_FAKE_TABLES: `http://127.0.0.1:${fake}` },
    },
    {
      command: `pnpm -C consumer build && pnpm -C consumer preview --port ${consumer} --strictPort --host 127.0.0.1`,
      url: `http://127.0.0.1:${consumer}`,
      reuseExistingServer: false,
      timeout: 120_000,
    },
    {
      // Built first, so the per-test fakes (e2e/fixtures/fake-tables.ts) find the binary too.
      // Under Buck (binnacle/web.bzl), BINNACLE_FAKE_TABLES_BIN is the binary Buck built.
      command:
        (process.env.BINNACLE_FAKE_TABLES_BIN
          ? `${process.env.BINNACLE_FAKE_TABLES_BIN} `
          : "cargo build -p binnacle-testkit --features fake-tables --bin fake-tables && " +
            "cargo run -q -p binnacle-testkit --features fake-tables --bin fake-tables -- ") +
        `--listen 127.0.0.1:${fake} ` +
        `--fixture ${fixtures}/fixtures/crews.ndjson --fixture ${fixtures}/data/rows-hosts.ndjson --generate big:10050`,
      url: `http://127.0.0.1:${fake}/tables`,
      reuseExistingServer: false,
      timeout: 300_000,
    },
  ],
});
