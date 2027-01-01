// Draws terminals where there is no WebGL2, or while it is lost.

import type { Glyphs, Image } from "./binding";
import { drawGlyph } from "./font";
import { CELL_WORDS, WIDE, type Laid, type Surface } from "./painter";

const css = (colour: number) =>
  `rgba(${colour & 255}, ${(colour >>> 8) & 255}, ${(colour >>> 16) & 255}, ${(colour >>> 24) / 255})`;

export class Canvas {
  private readonly images = new WeakMap<Surface, Map<string, HTMLCanvasElement>>();

  constructor(private readonly glyphs: Glyphs) {}

  remove(surface: Surface) {
    this.images.delete(surface);
  }

  draw(laid: Laid[]) {
    for (const each of laid) this.drawOne(each);
  }

  private drawOne({ surface, drawing, face }: Laid) {
    const { ctx } = surface;
    const { cols, rows, cellWidth, cellHeight } = drawing;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.fillStyle = css(drawing.surround);
    ctx.fillRect(0, 0, ctx.canvas.width, ctx.canvas.height);
    ctx.translate(-drawing.panX, -drawing.panY);

    // Copied, as drawing a glyph calls the module.
    const cells = surface.terminal.cells.slice();
    // Only the cells in sight.
    const first = { col: Math.floor(drawing.panX / cellWidth), row: Math.floor(drawing.panY / cellHeight) };
    const end = {
      col: Math.min(cols, Math.ceil((drawing.panX + ctx.canvas.width) / cellWidth)),
      row: Math.min(rows, Math.ceil((drawing.panY + ctx.canvas.height) / cellHeight)),
    };
    const each = (draw: (at: number, x: number, y: number) => void) => {
      for (let row = first.row; row < end.row; row++) {
        for (let col = first.col; col < end.col; col++) draw((row * cols + col) * CELL_WORDS, col * cellWidth, row * cellHeight);
      }
    };

    each((at, x, y) => {
      if (cells[at + 2] === drawing.surround) return;
      ctx.fillStyle = css(cells[at + 2]!);
      ctx.fillRect(x, y, cellWidth, cellHeight);
    });
    this.drawImages(surface, drawing.images, true);
    ctx.textBaseline = "alphabetic";
    each((at, x, y) => {
      for (const [glyph, ink] of [[3, 4], [0, 1], [5, 1]] as const) {
        const number = cells[at + glyph]! & ~WIDE;
        if (number === 0) continue;
        ctx.fillStyle = css(cells[at + ink]!);
        drawGlyph(ctx, this.glyphs, number, face, x, y);
      }
    });
    this.drawImages(surface, drawing.images, false);
    // The cursor, and what is selected.
    for (const { to, colour } of drawing.overlay) {
      ctx.fillStyle = css(colour);
      ctx.fillRect(...to);
    }
  }

  private drawImages(surface: Surface, images: Image[], belowText: boolean) {
    const known = this.images.get(surface) ?? new Map<string, HTMLCanvasElement>();
    this.images.set(surface, known);
    for (const key of known.keys()) if (!images.some((image) => image.key === key)) known.delete(key);
    images.forEach((image, index) => {
      if (image.belowText !== belowText) return;
      let source = known.get(image.key);
      if (!source) {
        const pixels = surface.terminal.image(index);
        if (!pixels) return;
        source = document.createElement("canvas");
        try {
          source.width = pixels.width;
          source.height = pixels.height;
          const rgba = new ImageData(new Uint8ClampedArray(pixels.rgba), pixels.width, pixels.height);
          source.getContext("2d")!.putImageData(rgba, 0, 0);
        } finally {
          pixels.free();
        }
        known.set(image.key, source);
      }
      surface.ctx.drawImage(source, ...image.from, ...image.to);
    });
  }
}
