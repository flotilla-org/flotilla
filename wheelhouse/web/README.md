# Web page

A fleet in a browser, live from its flotillad: the sidebar, a crew's
conversation or one table in binnacle's grid, and the reader's inbox. It is plain TypeScript with no
framework. `crates/wheelhouse-wasm` is the one wasm module it loads, and does
the work: it holds the sidebar core, reads the tables
(`crates/wheelhouse-tables`) over one WebSocket (binnacle's
`binnacle-surface`), and has binnacle's grid. The page carries its bytes
(`src/carrier.ts`), applies what changed to its elements and passes on what
the user does. binnacle's and fearnought's `web/` packages run on that same
module: `vite.config.ts` gives binnacle's the page's, and
`src/conversation.ts` hands it to fearnought's component.

Opening a convoy or one of its sessions shows its conversation, with a box
that sends `message.send` to whom it is with. Which session a convoy opens,
how its stream stands and when it is tried again are
`crates/wheelhouse-wasm/src/conversation.rs`'s; `src/streams.ts` alone knows
the route the events come by (flotilla-org/flotilla#5623). A link to a crew
that has finished and left the lists opens its conversation too: its convoy's
row, read by its address, says how it ended, and the `terminal_session` table
who was in it. It opens no workspaces yet, so any other subject shows its row
in the table.

Opening a message shows it, whether it still waits, the conversation of whoever
asked it, and what can be done with it (`crates/wheelhouse-wasm/src/message.rs`,
`src/message.ts`). A push's link names one. Its acts are the inbox's own, so an
answer goes to the message; the conversation's box, which writes to the crew, is
not shown beside it. What acts on the crew instead is under More.

Each thing opened is a page of the browser's history. Up to 700 px wide the page
shows one thing at a time: the fleet, the inbox or what is open.

Needs Rust with the `wasm32-unknown-unknown` target, `wasm-pack`, Node and pnpm.

```sh
pnpm install
FLOTILLAD_URL=http://127.0.0.1:7878 pnpm dev   # builds the core, the grid and the conversation, serves on 127.0.0.1:5178
pnpm test                                      # builds, serves on :5179, tests in Chromium
```

`FLOTILLAD_URL` is flotillad's `[http] listen` address. The dev server passes
the page's requests on to it as its own origin's. To sign in, run `flotilla
web login` and open the link it prints: a cookie is its host's, whatever the
port, so the page has it too if it is opened at the same host.

- `/?table=vessels` shows another table, and `&subject=<address>` one row.
- `/?subject=<address>` shows a convoy's or a session's conversation.
- `/?subject=<address>` shows a message, too, by its address.
- `/?inbox` shows the inbox, where a phone would show the fleet.
- `/?fixture` replays `data/sidebar/fixture.jsonl` through the daily driver's
  templates, as facts at time 0 that never change, with the sidebar alone.

`tests/stream.spec.ts` compares the model the page built from deltas with a
fresh view of the core. `tests/live.spec.ts` runs the live page against a
flotillad the test plays (`tests/flotillad.ts`), and `tests/conversations.ts` its
conversations, from Fearnought's recorded ones. `tests/message.spec.ts` opens
messages, at a phone's width and a desktop's.
