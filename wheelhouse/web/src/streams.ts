// The way to a crew's conversation: flotillad's route, which gives
// Fearnought's events. Nothing else knows the way, so that another can take
// its place.
import { refusalReason } from "./core/wheelhouse_wasm";

/// What comes of one stream. Nothing does once it is given up.
export interface Sink {
  opened(): void;
  /// JSON Lines, cut anywhere.
  came(events: Uint8Array): void;
  refused(status: number, body: string): void;
  /// It ended, or was lost for the reason `why`.
  ended(why?: string): void;
}

export interface Streams {
  /// Follows `session`'s conversation past the `seq` `after`, or from its
  /// newest part: gives what gives it up.
  follow(session: string, after: number | undefined, sink: Sink): () => void;
  /// The part of it before the `seq` `before`, as JSON.
  earlier(session: string, before: number): Promise<Uint8Array>;
}

const route = (session: string, query: string) => `/v1/conversations/${encodeURIComponent(session)}/events${query}`;

export const flotillad: Streams = {
  follow(session, after, sink) {
    const abort = new AbortController();
    const { signal } = abort;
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
        if (next.done) return sink.ended();
        sink.came(next.value);
      }
    };
    follow().catch((error: unknown) => {
      if (!signal.aborted) sink.ended(error instanceof Error ? error.message : String(error));
    });
    return () => abort.abort();
  },

  async earlier(session, before) {
    const response = await fetch(route(session, `?before=${before}&limit=50`), { headers: { Accept: "application/json" } });
    if (!response.ok) throw new Error(refusalReason(response.status, await response.text()));
    return new Uint8Array(await response.arrayBuffer());
  },
};
