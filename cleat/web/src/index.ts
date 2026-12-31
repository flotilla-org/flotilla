// @flotilla-org/cleat-terminal: a terminal on a web page, with its own wasm.

import { TerminalWidget as Component, type TerminalOptions } from "./component";
import { loadCleatTerminal } from "./wasm";

export * from "./component";
export { loadCleatTerminal } from "./wasm";

export class TerminalWidget extends Component {
  /** Loads the package's wasm if it isn't loaded, and shows a terminal in `el`. */
  static async create(el: HTMLElement, options: TerminalOptions = {}): Promise<TerminalWidget> {
    return new TerminalWidget(el, await loadCleatTerminal(), options);
  }
}
