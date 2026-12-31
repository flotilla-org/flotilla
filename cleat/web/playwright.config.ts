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

// Several runs on one machine each serve on their own ports. Playwright loads this file again in
// each worker, which finds the runner's ports in the environment it inherits.
process.env.CLEAT_TERMINAL_E2E_PORTS ??= (await freePorts(2)).join();
/** The demo; the consumer fixture's built app (consumer.spec.ts). */
const [port, consumer] = process.env.CLEAT_TERMINAL_E2E_PORTS.split(",");

export default defineConfig({
  testDir: "e2e",
  fullyParallel: true,
  reporter: "list",
  use: { baseURL: `http://127.0.0.1:${port}` },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
    { name: "firefox", use: { ...devices["Desktop Firefox"] } },
    { name: "webkit", use: { ...devices["Desktop Safari"] } },
  ],
  webServer: [
    {
      command: `vite --port ${port} --strictPort --host 127.0.0.1`,
      url: `http://127.0.0.1:${port}`,
      reuseExistingServer: false,
    },
    {
      command: `pnpm -C consumer build && pnpm -C consumer preview --port ${consumer} --strictPort --host 127.0.0.1`,
      url: `http://127.0.0.1:${consumer}`,
      reuseExistingServer: false,
      timeout: 120_000,
    },
  ],
});
