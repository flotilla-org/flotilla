// The font, and drawing one glyph with it. Both painters draw glyphs here:
// one into its atlas, the other straight onto the terminal.

import type { Glyphs } from "./binding";

export interface Font {
  family: string;
  /** In CSS pixels. */
  size: number;
  /** A row's height, as a multiple of the font's own. */
  lineHeight: number;
}

export interface Metrics {
  advance: number;
  ascent: number;
  descent: number;
}

const PROBE = 100;

/** The font's measures at a size of 1. */
export function measure(ctx: CanvasRenderingContext2D, family: string): Metrics {
  ctx.font = `${PROBE}px ${family}`;
  const { width, fontBoundingBoxAscent, fontBoundingBoxDescent } = ctx.measureText("W");
  return { advance: width / PROBE, ascent: fontBoundingBoxAscent / PROBE, descent: fontBoundingBoxDescent / PROBE };
}

/** A font at one size, in cells of one size, all in device pixels. */
export interface Face {
  family: string;
  size: number;
  cellWidth: number;
  cellHeight: number;
  baseline: number;
}

/** Draws a glyph in the context's `fillStyle`, in the cell at `x` and `y`. */
export function drawGlyph(ctx: CanvasRenderingContext2D, glyphs: Glyphs, glyph: number, face: Face, x: number, y: number) {
  const { cellWidth, cellHeight } = face;
  const text = glyphs.text(glyph);
  if (!text) {
    const ink = glyphs.ink(glyph, cellWidth, cellHeight);
    for (let i = 0; i < ink.length; i += 5) {
      const [x0, y0, x1, y1, alpha] = ink.subarray(i, i + 5) as unknown as [number, number, number, number, number];
      ctx.globalAlpha = alpha;
      ctx.fillRect(x + x0, y + y0, x1 - x0, y1 - y0);
    }
    ctx.globalAlpha = 1;
    return;
  }
  ctx.font = `${text.italic ? "italic " : ""}${text.bold ? "bold " : ""}${face.size}px ${face.family}`;
  const room = text.columns * cellWidth;
  // Another font's glyphs keep to these cells: narrower ones in the middle, wider ones squeezed.
  const width = /^[ -~]$/.test(text.text) ? room : ctx.measureText(text.text).width;
  if (width > room + 1) {
    ctx.save();
    ctx.translate(x, 0);
    ctx.scale(room / width, 1);
    ctx.fillText(text.text, 0, y + face.baseline);
    ctx.restore();
  } else {
    ctx.fillText(text.text, x + Math.max(0, Math.round((room - width) / 2)), y + face.baseline);
  }
}
