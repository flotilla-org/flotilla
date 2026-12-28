// The conversation component, over a wasm binding it is given: importing
// this entry loads no wasm.

import type { Binding, Conversation, EarlierRequest, FindState, Placement } from "./binding";
import { FindBar, Marks } from "./find";
import type { FormInput } from "./form";
import { Page, type OpenTarget, type Place } from "./render";
import { adoptStyles } from "./styles";

export type { Binding, EarlierRequest } from "./binding";
export type { OpenTarget } from "./render";

export interface ConversationCallbacks {
  /**
   * The user answered a question: post `input`, a RunAgentInput as JSON, to
   * the conversation, or call `answerFailed`.
   */
  onAnswer?: ((input: string) => void) | undefined;
  /**
   * The user followed a link. The browser opens a URL unless `event`'s
   * default is prevented; files and subagents' threads are only links when
   * this is given.
   */
  onOpen?: ((target: OpenTarget, event: MouseEvent) => void) | undefined;
  /**
   * The user is near the start of what is loaded: get the page of items
   * before the `seq` `request.before`, and give it to `loadedEarlier` with
   * `request`, or call `loadEarlierFailed`.
   */
  onLoadEarlier?: ((request: EarlierRequest) => void) | undefined;
}

export interface ConversationOptions extends ConversationCallbacks {
  /** A whole conversation log, as JSON Lines. Without one, `append` gives the events of a watched one. */
  log?: Uint8Array | string;
  /** Shows this thread alone, such as a subagent's. */
  thread?: string;
  /** What a screen reader calls it; "Conversation" by default. */
  label?: string;
}

/** Milliseconds of each frame spent reading more of a log. */
const BACKFILL_MS = 6;
/** Keys that scroll back. */
const BACK = new Set(["ArrowUp", "PageUp", "Home"]);
/** Rounds of placing in a frame, each after one that moved what is shown. */
const ROUNDS = 4;

const encoder = new TextEncoder();
const bytes = (data: Uint8Array | string) => (typeof data === "string" ? encoder.encode(data) : data);

export class ConversationWidget {
  private readonly root = document.createElement("div");
  /** The room for the scroller, as the host and the rest of the root leave it. */
  private readonly view = document.createElement("div");
  private readonly scroller = document.createElement("div");
  private readonly space = document.createElement("div");
  private readonly latest = document.createElement("button");
  private readonly activity = document.createElement("div");
  private readonly probe = document.createElement("span");
  private readonly page: Page;
  private readonly findBar: FindBar;
  private readonly marks = new Marks();
  private readonly conversation: Conversation;
  private readonly callbacks: ConversationCallbacks;
  private readonly observer: ResizeObserver;
  private readonly listeners = new AbortController();

  /** The wasm side is freed: nothing may call it. */
  private destroyed = false;
  private frame = 0;
  private backfilling: boolean;
  private finding = false;
  /** The scroller's place as of the last frame. */
  private at = 0;
  /** What `fit` last gave the scroller: 0 while its host hides it. */
  private height = 0;
  /**
   * How far the scroller is from the model's own place. Heights that were
   * guessed at and are now measured move the model, and moving the scroller
   * with it would stop a scroll the user is making, so the content is offset
   * instead until the scroll ends.
   */
  private drift = 0;
  private scrolling = false;
  private drawnHeight = 0;
  /** Put the browser's selection where the model's is, after the next frame. */
  private reselect = false;

