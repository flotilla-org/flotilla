# @flotilla-org/fearnought

A conversation with an agent, on any web page. It is a plain TypeScript component, given an element: it draws Fearnought's conversation events as real page elements and opens no connection of its own.

The work is Rust's, in wasm: reading events and Markdown, folding, find, selection, copying, forms, and choosing what is near enough to the screen to draw (`rich-text`, which the native apps use too). The TypeScript puts that on the page, measures it, and passes input on.

- `@flotilla-org/fearnought`: `ConversationWidget`, with its wasm in the package.
- `@flotilla-org/fearnought/component`: the same component without the wasm, for a host that has a module of its own (below).

## Install from the tree

The package is not published. `dist/` and `wasm/` are build outputs, so build it once from a checkout (Rust with the `wasm32-unknown-unknown` target, `wasm-pack` and pnpm):

```sh
pnpm -C fearnought/web install
pnpm -C fearnought/web build
```

Then depend on it as a member of the same pnpm workspace, as `consumer/` here does, or by path (`"link:../fearnought/web"`). The wasm loads through `new URL(..., import.meta.url)`, which Vite and webpack 5 emit as an asset. For another bundler, serve `wasm/fearnought_wasm_bg.wasm` and call `loadFearnought(url)` before the first `create`.

## Use

```ts
import { ConversationWidget } from "@flotilla-org/fearnought";

const conversation = await ConversationWidget.create(document.querySelector("#conversation")!, {
  onAnswer: (input) => post(input), // a RunAgentInput, as JSON
  onOpen: (target, event) => open(target), // a URL, a file, or a subagent's thread
  onLoadEarlier: async (request) => conversation.loadedEarlier(request, await pageBefore(request.before)),
});
watch((bytes) => conversation.append(bytes)); // the watch stream's JSON Lines, cut anywhere

conversation.destroy(); // later
```

Give the element a height: the conversation scrolls inside it. For a finished log, pass its JSON Lines as `log`: the newest items show at once and the rest is read a little each frame.

| Option or method | What it does |
|---|---|
| `log`, `thread`, `label` | a whole log; one thread of it alone, such as a subagent's; what a screen reader calls it |
| `onAnswer(input)` | the user answered a question or an approval: post `input` to the conversation. The form takes no more input, and the answer shows once the stream carries it. Without this, questions and approvals show with no way to answer them |
| `onOpen(target, event)` | the user followed a link. The browser opens a URL unless you call `event.preventDefault()`. Files and threads are links only when this is given |
| `onLoadEarlier(request)` | the user nears the start of what is loaded: get the page before the `seq` `request.before` |
| `append(events)` | more of the log or the stream |
| `dropped()` | the stream ended or was lost: gives the `seq` to resume `after`, or nothing to start afresh. Then `append` takes the next stream |
| `loadedEarlier(request, page)`, `loadEarlierFailed(request)` | what came of `onLoadEarlier`, with the request it gave. A page asked for before the stream started over is ignored; one that failed is asked for again when the user next scrolls |
| `answerFailed(input)` | the `input` that `onAnswer` gave couldn't be posted: the user can answer again |
| `update(callbacks)` | replaces the callbacks given |
| `scrollToEnd()`, `openFind()`, `closeFind()` | |
| `destroy()` | takes it off the page and frees its memory. Later calls do nothing |

Ctrl or Cmd with F, while the focus is in the conversation, opens its own find: the browser's sees only what is drawn, this one all that is loaded. Ctrl or Cmd with A selects all that is loaded, and a copy has it all, as text and as HTML.

## One wasm module for a page

A page with several of these components, or with Rust of its own, would load the shared code once for each. Link the `fearnought-wasm` crate into your module instead, and give the component that:

```rust
pub use fearnought_wasm::Conversation;
```

```ts
import { ConversationWidget } from "@flotilla-org/fearnought/component";
import init, * as host from "./host_wasm.js";

await init();
const conversation = new ConversationWidget(element, host, options);
```

`consumer/host.html` does this, with the module `crates/fearnought-wasm-host` builds.

## Look

The defaults follow the system's light or dark theme. Set variables on the element or any ancestor; the package's rules are in a cascade layer, so your own rules win too.

| Variable | Default |
|---|---|
| `--fearnought-color-scheme` | `light dark`; `light` or `dark` to fix one |
| `--fearnought-font`, `--fearnought-mono-font` | the system's |
| `--fearnought-size`, `--fearnought-line-height` | `1rem`, `1.55` |
| `--fearnought-width`, `--fearnought-inset` | the text's widest, `50rem`, and the space beside it |
| `--fearnought-gap`, `--fearnought-radius` | between blocks, `0.75em`; `8px` |
| `--fearnought-text`, `-muted`, `-background`, `-surface`, `-border` | |
| `--fearnought-accent`, `-on-accent`, `-success`, `-warning`, `-danger` | |
| `--fearnought-find`, `--fearnought-find-current` | behind what find found (set on the root element) |
| `--fearnought-ansi-0` to `-15` | terminal output's colours |

## Work on it

`pnpm dev` serves the demo on port 5755. It plays `recordings/` (a scripted session, recorded from the Claude SDK feeder by `pnpm record`) and the feeders' synthetic fixtures. Under Buck, offline: `buck2 test //fearnought:web-typecheck //fearnought:web-e2e-chromium`.
