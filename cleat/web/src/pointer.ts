// Mice, pens and fingers, given to the terminal in device pixels.

import type { Terminal } from "./binding";

/** The bits of cleat-protocol's TerminalModifiers. */
export function modifiers(event: KeyboardEvent | MouseEvent): number {
  const { shiftKey, ctrlKey, altKey, metaKey } = event;
  const held = [shiftKey, ctrlKey, altKey, metaKey, event.getModifierState("CapsLock"), event.getModifierState("NumLock")];
  return held.reduce((bits, on, bit) => bits | (on ? 1 << bit : 0), 0);
}

type Point = [x: number, y: number];

/** How far a finger may stray and still tap, in CSS pixels. */
const TAP = 8;

export class Pointers {
  private readonly fingers = new Map<number, Point>();
  /** Fingers are down that have done more than tap. */
  private dragging = false;

  /** `update` is given what each event does; `focus` asks for the keyboard. */
  constructor(
    private readonly el: HTMLElement,
    private readonly update: (act: (terminal: Terminal) => void) => void,
    private readonly focus: () => void,
    signal: AbortSignal,
  ) {
    el.addEventListener("pointerdown", (event) => this.down(event), { signal });
    el.addEventListener("pointermove", (event) => this.move(event), { signal });
    el.addEventListener("pointerup", (event) => this.up(event), { signal });
    el.addEventListener("pointercancel", (event) => this.cancel(event), { signal });
    el.addEventListener("wheel", (event) => this.wheel(event), { signal, passive: false });
  }

  /** An event's place, from the terminal's top left. */
  at(event: MouseEvent): Point {
    const box = this.el.getBoundingClientRect();
    return [(event.clientX - box.x) * devicePixelRatio, (event.clientY - box.y) * devicePixelRatio];
  }

  private down(event: PointerEvent) {
    // The browser would take the focus from the text field, or scroll with the middle button.
    event.preventDefault();
    this.el.setPointerCapture(event.pointerId);
    if (event.pointerType === "touch") {
      if (this.fingers.size === 0) this.dragging = false;
      this.fingers.set(event.pointerId, this.at(event));
      return;
    }
    this.focus();
    this.update((terminal) => terminal.pointerDown(event.button, ...this.at(event), modifiers(event)));
  }

  private move(event: PointerEvent) {
    if (event.pointerType === "touch") {
      this.drag(event);
      return;
    }
    this.update((terminal) => {
      // Another button, while one is held, is a move.
      if (event.button >= 0) {
        const held = event.buttons & [1, 4, 2, 8, 16][event.button]!;
        if (held) terminal.pointerDown(event.button, ...this.at(event), modifiers(event));
        else terminal.pointerUp(event.button, ...this.at(event), modifiers(event));
      } else {
        terminal.pointerMove(...this.at(event), modifiers(event));
      }
    });
  }

  private up(event: PointerEvent) {
    const at = this.at(event);
    if (event.pointerType !== "touch") {
      this.update((terminal) => terminal.pointerUp(event.button, ...at, modifiers(event)));
      return;
    }
    this.fingers.delete(event.pointerId);
    if (this.dragging) return;
    this.focus();
    this.update((terminal) => {
      terminal.pointerDown(0, ...at, modifiers(event));
      terminal.pointerUp(0, ...at, modifiers(event));
    });
  }

  private cancel(event: PointerEvent) {
    this.fingers.delete(event.pointerId);
    this.update((terminal) => terminal.pointerCancel());
  }

  /** One finger moves over the grid and its history, as a wheel does; two zoom too. */
  private drag(event: PointerEvent) {
    const from = this.fingers.get(event.pointerId);
    if (!from) return;
    const to = this.at(event);
    const [dx, dy] = [to[0] - from[0], to[1] - from[1]];
    if (!this.dragging && this.fingers.size === 1 && Math.hypot(dx, dy) < TAP * devicePixelRatio) return;
    this.dragging = true;
    this.fingers.set(event.pointerId, to);
    const other = [...this.fingers].find(([id]) => id !== event.pointerId)?.[1];
    this.update((terminal) => {
      if (!other) {
        terminal.wheel(...to, -dx, -dy, 0);
        return;
      }
      const apart = ([x, y]: Point) => Math.max(1, Math.hypot(x - other[0], y - other[1]));
      terminal.setZoom((terminal.zoom * apart(to)) / apart(from), (from[0] + other[0]) / 2, (from[1] + other[1]) / 2);
      terminal.panBy(-dx / 2, -dy / 2);
    });
  }

  private wheel(event: WheelEvent) {
    event.preventDefault();
    this.update((terminal) => {
      const { cellHeight } = terminal.drawing;
      const unit = [devicePixelRatio, cellHeight, this.el.clientHeight * devicePixelRatio][event.deltaMode]!;
      terminal.wheel(...this.at(event), event.deltaX * unit, event.deltaY * unit, modifiers(event));
    });
  }
}
