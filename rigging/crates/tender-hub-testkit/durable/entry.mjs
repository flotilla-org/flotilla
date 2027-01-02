// The Worker's main module, over what wasm-bindgen wrote: as `worker-build` makes one.
import { DurableObject } from "cloudflare:workers";
import * as hub from "./hub.js";
import module from "./hub_bg.wasm";

hub.initSync({ module });

export class Place extends DurableObject {
  constructor(state, env) {
    super(state, env);
    this.inner = new hub.Place(state, env);
  }
  fetch(request) {
    return this.inner.fetch(request);
  }
  webSocketMessage(socket, message) {
    return this.inner.webSocketMessage(socket, message);
  }
  webSocketClose(socket, code, reason, wasClean) {
    return this.inner.webSocketClose(socket, code, reason, wasClean);
  }
  webSocketError(socket, error) {
    return this.inner.webSocketError(socket, error);
  }
}

export default { fetch: (request, env, context) => hub.fetch(request, env, context) };
