// The demo's conversations, from recordings: this package's (recordings/)
// and the feeders' own fixtures, all of synthetic sessions.

import question from "../recordings/question.events.jsonl?raw";
import streaming from "../recordings/streaming.events.jsonl?raw";

const fixtures = import.meta.glob<string>("../../crates/conversation-events/fixtures/claude-code/*.events.jsonl", {
  query: "?raw",
  import: "default",
  eager: true,
});

type Json = Record<string, unknown>;
export type Event = Json & { type: string; seq?: number };

export const events = (jsonl: string): Event[] => jsonl.trimEnd().split("\n").map((line) => JSON.parse(line) as Event);
export const jsonl = (list: Event[]) => list.map((event) => `${JSON.stringify(event)}\n`).join("");

const HELLO: Event = { type: "Hello", contract: 2 };
/** Not shown in a conversation, and one of a kind in each. */
const DOCUMENTS = new Set(["Hello", "StateSnapshot", "StateDelta"]);
const IDS = new Set(["runId", "messageId", "toolCallId", "parentMessageId", "interruptId"]);

const recordings = [...Object.values(fixtures), streaming].map((text) => {
  const all = events(text);
  const main = all.find((event) => event.type !== "Hello" && !("parent" in event))?.threadId;
  return all.filter((event) => event.threadId === main && !DOCUMENTS.has(event.type) && !(event.type === "Custom" && event.name === "image"));
});

/** The recordings end to end as one thread, over and over, with ids of their own each time. */
export function long(rounds: number): Event[] {
  const out: Event[] = [];
  for (let round = 0; round < rounds; round++) {
    recordings.forEach((recording, r) => {
      const rename = (value: unknown, key = ""): unknown => {
        if (typeof value === "string") return IDS.has(key) ? `${round}.${r}.${value}` : value;
        if (Array.isArray(value)) return value.map((item) => rename(item, key));
        if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, rename(v, k)]));
        return value;
      };
      for (const event of recording) out.push({ ...(rename(event) as Event), threadId: "long", seq: out.length + 1 });
    });
  }
  return out;
}

export const items = (list: Event[]) => list.filter((event) => /^(TextMessage|ReasoningMessage|ToolCall)Start$/.test(event.type)).length;

/** Events of a conversation up to where it waits on an answer, and those after it. */
export function parts(list: Event[]): Event[][] {
  const out: Event[][] = [[]];
  for (const event of list) {
    if (event.type === "RunStarted" && "input" in event && (event.input as Json).resume) out.push([]);
    else out[out.length - 1]!.push(event);
  }
  return out;
}

export const conversations = {
  tools: () => [HELLO, ...recordings[Object.keys(fixtures).findIndex((name) => name.includes("parallel-tools"))]!],
  streaming: () => events(streaming),
  question: () => events(question),
  long: () => [HELLO, ...long(30)],
};
