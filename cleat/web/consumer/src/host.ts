// A host with Rust of its own: its one module links the terminal's binding,
// and the component is given that.

import { TerminalWidget } from "@flotilla-org/cleat-terminal/component";
import init, * as host from "../wasm/cleat_view_wasm_host.js";

await init();
new TerminalWidget(document.querySelector("main")!, host, { label: "Shell" });
document.querySelector("#status")!.textContent = host.hostName();
