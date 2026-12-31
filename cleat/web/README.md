# @flotilla-org/cleat-terminal

A Cleat terminal on any web page. It is a plain TypeScript component, given an element. It draws what a session's daemon sends and reports what a person does. It opens no connection and decides no roles.

The work is Rust's, in wasm: decoding (`cleat-protocol`), then cells, selection, links, panning, zooming and input (`cleat-view`, for native apps and phones too). The TypeScript draws the cells and passes input on.

- `@flotilla-org/cleat-terminal`: `TerminalWidget`, with its wasm in the package.
- `@flotilla-org/cleat-terminal/component`: the same component without the wasm, for a host that has a module of its own (below).

## See it

```sh
pnpm -C cleat/web demo
```

serves recordings of real sessions on http://127.0.0.1:5756. It needs pnpm, `wasm-pack` and Rust with the `wasm32-unknown-unknown` target. `demo/main.ts` lists what the address can ask for: `?show=many&count=32` is 32 busy terminals.

## Use

The package is not published. Build it from a checkout (`pnpm -C cleat/web install`, then `build`) and depend on it as a member of the same pnpm workspace, as `consumer/` does, or by path. The wasm loads through `new URL(..., import.meta.url)`, which Vite and webpack 5 emit as an asset. For another bundler, serve `wasm/cleat_view_wasm_bg.wasm` and call `loadCleatTerminal(url)` before the first `create`.

```ts
import { TerminalWidget } from "@flotilla-org/cleat-terminal";

const terminal = await TerminalWidget.create(document.querySelector("#terminal")!, {
  onInput: (event) => send(event),
  onScroll: (command) => scroll(command),
  onResize: ({ cols, rows }) => resize(cols, rows),
});
receive((bytes) => terminal.receive(bytes));

terminal.destroy(); // later
```

Give the element a size.

| Option or method | What it does |
|---|---|
| `font`, `label` | `{ family, size, lineHeight }`; what a screen reader calls it |
| `onInput(event)` | keys, text, mouse, focus and paste: a `TerminalInputEvent` of `cleat-protocol`, as JSON |
| `onScroll(command)` | move this view through the history: a `ViewportCommand`, as JSON |
| `onResize(size)` | the grid there is room for. The session may have another: it is drawn whatever its size |
| `onOpen(url)` | the user opened a link, with Ctrl-click or Cmd-click. Without this it opens in a new tab. Only `http` and `https` links open |
| `receive(bytes)` | the packet frames of one attachment to a session, cut anywhere. It throws when they make no sense: make a new terminal for a new attachment |
| `update(act)` | has `act` do something to the wasm side's `Terminal`, then draws it |
| `zoom`, `fit()` | 1 is the font's own size; the whole of a large grid, until `zoom` is set |
| `setFont(font)`, `focus()`, `selectedText`, `destroy()` | |

A grid larger than the element is panned with the wheel or a finger, and zoomed with Ctrl and the wheel or two fingers. Past the grid's edge the wheel goes to the program or its history. Shift selects where a program has taken the mouse, and Shift with Alt selects a rectangle.

## One wasm module for a page

A host with Rust of its own links the `cleat-view-wasm` crate, so that the page loads the shared code once, and gives the component that module:

```rust
pub use cleat_view_wasm::{Glyphs, Terminal};
```

```ts
import { TerminalWidget } from "@flotilla-org/cleat-terminal/component";
import init, * as host from "./host_wasm.js";

await init();
const terminal = new TerminalWidget(element, host, options);
```

If its Rust has a `cleat-client`, it can show that client's frames without going through bytes: `Terminal::view()` gives the `View`, whose `show` takes them. Call it within `update`. `consumer/host.html` uses the module `crates/cleat-view-wasm-host` builds.

## Work on it

`recordings/record.sh` records the demo's sessions again, which a change of message format needs. Under Buck, offline: `buck2 test //cleat:cleat-view-unittest //cleat:web-typecheck //cleat:web-e2e-chromium`.
