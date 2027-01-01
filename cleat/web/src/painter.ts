// Draws every terminal on a page, together, in the frames in which one of
// them looks different. Each has a canvas of its own to show, so that it
// scrolls and stacks as any element does; they share what draws on it.

import type { Binding, Drawing, Glyphs, Terminal } from "./binding";
import { Canvas } from "./canvas";
import type { Face } from "./font";
import { Gpu } from "./gpu";

/** Words in a cell, as cleat-view's CELL_WORDS has them. */
export const CELL_WORDS = 6;
export const WIDE = 0x80000000;

/** A terminal to draw. */
export interface Surface {
  readonly terminal: Terminal;
  readonly ctx: CanvasRenderingContext2D;
  readonly family: string;
  /** Gives its canvas the size it should have. False when there is nothing to see. */
  prepare(): boolean;
  /** Called with what was drawn. */
  drawn(drawing: Drawing): void;
}

/** A terminal laid out for this frame, and the rows whose cells are new. */
export interface Laid {
  surface: Surface;
  drawing: Drawing;
  face: Face;
  rows: Uint32Array;
}

export class Painter {
  private static readonly shared = new WeakMap<Binding, Painter>();

  /** The one for all terminals of a wasm module. */
  static for(binding: Binding): Painter {
    let painter = Painter.shared.get(binding);
    if (!painter) Painter.shared.set(binding, (painter = new Painter(binding)));
    return painter;
  }

  private readonly glyphs: Glyphs;
  private readonly surfaces = new Set<Surface>();
  private readonly waiting = new Set<Surface>();
  private readonly canvas: Canvas;
  private readonly gpu: Gpu;
  private frame = 0;

  private constructor(binding: Binding) {
    this.glyphs = new binding.Glyphs();
    this.canvas = new Canvas(this.glyphs);
    this.gpu = new Gpu(this.glyphs, () => this.redraw());
    document.fonts.addEventListener("loadingdone", () => {
      this.gpu.forgetGlyphs();
      this.redraw();
    });
  }

  add(surface: Surface) {
    this.surfaces.add(surface);
  }

  remove(surface: Surface) {
    this.surfaces.delete(surface);
    this.waiting.delete(surface);
    this.gpu.remove(surface);
    this.canvas.remove(surface);
  }

  /** Draws `surface` in the next frame. */
  schedule(surface: Surface) {
    this.waiting.add(surface);
    this.frame ||= requestAnimationFrame(() => {
      this.frame = 0;
      this.draw();
    });
  }

  private redraw() {
    for (const surface of this.surfaces) this.schedule(surface);
  }

  private draw() {
    this.glyphs.trim();
    const laid: Laid[] = [];
    for (const surface of this.waiting) {
      const { terminal, family } = surface;
      if (!surface.prepare()) continue;
      const rows = terminal.layOut(this.glyphs);
      const drawing = terminal.drawing;
      const { cellWidth, cellHeight, baseline, fontSize: size } = drawing;
      laid.push({ surface, drawing, face: { family, size, cellWidth, cellHeight, baseline }, rows });
    }
    this.waiting.clear();
    if (!this.gpu.draw(laid)) this.canvas.draw(laid);
    for (const { surface, drawing } of laid) surface.drawn(drawing);
  }
}
