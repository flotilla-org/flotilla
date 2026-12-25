// The wasm side, as the component takes it: the package's own module, or a
// host's that links the fearnought-wasm crate.

import type { Conversation } from "../wasm/fearnought_wasm.js";

export type {
  Conversation,
  EarlierRequest,
  Element as Placed,
  FindState,
  Header,
  Item,
  Match,
  Node,
  Placement,
  Run,
} from "../wasm/fearnought_wasm.js";

/** What the component uses of a wasm-bindgen module, once it is initialised. */
export interface Binding {
  Conversation: new (log?: Uint8Array | null, thread?: string | null) => Conversation;
}
