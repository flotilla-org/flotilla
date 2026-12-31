// The terminal component, over a wasm binding it is given: importing this
// entry loads no wasm. The binding decides; this draws, and passes on what
// the browser says.

import type { Binding, Drawing, Size, Terminal } from "./binding";
import { measure, type Font } from "./font";
import { Painter, type Surface } from "./painter";
import { modifiers, Pointers } from "./pointer";
import { adoptStyles } from "./styles";

export type { Binding, Size, Terminal } from "./binding";
export type { Font } from "./font";

export interface TerminalCallbacks {
  /** Something for the session, if its role lets it type: cleat-protocol's TerminalInputEvent, as JSON. */
  onInput?: ((event: string) => void) | undefined;
  /** Move this view through the session's history: cleat-protocol's ViewportCommand, as JSON. */
  onScroll?: ((command: string) => void) | undefined;
  /** The grid there is room for. The session may have another: it is drawn whatever its size. */
  onResize?: ((size: Size) => void) | undefined;
  /** The user opened a link, whose address has been checked. Without this it opens in a new tab. */
  onOpen?: ((url: string) => void) | undefined;
}

export interface TerminalOptions extends TerminalCallbacks {
  font?: Partial<Font>;
  /** What a screen reader calls it; "Terminal" by default. */
  label?: string;
}

const FONT: Font = {
  family: 'ui-monospace, SFMono-Regular, Menlo, Consolas, "Liberation Mono", monospace',
  size: 13,
  lineHeight: 1.2,
};

/** How long the text for a screen reader may lag, so that a busy program costs little. */
const READ_MS = 200;

const MAC = /^(Mac|iP)/.test(navigator.platform);

export class TerminalWidget {
  private readonly root = document.createElement("div");
  private readonly canvas = document.createElement("canvas");
  private readonly input = document.createElement("textarea");
  private readonly screen = document.createElement("div");
  private readonly tip = document.createElement("div");
  private readonly callbacks: TerminalCallbacks;
  private readonly terminal: Terminal;
  private readonly painter: Painter;
  private readonly surface: Surface;
  private readonly pointers: Pointers;
  private readonly resizes: ResizeObserver;
  private readonly sights: IntersectionObserver;
  private readonly listeners = new AbortController();
  private font: Font;
  /** What the canvas is to measure, in device pixels. */
  private size = { width: 0, height: 0 };
  private visible = false;
  private reading = 0;

  constructor(
    private readonly el: HTMLElement,
    binding: Binding,
    options: TerminalOptions = {},
  ) {
    const { font, label = "Terminal", ...callbacks } = options;
    this.callbacks = callbacks;
    this.font = { ...FONT, ...font };
    this.terminal = new binding.Terminal(MAC);
    this.painter = Painter.for(binding);

    this.root.className = "cleat-terminal";
    this.canvas.setAttribute("aria-hidden", "true");
    this.input.setAttribute("aria-label", label);
    for (const off of ["autocapitalize", "autocomplete", "autocorrect", "spellcheck"]) {
      this.input.setAttribute(off, off === "spellcheck" ? "false" : "off");
    }
    this.screen.className = "screen";
    this.screen.setAttribute("role", "region");
    this.screen.setAttribute("aria-label", `${label} screen`);
    this.tip.setAttribute("role", "tooltip");
    this.tip.hidden = true;
    this.root.append(this.canvas, this.input, this.screen, this.tip);
    adoptStyles(el.getRootNode() as Document | ShadowRoot);
    el.append(this.root);

    const component = this;
    this.surface = {
      terminal: this.terminal,
      ctx: this.canvas.getContext("2d", { alpha: false })!,
      get family() {
        return component.font.family;
      },
      prepare: () => this.prepare(),
      drawn: (drawing) => this.drawn(drawing),
    };
    this.painter.add(this.surface);

    const { signal } = this.listeners;
    this.pointers = new Pointers(this.root, (act) => this.update(act), () => this.focus(), signal);
    this.listen(signal);
    document.fonts.addEventListener("loadingdone", () => this.setFont({}), { signal });
    this.setFont({});

    this.resizes = new ResizeObserver(([entry]) => this.resized(entry!));
    try {
      this.resizes.observe(this.root, { box: "device-pixel-content-box" });
    } catch {
      // Safari has no such box.
      this.resizes.observe(this.root);
    }
    this.sights = new IntersectionObserver((entries) => {
      this.visible = entries.at(-1)!.isIntersecting;
      if (this.visible) this.painter.schedule(this.surface);
    });
    this.sights.observe(this.root);
  }

