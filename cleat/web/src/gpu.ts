// Draws terminals with WebGL2. A browser keeps only so many contexts (Chrome
// 16), so there is one for the page: the terminals of a frame are drawn beside
// each other on its canvas, and each is copied to its own.

import { Atlas, overhang } from "./atlas";
import type { Glyphs, Image } from "./binding";
import type { Face } from "./font";
import { CELL_WORDS, WIDE, type Laid, type Surface } from "./painter";

const VERSION = "#version 300 es\nprecision highp float;\nprecision highp int;\n";

const PLACE = `
uniform vec2 view;
uniform vec2 pan;
vec4 place(vec2 at) {
  vec2 clip = (at - pan) / view * 2.0 - 1.0;
  return vec4(clip.x, -clip.y, 0.0, 1.0);
}
vec4 colour(uint bytes) {
  return vec4((uvec4(bytes) >> uvec4(0, 8, 16, 24)) & 255u) / 255.0;
}`;

/** One quad a cell: its ground, or one of its glyphs from the atlas. */
const CELLS = [
  `${VERSION}${PLACE}
layout(location = 0) in uvec3 text; // Its glyph's slot, its ink and the ground.
layout(location = 1) in uvec3 lines; // The underline's slot and ink, and the marks' slot.
uniform vec2 cell;
uniform float reach;
uniform int cols;
uniform int layer;
out vec2 within;
flat out uint slot;
flat out vec4 ink;
void main() {
  vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
  vec2 at = vec2(gl_InstanceID % cols, gl_InstanceID / cols) * cell;
  if (layer == 0) {
    slot = 0u;
    ink = colour(text.z);
    gl_Position = place(at + corner * cell);
    return;
  }
  slot = layer == 1 ? lines.x : layer == 2 ? text.x : lines.z;
  if (slot == 0u) {
    gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
    return;
  }
  ink = colour(layer == 1 ? lines.y : text.y);
  vec2 size = vec2((slot >> 31) == 1u ? 2.0 * cell.x : cell.x, cell.y) + 2.0 * reach;
  within = corner * size;
  gl_Position = place(at - reach + within);
}`,
  `${VERSION}
uniform highp sampler2DArray atlas;
in vec2 within;
flat in uint slot;
flat in vec4 ink;
out vec4 drawn;
void main() {
  if (slot == 0u) {
    drawn = ink;
    return;
  }
  ivec2 start = ivec2(slot & 2047u, (slot >> 11) & 2047u);
  vec4 texel = texelFetch(atlas, ivec3(start + ivec2(within), int((slot >> 22) & 31u)), 0);
  bool coloured = (slot & ${1 << 27}u) != 0u;
  drawn = coloured ? texel * ink.a : vec4(ink.rgb, 1.0) * texel.a * ink.a;
}`,
];

/** One quad: a piece of an image, or a colour over the cells. */
const RECT = [
  `${VERSION}${PLACE}
uniform vec4 to;
uniform vec4 source;
out vec2 at;
void main() {
  vec2 corner = vec2(gl_VertexID & 1, gl_VertexID >> 1);
  at = source.xy + corner * source.zw;
  gl_Position = place(to.xy + corner * to.zw);
}`,
  `${VERSION}
uniform sampler2D image;
uniform vec4 tint;
in vec2 at;
out vec4 drawn;
void main() {
  drawn = texture(image, at) * tint;
}`,
];

interface Program {
  use(): void;
  uniform(name: string): WebGLUniformLocation | null;
}

interface Texture {
  texture: WebGLTexture;
  width: number;
  height: number;
}

/** What the GPU holds of one terminal. */
interface Held {
  vertices: WebGLVertexArrayObject;
  buffer: WebGLBuffer;
  /** Cells the buffer has room for. */
  room: number;
  /** What its cells were made with: other glyphs, another size or grid makes them all new. */
  made: string;
  images: Map<string, Texture>;
}

/** The least width of the shared canvas, so that small terminals lie side by side. */
const LEAST_WIDTH = 2048;
const MOST_SIDE = 8192;

