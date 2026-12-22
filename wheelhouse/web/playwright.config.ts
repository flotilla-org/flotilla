import { defineConfig } from "@playwright/test";

// The page is built (core included) and served by `vite preview`. Under Buck
// (wheelhouse/web.bzl) the page is already built into dist/, with the core
// Buck built, and WHEELHOUSE_WEB_BUILT says so. (The page's tsconfig has no
// Node types; this file runs in Node.)
declare const process: { env: Record<string, string | undefined> };
const build = process.env.WHEELHOUSE_WEB_BUILT ? "" : "pnpm build && ";
export default defineConfig({
  testDir: "tests",
  use: { baseURL: "http://localhost:5179" },
  webServer: { command: `${build}pnpm exec vite preview`, url: "http://localhost:5179", timeout: 300_000, reuseExistingServer: false },
});