  /** Takes the bytes of one attachment to a session, cut anywhere. After an error it can take no more. */
  receive(bytes: Uint8Array) {
    this.update((terminal) => terminal.receive(bytes));
  }

  /**
   * Has `act` do something to the wasm side's terminal, then draws it and
   * calls the host as needed. A host with its own module gives it frames so.
   */
  update(act: (terminal: Terminal) => void) {
    act(this.terminal);
    const effects = this.terminal.takeEffects();
    if (this.terminal.changed && this.visible) this.painter.schedule(this.surface);
    for (const effect of effects) {
      switch (effect.kind) {
        case "input":
          this.callbacks.onInput?.(effect.event);
          break;
        case "scroll":
          this.callbacks.onScroll?.(effect.command);
          break;
        case "resize":
          this.callbacks.onResize?.(effect.size);
          break;
        case "copy":
          // Works without a secure page, which the clipboard's own interface needs.
          document.execCommand("copy");
          break;
        case "open":
          if (this.callbacks.onOpen) this.callbacks.onOpen(effect.url);
          else window.open(effect.url, "_blank", "noopener");
      }
    }
  }

  focus() {
    this.input.focus({ preventScroll: true });
  }

  setFont(font: Partial<Font>) {
    this.font = { ...this.font, ...font };
    const { family, size, lineHeight } = this.font;
    const { advance, ascent, descent } = measure(this.surface.ctx, family);
    this.update((terminal) => terminal.setFont(size * devicePixelRatio, lineHeight, advance, ascent, descent));
  }

  /** 1 is the font's own size. */
  get zoom(): number {
    return this.terminal.zoom;
  }

  set zoom(zoom: number) {
    const { width, height } = this.size;
    this.update((terminal) => terminal.setZoom(zoom, width / 2, height / 2));
  }

  /** Shows the whole of a grid that is larger than the element, until `zoom` is set. */
  fit() {
    this.update((terminal) => terminal.fit());
  }

  get selectedText(): string {
    return this.terminal.selectedText;
  }

  destroy() {
    this.listeners.abort();
    this.resizes.disconnect();
    this.sights.disconnect();
    clearTimeout(this.reading);
    this.painter.remove(this.surface);
    this.root.remove();
    this.terminal.free();
  }

  private resized(entry: ResizeObserverEntry) {
    const exact = entry.devicePixelContentBoxSize?.[0];
    const { width, height } = entry.contentRect;
    this.size = exact
      ? { width: exact.inlineSize, height: exact.blockSize }
      : { width: Math.round(width * devicePixelRatio), height: Math.round(height * devicePixelRatio) };
    // The page's zoom, or another display, changes the font's size too.
    this.setFont({});
    this.update((terminal) => terminal.setSize(this.size.width, this.size.height));
  }

  /** Setting a canvas's size clears it, so it waits until there is something to draw. */
  private prepare(): boolean {
    const { canvas, size } = this;
    if (!this.visible || size.width === 0 || size.height === 0) return false;
    if (canvas.width !== size.width || canvas.height !== size.height) {
      canvas.width = size.width;
      canvas.height = size.height;
      canvas.style.width = `${size.width / devicePixelRatio}px`;
      canvas.style.height = `${size.height / devicePixelRatio}px`;
    }
    return true;
  }

  private drawn(drawing: Drawing) {
    this.placeInput(drawing);
    this.reading ||= window.setTimeout(() => {
      this.reading = 0;
      this.read();
    }, READ_MS);
  }