  constructor(
    private readonly el: HTMLElement,
    binding: Binding,
    options: ConversationOptions = {},
  ) {
    const { log, thread, label = "Conversation", ...callbacks } = options;
    this.callbacks = callbacks;
    this.conversation = new binding.Conversation(log === undefined ? undefined : bytes(log), thread);
    this.backfilling = log !== undefined;

    this.page = new Page({
      toggle: (key) => {
        this.conversation.toggle(key);
        this.schedule();
      },
      answer: (key, id, input, value) => this.answer(key, id, input, value),
      open: (target, event) => this.callbacks.onOpen?.(target, event),
      opens: () => this.callbacks.onOpen !== undefined,
      answers: () => this.callbacks.onAnswer !== undefined,
    });
    this.findBar = new FindBar({
      find: (query, { regex, caseSensitive }) => {
        this.finding = false;
        // First, as a query that is not a pattern throws, and the marks before it go too.
        this.schedule();
        if (query) this.conversation.find(query, regex, caseSensitive);
        else this.conversation.findEnd();
        this.finding = query !== "";
        this.findBar.show(undefined);
      },
      next: (forward) => this.found(this.conversation.findNext(forward)),
      close: () => {
        this.finding = false;
        this.conversation.findEnd();
        this.scroller.focus({ preventScroll: true });
        this.schedule();
      },
    });

    this.root.className = "fearnought";
    this.scroller.className = "fn-scroller";
    this.scroller.tabIndex = 0;
    this.scroller.setAttribute("role", "region");
    this.scroller.setAttribute("aria-label", label);
    this.space.className = "fn-space";
    this.probe.style.cssText = "position:absolute;visibility:hidden;white-space:pre";
    this.probe.setAttribute("aria-hidden", "true");
    this.probe.textContent = "the quick brown fox jumps over the lazy dog";
    this.latest.type = "button";
    this.latest.className = "fn-latest";
    this.latest.hidden = true;
    this.latest.addEventListener("click", () => this.scrollToEnd());
    this.activity.className = "fn-activity";
    this.activity.setAttribute("role", "status");
    this.activity.hidden = true;
    this.space.append(this.page.content);
    this.scroller.append(this.probe, this.space);
    this.view.className = "fn-view";
    this.view.append(this.scroller, this.latest);
    this.root.append(this.findBar.el, this.view, this.activity);
    el.append(this.root);
    adoptStyles(el);

    const { signal } = this.listeners;
    this.scroller.addEventListener("scroll", () => this.scrolled(), { passive: true, signal });
    // At the start already, a reader who tries to go back scrolls nothing.
    for (const type of ["wheel", "touchmove"]) this.scroller.addEventListener(type, () => this.retryEarlier(), { passive: true, signal });
    this.scroller.addEventListener("scrollend", () => this.settle(), { signal });
    this.root.addEventListener("keydown", (event) => this.key(event), { signal });
    this.root.addEventListener("copy", (event) => this.copy(event), { signal });
    document.addEventListener("selectionchange", () => this.selectionChanged(), { signal });
    this.observer = new ResizeObserver(() => {
      this.fit();
      // Its own drawing resizes the content too.
      const height = this.page.content.getBoundingClientRect().height;
      if (Math.abs(height - this.drawnHeight) > 0.25 || this.resized()) this.schedule();
    });
    this.observer.observe(this.view);
    this.observer.observe(this.scroller);
    this.observer.observe(this.page.content);
    this.observer.observe(this.probe);
    this.draw();
  }

  /** More of the log or the watched stream, as JSON Lines cut anywhere. */
  append(events: Uint8Array | string) {
    if (this.destroyed) return;
    this.conversation.append(bytes(events));
    this.schedule();
  }

  /**
   * The watched stream ended or was lost. Gives the `seq` to ask for the
   * events `after`, or nothing to start it afresh; `append` then takes the
   * next stream's.
   */
  dropped(): number | undefined {
    return this.destroyed ? undefined : this.conversation.dropped();
  }

  /**
   * The page `onLoadEarlier` asked for as `request`: `{"events", "earlierItems", "oldestSeq"}`, as JSON.
   * One asked for before the stream started over is dropped.
   */
  loadedEarlier(request: EarlierRequest, page: Uint8Array | string) {
    if (this.destroyed) return;
    this.conversation.page(request.id, bytes(page));
    this.schedule();
  }

  /** That page couldn't be had: `onLoadEarlier` asks again when the user next scrolls. */
  loadEarlierFailed(request: EarlierRequest) {
    if (this.destroyed) return;
    this.conversation.pageFailed(request.id);
  }

  /** The `input` that `onAnswer` gave couldn't be posted: the user can answer again. */
  answerFailed(input: string) {
    if (this.destroyed) return;
    this.conversation.answerFailed(input);
    this.schedule();
  }

  /** Replaces the callbacks given, and leaves the others. */
  update(callbacks: ConversationCallbacks) {
    Object.assign(this.callbacks, callbacks);
    this.schedule();
  }

