// The Worker's main module, over what wasm-bindgen wrote: as `worker-build` makes one.
import { DurableObject } from "cloudflare:workers";
import * as suite from "./suite.js";
import module from "./suite_bg.wasm";

suite.initSync({ module });

export class Suite extends DurableObject {
  constructor(state, env) {
    super(state, env);
    this.inner = new suite.Suite(state, env);
  }
  fetch(request) {
    return this.inner.fetch(request);
  }
}

export default { fetch: (request, env, context) => suite.fetch(request, env, context) };
