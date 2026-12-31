// How long a frame takes when every terminal on the page changes in it.

import type { TerminalWidget } from "../src/index";
import type { Chunk } from "./recordings";

const FRAMES = 120;
/** Where a frame takes long, fewer say enough. */
const MOST_MS = 5000;

/** What the page's animation frames took, by when they began. Counted from the import on. */
const drew = new Map<number, number>();
const request = window.requestAnimationFrame.bind(window);
window.requestAnimationFrame = (callback) =>
  request((now) => {
    const from = performance.now();
    callback(now);
    drew.set(now, (drew.get(now) ?? 0) + performance.now() - from);
  });

/** The context the terminals are drawn with, if they got one. */
let gl: WebGL2RenderingContext | null = null;
const getContext = OffscreenCanvas.prototype.getContext;
OffscreenCanvas.prototype.getContext = function (this: OffscreenCanvas, kind: "webgl2", options?: object) {
  return (gl = getContext.call(this, kind, options) as WebGL2RenderingContext | null);
} as typeof getContext;

const summary = (times: number[]) => {
  const sorted = times.toSorted((a, b) => a - b);
  const at = (part: number) => sorted[Math.floor(sorted.length * part)]!.toFixed(2);
  return { median: at(0.5), p95: at(0.95) };
};

export async function bench(widgets: TerminalWidget[], chunks: Chunk[]) {
  const received: number[] = [];
  const began: number[] = [];
  drew.clear();
  for (let i = 0; i < FRAMES && (began.at(-1) ?? 0) - (began[0] ?? 0) < MOST_MS; i++) {
    began.push(await new Promise<number>(request));
    const from = performance.now();
    for (const widget of widgets) widget.receive(chunks[i % chunks.length]!.bytes);
    received.push(performance.now() - from);
  }
  const every = (began.at(-1)! - began[0]!) / (began.length - 1);
  const info = gl?.getExtension("WEBGL_debug_renderer_info");
  return {
    terminals: widgets.length,
    decode: summary(received),
    draw: summary([...drew.values()]),
    frameEvery: every.toFixed(1),
    renderer: gl && !gl.isContextLost() ? String(gl.getParameter(info?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER)) : "canvas 2D",
  };
}
