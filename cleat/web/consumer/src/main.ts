// The package alone: it brings its wasm.

import { TerminalWidget } from "@flotilla-org/cleat-terminal";

const terminal = await TerminalWidget.create(document.querySelector("main")!, { label: "Shell" });
document.querySelector("#status")!.textContent = `zoom ${terminal.zoom}`;