  scrollToEnd() {
    if (this.destroyed) return;
    this.conversation.scrollToEnd();
    this.scrolling = false;
    this.schedule();
  }

  openFind() {
    if (this.destroyed) return;
    this.findBar.open();
  }

  closeFind() {
    if (this.destroyed) return;
    this.findBar.close();
  }

  /** Takes the conversation off the page and frees the wasm side. Later calls do nothing. */
  destroy() {
    if (this.destroyed) return;
    this.destroyed = true;
    cancelAnimationFrame(this.frame);
    this.listeners.abort();
    this.observer.disconnect();
    this.marks.clear();
    this.root.remove();
    this.conversation.free();
  }

  private schedule() {
    if (this.destroyed) return;
    this.frame ||= requestAnimationFrame(() => {
      this.frame = 0;
      this.draw();
    });
  }

  private lastSize = "";

  /** Whether the width, the height or the font changed since the last frame. */
  private resized(): boolean {
    return this.size().join() !== this.lastSize;
  }

  private size(): [width: number, height: number, line: number, char: number] {
    const { width, height } = this.probe.getBoundingClientRect();
    const inner = getComputedStyle(this.page.content);
    const inset = parseFloat(inner.paddingInlineStart) + parseFloat(inner.paddingInlineEnd);
    const content = this.page.content.clientWidth - inset;
    return [content, this.scroller.clientHeight, height, width / this.probe.textContent!.length];
  }

  /**
   * Gives the scroller the view's height. Only here does that change: the
   * browser pulls a scroller at its end back as it grows, which afterwards
   * can't be told from the reader scrolling up.
   */
  private fit() {
    const { scroller } = this;
    const height = this.view.clientHeight;
    if (height === this.height) return;
    // One that is hidden has no height, and its place is lost.
    const moved = height && this.height ? scroller.scrollTop - this.at : 0;
    this.height = height;
    scroller.style.height = `${height}px`;
    this.at = scroller.scrollTop - moved;
  }

  private draw() {
    const { conversation, scroller } = this;
    this.fit();
    // A bar that shows or goes changes the height first.
    const size = this.size();
    this.lastSize = size.join();
    conversation.resize(...size);

    const moved = scroller.scrollTop - this.at;
    if (moved !== 0) conversation.scrollBy(moved);
    this.at = scroller.scrollTop;

    if (this.finding) {
      // More may have come since.
      const state = conversation.findStep();
      this.findBar.show(state);
      if (!state?.done) this.schedule();
    }

    const selected = this.selected();
    if (selected) conversation.select(selected[0].key, selected[0].at, selected[1].key, selected[1].at);

    let placement: Placement;
    let round = 0;
    do {
      placement = conversation.place(
        (elements) => this.page.draw(elements),
        (key, at, depth) => this.page.line(key, at, depth),
      );
      round += 1;
    } while (placement.again && round < ROUNDS);
    if (placement.again) this.schedule();

    this.page.sent(placement.sent);
    this.position(placement);
    this.keepSelection(selected);
    this.marks.show(
      placement.matches.flatMap((match): [Range, boolean][] => {
        const range = this.page.rangeOf(match);
        return range ? [[range, match.current]] : [];
      }),
    );
    this.latest.hidden = placement.atEnd;
    this.latest.textContent = placement.unread > 0 ? `↓ ${placement.unread} new` : "↓ Latest";
    this.activity.hidden = !placement.busy && !placement.waiting;
    const asking = placement.answered ? "Answer sent" : "Waiting for your answer";
    const doing = placement.waiting ? asking : placement.tool ? `Working: ${placement.tool}` : "Working…";
    if (!this.activity.hidden && this.activity.textContent !== doing) this.activity.textContent = doing;

    if (this.backfilling) {
      this.backfilling = conversation.backfill(BACKFILL_MS, () => performance.now());
      this.schedule();
    }
    // Last, as the host may destroy this.
    if (placement.earlier) this.callbacks.onLoadEarlier?.(placement.earlier);
  }

