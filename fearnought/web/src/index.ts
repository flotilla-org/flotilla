// @flotilla-org/fearnought: a conversation on a web page, with its own wasm.

import { ConversationWidget as Component, type ConversationOptions } from "./component";
import { loadFearnought } from "./wasm";

export * from "./component";
export { loadFearnought } from "./wasm";

export class ConversationWidget extends Component {
  /** Loads the package's wasm if it isn't loaded, and shows a conversation in `el`. */
  static async create(el: HTMLElement, options: ConversationOptions = {}): Promise<ConversationWidget> {
    return new ConversationWidget(el, await loadFearnought(), options);
  }
}
