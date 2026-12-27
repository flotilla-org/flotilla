import init, * as generated from "../wasm/fearnought_wasm.js";
import type { Binding } from "./binding";

let loading: Promise<Binding> | undefined;

/**
 * Loads and instantiates the package's own wasm module once; later calls
 * share the first load, unless it failed. `source` overrides where it comes from (a URL when a
 * host serves the file itself).
 */
export function loadFearnought(source?: BufferSource | URL): Promise<Binding> {
  loading ??= init({
    module_or_path: source ?? new URL("../wasm/fearnought_wasm_bg.wasm", import.meta.url),
  }).then(
    () => generated,
    (error) => {
      loading = undefined;
      throw error;
    },
  );
  return loading;
}
