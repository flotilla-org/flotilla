// The two entries and the chunk they share into dist/. The wasm-bindgen
// output stays beside dist/ in wasm/, and `new URL("../wasm/...",
// import.meta.url)` is left for the consumer's bundler to emit as an asset.

import { defineConfig } from "rolldown";

export default defineConfig({
  input: { index: "src/index.ts", component: "src/component.ts" },
  external: [/\/wasm\/fearnought_wasm\.js$/],
  output: {
    dir: "dist",
    format: "esm",
    // Every file sits at the depth of src/, where the wasm path resolves.
    chunkFileNames: "fearnought-[hash].js",
    cleanDir: true,
  },
});