  private position({ first, top, total, atEnd }: Placement) {
    const { scroller, space } = this;
    this.drift = this.at - top;
    // Not every scroll tells of its end, and the scroller must not run out
    // before the conversation does.
    const short = this.drift < 0 && this.at < scroller.clientHeight;
    const settled = !this.scrolling || atEnd || top <= 0 || short;
    if (settled) this.drift = 0;
    space.style.height = `${total + this.drift}px`;
    this.page.content.style.top = `${first + this.drift}px`;
    if (settled && Math.abs(scroller.scrollTop - top) >= 0.5) scroller.scrollTop = top;
    this.at = scroller.scrollTop;
    this.drawnHeight = this.page.content.getBoundingClientRect().height;
  }

  private scrolled() {
    // The scroller tells of the moves made here too.
    if (this.scroller.scrollTop === this.at) return;
    this.scrolling = true;
    this.retryEarlier();
    this.schedule();
  }

  private retryEarlier() {
    if (this.conversation.retryPage()) this.schedule();
  }

  private settle() {
    this.scrolling = false;
    if (this.drift !== 0) this.schedule();
  }

  private answer(key: bigint, id: string, input: FormInput, value: string) {
    const { onAnswer } = this.callbacks;
    // Taken away since the last frame: the next one shows the form without its buttons.
    if (!onAnswer) return;
    const body = this.conversation.answer(key, id, input, value);
    if (body !== undefined) onAnswer(body);
    this.schedule();
  }

  private found(state: FindState | undefined) {
    this.findBar.show(state);
    this.scrolling = false;
    this.schedule();
  }

  private key(event: KeyboardEvent) {
    if (BACK.has(event.key)) this.retryEarlier();
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return;
    const typing = event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement;
    if (event.key === "f") this.openFind();
    else if (event.key === "a" && !typing) {
      this.conversation.selectAll();
      this.reselect = true;
      getSelection()?.removeAllRanges();
      this.schedule();
    } else return;
    event.preventDefault();
  }

  /** The browser's selection, if all of it is in the conversation. */
  private selected(): [Place, Place] | undefined {
    const selection = getSelection();
    if (!selection?.anchorNode || !selection.focusNode || selection.isCollapsed) return undefined;
    if (!this.scroller.contains(selection.anchorNode) || !this.scroller.contains(selection.focusNode)) return undefined;
    const anchor = this.page.placeOf(selection.anchorNode, selection.anchorOffset);
    const focus = anchor && this.page.placeOf(selection.focusNode, selection.focusOffset);
    return anchor && focus && [anchor, focus];
  }

  private selectionChanged() {
    if (this.reselect) return;
    const selected = this.selected();
    if (selected) this.conversation.select(selected[0].key, selected[0].at, selected[1].key, selected[1].at);
    else this.conversation.clearSelection();
  }

  /** What was drawn anew took the ends of the selection with it. */
  private keepSelection(before: [Place, Place] | undefined) {
    let wanted = before;
    if (this.reselect) {
      this.reselect = false;
      const s = this.conversation.selection();
      wanted = s && [{ key: s.anchor, at: s.anchorAt }, { key: s.focus, at: s.focusAt }];
    } else if (before) {
      const now = this.selected();
      if (now?.every((place, i) => place.key === before[i]!.key && place.at === before[i]!.at)) return;
    }
    const [anchor, focus] = wanted?.map((place) => this.page.pointAt(place)) ?? [];
    if (anchor && focus) getSelection()?.setBaseAndExtent(...anchor, ...focus);
  }

  private copy(event: ClipboardEvent) {
    if (event.target instanceof HTMLInputElement || event.target instanceof HTMLTextAreaElement) return;
    const selected = this.selected();
    if (!event.clipboardData) return;
    // The wasm side takes a table whole; the browser copies the part shown.
    if (selected && selected[0].key === selected[1].key && this.page.isTable(selected[0].key)) return;
    // Otherwise what the wasm side has selected, which needn't be on the page.
    if (selected) this.conversation.select(selected[0].key, selected[0].at, selected[1].key, selected[1].at);
    const copied = this.conversation.copy();
    if (!copied) return;
    event.clipboardData.setData("text/plain", copied.text);
    event.clipboardData.setData("text/html", copied.html);
    event.preventDefault();
  }
}
