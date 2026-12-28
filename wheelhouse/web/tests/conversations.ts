// flotillad's conversation route, played: Fearnought's events, from the
// goldens of its Claude Code feeder. Real HTTP, so that a stream is followed
// and cut as one is.
import type { Page } from "@playwright/test";
import { readFileSync } from "node:fs";
import { createServer, type Response } from "node:http";

export interface Event {
  type: string;
  seq: number;
  [field: string]: unknown;
}

const THREAD = "t";
const IDS = ["messageId", "toolCallId", "runId", "parentRunId", "parentMessageId", "activityId"];

/// The events of the goldens `cases`, one after another as one conversation.
/// Each `seq` is past the last by more than one, as a byte offset would be.
export function recorded(cases: string[], from = 1): Event[] {
  let seq = from;
  return cases.flatMap((name, nth) => {
    const lines = readFileSync(`fearnought/events/${name}.events.jsonl`, "utf8").trim().split("\n");
    const events: Event[] = lines.map((line) => JSON.parse(line)).filter((event) => event.type !== "Hello");
    return events.map((event) => {
      const own = { ...event, threadId: THREAD, seq: (seq += 7) };
      for (const id of IDS) if (typeof event[id] === "string") Object.assign(own, { [id]: `${nth}-${from}-${event[id]}` });
      return own;
    });
  });
}

/// A message as a terminal crew's come: whole.
export const said = (id: string, role: string, text: string, seq: number, origin?: { kind: string; name?: string }): Event[] => [
  { type: "TextMessageStart", threadId: THREAD, seq, messageId: id, role, origin },
  { type: "TextMessageContent", threadId: THREAD, seq: seq + 5, messageId: id, delta: text },
  { type: "TextMessageEnd", threadId: THREAD, seq: seq + 9, messageId: id },
];

/// How a saved log that was not closed ends, as flotillad sends it.
export const notClosed = (seq: number): Event[] => [
  { type: "StateSnapshot", threadId: THREAD, seq: seq - 1, key: "status", snapshot: "idle" },
  { type: "RunError", threadId: THREAD, seq, message: "The saved conversation stops here. Its log was not closed, so what followed may be missing.", code: "log_not_closed" },
];

export async function conversations(page: Page, events: Record<string, Event[]>) {
  const open = new Set<{ session: string; response: Response }>();
  const requests: { session: string; after?: number; before?: number }[] = [];
  let refusal: { status: number; body: unknown } | undefined;
  const jsonl = (events: object[]) => events.map((event) => `${JSON.stringify(event)}\n`).join("");

  const server = createServer((request, response) => {
    const url = new URL(request.url!, "http://played");
    const session = decodeURIComponent(url.pathname.split("/")[3]);
    const number = (name: string) => (url.searchParams.has(name) ? Number(url.searchParams.get(name)) : undefined);
    const [after, before] = [number("after"), number("before")];
    requests.push({ session, after, before });
    const refuse = refusal ?? (session in events ? undefined : { status: 404, body: { error: "its agent has not started" } });
    if (refuse) {
      response.writeHead(refuse.status, { "Content-Type": "application/json" });
      return response.end(JSON.stringify(refuse.body));
    }
    const all = events[session];
    // How much is left is only a guess, and here a wrong one.
    if (before !== undefined) {
      const part = all.filter((event) => event.seq < before).slice(-60);
      response.writeHead(200, { "Content-Type": "application/json" });
      return response.end(JSON.stringify({ events: part, earlierItems: 0, oldestSeq: part[0]?.seq ?? before }));
    }
    const part = after === undefined ? all.slice(-60) : all.filter((event) => event.seq > after);
    const snapshot = after === undefined ? { snapshot: { earlierItems: 0, oldestSeq: part[0]?.seq ?? 0 } } : {};
    response.writeHead(200, { "Content-Type": "application/jsonl" });
    response.write(jsonl([{ type: "Hello", contract: 2, threadId: THREAD, input: false, ...snapshot }, ...part]));
    const stream = { session, response };
    open.add(stream);
    response.on("close", () => open.delete(stream));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  page.on("close", () => {
    server.close();
    server.closeAllConnections();
  });
  await page.route("**/v1/conversations/**", (route) => {
    const { pathname, search } = new URL(route.request().url());
    return route.continue({ url: `http://127.0.0.1:${server.address().port}${pathname}${search}` });
  });

  return {
    requests,
    open,
    say(session: string, more: Event[]) {
      events[session].push(...more);
      for (const stream of open) if (stream.session === session) stream.response.write(jsonl(more));
    },
    /// Loses each stream in the middle of a line.
    cut() {
      for (const { response } of open) {
        response.write('{"type":"TextMessageStart","thr');
        setTimeout(() => response.destroy(), 50);
      }
    },
    /// The agents' processes end, and with them their streams.
    end() {
      for (const { response } of open) response.end();
    },
    /// Refuses every request from here on, or serves them again.
    refuse(status?: number, body?: unknown) {
      refusal = status === undefined ? undefined : { status, body };
    },
  };
}
