import { defineConfig, type ProxyOptions } from "vite";

declare const process: { env: Record<string, string | undefined> };
const here = (path: string) => new URL(path, import.meta.url).pathname;

/// The flotillad the page reads, as its login link names it.
const flotillad = process.env.FLOTILLAD_URL ?? "http://127.0.0.1:5180";

/// What this uses of Node's types, which the page's tsconfig leaves out.
interface ProxyRequest {
  getHeader(name: string): unknown;
  setHeader(name: string, value: string): void;
}
interface Proxying {
  on(event: "proxyReq" | "proxyReqWs", to: (request: ProxyRequest) => void): void;
}

const DEV = 5178;
const PAGE = [`http://127.0.0.1:${DEV}`, `http://localhost:${DEV}`];

// flotillad gets the page's own requests as its own origin's. A request from
// any other origin keeps that origin, for flotillad to refuse.
const proxied: ProxyOptions = {
  target: flotillad,
  changeOrigin: true,
  configure(server) {
    const proxy = server as unknown as Proxying;
    const own = (request: ProxyRequest) => {
      if (PAGE.includes(String(request.getHeader("origin")))) request.setHeader("origin", new URL(flotillad).origin);
    };
    proxy.on("proxyReq", own);
    proxy.on("proxyReqWs", own);
  },
};
const proxy: Record<string, ProxyOptions> = {
  // The same address is the page to a browser and flotillad's links to the
  // page's reads.
  "^/(\\?.*)?$": {
    ...proxied,
    bypass: (request) => {
      const { headers } = request as unknown as { headers: { accept?: string } };
      return headers.accept?.includes("text/html") ? "/index.html" : undefined;
    },
  },
  "/login": proxied,
  "/tables": proxied,
  "/verbs": proxied,
  "/v1/commands": proxied,
  "/v1/conversations": proxied,
  "/v1/surface": { ...proxied, ws: true },
};

// The page reads the daily driver's templates and the native fixture from
// data/sidebar, outside this directory. It awaits the core at top level.
export default defineConfig({
  // binnacle's package runs on this page's core, which holds its exports too.
  resolve: {
    alias: [
      { find: /^.*\/wasm\/binnacle_wasm\.js$/, replacement: here("src/core/wheelhouse_wasm.js") },
      { find: "@flotilla-org/binnacle", replacement: here("binnacle/dist/index.js") },
      { find: "@flotilla-org/fearnought/component", replacement: here("fearnought/dist/component.js") },
    ],
  },
  build: { target: "es2022" },
  server: { host: "127.0.0.1", port: DEV, strictPort: true, proxy, fs: { allow: [".."] } },
  preview: { port: 5179, proxy: {} },
});