  /** At the cursor, where an input method shows what it is composing. */
  private placeInput({ cursor, fontSize, surround }: Drawing) {
    const { style } = this.input;
    const [left, top, , height] = cursor ?? [0, 0, 0, 0];
    const clamp = (at: number, most: number) => Math.max(0, Math.min(at, most)) / devicePixelRatio;
    const ground = [surround & 255, (surround >>> 8) & 255, (surround >>> 16) & 255] as const;
    const light = ground[0] * 0.3 + ground[1] * 0.6 + ground[2] * 0.1 > 128;
    const next = {
      left: `${clamp(left, this.size.width - 1)}px`,
      top: `${clamp(top, this.size.height - height)}px`,
      height: `${height / devicePixelRatio}px`,
      font: `${fontSize / devicePixelRatio}px/${height / devicePixelRatio}px ${this.font.family}`,
      color: light ? "#000" : "#fff",
      background: `rgb(${ground.join()})`,
    };
    Object.assign(style, next);
  }

  /** Gives a screen reader the rows on the screen. */
  private read() {
    const { text } = this.terminal;
    while (this.screen.childElementCount > text.length) this.screen.lastElementChild!.remove();
    text.forEach((line, row) => {
      const known = this.screen.children[row] ?? this.screen.appendChild(document.createElement("div"));
      if (known.textContent !== line) known.textContent = line;
    });
  }

  private listen(signal: AbortSignal) {
    const { input, root } = this;
    input.addEventListener(
      "keydown",
      (event) => {
        // 229: an input method has it, though Safari has already ended the composition.
        if (event.isComposing || event.keyCode === 229) return;
        const { key, code, repeat } = event;
        const altGraph = event.getModifierState("AltGraph");
        this.update((terminal) => {
          if (terminal.keyDown(key, code, modifiers(event), altGraph, repeat)) event.preventDefault();
        });
      },
      { signal },
    );
    input.addEventListener("keyup", (event) => this.update((terminal) => terminal.keyUp(event.code, modifiers(event))), { signal });

    const typed = () => {
      const text = input.value;
      input.value = "";
      this.update((terminal) => terminal.typeText(text));
    };
    input.addEventListener("input", (event) => (event as InputEvent).isComposing || typed(), { signal });
    input.addEventListener("compositionstart", () => input.classList.add("composing"), { signal });
    input.addEventListener(
      "compositionupdate",
      (event) => (input.style.width = `${[...event.data].length * 2 + 1}ch`),
      { signal },
    );
    input.addEventListener(
      "compositionend",
      () => {
        input.classList.remove("composing");
        input.style.width = "";
        typed();
      },
      { signal },
    );

    input.addEventListener(
      "paste",
      (event) => {
        event.preventDefault();
        this.update((terminal) => terminal.paste(event.clipboardData!.getData("text/plain")));
      },
      { signal },
    );
    input.addEventListener(
      "copy",
      (event) => {
        event.preventDefault();
        if (this.selectedText) event.clipboardData!.setData("text/plain", this.selectedText);
      },
      { signal },
    );
    input.addEventListener("focus", () => this.update((terminal) => terminal.focus(true)), { signal });
    input.addEventListener("blur", () => this.update((terminal) => terminal.focus(false)), { signal });

    // A program that has taken the mouse has its right button too.
    let taken = false;
    root.addEventListener("pointerdown", () => (taken = this.terminal.holdsPointer), { signal });
    root.addEventListener("contextmenu", (event) => taken && event.preventDefault(), { signal });
    root.addEventListener("pointermove", (event) => this.hover(event), { signal });
    root.addEventListener("pointerleave", () => (this.tip.hidden = true), { signal });
  }

  /** Says where the link under the pointer goes. */
  private hover(event: PointerEvent) {
    const [x, y] = this.pointers.at(event);
    const link = event.buttons === 0 && event.pointerType !== "touch" ? this.terminal.linkUnder(x, y) : undefined;
    this.tip.hidden = !link;
    if (!link) return;
    const how = link.allowed ? `${MAC ? "Cmd" : "Ctrl"}-click to open` : "Opening this destination is disabled";
    this.tip.textContent = `${link.destination}\n${how}`;
    const { clientWidth, clientHeight } = this.root;
    const { offsetWidth, offsetHeight } = this.tip;
    const below = y / devicePixelRatio + 18;
    this.tip.style.left = `${Math.max(0, Math.min(x / devicePixelRatio, clientWidth - offsetWidth))}px`;
    this.tip.style.top = `${below + offsetHeight <= clientHeight ? below : Math.max(0, below - offsetHeight - 26)}px`;
  }
}
