import type { TerminalOptions, TerminalWidget } from "../src/index";
import type { load } from "./recordings";

declare global {
  interface Window {
    /** For the tests and the console. */
    demo: { load: typeof load; terminal: (label: string, more?: TerminalOptions) => TerminalWidget; widgets: TerminalWidget[] };
  }
}
