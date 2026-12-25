// The package alone: it brings its wasm.

import { ConversationWidget } from "@flotilla-org/fearnought";
import { log } from "./log";

await ConversationWidget.create(document.querySelector("main")!, { log });
document.querySelector("#status")!.textContent = "ready";
