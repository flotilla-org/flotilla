import { ConversationWidget, type ConversationOptions } from "../src/index";
import { conversations, events, items, jsonl, long, parts, type Event } from "./recordings";

const $ = <E extends HTMLElement>(selector: string) => document.querySelector<E>(selector)!;
const params = new URLSearchParams(location.search);
const said = $("#said");
let shown: ConversationWidget | undefined;
let stop = () => {};

const callbacks: ConversationOptions = {
  onOpen: (target, event) => {
    if (target.kind === "url") event.preventDefault();
    said.textContent = `Open ${JSON.stringify(target)}`;
  },
};

async function show(options: ConversationOptions): Promise<ConversationWidget> {
  shown = await ConversationWidget.create($("main"), { ...callbacks, ...options });
  return shown;
}

/** Gives `widget` one event a frame, as a live stream would. */
function play(widget: ConversationWidget, list: Event[]) {
  let at = 0;
  let frame = 0;
  const next = () => {
    if (at === list.length) return;
    widget.append(jsonl([list[at++]!]));
    frame = requestAnimationFrame(next);
  };
  frame = requestAnimationFrame(next);
  stop = () => cancelAnimationFrame(frame);
}

const players = {
  tools: () => show({ log: jsonl(conversations.tools()) }),
  long: () => show({ log: jsonl(conversations.long()) }),
  streaming: async () => {
    const list = conversations.streaming();
    // `?by=hand` plays an event at a time, by the button.
    if (params.get("by") !== "hand") return play(await show({}), list);
    const widget = await show({});
    const step = $("#step");
    step.hidden = false;
    step.onclick = () => widget.append(jsonl(list.splice(0, 10)));
  },
  question: async () => {
    const [first, ...rest] = parts(conversations.question());
    const widget = await show({
      onAnswer: (input) => {
        said.textContent = `Answer ${input}`;
        // As a server does: a run that carries the answer, then what follows.
        const part = rest.shift() ?? [];
        const [{ threadId, seq = 0 }] = part as [Event];
        play(widget, [{ type: "RunStarted", threadId, seq: seq - 1, runId: `r${seq}`, input: JSON.parse(input) } as Event, ...part]);
      },
    });
    widget.append(jsonl(first!));
  },
  /** A watched conversation whose older items come a page at a time. */
  paged: async () => {
    const all = long(20);
    const PAGE = 300;
    const starts = (from: number, to: number) => all.slice(from, to).filter((e) => e.type === "RunStarted").length;
    let from = all.length - PAGE;
    while (all[from]!.type !== "RunStarted") from -= 1;
    const widget = await show({
      onLoadEarlier: (request) => {
        const end = request.before - 1;
        let start = Math.max(0, end - PAGE);
        while (all[start]!.type !== "RunStarted") start -= 1;
        said.textContent = `Loaded before ${request.before}`;
        widget.loadedEarlier(request, JSON.stringify({ events: all.slice(start, end), earlierItems: starts(0, start), oldestSeq: start + 1 }));
      },
    });
    const hello = { type: "Hello", contract: 2, threadId: "long", snapshot: { earlierItems: starts(0, from), oldestSeq: from + 1 } };
    widget.append(jsonl([hello, ...all.slice(from)]));
  },
};

const picker = $<HTMLSelectElement>("#conversation");
const labels = { long: "A long one", streaming: "Streaming", tools: "Many tool calls", question: "Questions", paged: "Older pages" };
for (const [name, label] of Object.entries(labels)) picker.add(new Option(label, name));

async function pick() {
  stop();
  shown?.destroy();
  said.textContent = "";
  $("#step").hidden = true;
  await players[picker.value as keyof typeof players]();
}
picker.value = params.get("show") ?? "streaming";
picker.onchange = () => void pick();

const theme = $<HTMLSelectElement>("#theme");
const dress = () => {
  document.documentElement.style.colorScheme = theme.value;
  document.documentElement.style.setProperty("--fearnought-color-scheme", theme.value);
};
theme.value = params.get("theme") ?? "light dark";
theme.onchange = dress;
dress();
$("#find").onclick = () => shown?.openFind();
await pick();

// For the end-to-end tests and the measurements.
Object.assign(window, { demo: { ConversationWidget, conversations, events, items, jsonl, widget: () => shown } });