/** What is lost with the context. */
class Context {
  readonly held = new Map<Surface, Held>();
  readonly atlas: Atlas;
  private readonly cells: Program;
  private readonly rect: Program;
  private readonly white: WebGLTexture;
  private readonly mostSide: number;
  private glyphGeneration: number;
  private words = new Uint32Array(0);

  constructor(
    private readonly gl: WebGL2RenderingContext,
    private readonly glyphs: Glyphs,
  ) {
    this.atlas = new Atlas(gl, glyphs);
    this.glyphGeneration = glyphs.generation;
    this.cells = this.program(CELLS);
    this.rect = this.program(RECT);
    this.white = this.texture(1, 1, new Uint8Array([255, 255, 255, 255]));
    this.mostSide = Math.min(MOST_SIDE, gl.getParameter(gl.MAX_TEXTURE_SIZE), ...gl.getParameter(gl.MAX_VIEWPORT_DIMS));
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    gl.enable(gl.SCISSOR_TEST);
  }

  private program([vertex, fragment]: string[]): Program {
    const { gl } = this;
    const program = gl.createProgram();
    for (const [type, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]] as const) {
      const shader = gl.createShader(type)!;
      gl.shaderSource(shader, source!);
      gl.compileShader(shader);
      gl.attachShader(program, shader);
    }
    gl.linkProgram(program);
    if (!gl.getProgramParameter(program, gl.LINK_STATUS) && !gl.isContextLost()) {
      throw new Error(`terminal shader: ${gl.getProgramInfoLog(program)}`);
    }
    const locations = new Map<string, WebGLUniformLocation | null>();
    return {
      use: () => gl.useProgram(program),
      uniform: (name) => {
        if (!locations.has(name)) locations.set(name, gl.getUniformLocation(program, name));
        return locations.get(name)!;
      },
    };
  }

  private texture(width: number, height: number, rgba: Uint8Array): WebGLTexture {
    const { gl } = this;
    const texture = gl.createTexture();
    gl.bindTexture(gl.TEXTURE_2D, texture);
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, width, height, 0, gl.RGBA, gl.UNSIGNED_BYTE, rgba);
    // The atlas's own upload does not allow it.
    gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
    gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
    return texture;
  }

  private hold(surface: Surface): Held {
    const { gl } = this;
    let held = this.held.get(surface);
    if (!held) {
      held = { vertices: gl.createVertexArray(), buffer: gl.createBuffer(), room: 0, made: "", images: new Map() };
      gl.bindVertexArray(held.vertices);
      gl.bindBuffer(gl.ARRAY_BUFFER, held.buffer);
      for (const at of [0, 1]) {
        gl.enableVertexAttribArray(at);
        gl.vertexAttribIPointer(at, 3, gl.UNSIGNED_INT, CELL_WORDS * 4, at * 12);
        gl.vertexAttribDivisor(at, 1);
      }
      this.held.set(surface, held);
    }
    return held;
  }

  remove(surface: Surface) {
    const held = this.held.get(surface);
    if (!held) return;
    this.gl.deleteVertexArray(held.vertices);
    this.gl.deleteBuffer(held.buffer);
    for (const { texture } of held.images.values()) this.gl.deleteTexture(texture);
    this.held.delete(surface);
  }

  draw(laid: Laid[]) {
    if (this.glyphGeneration !== this.glyphs.generation) {
      this.glyphGeneration = this.glyphs.generation;
      this.atlas.clear();
    }
    let room = this.upload(laid);
    // Glyphs that do not fit together may in two halves.
    while (!room && this.atlas.grow()) room = this.upload(laid);
    if (!room && laid.length > 1) {
      const half = laid.length >> 1;
      this.draw(laid.slice(0, half));
      this.draw(laid.slice(half));
      return;
    }
    for (let from = 0; from < laid.length; ) from = this.drawFrom(laid, from);
  }

  /** Brings the cells on the GPU up to date. False when the atlas has no room for their glyphs. */
  private upload(laid: Laid[]): boolean {
    this.atlas.bind();
    return laid.every((each) => this.uploadOne(each));
  }

  private uploadOne({ surface, drawing, face, rows }: Laid): boolean {
    const { gl, atlas } = this;
    const { cols } = drawing;
    const held = this.hold(surface);
    const made = `${atlas.generation}/${cols}/${drawing.rows}/${face.size}/${face.family}`;
    const all = held.made !== made;
    if (!all && rows.length === 0) return true;

    // Copied, as drawing a glyph calls the module.
    const cells = surface.terminal.cells.slice();
    if (this.words.length < cells.length) this.words = new Uint32Array(cells.length);
    const { words } = this;
    gl.bindBuffer(gl.ARRAY_BUFFER, held.buffer);
    if (held.room < cells.length) {
      gl.bufferData(gl.ARRAY_BUFFER, cells.byteLength, gl.DYNAMIC_DRAW);
      held.room = cells.length;
    }
    const slots = atlas.slots(face);
    const width = cols * CELL_WORDS;
    const count = all ? drawing.rows : rows.length;
    let full = false;
    const slot = (number: number) => {
      if (number === 0) return 0;
      const slot = slots[(number & ~WIDE) >>> 0] ?? atlas.add(face, slots, number);
      full ||= slot === undefined;
      return (slot ?? 0) | (number & WIDE);
    };
    // Rows that follow each other go up together.
    let start = 0;
    let end = 0;
    const flush = () => {
      if (start < end) gl.bufferSubData(gl.ARRAY_BUFFER, start * 4, words, start, end - start);
    };
    for (let i = 0; i < count; i++) {
      const row = (all ? i : rows[i]!) * width;
      if (row !== end) {
        flush();
        start = row;
      }
      end = row + width;
      for (let at = row; at < end; at += CELL_WORDS) {
        words[at] = slot(cells[at]!);
        words[at + 1] = cells[at + 1]!;
        words[at + 2] = cells[at + 2]!;
        words[at + 3] = slot(cells[at + 3]!);
        words[at + 4] = cells[at + 4]!;
        words[at + 5] = slot(cells[at + 5]!);
      }
    }
    flush();
    held.made = full ? "" : made;
    return !full;
  }

  /** Draws as many as the shared canvas has room for, and copies each to its own. */
  private drawFrom(laid: Laid[], from: number): number {
    const { gl } = this;
    const canvas = gl.canvas as OffscreenCanvas;
    const sizes = laid.map(({ surface }) => surface.ctx.canvas);
    const width = Math.min(this.mostSide, Math.max(LEAST_WIDTH, ...sizes.map((size) => size.width)));
    const places: { x: number; y: number }[] = [];
    let [x, y, shelf] = [0, 0, 0];
    for (const size of sizes.slice(from)) {
      if (x + size.width > width) [x, y, shelf] = [0, y + shelf, 0];
      if (places.length > 0 && y + size.height > this.mostSide) break;
      places.push({ x, y });
      x += size.width;
      shelf = Math.max(shelf, size.height);
    }
    const height = Math.min(this.mostSide, y + shelf);
    if (canvas.width < width) canvas.width = width;
    if (canvas.height < height) canvas.height = height;

    places.forEach(({ x, y }, i) => {
      const size = sizes[from + i]!;
      const bottom = canvas.height - y - size.height;
      gl.viewport(x, bottom, size.width, size.height);
      gl.scissor(x, bottom, size.width, size.height);
      this.drawOne(laid[from + i]!);
    });
    // Once for all: drawing from the canvas itself would copy the whole of it for each.
    const drawn = canvas.transferToImageBitmap();
    places.forEach(({ x, y }, i) => {
      const { ctx } = laid[from + i]!.surface;
      const { width, height } = ctx.canvas;
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.drawImage(drawn, x, y, width, height, 0, 0, width, height);
    });
    drawn.close();
    return from + places.length;
  }

  private drawOne({ surface, drawing, face }: Laid) {
    const { gl, cells, rect } = this;
    const held = this.hold(surface);
    const { width, height } = surface.ctx.canvas;
    const colour = (value: number) => [0, 8, 16].map((bit) => ((value >>> bit) & 255) / 255) as [number, number, number];
    gl.clearColor(...colour(drawing.surround), 1);
    gl.clear(gl.COLOR_BUFFER_BIT);
    for (const program of [rect, cells]) {
      program.use();
      gl.uniform2f(program.uniform("view"), width, height);
      gl.uniform2f(program.uniform("pan"), drawing.panX, drawing.panY);
    }
    gl.uniform2f(cells.uniform("cell"), face.cellWidth, face.cellHeight);
    gl.uniform1f(cells.uniform("reach"), overhang(face));
    gl.uniform1i(cells.uniform("cols"), drawing.cols);
    gl.bindVertexArray(held.vertices);
    const layer = (layer: number) => {
      gl.uniform1i(cells.uniform("layer"), layer);
      gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, drawing.cols * drawing.rows);
    };

    layer(0);
    if (drawing.images.some((image) => image.belowText)) {
      this.drawImages(surface, held, drawing.images, true);
      cells.use();
    }
    this.atlas.bind();
    if (drawing.lines) layer(1);
    layer(2);
    if (drawing.lines) layer(3);
    this.drawImages(surface, held, drawing.images, false);
    if (drawing.overlay.length > 0) {
      rect.use();
      gl.bindTexture(gl.TEXTURE_2D, this.white);
      gl.uniform4f(rect.uniform("source"), 0, 0, 1, 1);
      for (const { to, colour: value } of drawing.overlay) {
        const alpha = (value >>> 24) / 255;
        const [red, green, blue] = colour(value);
        gl.uniform4f(rect.uniform("tint"), red * alpha, green * alpha, blue * alpha, alpha);
        gl.uniform4f(rect.uniform("to"), ...to);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      }
    }
  }

  private drawImages(surface: Surface, held: Held, images: Image[], belowText: boolean) {
    const { gl, rect } = this;
    for (const [key, { texture }] of held.images) {
      if (images.some((image) => image.key === key)) continue;
      gl.deleteTexture(texture);
      held.images.delete(key);
    }
    images.forEach((image, index) => {
      if (image.belowText !== belowText) return;
      let known = held.images.get(image.key);
      if (!known) {
        const pixels = surface.terminal.image(index);
        if (!pixels) return;
        try {
          const { width, height } = pixels;
          known = { texture: this.texture(width, height, pixels.rgba), width, height };
        } finally {
          pixels.free();
        }
        held.images.set(image.key, known);
      }
      const { width, height } = known;
      const [x, y, w, h] = image.from;
      rect.use();
      gl.bindTexture(gl.TEXTURE_2D, known.texture);
      gl.uniform4f(rect.uniform("source"), x / width, y / height, w / width, h / height);
      gl.uniform4f(rect.uniform("tint"), 1, 1, 1, 1);
      gl.uniform4f(rect.uniform("to"), ...image.to);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
    });
  }
}

export class Gpu {
  private context: Context | undefined;

  /** `changed` is called when the context is lost or comes back: everything is to be drawn again. */
  constructor(glyphs: Glyphs, changed: () => void) {
    if (!("OffscreenCanvas" in window)) return;
    const canvas = new OffscreenCanvas(1, 1);
    // Where the browser says that WebGL would be slow, the other painter is faster.
    const gl = canvas.getContext("webgl2", { antialias: false, depth: false, failIfMajorPerformanceCaveat: true });
    if (!gl) return;
    this.context = new Context(gl, glyphs);
    canvas.addEventListener("webglcontextlost", (event) => {
      // Without this it does not come back.
      event.preventDefault();
      this.context = undefined;
      changed();
    });
    canvas.addEventListener("webglcontextrestored", () => {
      this.context = new Context(gl, glyphs);
      changed();
    });
  }

  /** False when it cannot, for want of a context. */
  draw(laid: Laid[]): boolean {
    this.context?.draw(laid);
    return this.context !== undefined;
  }

  forgetGlyphs() {
    this.context?.atlas.clear();
  }

  remove(surface: Surface) {
    this.context?.remove(surface);
  }
}
