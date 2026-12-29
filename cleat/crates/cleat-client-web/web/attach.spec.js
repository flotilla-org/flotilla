// A browser attaches to a real daemon, shows its screen, types into it, and
// finds it again after losing the connection. The page's WebSocket carries the
// daemon's own byte stream; `routeWebSocket` joins it to the daemon's socket
// where a server between the two would.
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { connect } from "node:net";
import { join } from "node:path";
import { expect, test } from "@playwright/test";

const ORIGIN = "http://cleat.test";
const TYPES = { html: "text/html", js: "text/javascript", wasm: "application/wasm" };

const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !name.startsWith("CLEAT_")));
let root;
const cleat = (...args) => execFileSync(process.env.CLEAT_TEST_BIN, ["--runtime-root", root, ...args], { env, encoding: "utf8" });

test.beforeEach(() => {
  // Short: a socket's path has little room.
  root = mkdtempSync("/tmp/cleat-web-");
  cleat("launch", "web", "--size", "80x24", "--cmd", "sh");
});

test.afterEach(() => {
  try {
    cleat("kill", "web");
    process.kill(Number(readFileSync(join(root, "default/daemon.pid"), "utf8")));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("a page attaches, types, and reconnects", async ({ page }) => {
  await page.route(`${ORIGIN}/**`, (route) => {
    const path = new URL(route.request().url()).pathname;
    const file = join(import.meta.dirname, path === "/" ? "index.html" : path);
    if (!existsSync(file)) return route.fulfill({ status: 404 });
    return route.fulfill({ body: readFileSync(file), contentType: TYPES[file.split(".").pop()] });
  });
  const daemons = [];
  await page.routeWebSocket(`${ORIGIN.replace("http", "ws")}/cleat`, (socket) => {
    const daemon = connect(join(root, "default/socket"));
    daemons.push(daemon);
    daemon.on("data", (bytes) => socket.send(bytes));
    daemon.on("close", () => socket.close());
    daemon.on("error", () => {});
    socket.onMessage((bytes) => daemon.write(bytes));
    socket.onClose(() => daemon.destroy());
  });

  await page.goto(`${ORIGIN}/?session=web`);
  const status = page.locator("#status");
  const screen = page.locator("#screen");
  await expect(status).toHaveText("streaming");
  await expect(screen).toContainText("$");
  await screen.focus();
  // The shell works out the answer, so that the echo of what was typed is not it.
  await page.keyboard.type("echo typed-$((40+2))");
  await page.keyboard.press("Enter");
  await expect(screen).toContainText("typed-42");
  expect(cleat("capture", "web")).toContain("typed-42");

  daemons[0].destroy();
  await expect.poll(() => daemons.length).toBe(2);
  await expect(status).toHaveText("streaming");
  await screen.focus();
  await page.keyboard.type("echo again-$((50+1))");
  await page.keyboard.press("Enter");
  await expect(screen).toContainText("again-51");
});
