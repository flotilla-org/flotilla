// Carries bytes between the page's wasm and its flotillad. What is asked for,
// what a frame means and when to try again are the wasm's.
import type { Page } from "./core/wheelhouse_wasm";

const SURFACE = "/v1/surface";

/// Does what `page` asks, and calls `came` after each thing it gives back.
export function createCarrier(page: Page, came: () => void) {
  const sockets = new Map<number, WebSocket>();
  const fetches = new Map<number, AbortController>();

  function open(socket: number, protocol: string) {
    const url = new URL(SURFACE, location.href);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    const ws = new WebSocket(url, protocol);
    ws.binaryType = "arraybuffer";
    sockets.set(socket, ws);
    ws.addEventListener("open", () => {
      page.opened(socket, performance.now());
      came();
    });
    ws.addEventListener("message", ({ data }) => {
      if (data instanceof ArrayBuffer) page.received(socket, new Uint8Array(data), performance.now());
      came();
    });
    ws.addEventListener("close", ({ code, reason }) => {
      sockets.delete(socket);
      page.closed(socket, reason || `the connection closed (${code})`, performance.now());
      came();
    });
  }

  async function request(call: number, method: string, path: string, body: string | undefined) {
    const abort = new AbortController();
    fetches.set(call, abort);
    try {
      const headers = { Accept: "application/json", ...(body === undefined ? {} : { "Content-Type": "application/json" }) };
      const response = await fetch(path, { method, headers, body, signal: abort.signal });
      page.answered(call, response.status, new Uint8Array(await response.arrayBuffer()), performance.now());
    } catch (error) {
      page.lost(call, String(error), performance.now());
    } finally {
      fetches.delete(call);
    }
    came();
  }

  return () => {
    for (let next = page.carry(); next; next = page.carry()) {
      switch (next.do) {
        case "open":
          open(next.socket, next.protocol);
          break;
        case "send":
          sockets.get(next.socket)?.send(page.takeFrame() as Uint8Array<ArrayBuffer>);
          break;
        case "close":
          sockets.get(next.socket)?.close();
          break;
        case "abort":
          fetches.get(next.call)?.abort();
          break;
        case "fetch":
          void request(next.call, next.method, next.path, next.body ?? undefined);
          break;
      }
    }
  };
}
