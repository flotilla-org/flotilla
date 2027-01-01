// The wasm side, as the component takes it: the package's own module, or a
// host's that links the cleat-view-wasm crate.

import type { Glyphs, Terminal } from "../wasm/cleat_view_wasm.js";

export type { Drawing, Effect, Glyphs, Image, Link, Size, Terminal } from "../wasm/cleat_view_wasm.js";

/** What the component uses of a wasm-bindgen module, once it is initialised. */
export interface Binding {
  Terminal: new (mac: boolean) => Terminal;
  Glyphs: new () => Glyphs;
}
