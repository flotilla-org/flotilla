// A host with Rust of its own: its one module links the conversation's
// binding, and the component is given that.

import { ConversationWidget } from "@flotilla-org/fearnought/component";
import init, * as host from "../wasm/fearnought_wasm_host.js";
import { log } from "./log";

await init();
new ConversationWidget(document.querySelector("main")!, host, { log });
document.querySelector("#status")!.textContent = host.hostName();
