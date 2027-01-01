// The glyphs in use, drawn once each into one texture.

import type { Glyphs } from "./binding";
import { drawGlyph, type Face } from "./font";
import { WIDE } from "./painter";

/** Pixels a side of a layer; a slot has 11 bits for each place. */
const SIDE = 2048;
const MOST_LAYERS = 8;

/** A glyph's place: x, y, layer, whether it has colours of its own, and that it is there. */
const LAYER_BIT = 22;
const COLOURED = 1 << 27;
const PRESENT = 1 << 28;

/** How far a glyph may reach out of its cells. */
export const overhang = (face: Face) => Math.ceil(face.cellHeight / 8) + 1;

interface Shelf {
  layer: number;
  y: number;
  height: number;
  /** Where its next glyph goes. */
  x: number;
}

export class Atlas {
  /** Goes up when the slots given so far stop standing for anything. */
  generation = 1;
  private layers = 1;
  private texture: WebGLTexture;
  private readonly faces = new Map<string, number[]>();
  private shelves: Shelf[] = [];
  private readonly ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;

  constructor(
    private readonly gl: WebGL2RenderingContext,
    private readonly glyphs: Glyphs,
  ) {
    this.texture = this.allocate();
  }

  bind() {
    this.gl.bindTexture(this.gl.TEXTURE_2D_ARRAY, this.texture);
  }

  /** The slots of a font at a size, by glyph. */
  slots(face: Face): number[] {
    const key = `${face.size}/${face.cellWidth}/${face.cellHeight}/${face.family}`;
    let slots = this.faces.get(key);
    if (!slots) this.faces.set(key, (slots = []));
    return slots;
  }

  /** Forgets every glyph. */
  clear() {
    this.faces.clear();
    this.shelves = [];
    this.generation++;
  }

  /** Forgets every glyph, for more room. False when there is no more to be had. */
  grow(): boolean {
    this.clear();
    if (this.layers === MOST_LAYERS) return false;
    this.layers *= 2;
    this.gl.deleteTexture(this.texture);
    this.texture = this.allocate();
    return true;
  }

  private allocate(): WebGLTexture {
    const { gl } = this;
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D_ARRAY, texture);
    gl.texStorage3D(gl.TEXTURE_2D_ARRAY, 1, gl.RGBA8, SIDE, SIDE, this.layers);
    gl.texParameteri(gl.TEXTURE_2D_ARRAY, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
    gl.texParameteri(gl.TEXTURE_2D_ARRAY, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
    return texture;
  }

  /** Draws a cell's glyph, and gives its slot, or undefined when the atlas is full. */
  add(face: Face, slots: number[], number: number): number | undefined {
    const glyph = (number & ~WIDE) >>> 0;
    const reach = overhang(face);
    const width = (number & WIDE ? 2 : 1) * face.cellWidth + 2 * reach;
    const height = face.cellHeight + 2 * reach;
    const place = this.place(width, height);
    if (!place) return undefined;

    const { ctx, gl } = this;
    if (ctx.canvas.width < width || ctx.canvas.height < height) {
      ctx.canvas.width = Math.max(ctx.canvas.width, width);
      ctx.canvas.height = Math.max(ctx.canvas.height, height);
    }
    ctx.clearRect(0, 0, width, height);
    ctx.fillStyle = "#fff";
    drawGlyph(ctx, this.glyphs, glyph, face, reach, reach);
    const { data } = ctx.getImageData(0, 0, width, height);
    let coloured = false;
    for (let i = 0; i < data.length; i += 4) {
      const alpha = data[i + 3]!;
      // Very faint pixels do not keep their colour well enough to tell.
      coloured ||= alpha > 32 && Math.min(data[i]!, data[i + 1]!, data[i + 2]!) < 240;
      for (let c = i; c < i + 3; c++) data[c] = (data[c]! * alpha) / 255;
    }
    gl.texSubImage3D(gl.TEXTURE_2D_ARRAY, 0, place.x, place.y, place.layer, width, height, 1, gl.RGBA, gl.UNSIGNED_BYTE, data);
    const slot = place.x | (place.y << 11) | (place.layer << LAYER_BIT) | (coloured ? COLOURED : 0) | PRESENT;
    slots[glyph] = slot;
    return slot;
  }

  private place(width: number, height: number): { x: number; y: number; layer: number } | undefined {
    let shelf = this.shelves.find((shelf) => shelf.height === height && shelf.x + width <= SIDE);
    if (!shelf) {
      const last = this.shelves.at(-1);
      const y = last ? last.y + last.height : 0;
      const next = y + height > SIDE;
      shelf = { layer: (last?.layer ?? 0) + (next ? 1 : 0), y: next ? 0 : y, height, x: 0 };
      if (shelf.layer === this.layers || width > SIDE || height > SIDE) return undefined;
      this.shelves.push(shelf);
    }
    const { x, y, layer } = shelf;
    shelf.x += width;
    return { x, y, layer };
  }
}
