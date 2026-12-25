# Web page

A fleet in a browser, live from its flotillad: the sidebar, one table in
binnacle's grid, and the reader's inbox. It is plain TypeScript with no
framework. `crates/wheelhouse-wasm` is the one wasm module it loads, and does
the work: it holds the sidebar core, reads the tables
(`crates/wheelhouse-tables`) over one WebSocket (binnacle's
`binnacle-surface`), and has binnacle's grid. The page carries its bytes
(`src/carrier.ts`), applies what changed to its elements and passes on what
the user does. binnacle's `web/` package runs on that same module:
`vite.config.ts` gives it the page's.

It opens no workspaces yet, so opening a subject shows its row in the table.

Needs Rust with the `wasm32-unknown-unknown` target, `wasm-pack`, Node and pnpm.

```sh
pnpm install
FLOTILLAD_URL=http://127.0.0.1:7878 pnpm dev   # builds the core and the grid, serves on 127.0.0.1:5178
pnpm test                                      # builds, serves on :5179, tests in Chromium
```

`FLOTILLAD_URL` is flotillad's `[http] listen` address. The dev server passes
the page's requests on to it as its own origin's. To sign in, run `flotilla
web login` and open the link it prints: a cookie is its host's, whatever the
port, so the page has it too if it is opened at the same host.

- `/?table=vessels` shows another table, and `&subject=<address>` one row.
- `/?fixture` replays `data/sidebar/fixture.jsonl` through the daily driver's
  templates, as facts at time 0 that never change, with the sidebar alone.

`tests/stream.spec.ts` compares the model the page built from deltas with a
fresh view of the core. `tests/live.spec.ts` runs the live page against a
flotillad the test plays.
