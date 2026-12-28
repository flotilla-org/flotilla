// The way to a crew's conversation: flotillad's route, which gives
// Fearnought's events. Nothing else knows the way, so that another can take
// its place.
import { refusalMayPass, refusalReason } from "./core/wheelhouse_wasm";

/// What comes of one stream. Nothing does once it is given up.
export interface Sink {
  opened(): void;
  /// JSON Lines, cut anywhere.
  came(events: Uint8Array): void;
  refused(status: number, body: string): void;
  /// It ended after the line `last`: it was lost, if there is a reason `why`.
  ended(last: string, why?: string): void;
}

/// The server wouldn't give what was asked for.
export class Refused extends Error {
  /// Asking again may get it.
  readonly mayPass: boolean;
  constructor(status: number, body: string) {
    super(refusalReason(status, body));
    this.mayPass = refusalMayPass(status);
  }
}

export interface Streams {
  /// Follows `session`'s conversation past the `seq` `after`, or from its
  /// newest part: gives what gives it up.
  follow(session: string, after: number | undefined, sink: Sink): () => void;
  /// The part of it before the `seq` `before`, as JSON,
  /// or fails, with `Refused` where the server says no.
  earlier(session: string, before: number): Promise<Uint8Array>;
}

const route = (session: string, query: string) => `/v1/conversations/${encodeURIComponent(session)}/events${query}`;

/// The last line of what comes in parts cut anywhere, and no more of it.
function lastLine() {
  const NEWLINE = 10;
  let parts: Uint8Array[] = [];
  return {
    came(part: Uint8Array) {
      if (!part.length) return;
      const start = part.lastIndexOf(NEWLINE, part.length - 2) + 1;
      if (start || parts.at(-1)?.at(-1) === NEWLINE) parts = [];
      parts.push(part.slice(start));
    },
    text() {
      const decoder = new TextDecoder();
      return parts.map((part) => decoder.decode(part, { stream: true })).join("");
    },
  };
}

export const flotillad: Streams = {
  follow(session, after, sink) {
    const abort = new AbortController();
    const { signal } = abort;
    const last = lastLine();
    const follow = async () => {
      const response = await fetch(route(session, after === undefined ? "" : `?after=${after}`), {
        headers: { Accept: "application/jsonl" },
        cache: "no-store",
        signal,
      });
      if (!response.ok || !response.body) {
        const body = await response.text();
        if (!signal.aborted) sink.refused(response.status, body);
        return;
      }
      sink.opened();
      const reader = response.body.getReader();
      for (let next = await reader.read(); !signal.aborted; next = await reader.read()) {
        if (next.done) return sink.ended(last.text());
        last.came(next.value);
        sink.came(next.value);
      }
    };
    follow().catch((error: unknown) => {
      if (!signal.aborted) sink.ended(last.text(), error instanceof Error ? error.message : String(error));
    });
    return () => abort.abort();
  },

  async earlier(session, before) {
    const response = await fetch(route(session, `?before=${before}&limit=50`), { headers: { Accept: "application/json" } });
    if (!response.ok) throw new Refused(response.status, await response.text());
    return new Uint8Array(await response.arrayBuffer());
  },
};
